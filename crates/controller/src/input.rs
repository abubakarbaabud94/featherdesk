//! Turning this window's mouse and keyboard messages into `InputEvent`s.

use featherdesk_platform::Size;
use featherdesk_platform::windows::letterbox;
use featherdesk_proto::InputEvent;

/// A point in this window's client area as a position on the remote picture
/// (0..=65535 each way). None before the first frame or over the black bars.
pub fn to_normalized(px: i32, py: i32, client: Size, frame: Option<Size>) -> Option<(u16, u16)> {
    let r = letterbox(frame?, client);
    if px < r.left || px >= r.right || py < r.top || py >= r.bottom {
        return None;
    }
    to_normalized_clamped(px, py, client, frame)
}

/// Like `to_normalized`, but a point outside the picture is moved to its
/// nearest edge (a drag that leaves the window keeps going on the remote side).
pub fn to_normalized_clamped(px: i32, py: i32, client: Size, frame: Option<Size>) -> Option<(u16, u16)> {
    let r = letterbox(frame?, client);
    let axis = |v: i32, lo: i32, hi: i32| -> u16 {
        let span = (hi - lo - 1).max(1) as i64;
        ((v.clamp(lo, (hi - 1).max(lo)) - lo) as i64 * 65535 / span).clamp(0, 65535) as u16
    };
    Some((axis(px, r.left, r.right), axis(py, r.top, r.bottom)))
}

/// A key message's `lparam` as a scan-code key event.
pub fn key_event(lparam: isize, down: bool) -> InputEvent {
    InputEvent::Key { scan: ((lparam >> 16) & 0xFF) as u16, extended: (lparam >> 24) & 1 == 1, down }
}

/// Keys Windows would act on itself before this window sees them, which the
/// passthrough toggle sends to the remote side instead: Win, Alt+Tab,
/// Alt+Esc, Ctrl+Esc.
pub fn hook_forwards(vk: u32, alt_down: bool, ctrl_down: bool) -> bool {
    const VK_TAB: u32 = 0x09;
    const VK_ESCAPE: u32 = 0x1B;
    const VK_LWIN: u32 = 0x5B;
    const VK_RWIN: u32 = 0x5C;
    match vk {
        VK_LWIN | VK_RWIN => true,
        VK_TAB => alt_down,
        VK_ESCAPE => alt_down || ctrl_down,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(width: u32, height: u32) -> Size {
        Size { width, height }
    }

    #[test]
    fn to_normalized_maps_corners() {
        let (c, f) = (s(1280, 720), Some(s(1280, 720)));
        assert_eq!(to_normalized(0, 0, c, f), Some((0, 0)));
        assert_eq!(to_normalized(1279, 719, c, f), Some((65535, 65535)));
    }

    #[test]
    fn to_normalized_outside_picture_is_none() {
        let (c, f) = (s(1280, 1000), Some(s(1280, 720)));
        assert_eq!(to_normalized(640, 10, c, f), None);
        assert!(to_normalized(640, 500, c, f).is_some());
    }

    #[test]
    fn to_normalized_without_frame_is_none() {
        assert_eq!(to_normalized(10, 10, s(1280, 720), None), None);
    }

    #[test]
    fn clamped_keeps_drags_on_the_edge() {
        let (c, f) = (s(1280, 1000), Some(s(1280, 720)));
        assert_eq!(to_normalized_clamped(-50, 10, c, f), Some((0, 0)));
        assert_eq!(to_normalized_clamped(5000, 5000, c, f), Some((65535, 65535)));
        assert_eq!(to_normalized_clamped(1, 1, c, None), None);
    }

    #[test]
    fn key_event_reads_scan_and_extended() {
        let lparam = (0x4B << 16) | (1 << 24) | 1;
        assert_eq!(key_event(lparam, true), InputEvent::Key { scan: 0x4B, extended: true, down: true });
        assert_eq!(key_event(0x1E << 16, false), InputEvent::Key { scan: 0x1E, extended: false, down: false });
    }

    #[test]
    fn hook_forwards_only_special_keys() {
        const VK_TAB: u32 = 0x09;
        const VK_ESCAPE: u32 = 0x1B;
        const VK_LWIN: u32 = 0x5B;
        assert!(hook_forwards(VK_LWIN, false, false));
        assert!(hook_forwards(VK_TAB, true, false));
        assert!(!hook_forwards(VK_TAB, false, false));
        assert!(!hook_forwards('A' as u32, true, true));
        assert!(hook_forwards(VK_ESCAPE, false, true));
    }
}
