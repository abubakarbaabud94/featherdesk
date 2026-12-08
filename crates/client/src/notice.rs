//! Telling the controller its input is blocked, without flooding it.

use std::time::{Duration, Instant};

/// Says yes at most once per `every`.
pub struct BlockNotice {
    every: Duration,
    last: Option<Instant>,
}

impl BlockNotice {
    pub fn new(every: Duration) -> BlockNotice {
        BlockNotice { every, last: None }
    }

    pub fn should_send(&mut self, now: Instant) -> bool {
        if self.last.is_some_and(|t| now.saturating_duration_since(t) <= self.every) {
            return false;
        }
        self.last = Some(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_notice_rate_limited() {
        let t0 = Instant::now();
        let mut n = BlockNotice::new(Duration::from_secs(1));
        assert!(n.should_send(t0));
        assert!(!n.should_send(t0 + Duration::from_millis(500)));
        assert!(n.should_send(t0 + Duration::from_millis(1001)));
    }
}
