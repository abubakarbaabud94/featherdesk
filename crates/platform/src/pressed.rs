//! What the controller is holding down on this PC, so it can all be let go
//! when the session ends or the controller asks.

use featherdesk_proto::{InputEvent, MouseButton};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Held {
    Key { scan: u16, extended: bool },
    Button(MouseButton),
}

/// Keys and mouse buttons currently down, in the order they were pressed.
#[derive(Default)]
pub struct Pressed {
    held: Vec<Held>,
}

impl Pressed {
    pub fn new() -> Pressed {
        Pressed::default()
    }

    /// Notes a key or button going down or up; other events are ignored.
    pub fn record(&mut self, ev: &InputEvent) {
        let (h, down) = match *ev {
            InputEvent::Key { scan, extended, down } => (Held::Key { scan, extended }, down),
            InputEvent::MouseButton { button, down } => (Held::Button(button), down),
            _ => return,
        };
        self.held.retain(|x| *x != h);
        if down {
            self.held.push(h);
        }
    }

    /// The events that let go of everything still down, last pressed first.
    /// Forgets them: a second call returns nothing.
    pub fn release_events(&mut self) -> Vec<InputEvent> {
        self.held
            .drain(..)
            .rev()
            .map(|h| match h {
                Held::Key { scan, extended } => InputEvent::Key { scan, extended, down: false },
                Held::Button(button) => InputEvent::MouseButton { button, down: false },
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use featherdesk_proto::MouseButton;

    fn key(scan: u16, down: bool) -> InputEvent {
        InputEvent::Key { scan, extended: false, down }
    }

    #[test]
    fn injector_releases_everything_it_pressed() {
        let mut p = Pressed::new();
        p.record(&key(0x1D, true));
        p.record(&key(0x2A, true));
        p.record(&InputEvent::MouseButton { button: MouseButton::Left, down: true });
        p.record(&key(0x2A, false));
        assert_eq!(
            p.release_events(),
            vec![InputEvent::MouseButton { button: MouseButton::Left, down: false }, key(0x1D, false)]
        );
        assert_eq!(p.release_events(), vec![]);
    }

    #[test]
    fn release_all_event_is_not_recorded() {
        let mut p = Pressed::new();
        p.record(&key(0x1D, true));
        p.record(&InputEvent::ReleaseAll);
        assert_eq!(p.release_events(), vec![key(0x1D, false)]);
    }
}
