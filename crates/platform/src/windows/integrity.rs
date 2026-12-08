//! Windows integrity levels: `SendInput` into a window of a higher level
//! (an elevated program) is dropped by Windows while still reporting success,
//! so the injector checks the target window itself.

use std::sync::OnceLock;

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, POINT};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
    TokenIntegrityLevel,
};
use windows::Win32::System::Threading::{OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetForegroundWindow, GetWindowThreadProcessId, WindowFromPoint};

/// True when the target's level is known and above ours: Windows will drop
/// input sent to it. Unknown levels do not block (SendInput reports those).
pub fn outranks(own: Option<u32>, target: Option<u32>) -> bool {
    matches!((own, target), (Some(o), Some(t)) if t > o)
}

/// The integrity level RID of a process (0x2000 medium, 0x3000 high...).
pub fn process_integrity(pid: u32) -> Option<u32> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut token = HANDLE::default();
        let opened = OpenProcessToken(process, TOKEN_QUERY, &mut token).is_ok();
        let _ = CloseHandle(process);
        if !opened {
            return None;
        }
        let mut buf = [0u64; 16]; // TOKEN_MANDATORY_LABEL + SID, 8-byte aligned
        let mut len = 0;
        let ok = GetTokenInformation(
            token,
            TokenIntegrityLevel,
            Some(buf.as_mut_ptr().cast()),
            std::mem::size_of_val(&buf) as u32,
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        if !ok {
            return None;
        }
        let label = &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL);
        let sid = label.Label.Sid;
        let count = *GetSidSubAuthorityCount(sid);
        Some(*GetSidSubAuthority(sid, u32::from(count).checked_sub(1)?))
    }
}

fn own_integrity() -> Option<u32> {
    static OWN: OnceLock<Option<u32>> = OnceLock::new();
    *OWN.get_or_init(|| process_integrity(std::process::id()))
}

fn window_integrity(hwnd: HWND) -> Option<u32> {
    if hwnd.is_invalid() {
        return None;
    }
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 { None } else { process_integrity(pid) }
}

/// Keyboard input goes to the foreground window.
pub fn keyboard_target_outranks_us() -> bool {
    outranks(own_integrity(), window_integrity(unsafe { GetForegroundWindow() }))
}

/// Clicks and the wheel go to the window under the cursor.
pub fn mouse_target_outranks_us() -> bool {
    let mut p = POINT::default();
    if unsafe { GetCursorPos(&mut p) }.is_err() {
        return false;
    }
    outranks(own_integrity(), window_integrity(unsafe { WindowFromPoint(p) }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MEDIUM: u32 = 0x2000;
    const HIGH: u32 = 0x3000;

    #[test]
    fn higher_target_outranks() {
        assert!(outranks(Some(MEDIUM), Some(HIGH)));
    }

    #[test]
    fn same_or_lower_target_does_not_outrank() {
        assert!(!outranks(Some(HIGH), Some(HIGH)));
        assert!(!outranks(Some(HIGH), Some(MEDIUM)));
    }

    #[test]
    fn unknown_level_does_not_block() {
        assert!(!outranks(None, Some(HIGH)));
        assert!(!outranks(Some(MEDIUM), None));
    }

    #[test]
    fn own_process_level_is_readable() {
        let own = process_integrity(std::process::id()).expect("own level");
        assert!(own >= MEDIUM, "level {own:#x}");
    }
}
