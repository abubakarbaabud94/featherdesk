#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! featherdesk: shows and controls a client's screen.
//!
//! `featherdesk --server <server id> [--code "<code>"]` signs in with
//! GitHub through the server (reached through iroh by its ID), asks the
//! client by its session code, and once they click Allow connects to them,
//! directly or through a relay, and shows their screen. `--logout` forgets
//! the stored login.

mod connect;
mod gate;
mod hook;
mod input;
mod login;
mod start_ui;
mod window;

use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use connect::Outcome;
use featherdesk_net::{NetConfig, Node, Path, SecretKey, Session, Target, builtin};
use featherdesk_platform::windows::{D3DDevice, GpuFrame, MfDecoder, Renderer, set_dpi_aware};
use featherdesk_platform::{Decoder, Size};
use featherdesk_proto::{GoneReason, InputEvent, Message, MonitorInfo, MouseButton, SessionCode, VideoFrame};
use gate::{FrameGate, GateDecision};
use login::TokenFile;
use start_ui::{StartEvent, StartHandle, StartUpdate};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use window::{Event, SendHwnd, TIMER_TITLE, WM_BLOCKED, WM_ENDED, WM_FRAMES, WM_MONITORS, WM_PATH};

/// The client's latest monitor list, from the network thread to the window.
static MONITORS: Mutex<Option<(Vec<MonitorInfo>, u8)>> = Mutex::new(None);

/// How the session travels now, from the network thread to the window title.
static PATH: Mutex<Option<Path>> = Mutex::new(None);

/// How often to ask again for a keyframe while waiting for one.
const KEYFRAME_RETRY: Duration = Duration::from_millis(500);
/// How often the network thread checks whether the path changed (a session
/// usually starts on a relay and goes direct once hole punching works).
const PATH_CHECK: Duration = Duration::from_secs(2);
/// How long the "input blocked" note stays in the title.
const BLOCKED_NOTE: u32 = 3000;
/// End reason meaning the client is relaunching as administrator.
const RESTARTING: &str = "<restarting as administrator>";

/// UI thread → network thread, during a session.
enum Command {
    RequestKeyframe,
    Input(InputEvent),
    SelectMonitor(u8),
    Close,
}

/// Start window → network thread.
enum StartCmd {
    Connect(SessionCode),
    Logout,
}

struct Args {
    server: Target,
    net: NetConfig,
    code: Option<SessionCode>,
}

fn main() {
    featherdesk_platform::windows::attach_parent_console();
    env_logger::Builder::new().parse_filters(featherdesk_net::LOG_FILTER).parse_env("RUST_LOG").init();
    if let Err(e) = run() {
        featherdesk_platform::windows::startup_error("featherdesk", &format!("{e:#}"));
        std::process::exit(1);
    }
}

const NO_SERVER: &str = "This copy of featherdesk has no server set: start it with --server <server id>.";

const USAGE: &str = "usage: featherdesk --server <server id> [--code \"<code>\"]\n       featherdesk --logout";

/// `None` for `--logout` (done here).
fn parse_args() -> Result<Option<Args>> {
    let (mut server, mut code) = (None, None);
    let (mut force_relay, mut no_relay, mut relays) = (false, false, Vec::new());
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--server" => server = Some(args.next().context("--server needs <server id>")?),
            "--code" => code = Some(args.next().context("--code needs the session code")?),
            // Hidden, for tests: only relays (never direct), no relays at all, or these relays.
            "--force-relay" => force_relay = true,
            "--no-relay" => no_relay = true,
            "--relay" => relays.push(args.next().context("--relay needs <url>")?),
            "--logout" => {
                TokenFile::default_location()?.delete();
                println!("logged out");
                return Ok(None);
            }
            "-h" | "--help" => {
                println!("{USAGE}{}", builtin::usage_note());
                std::process::exit(0);
            }
            other => bail!("unknown argument: {other}\n{USAGE}"),
        }
    }
    let server = builtin::pick_server(server, builtin::SERVER).context(NO_SERVER)?;
    let server: Target = server.parse().map_err(|_| anyhow::anyhow!("bad server ID: {server} (expected the ID the server prints)"))?;
    let mut net = builtin::net_config(no_relay, &relays).map_err(anyhow::Error::msg)?;
    net.relay_only = force_relay;
    let code = code.map(|c| c.parse::<SessionCode>().with_context(|| format!("bad code: {c}"))).transpose()?;
    Ok(Some(Args { server, net, code }))
}

