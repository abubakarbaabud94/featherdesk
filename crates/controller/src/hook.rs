//! Low-level keyboard hook for the "Send Win key and Alt+Tab" toggle.
//! Windows acts on those keys before any window sees them; the hook catches
//! them while this window is in front and the toggle is on.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use featherdesk_proto::InputEvent;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::input::HookFilter;
use crate::window::{SendHwnd, WM_HOOKKEY, post_with};

static ENABLED: AtomicBool = AtomicBool::new(false);
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static FILTER: Mutex<HookFilter> = Mutex::new(HookFilter { swallowed: Vec::new() });

/// Packs a key event into a message `wparam`: scan | extended << 16 | down << 17.
pub fn pack(scan: u16, extended: bool, down: bool) -> usize {
    scan as usize | (extended as usize) << 16 | (down as usize) << 17
}

pub fn unpack(w: usize) -> InputEvent {
    InputEvent::Key { scan: (w & 0xFFFF) as u16, extended: w >> 16 & 1 == 1, down: w >> 17 & 1 == 1 }
}

/// Installs the hook for `hwnd` (call on the window's thread). The hook does
/// nothing until `set_enabled(true)`.
pub fn install(hwnd: HWND) -> anyhow::Result<HHOOK> {
    WINDOW.store(hwnd.0 as isize, Ordering::SeqCst);
    Ok(unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(proc_), None, 0)? })
}

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::SeqCst);
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::SeqCst)
}

extern "system" fn proc_(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let k = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        // Input the local featherdesk client injected (loopback) is never touched.
        if k.flags.0 & LLKHF_INJECTED.0 == 0 {
            let ours = HWND(WINDOW.load(Ordering::SeqCst) as *mut _);
            let active = ENABLED.load(Ordering::SeqCst) && unsafe { GetForegroundWindow() } == ours;
            let alt = k.flags.0 & LLKHF_ALTDOWN.0 != 0;
            let ctrl = unsafe { GetAsyncKeyState(VK_CONTROL.0 as i32) } as u16 & 0x8000 != 0;
            let down = matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            let forward = FILTER.lock().map(|mut f| f.decide(k.vkCode, down, alt, ctrl, active)).unwrap_or(false);
            if forward {
                let extended = k.flags.0 & LLKHF_EXTENDED.0 != 0;
                post_with(SendHwnd(ours), WM_HOOKKEY, pack(k.scanCode as u16, extended, down));
                return LRESULT(1); // swallowed locally
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_roundtrip() {
        let ev = InputEvent::Key { scan: 0x5B, extended: true, down: false };
        assert_eq!(unpack(pack(0x5B, true, false)), ev);
        assert_eq!(unpack(pack(0x0F, false, true)), InputEvent::Key { scan: 0x0F, extended: false, down: true });
    }
}
