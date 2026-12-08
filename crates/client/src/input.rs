//! Applying the controller's input events on this PC.

use std::time::Instant;

use featherdesk_platform::Rect;
use featherdesk_platform::windows::{Injected, Injector};
use featherdesk_proto::{InputEvent, Message};

use crate::notice::BlockNotice;

/// Where input goes: the real `Injector`, or a fake in tests.
pub trait InputSink {
    fn inject(&mut self, ev: &InputEvent) -> Injected;
    fn set_monitor(&mut self, r: Rect);
    fn release_all(&mut self);
}

impl InputSink for Injector {
    fn inject(&mut self, ev: &InputEvent) -> Injected {
        Injector::inject(self, ev)
    }
    fn set_monitor(&mut self, r: Rect) {
        Injector::set_monitor(self, r)
    }
    /// Session end: keep trying for a while if an elevated window refuses.
    fn release_all(&mut self) {
        Injector::release_all_within(self, RELEASE_FOR, RELEASE_EVERY);
    }
}

/// At the end of a session, how long to keep retrying refused releases.
const RELEASE_FOR: std::time::Duration = std::time::Duration::from_secs(2);
const RELEASE_EVERY: std::time::Duration = std::time::Duration::from_millis(100);

/// Injects one event. `monitor` is the captured monitor right now (it moves
/// when the display changes). Returns a message for the controller, if any.
pub fn apply(
    sink: &mut impl InputSink,
    ev: &InputEvent,
    monitor: Option<Rect>,
    notice: &mut BlockNotice,
    now: Instant,
) -> Option<Message> {
    if let (InputEvent::MouseMove { .. }, Some(m)) = (ev, monitor) {
        sink.set_monitor(m);
    }
    let r = sink.inject(ev);
    log::debug!("input {ev:?}: {r:?}");
    match r {
        Injected::Blocked if notice.should_send(now) => {
            log::info!("input blocked: an administrator window or the secure desktop is in front");
            Some(Message::InputBlocked)
        }
        _ => None,
    }
}

/// The session is over: let go of everything the controller held down.
pub fn finish(sink: &mut impl InputSink) {
    sink.release_all();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[derive(Default)]
    struct Fake {
        result: Option<Injected>,
        injected: Vec<InputEvent>,
        monitors: Vec<Rect>,
        released: usize,
    }

    impl InputSink for Fake {
        fn inject(&mut self, ev: &InputEvent) -> Injected {
            self.injected.push(*ev);
            self.result.unwrap_or(Injected::Done)
        }
        fn set_monitor(&mut self, r: Rect) {
            self.monitors.push(r);
        }
        fn release_all(&mut self) {
            self.released += 1;
        }
    }

    const KEY: InputEvent = InputEvent::Key { scan: 0x1D, extended: false, down: true };
    const M: Rect = Rect { left: 0, top: 0, right: 1920, bottom: 1080 };

    #[test]
    fn session_end_releases_input() {
        let mut sink = Fake::default();
        let mut notice = BlockNotice::new(Duration::from_secs(1));
        assert_eq!(apply(&mut sink, &KEY, Some(M), &mut notice, Instant::now()), None);
        finish(&mut sink);
        assert_eq!(sink.injected, vec![KEY]);
        assert_eq!(sink.released, 1);
    }

    #[test]
    fn blocked_input_replies_once() {
        let mut sink = Fake { result: Some(Injected::Blocked), ..Default::default() };
        let mut notice = BlockNotice::new(Duration::from_secs(1));
        let t0 = Instant::now();
        assert_eq!(apply(&mut sink, &KEY, Some(M), &mut notice, t0), Some(Message::InputBlocked));
        assert_eq!(apply(&mut sink, &KEY, Some(M), &mut notice, t0 + Duration::from_millis(300)), None);
    }

    #[test]
    fn monitor_passed_on_before_injecting() {
        let mut sink = Fake::default();
        let mut notice = BlockNotice::new(Duration::from_secs(1));
        apply(&mut sink, &InputEvent::MouseMove { x: 1, y: 1 }, Some(M), &mut notice, Instant::now());
        assert_eq!(sink.monitors, vec![M]);
    }
}
