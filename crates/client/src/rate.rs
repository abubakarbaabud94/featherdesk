//! Bitrate that follows the path: the capture loop counts the frames it
//! had to drop each second (the send queue was full, so the link is slower
//! than the video) and steps the encoder bitrate down; after a few seconds
//! without drops it steps back up. Over a TCP relay this keeps video lag at
//! a few frames instead of growing.

/// Today's fixed rate, and the ceiling.
pub const MAX_BPS: u32 = 4_000_000;
/// Below this the picture is not worth having.
pub const MIN_BPS: u32 = 1_000_000;
/// Seconds without a dropped frame before stepping up.
const CLEAN_SECONDS: u32 = 5;

pub struct RateControl {
    bps: u32,
    clean: u32,
}

impl RateControl {
    pub fn new(start: u32) -> RateControl {
        RateControl { bps: start.clamp(MIN_BPS, MAX_BPS), clean: 0 }
    }

    /// One second's counts: frames sent and frames dropped. Returns the new
    /// bitrate when it changes. 10 % or more dropped cuts the rate to 70 %;
    /// five seconds of frames with no drop raise it by 10 %. A still screen
    /// (nothing sent) says nothing about the link.
    /// The bitrate now, in bits per second.
    pub fn bps(&self) -> u32 {
        self.bps
    }

    pub fn on_second(&mut self, sent: u32, dropped: u32) -> Option<u32> {
        let new = if dropped > 0 && dropped * 10 >= sent + dropped {
            self.clean = 0;
            (self.bps as u64 * 7 / 10) as u32
        } else if dropped > 0 {
            self.clean = 0;
            self.bps
        } else if sent > 0 {
            self.clean += 1;
            if self.clean < CLEAN_SECONDS {
                return None;
            }
            self.clean = 0;
            (self.bps as u64 * 11 / 10) as u32
        } else {
            return None;
        }
        .clamp(MIN_BPS, MAX_BPS);
        if new == self.bps {
            return None;
        }
        self.bps = new;
        Some(new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_cut_bitrate() {
        let mut r = RateControl::new(MAX_BPS);
        assert_eq!(r.on_second(20, 10), Some(2_800_000));
    }

    #[test]
    fn floor_holds() {
        let mut r = RateControl::new(MAX_BPS);
        let mut last = MAX_BPS;
        for _ in 0..10 {
            if let Some(b) = r.on_second(10, 10) {
                last = b;
            }
        }
        assert_eq!(last, MIN_BPS);
        assert_eq!(r.on_second(10, 10), None);
    }

    #[test]
    fn five_clean_seconds_raise() {
        let mut r = RateControl::new(2_000_000);
        for _ in 0..4 {
            assert_eq!(r.on_second(30, 0), None);
        }
        assert_eq!(r.on_second(30, 0), Some(2_200_000));
    }

    #[test]
    fn few_drops_keep_rate() {
        let mut r = RateControl::new(2_000_000);
        assert_eq!(r.on_second(95, 5), None);
    }

    #[test]
    fn never_above_max() {
        let mut r = RateControl::new(MAX_BPS);
        for _ in 0..20 {
            assert_eq!(r.on_second(30, 0), None);
        }
    }

    #[test]
    fn still_screen_is_not_a_clean_second() {
        let mut r = RateControl::new(2_000_000);
        for _ in 0..10 {
            assert_eq!(r.on_second(0, 0), None);
        }
    }
}
