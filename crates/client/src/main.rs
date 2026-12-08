//! featherdesk-client: shares this screen with one controller.
//!
//! Plan 1 (loopback): `featherdesk-client [--listen <ip:port>]` prints its
//! certificate fingerprint and waits for `featherdesk --connect`.
//! The window thread shows status and buttons; the session runs on its own
//! thread.

mod elevate;
mod input;
mod notice;
mod pipeline;
mod ui;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use featherdesk_net::{Identity, Listener, Secret, Session};
use featherdesk_platform::windows::{D3DDevice, DxgiCapturer, Injector, MfEncoder, set_dpi_aware};
use featherdesk_platform::{Capturer, Rect};
use featherdesk_proto::Message;
use notice::BlockNotice;
use pipeline::{Pipeline, PipelineOut};
use tokio::sync::mpsc;
use ui::{SendHwnd, UiEvent, WM_ENDED, WM_STATUS};

const DEFAULT_LISTEN: &str = "127.0.0.1:47000";
const FRAME_INTERVAL: Duration = Duration::from_millis(33);
const BITRATE: u32 = 4_000_000;
/// At most one "input blocked" notice per this long.
const BLOCK_NOTICE_EVERY: Duration = Duration::from_secs(1);

/// Where the captured monitor is on the virtual desktop; written by the
/// capture thread whenever the screen is (re)opened.
type MonitorRect = Arc<Mutex<Option<Rect>>>;

/// Window thread → session thread.
enum UiCommand {
    Stop,
    /// The elevated copy has started: tell the controller and end.
    Restarting,
}

/// How long a relaunched (elevated) client keeps trying to bind the address
/// its parent is still releasing.
const BIND_RETRY: Duration = Duration::from_millis(300);
const BIND_TRIES: u32 = 10;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    if let Err(e) = run() {
        eprintln!("featherdesk-client: {e:#}");
        std::process::exit(1);
    }
}

fn parse_args() -> Result<SocketAddr> {
    let mut listen = DEFAULT_LISTEN.to_string();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--listen" => listen = args.next().context("--listen needs <ip:port>")?,
            "-h" | "--help" => {
                println!("usage: featherdesk-client [--listen <ip:port>]   (default {DEFAULT_LISTEN})");
                std::process::exit(0);
            }
            other => bail!("unknown argument: {other}"),
        }
    }
    listen.parse().with_context(|| format!("bad address: {listen}"))
}

fn run() -> Result<()> {
    let addr = parse_args()?;
    set_dpi_aware();
    let elevated = elevate::is_elevated();
    let hwnd = ui::create(&format!("Waiting for the controller on {addr}"), elevated)?;
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel::<UiCommand>();
    // Session thread → window: the error to show before closing, if any.
    let ended: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let net = {
        let ui = SendHwnd(hwnd);
        let ended = ended.clone();
        std::thread::spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(anyhow::Error::from)
                .and_then(|rt| rt.block_on(serve(addr, cmd_rx, ui)));
            *ended.lock().unwrap() = notice::end_notice(&result);
            ui::post(ui, WM_ENDED, 0);
            result
        })
    };

    ui::run(move |ev| match ev {
        UiEvent::Status(connected) => {
            ui::set_status(if connected { "Sharing this screen" } else { "Waiting for the controller" })
        }
        UiEvent::Stop => {
            let _ = cmd_tx.send(UiCommand::Stop);
        }
        UiEvent::Restart => {
            // The UAC prompt blocks this thread only; the session keeps running.
            let args: Vec<String> = std::env::args().skip(1).collect();
            match elevate::relaunch_elevated(&args) {
                Ok(true) => {
                    ui::set_status("Restarting as administrator…");
                    let _ = cmd_tx.send(UiCommand::Restarting);
                }
                Ok(false) => {} // the user said No
                Err(e) => ui::error_box(hwnd, &format!("{e:#}")),
            }
        }
        UiEvent::Ended => {
            if let Some(text) = ended.lock().unwrap().take() {
                ui::error_box(hwnd, &text);
            }
            ui::destroy(hwnd)
        }
    });
    net.join().unwrap_or_else(|_| Err(anyhow::anyhow!("session thread panicked")))
}

/// Binds `addr`, retrying briefly: right after "Restart as administrator"
/// the old process may still hold it.
fn bind(addr: SocketAddr, id: &Identity) -> Result<Listener> {
    let mut tries = 0;
    loop {
        match Listener::bind(addr, id) {
            Ok(l) => return Ok(l),
            Err(e) if tries + 1 < BIND_TRIES => {
                log::debug!("bind {addr}: {e}; retrying");
                tries += 1;
                std::thread::sleep(BIND_RETRY);
            }
            Err(e) => return Err(e.into()),
        }
    }
}

