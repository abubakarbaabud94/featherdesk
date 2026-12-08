//! What the controller is holding down on this PC, so it can all be let go
//! when the session ends or the controller asks, even if Windows refused a
//! release at first (an elevated window or the secure desktop came to the front).

use std::time::{Duration, Instant};

use featherdesk_proto::{InputEvent, MouseButton};

/// What happened to one injected event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Injected {
    Done,
    /// Windows refused it: an elevated window or the secure desktop is in front.
    Blocked,
    /// A mouse event before the monitor is known.
    Ignored,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Held {
    Key { scan: u16, extended: bool },
    Button(MouseButton),
}

impl Held {
    fn of(ev: &InputEvent) -> Option<(Held, bool)> {
        match *ev {
            InputEvent::Key { scan, extended, down } => Some((Held::Key { scan, extended }, down)),
            InputEvent::MouseButton { button, down } => Some((Held::Button(button), down)),
            _ => None,
        }
    }

    fn release(self) -> InputEvent {
        match self {
            Held::Key { scan, extended } => InputEvent::Key { scan, extended, down: false },
            Held::Button(button) => InputEvent::MouseButton { button, down: false },
        }
    }
}

/// Injects through a send function (SendInput, or a fake in tests) and keeps
/// track of what Windows really has down.
#[derive(Default)]
pub struct Tracker {
    /// Down in Windows, in press order.
    held: Vec<Held>,
    /// Released by the controller but refused by Windows: retried before the
    /// next event and at the end.
    owed: Vec<Held>,
}

impl Tracker {
    pub fn new() -> Tracker {
        Tracker::default()
    }

    /// Sends `ev` (after retrying refused releases). `ReleaseAll` lets go of
    /// everything held.
    pub fn inject(&mut self, ev: &InputEvent, send: &mut impl FnMut(&InputEvent) -> Injected) -> Injected {
        self.retry_owed(send);
        if *ev == InputEvent::ReleaseAll {
            return if self.release_all(send) { Injected::Done } else { Injected::Blocked };
        }
        let r = send(ev);
        if let Some((h, down)) = Held::of(ev) {
            match (down, r == Injected::Done) {
                (true, true) => {
                    self.held.retain(|x| *x != h);
                    self.held.push(h);
                }
                (true, false) => {} // Windows never saw the press
                (false, true) => self.forget(h),
                (false, false) => {
                    if self.held.contains(&h) && !self.owed.contains(&h) {
                        self.owed.push(h);
                    }
                }
            }
        }
        r
    }

    /// One attempt to release everything held, last pressed first.
    /// True when nothing is held afterwards.
    pub fn release_all(&mut self, send: &mut impl FnMut(&InputEvent) -> Injected) -> bool {
        for h in self.held.clone().into_iter().rev() {
            if send(&h.release()) == Injected::Done {
                self.forget(h);
            }
        }
        self.held.is_empty()
    }

    /// Like `release_all`, retried every `every` for up to `total`.
    pub fn release_all_within(
        &mut self,
        total: Duration,
        every: Duration,
        send: &mut impl FnMut(&InputEvent) -> Injected,
    ) -> bool {
        let end = Instant::now() + total;
        loop {
            if self.release_all(send) {
                return true;
            }
            if Instant::now() + every > end {
                log::warn!("could not release {} held key(s)/button(s)", self.held.len());
                return false;
            }
            std::thread::sleep(every);
        }
    }

    fn retry_owed(&mut self, send: &mut impl FnMut(&InputEvent) -> Injected) {
        for h in self.owed.clone() {
            if send(&h.release()) == Injected::Done {
                self.forget(h);
            }
        }
    }

