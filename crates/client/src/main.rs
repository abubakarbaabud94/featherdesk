#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! featherdesk-client: shares this screen with one controller.
//!
//! `featherdesk-client --server <server id>` registers with the server
//! (reached through iroh by its ID) and shows a session code. A controller
//! who knows the code asks to connect; the user clicks Allow, Deny or
//! Report. Only on Allow does the client open a session endpoint, under a
//! key made for this code, and tell the controller where it is. The window
//! thread shows the code, the request and the banner; the server link and
//! the session run on their own thread.

mod dpi;
mod elevate;
mod input;
mod notice;
mod pipeline;
mod rate;
mod reconnect;
mod request;
mod signal;
mod text;
mod ui;

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use featherdesk_net::{ALPN, NetConfig, Node, SecretKey, Session, SignalLink, Target, builtin, encode_addr};
use featherdesk_platform::windows::{D3DDevice, DxgiCapturer, Injector, MfEncoder, list_monitors, set_dpi_aware};
use featherdesk_platform::{Capturer, Rect};
use featherdesk_proto::{Message, MonitorInfo, Signal};
use notice::BlockNotice;
use pipeline::{Pipeline, PipelineOut};
use rate::RateControl;
use request::Choice;
use signal::{Action, Approved, ClientState};
use tokio::sync::mpsc;
use ui::{SendHwnd, UiEvent, UiHandle, Update, WM_ENDED};

const FRAME_INTERVAL: Duration = Duration::from_millis(33);
/// At most one "input blocked" notice per this long.
const BLOCK_NOTICE_EVERY: Duration = Duration::from_secs(1);
/// How long the controller has to connect after Allow.
const ACCEPT_TIMEOUT: Duration = Duration::from_secs(30);

/// Where the captured monitor is on the virtual desktop; written by the
/// capture thread whenever the screen is (re)opened.
type MonitorRect = Arc<Mutex<Option<Rect>>>;

/// The client's monitors and the index shown, as sent to the controller.
type MonitorList = (Vec<MonitorInfo>, u8);

/// At most this many monitors are offered to the controller.
pub const MAX_MONITORS: usize = 8;

/// `Wants::monitor` when no other monitor was asked for.
const NO_MONITOR_CHANGE: u32 = u32::MAX;

/// What the controller asked of the capture thread.
struct Wants {
    /// A keyframe.
    key: AtomicBool,
    /// Another monitor (`NO_MONITOR_CHANGE` if none).
    monitor: AtomicU32,
}

impl Default for Wants {
    fn default() -> Wants {
        Wants { key: AtomicBool::new(false), monitor: AtomicU32::new(NO_MONITOR_CHANGE) }
    }
}

/// Window thread → session thread.
enum UiCommand {
    Stop,
    /// The elevated copy has started: tell the controller (if any) and end.
    Restarting,
    /// The answer in the request dialog.
    Answer { allow: bool },
    /// Report from the request dialog or the banner.
    Report,
}

/// Marks an error the window already showed (the end-of-session notice).
#[derive(Debug)]
struct Shown;

impl std::fmt::Display for Shown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("shown in the window")
    }
}

/// Whether `main` still has to show `e` in a message box.
fn needs_box(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Shown>().is_none()
}

struct Args {
    server: Target,
    net: NetConfig,
}

fn main() {
    featherdesk_platform::windows::attach_parent_console();
    env_logger::Builder::new().parse_filters(featherdesk_net::LOG_FILTER).parse_env("RUST_LOG").init();
    if let Err(e) = run() {
        if needs_box(&e) {
            featherdesk_platform::windows::startup_error("featherdesk-client", &format!("{e:#}"));
        } else {
            eprintln!("featherdesk-client: {e:#}");
        }
        std::process::exit(1);
    }
}

const USAGE: &str = "usage: featherdesk-client --server <server id>";

fn parse_args() -> Result<Args> {
    let mut server = None;
    let (mut no_relay, mut relays) = (false, Vec::new());
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--server" => server = Some(args.next().context("--server needs <server id>")?),
            // Hidden, for tests: no relays and no address lookup, or these relays.
            "--no-relay" => no_relay = true,
            "--relay" => relays.push(args.next().context("--relay needs <url>")?),
            "-h" | "--help" => {
                println!("{USAGE}{}", builtin::usage_note());
                std::process::exit(0);
            }
            other => bail!("unknown argument: {other}\n{USAGE}"),
        }
    }
    let server = builtin::pick_server(server, builtin::SERVER).with_context(|| text::tr(text::lang(), text::T::NoServer))?;
    let server: Target = server.parse().map_err(|_| anyhow::anyhow!("bad server ID: {server} (expected the ID the server prints)"))?;
    let net = builtin::net_config(no_relay, &relays).map_err(anyhow::Error::msg)?;
    Ok(Args { server, net })
}