fn client(hwnd: windows::Win32::Foundation::HWND) -> Size {
    let (width, height) = window::client_size(hwnd);
    Size { width, height }
}

/// "123 456 789" out of a code, for titles (the secret part stays off screen).
fn id_text(code: &SessionCode) -> String {
    let s = code.to_string();
    s.split(" · ").next().unwrap_or(&s).to_string()
}

fn run() -> Result<()> {
    let Some(args) = parse_args()? else { return Ok(()) };
    set_dpi_aware();
    let start = start_ui::create()?;
    let first_code = args.code;

    // Network thread → viewer: frames (at most 2 waiting) and the end reason.
    let (frame_tx, frame_rx) = sync_channel::<VideoFrame>(2);
    let ended: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let (cmd_tx, cmd_rx) = unbounded_channel::<Command>();
    let (start_tx, start_rx) = unbounded_channel::<StartCmd>();
    let (viewer_tx, viewer_rx) = tokio::sync::oneshot::channel::<SendHwnd>();
    let net = {
        let ended = ended.clone();
        let cmd_tx = cmd_tx.clone();
        let start = StartHandle(SendHwnd(start));
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
            rt.block_on(async move {
                let (node, session) = match start_phase(&args, start, start_rx).await {
                    Ok(Some(s)) => s,
                    Ok(None) => return,
                    Err(e) => return start.failed(format!("{e:#}")),
                };
                *PATH.lock().unwrap() = Some(session.path());
                start.ready();
                let Ok(hwnd) = viewer_rx.await else { return };
                let began = Instant::now();
                let reason = network(&session, frame_tx, cmd_tx, cmd_rx, hwnd).await;
                // The server no longer knows how the session went; the log here does.
                log::info!("session ended: {} s, {}", began.elapsed().as_secs(), connect::path_text(session.path()));
                drop(session);
                node.close().await;
                *ended.lock().unwrap() = reason;
                window::post(hwnd, WM_ENDED);
            });
        })
    };

    // The start window, until connected (or closed).
    let connected = Arc::new(Mutex::new(None::<String>));
    let failed = Arc::new(Mutex::new(None::<String>));
    {
        let (connected, failed) = (connected.clone(), failed.clone());
        let mut asked: Option<SessionCode> = first_code;
        start_ui::run(move |ev| match ev {
            StartEvent::Connect(text) => match text.trim().parse::<SessionCode>() {
                Ok(code) => {
                    asked = Some(code);
                    start_ui::status("Asking them…", true);
                    let _ = start_tx.send(StartCmd::Connect(code));
                }
                Err(_) => start_ui::status("That is not a session code. It looks like 123 456 789 · K7QX.", false),
            },
            StartEvent::Logout => {
                start_ui::status("Logging out…", true);
                let _ = start_tx.send(StartCmd::Logout);
            }
            StartEvent::Open => start_ui::open_verification_page(),
            StartEvent::Update(StartUpdate::Failed(text)) => {
                *failed.lock().unwrap() = Some(text.clone());
                start_ui::apply(StartUpdate::Failed(text));
            }
            StartEvent::Update(u) => start_ui::apply(u),
            StartEvent::Ready => {
                *connected.lock().unwrap() = Some(asked.as_ref().map(id_text).unwrap_or_default());
                window::destroy(start);
            }
            StartEvent::Failed => {
                if let Some(text) = failed.lock().unwrap().as_deref() {
                    window::error_box(start, text);
                }
                window::destroy(start);
            }
            StartEvent::Close => window::destroy(start),
        });
    }
    let Some(peer) = connected.lock().unwrap().take() else {
        // Closed or failed: the network thread sees its channel close and ends.
        drop(viewer_tx);
        let _ = net.join();
        if failed.lock().unwrap().is_some() {
            std::process::exit(1);
        }
        return Ok(());
    };

    let mut title = viewer_title(&peer, PATH.lock().unwrap().unwrap_or(Path::Direct));
    let hwnd = window::create(&title, 1280, 720)?;
    let hook = hook::install(hwnd)?;
    let (w, h) = window::client_size(hwnd);

    let device = D3DDevice::new()?;
    let mut decoder = MfDecoder::new(&device)?;
    let mut renderer = Renderer::new(&device, hwnd, w, h)?;
    let _ = viewer_tx.send(SendHwnd(hwnd));

    let mut ui = Ui { frame_rx, gate: FrameGate::new(), last_request: None, last_frame: None, cmd_tx };
    let exit_code = Arc::new(Mutex::new(0));
    let exit_code2 = exit_code.clone();
    window::run(move |ev| match ev {
        Event::Frames => ui.on_frames(&mut decoder, &mut renderer),
        Event::MouseMove { x, y, captured } => ui.on_mouse_move(x, y, captured, client(hwnd)),
        Event::MouseButton { button, down, x, y } => ui.on_button(button, down, x, y, client(hwnd)),
        Event::Input(ev) => {
            if input::window_forwards(&ev, hook::enabled()) {
                ui.send(ev);
            }
        }
        Event::FocusLost => ui.on_focus_lost(),
        Event::TogglePassthrough => {
            hook::set_enabled(!hook::enabled());
            window::set_passthrough_checked(hwnd, hook::enabled());
        }
        Event::Monitors => {
            if let Some((list, current)) = MONITORS.lock().unwrap().take() {
                window::set_monitor_items(hwnd, &window::monitor_items(&list, current));
            }
        }
        Event::SelectMonitor(i) => {
            let _ = ui.cmd_tx.send(Command::SelectMonitor(i));
        }
        Event::InputBlocked => {
            window::set_title(hwnd, &format!("{title} — input blocked: an administrator window is in front"));
            window::start_timer(hwnd, TIMER_TITLE, BLOCKED_NOTE);
        }
        Event::PathChanged => {
            title = viewer_title(&peer, PATH.lock().unwrap().unwrap_or(Path::Direct));
            window::set_title(hwnd, &title);
        }
        Event::Timer(id) => {
            window::stop_timer(hwnd, id);
            window::set_title(hwnd, &title);
        }
        Event::Resized(w, h) => {
            if let Err(e) = renderer.resize(w, h) {
                log::warn!("resize failed: {e}");
            }
            ui.repaint(&mut renderer);
        }
        Event::Paint => ui.repaint(&mut renderer),
        Event::CloseRequested => {
            let _ = ui.cmd_tx.send(Command::Close);
            window::destroy(hwnd);
        }
        Event::Ended => {
            match ended.lock().unwrap().take() {
                Some(r) if r == RESTARTING => {
                    window::info_box(hwnd, "They restarted as administrator — ask for the new code.")
                }
                Some(reason) => {
                    window::error_box(hwnd, &format!("Connection lost: {reason}"));
                    *exit_code2.lock().unwrap() = 1;
                }
                None => {}
            }
            window::destroy(hwnd);
        }
    });
    let _ = net.join();
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::UnhookWindowsHookEx(hook);
    }
    let code = *exit_code.lock().unwrap();
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

