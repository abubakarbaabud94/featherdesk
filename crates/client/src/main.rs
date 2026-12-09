#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! featherdesk-client: shares this screen with one controller.
//!
//! `featherdesk-client --server <host:port> --server-fingerprint <hex>`
//! registers with the server and shows a session code. A controller who
//! knows the code asks to connect; the user clicks Allow, Deny or Report.
//! The window thread shows the code, the request and the banner; the server
//! link and the session run on their own thread.

mod elevate;
mod input;
mod notice;
mod pipeline;
mod rate;
mod reach;
mod reconnect;
mod request;
mod signal;
mod text;
mod ui;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use featherdesk_net::{Fingerprint, Peer, Session, SignalLink, builtin};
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

struct Args {
    server: SocketAddr,
    fingerprint: Fingerprint,
    /// Carry everything over TCP, as when UDP is blocked (tests).
    force_tcp: bool,
}

fn main() {
    featherdesk_platform::windows::attach_parent_console();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    if let Err(e) = run() {
        eprintln!("featherdesk-client: {e:#}");
        featherdesk_platform::windows::error_box(&format!("{e:#}"));
        std::process::exit(1);
    }
}

const USAGE: &str = "usage: featherdesk-client --server <host:port> --server-fingerprint <64 hex> [--force-tcp]\n  --force-tcp    carry everything over TCP, as when UDP is blocked (for tests)";