fn run() -> Result<()> {
    let args = parse_args()?;
    set_dpi_aware();
    let elevated = elevate::is_elevated();
    let hwnd = ui::create(elevated)?;
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel::<UiCommand>();
    // Session thread → window: the error to show before closing, if any.
    let ended: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let net = {
        let win = SendHwnd(hwnd);
        let ended = ended.clone();
        std::thread::spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(anyhow::Error::from)
                .and_then(|rt| rt.block_on(serve(args, cmd_rx, UiHandle(win))));
            let notice = notice::end_notice(text::lang(), &result);
            let shown = notice.is_some();
            *ended.lock().unwrap() = notice;
            ui::post(win, WM_ENDED, 0);
            if shown { result.map_err(|e| e.context(Shown)) } else { result }
        })
    };

    ui::run(move |ev| match ev {
        UiEvent::Update(Update::Code(code)) => ui::show_code(&code),
        UiEvent::Update(Update::Status(text)) => ui::show_status(&text),
        UiEvent::Update(Update::Banner(login)) => ui::show_banner(&login),
        UiEvent::Update(Update::CloseRequest) => request::close(),
        UiEvent::Update(Update::Request(profile)) => {
            let tx = cmd_tx.clone();
            let shown = request::show(&profile, move |choice| {
                let _ = tx.send(match choice {
                    Choice::Allow => UiCommand::Answer { allow: true },
                    Choice::Deny => UiCommand::Answer { allow: false },
                    Choice::Report => UiCommand::Report,
                });
            });
            if let Err(e) = shown {
                log::warn!("cannot show the request: {e:#}");
                let _ = cmd_tx.send(UiCommand::Answer { allow: false });
            }
        }
        UiEvent::Stop => {
            let _ = cmd_tx.send(UiCommand::Stop);
        }
        UiEvent::Report => {
            let _ = cmd_tx.send(UiCommand::Report);
        }
        UiEvent::Restart => {
            // The UAC prompt blocks this thread only; the session keeps running.
            let args: Vec<String> = std::env::args().skip(1).collect();
            match elevate::relaunch_elevated(&args) {
                Ok(true) => {
                    ui::hide_restart();
                    ui::show_status(text::tr(text::lang(), text::T::Restarting));
                    let _ = cmd_tx.send(UiCommand::Restarting);
                }
                Ok(false) => {} // the user said No
                Err(e) => ui::error_box(hwnd, &format!("{e:#}")),
            }
        }
        UiEvent::Ended => {
            request::close();
            if let Some(text) = ended.lock().unwrap().take() {
                ui::error_box(hwnd, &text);
            }
            ui::destroy(hwnd)
        }
    });
    net.join().unwrap_or_else(|_| Err(anyhow::anyhow!("session thread panicked")))
}

/// Waits until the window asks the process to end; other commands are stale
/// (no request is open while there is no server link).
async fn quit_requested(cmds: &mut mpsc::UnboundedReceiver<UiCommand>) {
    loop {
        match cmds.recv().await {
            Some(UiCommand::Stop | UiCommand::Restarting) | None => return,
            Some(UiCommand::Answer { .. } | UiCommand::Report) => {}
        }
    }
}

/// Keeps a link to the server (reconnecting with backoff) until the user
/// stops, restarts as administrator, or a session fails.
async fn serve(args: Args, mut cmds: mpsc::UnboundedReceiver<UiCommand>, ui: UiHandle) -> Result<()> {
    let mut st = ClientState::new();
    // One endpoint for the server link, for the whole run. Its key is
    // random and tells nobody anything; sessions get their own (`session`).
    let link_node = Node::bind(SecretKey::generate(), &args.net, &[]).await.context("cannot start networking")?;
    let mut attempt = 0;
    loop {
        let reached = tokio::select! {
            r = link_node.signal(&args.server) => r,
            _ = quit_requested(&mut cmds) => return Ok(()),
            _ = tokio::signal::ctrl_c() => return Ok(()),
        };
        match reached {
            Ok(link) => {
                attempt = 0;
                let flow = run_link(&link, &args.net, &mut st, &mut cmds, ui).await;
                // The server forgets this client's code and request with the link.
                ui.update(Update::CloseRequest);
                match flow? {
                    Flow::Quit => {
                        link.shutdown("client closing").await;
                        link_node.close().await;
                        return Ok(());
                    }
                    Flow::Lost => log::warn!("lost the server link"),
                }
            }
            Err(e) => log::warn!("cannot reach the server: {e}"),
        }
        ui.update(Update::Status(text::tr(text::lang(), text::T::Retrying).into()));
        let wait = reconnect::delay(attempt);
        attempt = attempt.saturating_add(1);
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            _ = quit_requested(&mut cmds) => return Ok(()),
            _ = tokio::signal::ctrl_c() => return Ok(()),
        }
    }
}

/// How a server link ended without an error.
enum Flow {
    /// Stop, Ctrl+C, or the elevated copy took over: end the process.
    Quit,
    /// The server went away: reconnect.
    Lost,
}

/// Sends `m`; `false` when the link is gone.
async fn send(link: &SignalLink, m: Signal) -> bool {
    match link.send(&m).await {
        Ok(()) => true,
        Err(e) => {
            log::debug!("server send failed: {e}");
            false
        }
    }
}

