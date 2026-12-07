//! featherdesk: shows a client's screen.
//!
//! Plan 1 (loopback): `featherdesk --connect <ip:port> --fingerprint <64 hex>`.

mod gate;
mod window;

use std::net::SocketAddr;
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use featherdesk_net::{Fingerprint, Session, connect};
use featherdesk_platform::windows::{D3DDevice, GpuFrame, MfDecoder, Renderer, set_dpi_aware};
use featherdesk_platform::Decoder;
use featherdesk_proto::{Message, VideoFrame};
use gate::{FrameGate, GateDecision};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use window::{Event, SendHwnd, WM_ENDED, WM_FRAMES};

/// How often to ask again for a keyframe while waiting for one.
const KEYFRAME_RETRY: Duration = Duration::from_millis(500);

/// UI thread → network thread.
enum Command {
    RequestKeyframe,
    Close,
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    if let Err(e) = run() {
        eprintln!("featherdesk: {e:#}");
        std::process::exit(1);
    }
}

fn parse_args() -> Result<(SocketAddr, Fingerprint)> {
    let (mut addr, mut fp) = (None, None);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--connect" => addr = Some(args.next().context("--connect needs <ip:port>")?),
            "--fingerprint" => fp = Some(args.next().context("--fingerprint needs 64 hex characters")?),
            "-h" | "--help" => {
                println!("usage: featherdesk --connect <ip:port> --fingerprint <64 hex>");
                std::process::exit(0);
            }
            other => bail!("unknown argument: {other}"),
        }
    }
    let addr = addr.context("missing --connect <ip:port>")?;
    let fp = fp.context("missing --fingerprint <64 hex>")?;
    Ok((addr.parse().with_context(|| format!("bad address: {addr}"))?, fp.parse()?))
}

fn run() -> Result<()> {
    let (addr, fingerprint) = parse_args()?;
    set_dpi_aware();
    let hwnd = window::create(&format!("featherdesk — {addr}"), 1280, 720)?;
    let (w, h) = window::client_size(hwnd);

    let device = D3DDevice::new()?;
    let mut decoder = MfDecoder::new(&device)?;
    let mut renderer = Renderer::new(&device, hwnd, w, h)?;

    // Network thread → UI thread: frames (at most 2 waiting) and the end reason.
    let (frame_tx, frame_rx) = sync_channel::<VideoFrame>(2);
    let ended: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let (cmd_tx, cmd_rx) = unbounded_channel::<Command>();
    let net = {
        let ended = ended.clone();
        let cmd_tx = cmd_tx.clone();
        let hwnd = SendHwnd(hwnd);
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
            let reason = rt.block_on(network(addr, fingerprint, frame_tx, cmd_tx, cmd_rx, hwnd));
            *ended.lock().unwrap() = reason;
            window::post(hwnd, WM_ENDED);
        })
    };

    let mut ui = Ui { frame_rx, gate: FrameGate::new(), last_request: None, last_frame: None, cmd_tx };
    let exit_code = Arc::new(Mutex::new(0));
    let exit_code2 = exit_code.clone();
    window::run(move |ev| match ev {
        Event::Frames => ui.on_frames(&mut decoder, &mut renderer),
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
            if let Some(reason) = ended.lock().unwrap().take() {
                window::error_box(hwnd, &format!("Connection lost: {reason}"));
                *exit_code2.lock().unwrap() = 1;
            }
            window::destroy(hwnd);
        }
    });
    let _ = net.join();
    let code = *exit_code.lock().unwrap();
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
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
    addr: SocketAddr,
    fingerprint: Fingerprint,
    frames: SyncSender<VideoFrame>,
    cmd_tx: UnboundedSender<Command>,
    mut cmd_rx: tokio::sync::mpsc::UnboundedReceiver<Command>,
    hwnd: SendHwnd,
) -> Option<String> {
    let session: Session = match connect(addr, fingerprint).await {
        Ok(s) => s,
        Err(e) => return Some(e.to_string()),
    };
    log::info!("connected to {addr}");
    loop {
        tokio::select! {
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