async fn serve(addr: SocketAddr, mut cmds: mpsc::UnboundedReceiver<UiCommand>, ui: SendHwnd) -> Result<()> {
    let id = Identity::generate();
    let listener = bind(addr, &id)?;
    let secret = Secret::generate();
    if !addr.ip().is_loopback() {
        println!("warning: anyone who can reach this port and has the secret below can view and control this PC");
    }
    println!("fingerprint: {}", id.fingerprint());
    println!("secret: {secret}");
    println!("listening on {}", listener.local_addr());
    println!(
        "connect with: featherdesk --connect {} --fingerprint {} --secret {secret}",
        listener.local_addr(),
        id.fingerprint()
    );

    let session = tokio::select! {
        s = listener.accept_authorized(&secret) => s?,
        _ = tokio::signal::ctrl_c() => return Ok(()),
        // Stop, or the elevated copy started: nobody is connected to tell.
        _ = cmds.recv() => return Ok(()),
    };
    log::info!("controller connected");
    ui::post(ui, WM_STATUS, 1);

    let stop = Arc::new(AtomicBool::new(false));
    let want_key = Arc::new(AtomicBool::new(false));
    // Capacity 2: a slow link drops frames here instead of queueing them.
    let (tx, mut rx) = mpsc::channel::<PipelineOut>(2);
    let monitor: MonitorRect = Arc::new(Mutex::new(None));
    let capture = {
        let (stop, want_key, monitor) = (stop.clone(), want_key.clone(), monitor.clone());
        std::thread::spawn(move || capture_loop(tx, stop, want_key, monitor))
    };

    let mut injector = Injector::new();
    let result = stream(&session, &mut rx, &want_key, &monitor, &mut injector, &mut cmds).await;
    // Whatever ended the session, nothing the controller held stays down.
    input::finish(&mut injector);
    stop.store(true, Ordering::SeqCst);
    drop(rx);
    // Tell the controller (and wait until it was told) before this process exits.
    let reason = match &result {
        Ok(End::Restarting) => {
            let _ = session.send(&Message::RestartingElevated).await;
            "restarting as administrator"
        }
        _ => "client closing",
    };
    session.shutdown(reason).await;
    let cap = tokio::task::spawn_blocking(move || capture.join())
        .await
        .map_err(|e| anyhow::anyhow!("capture thread: {e}"))?
        .unwrap_or_else(|_| Err(anyhow::anyhow!("capture thread panicked")));
    result.map(|_| ()).and(cap)
}

/// Why a session ended without an error.
enum End {
    /// The controller left, the user pressed Stop or Ctrl+C.
    Done,
    Restarting,
}

/// Forwards encoded output to the controller and handles its requests.
/// Ok when the controller left on purpose, the user pressed Stop or Ctrl+C,
/// or the elevated copy took over.
async fn stream(
    session: &Session,
    rx: &mut mpsc::Receiver<PipelineOut>,
    want_key: &AtomicBool,
    monitor: &MonitorRect,
    injector: &mut Injector,
    cmds: &mut mpsc::UnboundedReceiver<UiCommand>,
) -> Result<End> {
    let mut notice = BlockNotice::new(BLOCK_NOTICE_EVERY);
    loop {
        tokio::select! {
            out = rx.recv() => match out {
                Some(PipelineOut::Config(s)) => session.send(&Message::VideoConfig { width: s.width, height: s.height }).await?,
                Some(PipelineOut::Frame(f)) => session.send_frame(&f).await?,
                None => bail!("capture stopped"),
            },
            msg = session.recv() => match msg.context("connection lost")? {
                Some(Message::RequestKeyframe) => want_key.store(true, Ordering::SeqCst),
                Some(Message::Input(ev)) => {
                    let m = *monitor.lock().unwrap();
                    if let Some(reply) = input::apply(injector, &ev, m, &mut notice, Instant::now()) {
                        session.send(&reply).await?;
                    }
                }
                Some(Message::Bye { reason }) => {
                    log::info!("controller left: {reason}");
                    return Ok(End::Done);
                }
                Some(other) => log::debug!("ignoring {other:?}"),
                None => {
                    log::info!("controller disconnected");
                    return Ok(End::Done);
                }
            },
            cmd = cmds.recv() => match cmd {
                Some(UiCommand::Restarting) => return Ok(End::Restarting),
                Some(UiCommand::Stop) | None => return Ok(End::Done),
            },
            _ = tokio::signal::ctrl_c() => return Ok(End::Done),
        }
    }
}

/// Runs on its own thread: COM, D3D and Media Foundation objects live here.
fn capture_loop(
    tx: mpsc::Sender<PipelineOut>,
    stop: Arc<AtomicBool>,
    want_key: Arc<AtomicBool>,
    monitor: MonitorRect,
) -> Result<()> {
    let allow_hw = std::env::var_os("FEATHERDESK_NO_HW").is_none();
    let device = D3DDevice::new()?;
    let capturer = DxgiCapturer::new(&device, 0).context("cannot capture the screen")?;
    let encoder = MfEncoder::new(&device, capturer.size(), BITRATE, allow_hw)?;
    log::info!("capturing {:?} with {:?} encoder", capturer.size(), encoder.kind());
    let mut pipeline = Pipeline::new(capturer, encoder);
    let start = Instant::now();
    let mut next_tick = Instant::now();

    while !stop.load(Ordering::SeqCst) {
        if want_key.swap(false, Ordering::SeqCst) {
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
                Ok(()) => {}
                Err(mpsc::error::TrySendError::Full(_)) => pipeline.request_keyframe(),
                Err(mpsc::error::TrySendError::Closed(_)) => break,
            },
            None => {}
        }
        let now = Instant::now();
        if next_tick > now {
            std::thread::sleep(next_tick - now);
        }
        next_tick = next_tick.max(now) + FRAME_INTERVAL;
    }
    Ok(())
}