/// One server link: register, show the code, answer requests, run sessions.
async fn run_link(
    link: &SignalLink,
    net: &NetConfig,
    st: &mut ClientState,
    cmds: &mut mpsc::UnboundedReceiver<UiCommand>,
    ui: UiHandle,
) -> Result<Flow> {
    if !send(link, Signal::Register).await {
        return Ok(Flow::Lost);
    }
    loop {
        tokio::select! {
            msg = link.recv() => {
                let Ok(Some(msg)) = msg else { return Ok(Flow::Lost) };
                for action in signal::on_signal(st, msg) {
                    let ok = match action {
                        Action::Send(m) => send(link, m).await,
                        Action::ShowCode(code) => {
                            // For scripts (RUST_LOG=debug); the window shows it to the user.
                            log::debug!("code: {code}");
                            ui.update(Update::Code(code));
                            true
                        }
                        Action::ShowRequest { req, controller } => {
                            log::info!("request {req} from @{}", controller.login);
                            ui.update(Update::Request(controller));
                            true
                        }
                        Action::CloseRequest => {
                            ui.update(Update::CloseRequest);
                            true
                        }
                        Action::NewCode => send(link, Signal::Register).await,
                    };
                    if !ok {
                        return Ok(Flow::Lost);
                    }
                }
            }
            cmd = cmds.recv() => {
                let ok = match cmd {
                    Some(UiCommand::Stop | UiCommand::Restarting) | None => return Ok(Flow::Quit),
                    Some(UiCommand::Answer { allow: false }) => match st.take_approved() {
                        Some(a) => {
                            send(link, Signal::Answer { req: a.req, allow: false, addr: vec![] }).await
                                && send(link, Signal::Register).await
                        }
                        None => true,
                    },
                    Some(UiCommand::Report) => match st.take_approved() {
                        Some(a) => send(link, Signal::Report { req: a.req }).await && send(link, Signal::Register).await,
                        None => true,
                    },
                    Some(UiCommand::Answer { allow: true }) => match st.take_approved() {
                        Some(a) => match session(link, net, st, a, cmds, ui, ACCEPT_TIMEOUT).await? {
                            End::Stopped | End::Restarting => return Ok(Flow::Quit),
                            End::Done | End::Reported | End::NoShow => send(link, Signal::Register).await,
                        },
                        None => true,
                    },
                };
                if !ok {
                    return Ok(Flow::Lost);
                }
            }
            _ = tokio::signal::ctrl_c() => return Ok(Flow::Quit),
        }
    }
}

/// Why a session ended without an error.
enum End {
    /// The controller left.
    Done,
    /// The user pressed Stop or Ctrl+C.
    Stopped,
    /// The user pressed Report in the banner.
    Reported,
    Restarting,
    /// The controller never connected.
    NoShow,
}

/// Session endpoints open now; the test of `session` checks each is closed.
static SESSION_NODES: AtomicUsize = AtomicUsize::new(0);

/// The endpoint a session is accepted on: bound from the code's session key
/// only after Allow, closed when the session ends or the controller never
/// comes. Without address lookup: only the controller learns where it is.
struct SessionNode(Node);

impl SessionNode {
    async fn bind(key: SecretKey, net: &NetConfig) -> Result<SessionNode> {
        let cfg = NetConfig { lookup: false, ..net.clone() };
        let node = Node::bind(key, &cfg, &[ALPN]).await?;
        SESSION_NODES.fetch_add(1, Ordering::SeqCst);
        Ok(SessionNode(node))
    }

    async fn close(self) {
        self.0.close().await;
    }
}

impl Drop for SessionNode {
    fn drop(&mut self) {
        SESSION_NODES.fetch_sub(1, Ordering::SeqCst);
    }
}

/// After Allow: opens the session endpoint, tells the controller (through
/// the server) where it is, waits up to `accept_wait` for the controller
/// and shares the screen. The server hears how it ended.
async fn session(
    link: &SignalLink,
    net: &NetConfig,
    st: &ClientState,
    a: Approved,
    cmds: &mut mpsc::UnboundedReceiver<UiCommand>,
    ui: UiHandle,
    accept_wait: Duration,
) -> Result<End> {
    let node = match SessionNode::bind(st.session_key().clone(), net).await {
        Ok(n) => n,
        Err(e) => {
            log::warn!("cannot open the session endpoint: {e:#}");
            let _ = send(link, Signal::Answer { req: a.req, allow: false, addr: vec![] }).await;
            return Ok(End::NoShow);
        }
    };
    let session_addr = node.0.addr().await;
    log::debug!("session address: relays {:?}, {} IP address(es)", session_addr.relay_urls().collect::<Vec<_>>(), session_addr.ip_addrs().count());
    let addr = encode_addr(&session_addr);
    if !send(link, Signal::Answer { req: a.req, allow: true, addr }).await {
        node.close().await;
        return Ok(End::NoShow);
    }
    ui.update(Update::Status(text::waiting_for(text::lang(), &a.controller.login)));

    let deadline = tokio::time::Instant::now() + accept_wait;
    let end = match accept(&node.0, link, &a, cmds, deadline).await {
        Ok(session) => {
            log::info!("session path: {:?}", session.path());
            share(&session, &a, cmds, ui).await
        }
        Err(end) => Ok(end),
    };
    // One session per code: nobody else gets in on this endpoint.
    node.close().await;
    let over = match &end {
        Ok(End::Reported) => Signal::Report { req: a.req },
        _ => Signal::SessionOver { req: a.req },
    };
    let _ = link.send(&over).await;
    end
}

