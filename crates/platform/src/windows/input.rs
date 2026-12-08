//! Mouse and keyboard injection with `SendInput`.

use featherdesk_proto::{InputEvent, MouseButton};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use std::time::Duration;

use super::integrity::{keyboard_target_outranks_us, mouse_target_outranks_us};
use crate::{Injected, Rect, Tracker, to_virtual_desk};

/// Tag on every event this injector sends (`dwExtraInfo`). A controller on
/// the same desktop (loopback tests) ignores input carrying it, so injected
/// input is not sent back around in a loop.
pub const INJECTED_MARK: usize = 0x4644_5350; // "FDSP"

/// Injects controller input into this session and remembers what is held,
/// so `release_all` (and dropping the injector) lets everything go.
#[derive(Default)]
pub struct Injector {
    monitor: Option<Rect>,
    tracker: Tracker,
}

impl Injector {
    pub fn new() -> Injector {
        Injector::default()
    }

    /// The captured monitor, in virtual-desktop pixels.
    pub fn set_monitor(&mut self, r: Rect) {
        self.monitor = Some(r);
    }

    pub fn inject(&mut self, ev: &InputEvent) -> Injected {
        let monitor = self.monitor;
        if matches!(ev, InputEvent::MouseMove { .. }) && monitor.is_none() {
            return Injected::Ignored;
        }
        self.tracker.inject(ev, &mut |e| send_event(e, monitor))
    }

    /// Lets go of every key and button this injector pressed, retrying for up
    /// to `total` while Windows refuses (an elevated window is in front).
    pub fn release_all_within(&mut self, total: Duration, every: Duration) -> bool {
        let monitor = self.monitor;
        self.tracker.release_all_within(total, every, &mut |e| send_event(e, monitor))
    }

    /// One attempt to let go of everything held.
    pub fn release_all(&mut self) -> bool {
        let monitor = self.monitor;
        self.tracker.release_all(&mut |e| send_event(e, monitor))
    }
}

impl Drop for Injector {
    fn drop(&mut self) {
        self.release_all();
    }
}

/// One event through SendInput. `ReleaseAll` never gets here (the tracker
/// expands it).
///
/// Windows silently drops input aimed at an elevated window yet SendInput
/// reports success, so the target is checked first: a press is not sent
/// (Blocked); a release is sent anyway but still reported Blocked, so the
/// tracker sends it again once the window is gone.
fn send_event(ev: &InputEvent, monitor: Option<Rect>) -> Injected {
    let (higher, down) = match *ev {
        InputEvent::Key { down, .. } => (keyboard_target_outranks_us(), down),
        InputEvent::MouseButton { down, .. } => (mouse_target_outranks_us(), down),
        InputEvent::Wheel { .. } => (mouse_target_outranks_us(), true),
        InputEvent::MouseMove { .. } | InputEvent::ReleaseAll => (false, false),
    };
    if higher && down {
        return Injected::Blocked;
    }
    let sent = send_raw(ev, monitor);
    if higher { Injected::Blocked } else { sent }
}

fn send_raw(ev: &InputEvent, monitor: Option<Rect>) -> Injected {
    match *ev {
        InputEvent::ReleaseAll => Injected::Done,
        InputEvent::MouseMove { x, y } => {
            let Some(m) = monitor else { return Injected::Ignored };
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
            send(mouse(0, 0, data, flags))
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
            send(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: INJECTED_MARK },
                },
            })
        }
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
