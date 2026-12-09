//! Telling the controller its input is blocked, without flooding it.

use std::time::{Duration, Instant};

use crate::text::{Lang, session_error};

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

/// What to tell the client user when the session thread ends: nothing after a
/// clean end, the error otherwise (the console may be gone, e.g. in the
/// elevated copy, so stderr alone is not enough).
pub fn end_notice(lang: Lang, result: &anyhow::Result<()>) -> Option<String> {
    result.as_ref().err().map(|e| session_error(lang, &format!("{e:#}")))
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

#[cfg(test)]
mod end_tests {
    use super::*;

    #[test]
    fn failed_session_is_shown_to_the_user() {
        let err: anyhow::Result<()> = Err(anyhow::anyhow!("address in use").context("cannot listen"));
        assert_eq!(end_notice(Lang::En, &err).as_deref(), Some("The session ended with an error:\ncannot listen: address in use"));
    }

    #[test]
    fn clean_end_shows_nothing() {
        assert_eq!(end_notice(Lang::En, &Ok(())), None);
    }
}