/// Waits for the confirmed controller, with the session key from the PAKE.
async fn accept(
    node: &Node,
    link: &SignalLink,
    a: &Approved,
    cmds: &mut mpsc::UnboundedReceiver<UiCommand>,
    deadline: tokio::time::Instant,
) -> Result<Session, End> {
    let wait = tokio::time::timeout_at(deadline, node.accept_authorized(a.controller_id, &a.keys.auth));
    tokio::pin!(wait);
    let mut link_open = true;
    loop {
        tokio::select! {
            msg = link.recv(), if link_open => match msg {
                Ok(Some(other)) => log::debug!("server: ignoring {other:?} while waiting"),
                // Without the server the controller may still connect: keep waiting.
                Ok(None) | Err(_) => link_open = false,
            },
            r = &mut wait => {
                return match r {
                    Ok(Ok(s)) => Ok(s),
                    Ok(Err(e)) => {
                        log::warn!("controller did not connect: {e}");
                        Err(End::NoShow)
                    }
                    Err(_) => {
                        log::warn!("controller did not connect in time");
                        Err(End::NoShow)
                    }
                };
            }
            cmd = cmds.recv() => match cmd {
                // Nobody is connected to tell.
                Some(UiCommand::Restarting) => return Err(End::Restarting),
                Some(UiCommand::Stop) | None => return Err(End::Stopped),
                Some(UiCommand::Report) => return Err(End::Reported),
                Some(UiCommand::Answer { .. }) => {}
            },
            _ = tokio::signal::ctrl_c() => return Err(End::Stopped),
        }
    }
}

/// The Plan 2 session: capture, encode, stream, inject.
async fn share(
    session: &Session,
    a: &Approved,
    cmds: &mut mpsc::UnboundedReceiver<UiCommand>,
    ui: UiHandle,
) -> Result<End> {
    log::info!("controller @{} connected", a.controller.login);
    ui.update(Update::Banner(a.controller.login.clone()));

    let stop = Arc::new(AtomicBool::new(false));
    let wants = Arc::new(Wants::default());
    let (list_tx, mut monitors) = tokio::sync::watch::channel::<MonitorList>((Vec::new(), 0));
    // Capacity 2: a slow link drops frames here instead of queueing them.
    let (tx, mut rx) = mpsc::channel::<PipelineOut>(2);
    let monitor: MonitorRect = Arc::new(Mutex::new(None));
    let capture = {
        let (stop, wants, monitor) = (stop.clone(), wants.clone(), monitor.clone());
        std::thread::spawn(move || capture_loop(tx, stop, wants, list_tx, monitor))
    };

    let mut injector = Injector::new();
    let result = stream(session, &mut rx, &wants, &mut monitors, &monitor, &mut injector, cmds).await;
    // Whatever ended the session, nothing the controller held stays down.
    input::finish(&mut injector);
    stop.store(true, Ordering::SeqCst);
    drop(rx);
    // Tell the controller (and wait until it was told) before going on.
    let reason = match &result {
        Ok(End::Restarting) => {
            let _ = session.send(&Message::RestartingElevated).await;
            "restarting as administrator"
        }
        Ok(End::Reported) => "reported",
        _ => "client closing",
    };
    session.shutdown(reason).await;
    let cap = tokio::task::spawn_blocking(move || capture.join())
        .await
        .map_err(|e| anyhow::anyhow!("capture thread: {e}"))?
        .unwrap_or_else(|_| Err(anyhow::anyhow!("capture thread panicked")));
    let end = result?;
    cap?;
    Ok(end)
}

/// The connection to the controller ended (it closed, crashed or the network
/// dropped): the session is over, and this client goes on with a new code.
fn gone(e: featherdesk_net::NetError) -> End {
    log::warn!("connection to the controller ended: {e}");
    End::Done
}

