//! How long to wait before trying the server again.

use std::time::Duration;

/// 1 s, 2 s, 4 s, then every 8 s.
pub fn delay(attempt: u32) -> Duration {
    Duration::from_secs(1u64 << attempt.min(3))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_delay_backs_off_and_caps() {
        let secs: Vec<u64> = (0..5).map(|a| delay(a).as_secs()).collect();
        assert_eq!(secs, [1, 2, 4, 8, 8]);
        assert_eq!(delay(1000).as_secs(), 8);
    }
}
