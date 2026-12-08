//! featherdesk: shows a client's screen.
//!
//! Plan 1 (loopback): `featherdesk --connect <ip:port> --fingerprint <64 hex>`.

mod gate;
mod hook;
mod input;
mod window;

use std::net::SocketAddr;
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use featherdesk_net::{Fingerprint, Secret, Session, connect};
use featherdesk_platform::windows::{D3DDevice, GpuFrame, MfDecoder, Renderer, set_dpi_aware};
use featherdesk_platform::{Decoder, Size};
use featherdesk_proto::{InputEvent, Message, MouseButton, VideoFrame};
use gate::{FrameGate, GateDecision};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use window::{Event, SendHwnd, TIMER_TITLE, WM_BLOCKED, WM_ENDED, WM_FRAMES};

/// How often to ask again for a keyframe while waiting for one.
const KEYFRAME_RETRY: Duration = Duration::from_millis(500);
/// How long the "input blocked" note stays in the title.
const BLOCKED_NOTE: u32 = 3000;
/// End reason meaning the client is relaunching as administrator.
const RESTARTING: &str = "<restarting as administrator>";

/// UI thread → network thread.
enum Command {
    RequestKeyframe,
    Input(InputEvent),
    Close,
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    if let Err(e) = run() {
        eprintln!("featherdesk: {e:#}");
        std::process::exit(1);
    }
}

fn parse_args() -> Result<(SocketAddr, Fingerprint, Secret)> {
    let (mut addr, mut fp, mut secret) = (None, None, None);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--connect" => addr = Some(args.next().context("--connect needs <ip:port>")?),
            "--fingerprint" => fp = Some(args.next().context("--fingerprint needs 64 hex characters")?),
            "--secret" => secret = Some(args.next().context("--secret needs 32 hex characters")?),
            "-h" | "--help" => {
                println!("usage: featherdesk --connect <ip:port> --fingerprint <64 hex> --secret <32 hex>");
                std::process::exit(0);
            }
            other => bail!("unknown argument: {other}"),
        }
    }
    let addr = addr.context("missing --connect <ip:port>")?;
    let fp = fp.context("missing --fingerprint <64 hex>")?;
    let secret = secret.context("missing --secret <32 hex> (the client prints it)")?;
    Ok((addr.parse().with_context(|| format!("bad address: {addr}"))?, fp.parse()?, secret.parse()?))
}

fn client(hwnd: windows::Win32::Foundation::HWND) -> Size {
    let (width, height) = window::client_size(hwnd);
    Size { width, height }
}

fn run() -> Result<()> {
    let (addr, fingerprint, secret) = parse_args()?;
    set_dpi_aware();
    let title = format!("featherdesk — {addr}");
    let hwnd = window::create(&title, 1280, 720)?;
    let hook = hook::install(hwnd)?;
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
            let reason = rt.block_on(network(addr, fingerprint, secret, frame_tx, cmd_tx, cmd_rx, hwnd));
            *ended.lock().unwrap() = reason;
            window::post(hwnd, WM_ENDED);
        })
    };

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
        Event::InputBlocked => {
            window::set_title(hwnd, &format!("{title} — input blocked: an administrator window is in front"));
            window::start_timer(hwnd, TIMER_TITLE, BLOCKED_NOTE);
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
                Some(r) if r == RESTARTING => window::info_box(
                    hwnd,
                    "The other side is restarting as administrator. Connect again with its new fingerprint.",
                ),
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
    addr: SocketAddr,
    fingerprint: Fingerprint,
    secret: Secret,
    frames: SyncSender<VideoFrame>,
    cmd_tx: UnboundedSender<Command>,
    mut cmd_rx: tokio::sync::mpsc::UnboundedReceiver<Command>,
    hwnd: SendHwnd,
) -> Option<String> {
    let session: Session = match connect(addr, fingerprint).await {
        Ok(s) => s,
        Err(e) => return Some(e.to_string()),
    };
    if let Err(e) = session.authenticate(&secret).await {
        return Some(e.to_string());
    }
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
                Ok(Some(Message::InputBlocked)) => window::post(hwnd, WM_BLOCKED),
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
    fn focus_loss_sends_release_all() {
        let (_frame_tx, frame_rx) = sync_channel::<VideoFrame>(1);
        let (cmd_tx, mut cmd_rx) = unbounded_channel::<Command>();
        let mut ui = Ui { frame_rx, gate: FrameGate::new(), last_request: None, last_frame: None, cmd_tx };
        ui.on_focus_lost();
        assert!(matches!(cmd_rx.try_recv(), Ok(Command::Input(featherdesk_proto::InputEvent::ReleaseAll))));
    }
}