/// Forwards encoded output to the controller and handles its requests.
/// Ok when the controller left (on purpose or not), the user pressed Stop,
/// Report or Ctrl+C, or the elevated copy took over; Err only when capture
/// failed.
async fn stream(
    session: &Session,
    rx: &mut mpsc::Receiver<PipelineOut>,
    wants: &Wants,
    monitors: &mut tokio::sync::watch::Receiver<MonitorList>,
    monitor: &MonitorRect,
    injector: &mut Injector,
    cmds: &mut mpsc::UnboundedReceiver<UiCommand>,
) -> Result<End> {
    let mut notice = BlockNotice::new(BLOCK_NOTICE_EVERY);
    // The list the controller knows (it may pick an index of it).
    let mut known: MonitorList = monitors.borrow_and_update().clone();
    if !known.0.is_empty() {
        let (list, current) = known.clone();
        if let Err(e) = session.send(&Message::Monitors { list, current }).await {
            return Ok(gone(e));
        }
    }
    let mut list_open = true;
    loop {
        tokio::select! {
            changed = monitors.changed(), if list_open => {
                if changed.is_err() {
                    // The capture thread ended; `rx` reports why.
                    list_open = false;
                    continue;
                }
                known = monitors.borrow_and_update().clone();
                let (list, current) = known.clone();
                if let Err(e) = session.send(&Message::Monitors { list, current }).await {
                    return Ok(gone(e));
                }
            }
            out = rx.recv() => {
                let sent = match out {
                    Some(PipelineOut::Config(s)) => session.send(&Message::VideoConfig { width: s.width, height: s.height }).await,
                    Some(PipelineOut::Frame(f)) => session.send_frame(&f).await,
                    None => bail!("capture stopped"),
                };
                if let Err(e) = sent {
                    return Ok(gone(e));
                }
            }
            msg = session.recv() => match msg {
                Err(e) => return Ok(gone(e)),
                Ok(Some(Message::RequestKeyframe)) => wants.key.store(true, Ordering::SeqCst),
                Ok(Some(Message::SelectMonitor { index })) => {
                    if usize::from(index) < known.0.len() {
                        log::info!("controller asked for monitor {}", index + 1);
                        wants.monitor.store(u32::from(index), Ordering::SeqCst);
                    } else {
                        log::debug!("controller asked for monitor {}, which is not in the list", index + 1);
                    }
                }
                Ok(Some(Message::Input(ev))) => {
                    let m = *monitor.lock().unwrap();
                    if let Some(reply) = input::apply(injector, &ev, m, &mut notice, Instant::now()) {
                        if let Err(e) = session.send(&reply).await {
                            return Ok(gone(e));
                        }
                    }
                }
                Ok(Some(Message::Bye { reason })) => {
                    log::info!("controller left: {reason}");
                    return Ok(End::Done);
                }
                Ok(Some(other)) => log::debug!("ignoring {other:?}"),
                Ok(None) => {
                    log::info!("controller disconnected");
                    return Ok(End::Done);
                }
            },
            cmd = cmds.recv() => match cmd {
                Some(UiCommand::Restarting) => return Ok(End::Restarting),
                Some(UiCommand::Report) => return Ok(End::Reported),
                Some(UiCommand::Stop) | None => return Ok(End::Stopped),
                // A request dialog cannot be open during a session.
                Some(UiCommand::Answer { .. }) => {}
            },
            _ = tokio::signal::ctrl_c() => return Ok(End::Stopped),
        }
    }
}

/// The monitors of `device`, cut to `MAX_MONITORS`, with `current` marked.
fn monitor_list(device: &D3DDevice, current: u32) -> MonitorList {
    let list = list_monitors(device).unwrap_or_else(|e| {
        log::warn!("cannot list the monitors: {e}");
        Vec::new()
    });
    let list = list.into_iter().take(MAX_MONITORS).map(|m| MonitorInfo { width: m.width, height: m.height, primary: m.primary });
    (list.collect(), current as u8)
}

/// Capture of monitor `index` and an encoder for its size.
fn open_pipeline(device: &D3DDevice, index: u32, bps: u32, allow_hw: bool) -> Result<Pipeline<DxgiCapturer, MfEncoder>> {
    let capturer = DxgiCapturer::new(device, index).context("cannot capture the screen")?;
    let encoder = MfEncoder::new(device, capturer.size(), bps, allow_hw)?;
    log::info!("capturing monitor {} at {:?} with {:?} encoder", index + 1, capturer.size(), encoder.kind());
    Ok(Pipeline::new(capturer, encoder))
}

/// Opens monitor `want`, else `current` again. While neither opens (the
/// desktop is away: UAC prompt, lock screen) keeps trying `current` every
/// `every`, as capture does, instead of ending the session. None on `stop`.
fn reopen<T>(want: u32, current: u32, stop: &AtomicBool, every: Duration, mut open: impl FnMut(u32) -> Result<T>) -> Option<(T, u32)> {
    match open(want) {
        Ok(p) => return Some((p, want)),
        Err(e) => log::warn!("could not open monitor {}: {e:#}", want + 1),
    }
    loop {
        if stop.load(Ordering::SeqCst) {
            return None;
        }
        match open(current) {
            Ok(p) => return Some((p, current)),
            Err(e) => log::debug!("monitor {} not available yet: {e:#}", current + 1),
        }
        std::thread::sleep(every);
    }
}