/// The viewer's title: the client's ID, and the path while it is a relay.
fn viewer_title(peer: &str, path: Path) -> String {
    match path {
        Path::Relay => format!("featherdesk — {peer} (through a relay)"),
        Path::Direct => format!("featherdesk — {peer}"),
    }
}

/// What the start window says about an outcome other than Allowed.
fn outcome_text(o: &Outcome) -> String {
    match o {
        Outcome::Allowed { .. } => "They said yes.".into(),
        Outcome::Denied => "They said no.".into(),
        Outcome::WrongCode | Outcome::Gone(GoneReason::WrongCode) => "Wrong code — check it with them.".into(),
        Outcome::NoSuchCode => "No such code.".into(),
        Outcome::Busy => "Someone else is already connecting.".into(),
        Outcome::Gone(GoneReason::Closed) => "They closed featherdesk.".into(),
        Outcome::Refused(reason) => format!("The server refused: {reason}"),
    }
}

/// Signs in, then asks for codes until one is allowed and connected.
/// `None` when the start window closed first. The node is this process's
/// one endpoint (server link and session); keep it while the session runs.
async fn start_phase(args: &Args, start: StartHandle, mut cmds: UnboundedReceiver<StartCmd>) -> Result<Option<(Node, Session)>> {
    let tokens = TokenFile::default_location()?;
    start.status("Signing in…", true);
    let node = Node::bind(SecretKey::generate(), &args.net, &[]).await.context("cannot start networking")?;
    let link = node.signal(&args.server).await.context("cannot reach the server")?;
    let mut fresh = Some(link);
    let mut first = args.code;
    'login: loop {
        start.status("Signing in…", true);
        let (link, profile) = login::ensure(&node, fresh.take(), &args.server, &tokens, &start).await?;
        log::info!("signed in as @{}", profile.login);
        start.update(StartUpdate::SignedIn(profile.login.clone()));
        loop {
            let code = match first.take() {
                Some(c) => c,
                None => match cmds.recv().await {
                    None => return Ok(None),
                    Some(StartCmd::Logout) => {
                        tokens.delete();
                        link.shutdown("logged out").await;
                        continue 'login;
                    }
                    Some(StartCmd::Connect(c)) => c,
                },
            };
            start.status("Waiting for them to click Allow…", true);
            let asking = connect::run(&link, code, node.id());
            tokio::pin!(asking);
            let outcome = loop {
                tokio::select! {
                    o = &mut asking => break o?,
                    c = cmds.recv() => if c.is_none() { return Ok(None) },
                }
            };
            match outcome {
                Outcome::Allowed { client, auth } => {
                    start.status("Connecting…", true);
                    match connect::establish(&node, client, &auth).await {
                        Ok(session) => return Ok(Some((node, session))),
                        Err(e) => start.status(&format!("{e:#}"), false),
                    }
                }
                other => start.status(&outcome_text(&other), false),
            }
        }
    }
}

