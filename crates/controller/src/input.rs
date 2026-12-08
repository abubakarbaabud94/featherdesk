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

/// Whether a key message this window received goes to the remote side.
/// With the passthrough toggle off, the Win keys act on this PC only.
pub fn window_forwards(ev: &InputEvent, passthrough: bool) -> bool {
    const SCAN_LWIN: u16 = 0x5B;
    const SCAN_RWIN: u16 = 0x5C;
    match *ev {
        InputEvent::Key { scan: SCAN_LWIN | SCAN_RWIN, extended: true, .. } => passthrough,
        _ => true,
    }
}

/// Remembers which key-downs the hook swallowed, so it swallows exactly the
/// matching key-ups: a down the system saw gets its up too (no key stuck on
/// this PC), and a swallowed down's up goes to the remote side even if this
/// window is no longer in front (no key stuck there).
#[derive(Default)]
pub struct HookFilter {
    pub(crate) swallowed: Vec<u32>,
}

impl HookFilter {
    /// True to forward the key to the remote side and hide it from this PC.
    /// `active`: the toggle is on and this window is in front.
    pub fn decide(&mut self, vk: u32, down: bool, alt_down: bool, ctrl_down: bool, active: bool) -> bool {
        if down {
            if active && hook_forwards(vk, alt_down, ctrl_down) {
                if !self.swallowed.contains(&vk) {
                    self.swallowed.push(vk);
                }
                return true;
            }
            false
        } else if let Some(i) = self.swallowed.iter().position(|&v| v == vk) {
            self.swallowed.remove(i);
            true
        } else {
            false
        }
    }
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

    const ESC: u32 = 0x1B;
    const TAB: u32 = 0x09;
    const LWIN: u32 = 0x5B;

    /// Review #4: an up is swallowed only if its down was.
    #[test]
    fn hook_keeps_local_down_up_pairs() {
        let mut f = HookFilter::default();
        // Esc down (no Ctrl yet) goes to Windows; Ctrl down; Esc up must too.
        assert!(!f.decide(ESC, true, false, false, true));
        assert!(f.decide(ESC, false, false, true, true) == false, "Esc up must reach Windows");
        // Win pressed while another window was in front, released here.
        assert!(!f.decide(LWIN, true, false, false, false));
        assert!(!f.decide(LWIN, false, false, false, true));
    }

    #[test]
    fn hook_forwards_ups_of_swallowed_downs() {
        let mut f = HookFilter::default();
        // Win down swallowed here; focus moves away before the up: still forwarded.
        assert!(f.decide(LWIN, true, false, false, true));
        assert!(f.decide(LWIN, false, false, false, false));
        // Alt+Tab: Alt let go before Tab.
        assert!(f.decide(TAB, true, true, false, true));
        assert!(f.decide(TAB, false, false, false, true));
        // Nothing left over.
        assert!(!f.decide(TAB, false, false, false, true));
    }

    /// Review #5: with the toggle off the Win key belongs to this PC.
    #[test]
    fn window_keeps_win_key_local_when_toggle_off() {
        let win = InputEvent::Key { scan: 0x5B, extended: true, down: true };
        let rwin = InputEvent::Key { scan: 0x5C, extended: true, down: false };
        let a = InputEvent::Key { scan: 0x1E, extended: false, down: true };
        assert!(!window_forwards(&win, false));
        assert!(!window_forwards(&rwin, false));
        assert!(window_forwards(&a, false));
        assert!(window_forwards(&win, true));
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