/// Runs on its own thread: COM, D3D and Media Foundation objects live here.
fn capture_loop(
    tx: mpsc::Sender<PipelineOut>,
    stop: Arc<AtomicBool>,
    wants: Arc<Wants>,
    list_tx: tokio::sync::watch::Sender<MonitorList>,
    monitor: MonitorRect,
) -> Result<()> {
    let allow_hw = std::env::var_os("FEATHERDESK_NO_HW").is_none();
    let device = D3DDevice::new()?;
    let mut current = 0u32;
    let _ = list_tx.send(monitor_list(&device, current));
    let mut rate = RateControl::new(rate::MAX_BPS);
    let mut pipeline = open_pipeline(&device, current, rate::MAX_BPS, allow_hw)?;
    let start = Instant::now();
    let mut next_tick = Instant::now();
    // Frames sent and dropped (send queue full) in the current second.
    let (mut sent, mut dropped, mut second) = (0u32, 0u32, Instant::now());

    while !stop.load(Ordering::SeqCst) {
        let want = wants.monitor.swap(NO_MONITOR_CHANGE, Ordering::SeqCst);
        if want != NO_MONITOR_CHANGE && want != current {
            // The old pipeline goes first: two hardware encoders at once cost ~45 MB more.
            drop(pipeline);
            let bps = rate.bps();
            match reopen(want, current, &stop, Duration::from_millis(500), |i| open_pipeline(&device, i, bps, allow_hw)) {
                Some((p, now)) => (pipeline, current) = (p, now),
                None => break,
            }
            let _ = list_tx.send(monitor_list(&device, current));
        }
        if wants.key.swap(false, Ordering::SeqCst) {
            pipeline.request_keyframe();
        }
        let wait = next_tick.saturating_duration_since(Instant::now()).as_millis().max(1) as u32;
        let ts = start.elapsed().as_micros() as u64;
        match pipeline.step(wait, ts)? {
            Some(cfg @ PipelineOut::Config(_)) => {
                // A new size means the screen was (re)opened: it may have moved,
                // or be another monitor (the one shown was unplugged).
                *monitor.lock().unwrap() = pipeline.capturer().desktop_rect();
                if pipeline.capturer().monitor() != current {
                    current = pipeline.capturer().monitor();
                }
                let list = monitor_list(&device, current);
                list_tx.send_if_modified(|old| {
                    let changed = *old != list;
                    if changed {
                        *old = list;
                    }
                    changed
                });
                // Never dropped: the controller must know the size.
                if tx.blocking_send(cfg).is_err() {
                    break;
                }
            }
            Some(frame @ PipelineOut::Frame(_)) => match tx.try_send(frame) {
                Ok(()) => sent += 1,
                Err(mpsc::error::TrySendError::Full(_)) => {
                    dropped += 1;
                    pipeline.request_keyframe();
                }
                Err(mpsc::error::TrySendError::Closed(_)) => break,
            },
            None => {}
        }
        if second.elapsed() >= Duration::from_secs(1) {
            if let Some(bps) = rate.on_second(sent, dropped) {
                log::info!("bitrate {} kbps", bps / 1000);
                if let Err(e) = pipeline.encoder_mut().set_bitrate(bps) {
                    log::warn!("could not change the bitrate: {e}");
                }
            }
            (sent, dropped, second) = (0, 0, Instant::now());
        }
        let now = Instant::now();
        if next_tick > now {
            std::thread::sleep(next_tick - now);
        }
        next_tick = next_tick.max(now) + FRAME_INTERVAL;
    }
    Ok(())
}

#[cfg(test)]
mod fix_tests {
    use super::*;
    use std::cell::RefCell;

    fn opener<'a>(fail: &'static [u32], calls: &'a RefCell<Vec<u32>>, fails_left: &'a RefCell<u32>) -> impl FnMut(u32) -> Result<u32> + 'a {
        move |i| {
            calls.borrow_mut().push(i);
            if fail.contains(&i) || *fails_left.borrow() > 0 {
                let mut n = fails_left.borrow_mut();
                *n = n.saturating_sub(1);
                anyhow::bail!("monitor {i} unavailable")
            }
            Ok(i)
        }
    }

    #[test]
    fn switch_opens_the_wanted_monitor() {
        let (calls, left) = (RefCell::new(vec![]), RefCell::new(0));
        let stop = AtomicBool::new(false);
        assert_eq!(reopen(1, 0, &stop, Duration::ZERO, opener(&[], &calls, &left)), Some((1, 1)));
        assert_eq!(*calls.borrow(), vec![1]);
    }

    #[test]
    fn switch_waits_for_the_desktop() {
        // The wanted monitor and then the current one fail twice (UAC prompt):
        // keep trying the current one instead of ending the session.
        let (calls, left) = (RefCell::new(vec![]), RefCell::new(3));
        let stop = AtomicBool::new(false);
        assert_eq!(reopen(1, 0, &stop, Duration::ZERO, opener(&[], &calls, &left)), Some((0, 0)));
        assert_eq!(*calls.borrow(), vec![1, 0, 0, 0]);
    }

    #[test]
    fn switch_gives_up_on_stop() {
        let (calls, left) = (RefCell::new(vec![]), RefCell::new(0));
        let stop = AtomicBool::new(true);
        assert_eq!(reopen(1, 0, &stop, Duration::ZERO, opener(&[0, 1], &calls, &left)), None);
    }

    #[test]
    fn the_exe_carries_the_logo() {
        assert!(featherdesk_platform::windows::has_app_icon());
    }

    #[test]
    fn an_error_the_window_showed_gets_no_second_box() {
        assert!(needs_box(&anyhow::anyhow!("bad --server-fingerprint")));
        assert!(!needs_box(&anyhow::anyhow!("capture stopped").context(Shown)));
    }
}