struct Ui {
    frame_rx: Receiver<VideoFrame>,
    gate: FrameGate,
    last_request: Option<Instant>,
    last_frame: Option<GpuFrame>,
    cmd_tx: UnboundedSender<Command>,
}

impl Ui {
    fn on_frames(&mut self, decoder: &mut MfDecoder, renderer: &mut Renderer) {
        while let Ok(f) = self.frame_rx.try_recv() {
            if self.gate.waiting() && self.last_request.is_some_and(|t| t.elapsed() >= KEYFRAME_RETRY) {
                self.gate.retry_request();
            }
            match self.gate.accept(&f) {
                GateDecision::Decode => match decoder.decode(&f.data, f.ts_us) {
                    Ok(Some(frame)) => {
                        if let Err(e) = renderer.present(&frame) {
                            log::warn!("present failed: {e}");
                        }
                        self.last_frame = Some(frame);
                    }
                    Ok(None) => {}
                    Err(e) => {
                        log::warn!("decode failed: {e}");
                        self.request_keyframe();
                    }
                },
                GateDecision::Drop => {}
                GateDecision::DropAndRequestKeyframe => self.request_keyframe(),
            }
        }
    }

    /// Sends one input event to the client.
    fn send(&mut self, ev: InputEvent) {
        let _ = self.cmd_tx.send(Command::Input(ev));
    }

    /// This window lost the keyboard: nothing may stay held on the other side.
    fn on_focus_lost(&mut self) {
        self.send(InputEvent::ReleaseAll);
    }

    fn frame_size(&self) -> Option<Size> {
        self.last_frame.as_ref().map(|f| f.size)
    }

    fn on_mouse_move(&mut self, x: i32, y: i32, captured: bool, client: Size) {
        let p = if captured {
            input::to_normalized_clamped(x, y, client, self.frame_size())
        } else {
            input::to_normalized(x, y, client, self.frame_size())
        };
        if let Some((x, y)) = p {
            self.send(InputEvent::MouseMove { x, y });
        }
    }

    /// A press over the black bars is ignored; a release always goes through
    /// so nothing stays held.
    fn on_button(&mut self, button: MouseButton, down: bool, x: i32, y: i32, client: Size) {
        match input::to_normalized(x, y, client, self.frame_size()) {
            Some((x, y)) => {
                self.send(InputEvent::MouseMove { x, y });
                self.send(InputEvent::MouseButton { button, down });
            }
            None if !down => self.send(InputEvent::MouseButton { button, down }),
            None => {}
        }
    }

