//! Decides which received frames to decode. H.264 P-frames only make sense
//! after the frame before them, so after a gap we wait for a keyframe.

use featherdesk_proto::VideoFrame;

#[derive(Debug, PartialEq)]
pub enum GateDecision {
    Decode,
    Drop,
    /// Drop, and ask the client for a keyframe (said once per wait).
    DropAndRequestKeyframe,
}

pub struct FrameGate {
    last: Option<u64>,
    waiting: bool,
    requested: bool,
}

impl FrameGate {
    pub fn new() -> FrameGate {
        FrameGate { last: None, waiting: true, requested: false }
    }

    pub fn accept(&mut self, f: &VideoFrame) -> GateDecision {
        let newer = self.last.is_none_or(|l| f.seq > l);
        if !newer {
            return GateDecision::Drop;
        }
        let next_in_line = self.last.is_some_and(|l| f.seq == l + 1);
        if f.keyframe || (!self.waiting && next_in_line) {
            self.last = Some(f.seq);
            self.waiting = false;
            self.requested = false;
            return GateDecision::Decode;
        }
        self.waiting = true;
        if self.requested {
            GateDecision::Drop
        } else {
            self.requested = true;
            GateDecision::DropAndRequestKeyframe
        }
    }

    /// Ask for a keyframe again on the next dropped frame (the caller's
    /// 500 ms retry timer calls this while still waiting).
    pub fn retry_request(&mut self) {
        self.requested = false;
    }

    pub fn waiting(&self) -> bool {
        self.waiting
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use featherdesk_proto::VideoFrame;

    fn f(seq: u64, keyframe: bool) -> VideoFrame {
        VideoFrame { seq, ts_us: seq * 33_333, keyframe, data: vec![] }
    }

    fn decoded_up_to_5() -> FrameGate {
        let mut g = FrameGate::new();
        assert_eq!(g.accept(&f(5, true)), GateDecision::Decode);
        g
    }

    #[test]
    fn waits_for_first_keyframe() {
        let mut g = FrameGate::new();
        assert_eq!(g.accept(&f(0, false)), GateDecision::DropAndRequestKeyframe);
        assert_eq!(g.accept(&f(1, false)), GateDecision::Drop);
        assert_eq!(g.accept(&f(2, true)), GateDecision::Decode);
        assert_eq!(g.accept(&f(3, false)), GateDecision::Decode);
    }

    #[test]
    fn stale_dropped() {
        let mut g = decoded_up_to_5();
        assert_eq!(g.accept(&f(4, false)), GateDecision::Drop);
        assert_eq!(g.accept(&f(5, false)), GateDecision::Drop);
    }

    #[test]
    fn gap_requests_keyframe() {
        let mut g = decoded_up_to_5();
        assert_eq!(g.accept(&f(7, false)), GateDecision::DropAndRequestKeyframe);
        assert_eq!(g.accept(&f(8, false)), GateDecision::Drop);
        assert_eq!(g.accept(&f(9, true)), GateDecision::Decode);
    }

    #[test]
    fn keyframe_after_gap_ok() {
        let mut g = decoded_up_to_5();
        assert_eq!(g.accept(&f(9, true)), GateDecision::Decode);
    }
}