#[cfg(test)]
mod stream_tests {
    use super::*;
    use featherdesk_net::{NetConfig, Relays, Secret};
    use featherdesk_proto::VideoFrame;

    /// A session over loopback: the client's end, the controller's end, and
    /// the two endpoints (keep them while the session runs).
    async fn pair() -> (Session, Session, (Node, Node)) {
        let cfg = NetConfig { relays: Relays::Off, lookup: false, bind: Some("127.0.0.1:0".parse().unwrap()), ..NetConfig::default() };
        let client = Node::bind(SecretKey::generate(), &cfg, &[ALPN]).await.unwrap();
        let controller = Node::bind(SecretKey::generate(), &cfg, &[]).await.unwrap();
        let secret = Secret::generate();
        let addr = client.addr().await;
        let (c, s) = tokio::join!(client.accept_authorized(controller.id(), &secret), async {
            let s = controller.connect(addr).await.unwrap();
            s.authenticate(&secret).await.unwrap();
            s
        });
        (c.unwrap(), s, (client, controller))
    }

    /// The controller closes while frames are in flight (it does not read
    /// them): the session is over, but nothing failed on this side.
    #[tokio::test(flavor = "current_thread")]
    async fn controller_leaving_mid_stream_is_a_clean_end() {
        let (session, s, _nodes) = pair().await;
        let controller = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let _ = s.send(&Message::Bye { reason: "controller closed".into() }).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            s.close("bye");
        });

        let (tx, mut rx) = mpsc::channel::<PipelineOut>(2);
        let feeder = tokio::spawn(async move {
            let _ = tx.send(PipelineOut::Config(featherdesk_platform::Size { width: 1920, height: 1080 })).await;
            for seq in 0.. {
                let f = VideoFrame { seq, ts_us: seq * 33_000, keyframe: seq == 0, data: vec![7; 200_000] };
                if tx.send(PipelineOut::Frame(f)).await.is_err() {
                    break;
                }
            }
        });
        let (wants, monitor) = (Wants::default(), Arc::new(Mutex::new(None)));
        let (_list_tx, mut monitors) = tokio::sync::watch::channel::<MonitorList>((Vec::new(), 0));
        let mut injector = Injector::new();
        let (_cmd_tx, mut cmds) = mpsc::unbounded_channel();
        let end = tokio::time::timeout(
            Duration::from_secs(10),
            stream(&session, &mut rx, &wants, &mut monitors, &monitor, &mut injector, &mut cmds),
        )
        .await
        .expect("stream did not end");
        assert!(matches!(end, Ok(End::Done)), "got {:?}", end.map(|_| ()));
        feeder.abort();
        let _ = controller.await;
    }

    fn two_monitors() -> MonitorList {
        let m = |width, height, primary| MonitorInfo { width, height, primary };
        (vec![m(1920, 1080, true), m(1280, 1024, false)], 0)
    }

    /// Runs `stream` against a controller that sends `script`, then a
    /// keyframe request, then Bye once the keyframe request arrived. Returns
    /// the first control message the controller got, and the wants.
    async fn run_with(script: Vec<Message>) -> (Message, Wants) {
        let (session, s, _nodes) = pair().await;
        let controller = tokio::spawn(async move {
            let first = s.recv().await.unwrap().expect("a message");
            for m in script {
                s.send(&m).await.unwrap();
            }
            s.send(&Message::RequestKeyframe).await.unwrap();
            tokio::time::sleep(Duration::from_millis(300)).await;
            let _ = s.send(&Message::Bye { reason: "controller closed".into() }).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            s.close("bye");
            first
        });
        let (_tx, mut rx) = mpsc::channel::<PipelineOut>(2);
        let (_list_tx, mut monitors) = tokio::sync::watch::channel(two_monitors());
        let wants = Wants::default();
        let monitor = Arc::new(Mutex::new(None));
        let mut injector = Injector::new();
        let (_cmd_tx, mut cmds) = mpsc::unbounded_channel();
        let end = tokio::time::timeout(
            Duration::from_secs(10),
            stream(&session, &mut rx, &wants, &mut monitors, &monitor, &mut injector, &mut cmds),
        )
        .await
        .expect("stream did not end");
        assert!(matches!(end, Ok(End::Done)), "got {:?}", end.map(|_| ()));
        (controller.await.unwrap(), wants)
    }

    #[tokio::test(flavor = "current_thread")]
    async fn monitor_list_sent_at_start() {
        let (first, _) = run_with(vec![]).await;
        let (list, current) = two_monitors();
        assert_eq!(first, Message::Monitors { list, current });
    }

    #[tokio::test(flavor = "current_thread")]
    async fn select_monitor_reaches_capture() {
        let (_, wants) = run_with(vec![Message::SelectMonitor { index: 1 }]).await;
        assert_eq!(wants.monitor.load(Ordering::SeqCst), 1);
        assert!(wants.key.load(Ordering::SeqCst));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn select_out_of_range_is_ignored() {
        let (_, wants) = run_with(vec![Message::SelectMonitor { index: 5 }]).await;
        assert_eq!(wants.monitor.load(Ordering::SeqCst), NO_MONITOR_CHANGE);
        assert!(wants.key.load(Ordering::SeqCst), "the session went on");
    }
}