    fn request_keyframe(&mut self) {
        self.last_request = Some(Instant::now());
        let _ = self.cmd_tx.send(Command::RequestKeyframe);
    }

    fn repaint(&mut self, renderer: &mut Renderer) {
        if let Some(f) = &self.last_frame {
            let _ = renderer.present(f);
        }
    }
}

/// Runs the session. Returns None when it ended on purpose, Some(reason) otherwise.
async fn network(
    session: &Session,
    frames: SyncSender<VideoFrame>,
    cmd_tx: UnboundedSender<Command>,
    mut cmd_rx: UnboundedReceiver<Command>,
    hwnd: SendHwnd,
) -> Option<String> {
    let mut path = session.path();
    let mut path_check = tokio::time::interval(PATH_CHECK);
    loop {
        tokio::select! {
            _ = path_check.tick() => {
                let now = session.path();
                if now != path {
                    path = now;
                    log::info!("path now {}", connect::path_text(now));
                    *PATH.lock().unwrap() = Some(now);
                    window::post(hwnd, WM_PATH);
                }
            }
            f = session.recv_frame() => match f {
                Ok(Some(f)) => {
                    match frames.try_send(f) {
                        Ok(()) => window::post(hwnd, WM_FRAMES),
                        // The UI is behind: drop, and the gap will make it ask for a keyframe.
                        Err(TrySendError::Full(_)) => { let _ = cmd_tx.send(Command::RequestKeyframe); }
                        Err(TrySendError::Disconnected(_)) => return None,
                    }
                }
                Ok(None) => return Some("the other side closed the session".into()),
                Err(e) => return Some(e.to_string()),
            },
            m = session.recv() => match m {
                Ok(Some(Message::VideoConfig { width, height })) => log::info!("remote screen {width}x{height}"),
                Ok(Some(Message::Bye { reason })) => return Some(format!("the other side closed the session ({reason})")),
                Ok(Some(Message::InputBlocked)) => window::post(hwnd, WM_BLOCKED),
                Ok(Some(Message::Monitors { list, current })) => {
                    log::info!("the other side has {} monitor(s), showing {}", list.len(), u32::from(current) + 1);
                    *MONITORS.lock().unwrap() = Some((list, current));
                    window::post(hwnd, WM_MONITORS);
                }
                Ok(Some(Message::RestartingElevated)) => return Some(RESTARTING.into()),
                Ok(Some(other)) => log::debug!("ignoring {other:?}"),
                Ok(None) => return Some("the other side closed the session".into()),
                Err(e) => return Some(e.to_string()),
            },
            c = cmd_rx.recv() => match c {
                Some(Command::RequestKeyframe) => {
                    if let Err(e) = session.send(&Message::RequestKeyframe).await {
                        return Some(e.to_string());
                    }
                }
                Some(Command::Input(ev)) => {
                    if let Err(e) = session.send(&Message::Input(ev)).await {
                        return Some(e.to_string());
                    }
                }
                Some(Command::SelectMonitor(index)) => {
                    if let Err(e) = session.send(&Message::SelectMonitor { index }).await {
                        return Some(e.to_string());
                    }
                }
                Some(Command::Close) | None => {
                    let _ = tokio::time::timeout(
                        Duration::from_secs(1),
                        session.send(&Message::Bye { reason: "controller closed".into() }),
                    )
                    .await;
                    session.shutdown("bye").await;
                    return None;
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_names_a_relay_only_while_relayed() {
        assert_eq!(viewer_title("123 456 789", Path::Direct), "featherdesk — 123 456 789");
        assert_eq!(viewer_title("123 456 789", Path::Relay), "featherdesk — 123 456 789 (through a relay)");
    }

    #[test]
    fn focus_loss_sends_release_all() {
        let (_frame_tx, frame_rx) = sync_channel::<VideoFrame>(1);
        let (cmd_tx, mut cmd_rx) = unbounded_channel::<Command>();
        let mut ui = Ui { frame_rx, gate: FrameGate::new(), last_request: None, last_frame: None, cmd_tx };
        ui.on_focus_lost();
        assert!(matches!(cmd_rx.try_recv(), Ok(Command::Input(featherdesk_proto::InputEvent::ReleaseAll))));
    }
}