    fn forget(&mut self, h: Held) {
        self.held.retain(|x| *x != h);
        self.owed.retain(|x| *x != h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::time::Duration;

    fn key(scan: u16, down: bool) -> InputEvent {
        InputEvent::Key { scan, extended: false, down }
    }

    /// A fake SendInput: answers from `script` (Done when empty), logs what was sent.
    struct Fake {
        script: RefCell<VecDeque<Injected>>,
        sent: RefCell<Vec<InputEvent>>,
        always: Option<Injected>,
    }

    impl Fake {
        fn new(script: &[Injected]) -> Fake {
            Fake { script: RefCell::new(script.iter().copied().collect()), sent: RefCell::new(vec![]), always: None }
        }
        fn send(&self, ev: &InputEvent) -> Injected {
            self.sent.borrow_mut().push(*ev);
            self.always.unwrap_or_else(|| self.script.borrow_mut().pop_front().unwrap_or(Injected::Done))
        }
    }

    #[test]
    fn injector_releases_everything_it_pressed() {
        let fake = Fake::new(&[]);
        let mut t = Tracker::new();
        let send = &mut |e: &InputEvent| fake.send(e);
        t.inject(&key(0x1D, true), send);
        t.inject(&key(0x2A, true), send);
        t.inject(&InputEvent::MouseButton { button: MouseButton::Left, down: true }, send);
        t.inject(&key(0x2A, false), send);
        fake.sent.borrow_mut().clear();
        assert!(t.release_all(send));
        assert_eq!(
            *fake.sent.borrow(),
            vec![InputEvent::MouseButton { button: MouseButton::Left, down: false }, key(0x1D, false)]
        );
        assert!(t.release_all(send));
        assert_eq!(fake.sent.borrow().len(), 2, "nothing left to release");
    }

    #[test]
    fn release_all_event_releases_held_keys() {
        let fake = Fake::new(&[]);
        let mut t = Tracker::new();
        let send = &mut |e: &InputEvent| fake.send(e);
        t.inject(&key(0x1D, true), send);
        t.inject(&InputEvent::ReleaseAll, send);
        assert_eq!(*fake.sent.borrow(), vec![key(0x1D, true), key(0x1D, false)]);
    }

    /// Review #1: the press went through, then an elevated window came to the
    /// front and refused the release. The key must not be forgotten.
    #[test]
    fn refused_release_is_retried_on_next_input() {
        let fake = Fake::new(&[Injected::Done, Injected::Blocked]);
        let mut t = Tracker::new();
        let send = &mut |e: &InputEvent| fake.send(e);
        t.inject(&key(0x1D, true), send);
        assert_eq!(t.inject(&key(0x1D, false), send), Injected::Blocked);
        let mv = InputEvent::MouseMove { x: 1, y: 1 };
        t.inject(&mv, send);
        assert_eq!(*fake.sent.borrow(), vec![key(0x1D, true), key(0x1D, false), key(0x1D, false), mv]);
        assert!(t.release_all(send), "nothing held any more");
    }

    #[test]
    fn refused_press_is_not_held() {
        let fake = Fake::new(&[Injected::Blocked]);
        let mut t = Tracker::new();
        let send = &mut |e: &InputEvent| fake.send(e);
        t.inject(&key(0x1D, true), send);
        assert!(t.release_all(send));
        assert_eq!(fake.sent.borrow().len(), 1, "no release for a press Windows refused");
    }

    #[test]
    fn release_all_within_retries_until_accepted() {
        let fake = Fake::new(&[Injected::Done, Injected::Blocked, Injected::Blocked]);
        let mut t = Tracker::new();
        let send = &mut |e: &InputEvent| fake.send(e);
        t.inject(&key(0x2A, true), send);
        assert!(t.release_all_within(Duration::from_secs(1), Duration::from_millis(1), send));
        assert_eq!(fake.sent.borrow().len(), 4, "press + 2 refused + 1 accepted release");
    }

    #[test]
    fn release_all_within_gives_up() {
        let mut fake = Fake::new(&[]);
        fake.always = Some(Injected::Done);
        let mut t = Tracker::new();
        t.inject(&key(0x2A, true), &mut |e: &InputEvent| fake.send(e));
        fake.always = Some(Injected::Blocked);
        let start = std::time::Instant::now();
        assert!(!t.release_all_within(Duration::from_millis(30), Duration::from_millis(5), &mut |e: &InputEvent| fake.send(e)));
        assert!(start.elapsed() < Duration::from_millis(500));
    }
}
