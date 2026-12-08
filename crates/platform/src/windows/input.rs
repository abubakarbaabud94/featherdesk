//! Mouse and keyboard injection with `SendInput`.

use featherdesk_proto::{InputEvent, MouseButton};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use crate::{Pressed, Rect, to_virtual_desk};

/// Tag on every event this injector sends (`dwExtraInfo`). A controller on
/// the same desktop (loopback tests) ignores input carrying it, so injected
/// input is not sent back around in a loop.
pub const INJECTED_MARK: usize = 0x4644_5350; // "FDSP"

/// What happened to one injected event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Injected {
    Done,
    /// Windows refused it: an elevated window or the secure desktop is in front.
    Blocked,
    /// A mouse event before the monitor is known.
    Ignored,
}

/// Injects controller input into this session and remembers what is held,
/// so `release_all` (and dropping the injector) lets everything go.
pub struct Injector {
    monitor: Option<Rect>,
    pressed: Pressed,
}

impl Default for Injector {
    fn default() -> Self {
        Self::new()
    }
}

impl Injector {
    pub fn new() -> Injector {
        Injector { monitor: None, pressed: Pressed::new() }
    }

    /// The captured monitor, in virtual-desktop pixels.
    pub fn set_monitor(&mut self, r: Rect) {
        self.monitor = Some(r);
    }

    pub fn inject(&mut self, ev: &InputEvent) -> Injected {
        match *ev {
            InputEvent::ReleaseAll => {
                self.release_all();
                Injected::Done
            }
            InputEvent::MouseMove { x, y } => {
                let Some(m) = self.monitor else { return Injected::Ignored };
                let (ax, ay) = to_virtual_desk(x, y, m, virtual_screen());
                send(mouse(ax, ay, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK))
            }
            InputEvent::MouseButton { button, down } => {
                let (flags, data) = match (button, down) {
                    (MouseButton::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0),
                    (MouseButton::Left, false) => (MOUSEEVENTF_LEFTUP, 0),
                    (MouseButton::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
                    (MouseButton::Right, false) => (MOUSEEVENTF_RIGHTUP, 0),
                    (MouseButton::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
                    (MouseButton::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
                    (MouseButton::X1, d) => (if d { MOUSEEVENTF_XDOWN } else { MOUSEEVENTF_XUP }, 1 /* XBUTTON1 */),
                    (MouseButton::X2, d) => (if d { MOUSEEVENTF_XDOWN } else { MOUSEEVENTF_XUP }, 2 /* XBUTTON2 */),
                };
                self.track(ev, send(mouse(0, 0, data, flags)))
            }
            InputEvent::Wheel { delta, horizontal } => {
                let flags = if horizontal { MOUSEEVENTF_HWHEEL } else { MOUSEEVENTF_WHEEL };
                send(mouse(0, 0, delta as i32, flags))
            }
            InputEvent::Key { scan, extended, down } => {
                let mut flags = KEYEVENTF_SCANCODE;
                if extended {
                    flags |= KEYEVENTF_EXTENDEDKEY;
                }
                if !down {
                    flags |= KEYEVENTF_KEYUP;
                }
                let input = INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: INJECTED_MARK },
                    },
                };
                self.track(ev, send(input))
            }
        }
    }

    /// Lets go of every key and button this injector pressed.
    pub fn release_all(&mut self) {
        // Best effort: release_events forgets the set, so a refused release
        // is not retried later.
        for ev in self.pressed.release_events() {
            let _ = self.inject(&ev);
        }
    }

    /// Remembers presses that went through. A refused key-up is still
    /// forgotten: Windows never saw the matching press either.
    fn track(&mut self, ev: &InputEvent, r: Injected) -> Injected {
        let is_down = matches!(ev, InputEvent::Key { down: true, .. } | InputEvent::MouseButton { down: true, .. });
        if r == Injected::Done || !is_down {
            self.pressed.record(ev);
        }
        r
    }
}

impl Drop for Injector {
    fn drop(&mut self) {
        self.release_all();
    }
}

fn virtual_screen() -> Rect {
    unsafe {
        let (x, y) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
        Rect { left: x, top: y, right: x + GetSystemMetrics(SM_CXVIRTUALSCREEN), bottom: y + GetSystemMetrics(SM_CYVIRTUALSCREEN) }
    }
}

fn mouse(dx: i32, dy: i32, data: i32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: INJECTED_MARK } },
    }
}

fn send(input: INPUT) -> Injected {
    let n = unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
    if n == 1 { Injected::Done } else { Injected::Blocked }
}
