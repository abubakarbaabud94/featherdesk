//! featherdesk-client: shares this screen with one controller.
//!
//! Plan 1 (loopback): `featherdesk-client [--listen <ip:port>]` prints its
//! certificate fingerprint and waits for `featherdesk --connect`.

mod input;
mod notice;
mod pipeline;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use featherdesk_net::{Identity, Listener, Session};
use featherdesk_platform::windows::{D3DDevice, DxgiCapturer, Injector, MfEncoder, set_dpi_aware};
use featherdesk_platform::{Capturer, Rect};
use featherdesk_proto::Message;
use notice::BlockNotice;
use pipeline::{Pipeline, PipelineOut};
use tokio::sync::mpsc;

const DEFAULT_LISTEN: &str = "127.0.0.1:47000";
const FRAME_INTERVAL: Duration = Duration::from_millis(33);
const BITRATE: u32 = 4_000_000;
/// At most one "input blocked" notice per this long.
const BLOCK_NOTICE_EVERY: Duration = Duration::from_secs(1);

/// Where the captured monitor is on the virtual desktop; written by the
/// capture thread whenever the screen is (re)opened.
type MonitorRect = Arc<Mutex<Option<Rect>>>;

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
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    rt.block_on(serve(addr))
}

async fn serve(addr: SocketAddr) -> Result<()> {
    let id = Identity::generate();
    let listener = Listener::bind(addr, &id)?;
    if !addr.ip().is_loopback() {
        println!("warning: anyone who has the fingerprint can view and control this PC");
    }
    println!("fingerprint: {}", id.fingerprint());
    println!("listening on {}", listener.local_addr());

    let session = tokio::select! {
        s = listener.accept() => s?,
        _ = tokio::signal::ctrl_c() => return Ok(()),
    };
    log::info!("controller connected");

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
    let result = stream(&session, &mut rx, &want_key, &monitor, &mut injector).await;
    // Whatever ended the session, nothing the controller held stays down.
    input::finish(&mut injector);
    stop.store(true, Ordering::SeqCst);
    drop(rx);
    // Tell the controller (and wait until it was told) before this process exits.
    session.shutdown("client closing").await;
    let cap = tokio::task::spawn_blocking(move || capture.join())
        .await
        .map_err(|e| anyhow::anyhow!("capture thread: {e}"))?
        .unwrap_or_else(|_| Err(anyhow::anyhow!("capture thread panicked")));
    result.and(cap)
}

/// Forwards encoded output to the controller and handles its requests.
/// Ok when the controller left on purpose or the user pressed Ctrl+C.
async fn stream(
    session: &Session,
    rx: &mut mpsc::Receiver<PipelineOut>,
    want_key: &AtomicBool,
    monitor: &MonitorRect,
    injector: &mut Injector,
) -> Result<()> {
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
                    return Ok(());
                }
                Some(other) => log::debug!("ignoring {other:?}"),
                None => {
                    log::info!("controller disconnected");
                    return Ok(());
                }
            },
            _ = tokio::signal::ctrl_c() => return Ok(()),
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