fn parse_args() -> Result<Args> {
    let (mut server, mut fingerprint) = (None, None);
    let mut force_tcp = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--server" => server = Some(args.next().context("--server needs <host:port>")?),
            "--server-fingerprint" => fingerprint = Some(args.next().context("--server-fingerprint needs <64 hex>")?),
            "--force-tcp" => force_tcp = true,
            "-h" | "--help" => {
                println!("{USAGE}{}", builtin::usage_note());
                std::process::exit(0);
            }
            other => bail!("unknown argument: {other}\n{USAGE}"),
        }
    }
    let no_server = || text::tr(text::lang(), text::T::NoServer);
    let server = builtin::pick(server, builtin::SERVER).with_context(no_server)?;
    let fingerprint = builtin::pick(fingerprint, builtin::SERVER_FINGERPRINT).with_context(no_server)?;
    let server = builtin::resolve_v4(&server).with_context(|| format!("bad server address: {server}"))?;
    let fingerprint = fingerprint.parse().context("bad --server-fingerprint")?;
    Ok(Args { server, fingerprint, force_tcp })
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
            *ended.lock().unwrap() = notice::end_notice(text::lang(), &result);
            ui::post(win, WM_ENDED, 0);
            result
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
    let mut attempt = 0;
    loop {
        // One socket for the link and the sessions: the address the server
        // sees is then the one the controller can reach the session at.
        // Without UDP, a TCP tunnel to the server instead.
        let reached = tokio::select! {
            r = Peer::reach(args.server, args.fingerprint, args.force_tcp) => r,
            _ = quit_requested(&mut cmds) => return Ok(()),
            _ = tokio::signal::ctrl_c() => return Ok(()),
        };
        match reached {
            Ok((peer, link)) => {
                attempt = 0;
                let flow = run_link(&peer, &link, args.fingerprint, &mut st, &mut cmds, ui).await;
                // The server forgets this client's code and request with the link.
                ui.update(Update::CloseRequest);
                match flow? {
                    Flow::Quit => {
                        link.shutdown("client closing").await;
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
    peer: &Peer,
    link: &SignalLink,
    server_fp: Fingerprint,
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
                            send(link, Signal::Answer { req: a.req, allow: false, addrs: vec![] }).await
                                && send(link, Signal::Register).await
                        }
                        None => true,
                    },
                    Some(UiCommand::Report) => match st.take_approved() {
                        Some(a) => send(link, Signal::Report { req: a.req }).await && send(link, Signal::Register).await,
                        None => true,
                    },
                    Some(UiCommand::Answer { allow: true }) => match st.take_approved() {
                        Some(a) => match session(peer, link, server_fp, st, a, cmds, ui).await? {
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

/// After Allow: accepts sessions on the link's socket, tells the server
/// where, waits for the controller and shares the screen. The server hears
/// how it ended. On a TCP link the session comes through the TCP relay.
#[allow(clippy::too_many_arguments)]
async fn session(
    peer: &Peer,
    link: &SignalLink,
    server_fp: Fingerprint,
    st: &ClientState,
    a: Approved,
    cmds: &mut mpsc::UnboundedReceiver<UiCommand>,
    ui: UiHandle,
) -> Result<End> {
    let tunnel = link.is_tunnel();
    let addrs = if tunnel {
        vec![]
    } else {
        peer.accept_sessions(st.identity())?;
        reach::candidates(link.local_ip(), peer.local_addr().port())
    };
    if !send(link, Signal::Answer { req: a.req, allow: true, addrs }).await {
        return Ok(End::NoShow);
    }
    ui.update(Update::Status(text::waiting_for(text::lang(), &a.controller.login)));

    let deadline = tokio::time::Instant::now() + ACCEPT_TIMEOUT;
    let accepted = if tunnel {
        match relay_end(link, server_fp, &a, cmds, deadline).await {
            Ok(relay_peer) => {
                relay_peer.accept_sessions(st.identity())?;
                let r = accept(&relay_peer, link, &a, cmds, deadline).await;
                relay_peer.stop_sessions();
                r
            }
            Err(end) => Err(end),
        }
    } else {
        let r = accept(peer, link, &a, cmds, deadline).await;
        // One session at a time: refuse anyone else from now on.
        peer.stop_sessions();
        r
    };
    let end = match accepted {
        Ok(session) => share(&session, &a, cmds, ui).await,
        Err(end) => Ok(end),
    };
    let over = match &end {
        Ok(End::Reported) => Signal::Report { req: a.req },
        _ => Signal::SessionOver { req: a.req },
    };
    let _ = link.send(&over).await;
    end
}

/// Waits for the controller that knows the session key. Meanwhile, once the
/// server sends the controller's candidates, punches towards them and binds
/// to the relay.
async fn accept(
    peer: &Peer,
    link: &SignalLink,
    a: &Approved,
    cmds: &mut mpsc::UnboundedReceiver<UiCommand>,
    deadline: tokio::time::Instant,
) -> Result<Session, End> {
    let wait = tokio::time::timeout_at(deadline, peer.accept_authorized(&a.keys.auth));
    tokio::pin!(wait);
    // Stops punching and binding however the wait ends.
    let mut reaching = reach::Reaching::default();
    let mut link_open = true;
    loop {
        tokio::select! {
            msg = link.recv(), if link_open => match msg {
                Ok(Some(Signal::Punch { req, addrs, relay })) if req == a.req => {
                    let relay = relay.map(|t| (SocketAddr::new(link.remote_addr().ip(), t.port), t.token));
                    reaching.start(peer.clone(), addrs, relay);
                }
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
                        log::warn!("controller did not connect within {} s", ACCEPT_TIMEOUT.as_secs());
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

/// A TCP-only client's way in: waits for the server's `Punch` with a relay
/// ticket and opens its relay end through a TCP tunnel.
async fn relay_end(
    link: &SignalLink,
    server_fp: Fingerprint,
    a: &Approved,
    cmds: &mut mpsc::UnboundedReceiver<UiCommand>,
    deadline: tokio::time::Instant,
) -> Result<Peer, End> {
    loop {
        tokio::select! {
            msg = link.recv() => match msg {
                Ok(Some(Signal::Punch { req, relay: Some(ticket), .. })) if req == a.req => {
                    return reach::relay_tunnel(link, server_fp, ticket).await.map_err(|e| {
                        log::warn!("cannot open the TCP relay: {e}");
                        End::NoShow
                    });
                }
                Ok(Some(Signal::Punch { req, relay: None, .. })) if req == a.req => {
                    log::warn!("no relay for a TCP-only client");
                    return Err(End::NoShow);
                }
                Ok(Some(other)) => log::debug!("server: ignoring {other:?} while waiting"),
                Ok(None) | Err(_) => {
                    log::warn!("lost the server before the relay ticket");
                    return Err(End::NoShow);
                }
            },
            _ = tokio::time::sleep_until(deadline) => {
                log::warn!("controller did not connect within {} s", ACCEPT_TIMEOUT.as_secs());
                return Err(End::NoShow);
            }
            cmd = cmds.recv() => match cmd {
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
            pipeline = match open_pipeline(&device, want, rate.bps(), allow_hw) {
                Ok(p) => {
                    current = want;
                    p
                }
                Err(e) => {
                    log::warn!("could not open monitor {}: {e:#}", want + 1);
                    open_pipeline(&device, current, rate.bps(), allow_hw)?
                }
            };
            let _ = list_tx.send(monitor_list(&device, current));
        }
        if wants.key.swap(false, Ordering::SeqCst) {
            pipeline.request_keyframe();
        }
        let wait = next_tick.saturating_duration_since(Instant::now()).as_millis().max(1) as u32;
        let ts = start.elapsed().as_micros() as u64;
        match pipeline.step(wait, ts)? {
            Some(cfg @ PipelineOut::Config(_)) => {
                // A new size means the screen was (re)opened: it may have moved.
                *monitor.lock().unwrap() = pipeline.capturer().desktop_rect();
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
mod stream_tests {
    use super::*;
    use featherdesk_net::{Identity, Listener, connect};
    use featherdesk_proto::VideoFrame;

    /// The controller closes while frames are in flight (it does not read
    /// them): the session is over, but nothing failed on this side.
    #[tokio::test(flavor = "current_thread")]
    async fn controller_leaving_mid_stream_is_a_clean_end() {
        let id = Identity::generate();
        let listener = Listener::bind("127.0.0.1:0".parse().unwrap(), &id).unwrap();
        let addr = listener.local_addr();
        let fp = id.fingerprint();
        let controller = tokio::spawn(async move {
            let s = connect(addr, fp).await.unwrap();
            tokio::time::sleep(Duration::from_millis(300)).await;
            let _ = s.send(&Message::Bye { reason: "controller closed".into() }).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            s.close("bye");
        });
        let session = listener.accept().await.unwrap();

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
        let id = Identity::generate();
        let listener = Listener::bind("127.0.0.1:0".parse().unwrap(), &id).unwrap();
        let (addr, fp) = (listener.local_addr(), id.fingerprint());
        let controller = tokio::spawn(async move {
            let s = connect(addr, fp).await.unwrap();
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
        let session = listener.accept().await.unwrap();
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