#[cfg(test)]
mod session_node_tests {
    use super::*;
    use featherdesk_net::{ControllerPake, EndpointAddr, EndpointId, Relays, SignalListener, decode_addr};
    use featherdesk_proto::Profile;
    use windows::Win32::Foundation::HWND;

    fn offline() -> NetConfig {
        NetConfig { relays: Relays::Off, lookup: false, bind: Some("127.0.0.1:0".parse().unwrap()), ..NetConfig::default() }
    }

    /// A fresh code and a request from `ctl_id` that the PAKE confirmed.
    fn approve(st: &mut ClientState, ctl_id: EndpointId) -> Approved {
        let acts = signal::on_signal(st, Signal::Registered { id: 123_456_789 });
        let [Action::ShowCode(code)] = acts.as_slice() else { panic!("expected ShowCode") };
        let (pake, msg_a) = ControllerPake::start(code);
        let profile = Profile { github_id: 1, login: "helper".into(), name: None, account_age_days: 400, avatar_png: vec![] };
        let acts = signal::on_signal(st, Signal::Request { req: 7, pake: msg_a, controller: profile, controller_id: *ctl_id.as_bytes() });
        let [Action::Send(Signal::PakeReply { pake: b, confirm, .. })] = acts.as_slice() else { panic!("expected PakeReply") };
        let (_, c) = pake.finish(b, confirm, &ctl_id).unwrap();
        signal::on_signal(st, Signal::PakeConfirm { req: 7, confirm: c });
        st.take_approved().expect("approved")
    }

    /// Nothing answers for `addr` (here: nowhere to go at all).
    async fn refused(controller: &Node, addr: EndpointAddr) {
        let r = tokio::time::timeout(Duration::from_secs(5), controller.connect(addr)).await;
        assert!(matches!(r, Ok(Err(_))), "the session ID answers (or hangs): {:?}", r.map(|x| x.map(|_| ())));
    }

    /// Review Focus 4: whatever happens to a code, its session endpoint is gone after.
    #[tokio::test(flavor = "current_thread")]
    async fn session_node_is_dropped_after_deny_and_timeout() {
        let cfg = offline();
        // A stand-in server that only records what the client sends.
        let l = SignalListener::bind(SecretKey::generate(), &cfg).await.unwrap();
        let target = Target { id: l.id(), direct: Some(l.local_addrs()[0]) };
        let link_node = Node::bind(SecretKey::generate(), &cfg, &[]).await.unwrap();
        let (server_link, link) =
            tokio::join!(async { l.incoming().await.unwrap().finish().await.unwrap() }, async { link_node.signal(&target).await.unwrap() });
        let controller = Node::bind(SecretKey::generate(), &cfg, &[]).await.unwrap();
        let (_cmd_tx, mut cmds) = mpsc::unbounded_channel();
        let ui = UiHandle(SendHwnd(HWND::default()));

        // Denied: main.rs sends an empty Answer and binds nothing.
        let mut st = ClientState::new();
        drop(approve(&mut st, controller.id()));
        assert_eq!(SESSION_NODES.load(Ordering::SeqCst), 0);
        refused(&controller, EndpointAddr::new(st.session_key().public())).await;

        // Allowed, but the controller never comes.
        let mut st = ClientState::new();
        let a = approve(&mut st, controller.id());
        let end = session(&link, &cfg, &st, a, &mut cmds, ui, Duration::from_millis(500)).await.unwrap();
        assert!(matches!(end, End::NoShow));
        let Some(Signal::Answer { allow: true, addr, .. }) = server_link.recv().await.unwrap() else { panic!("expected the Allow answer") };
        let addr = decode_addr(&addr).unwrap();
        assert_eq!(addr.id, st.session_key().public());
        assert!(addr.ip_addrs().next().is_some(), "the answer tells the controller where to go: {addr:?}");
        assert_eq!(SESSION_NODES.load(Ordering::SeqCst), 0, "the session endpoint is still open");
        // Its socket is closed: the port is free again, a moment after the
        // endpoint is dropped. (A connection attempt would only fail after
        // QUIC's 10 s idle timeout.)
        let free = || addr.ip_addrs().all(|a| std::net::UdpSocket::bind(a).is_ok());
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while !free() {
            assert!(tokio::time::Instant::now() < deadline, "{addr:?} is still bound 2 s after the session");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

