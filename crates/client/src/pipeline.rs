//! Capture → encode, independent of the platform so it can be tested with fakes.

use featherdesk_platform::{CaptureEvent, Capturer, Encoder, PlatformError, Size};
use featherdesk_proto::VideoFrame;

pub enum PipelineOut {
    /// The encode size changed (or the stream starts): tell the controller.
    Config(Size),
    Frame(VideoFrame),
}

pub struct Pipeline<C: Capturer, E: Encoder<Input = C::Frame>> {
    capturer: C,
    encoder: E,
    next_seq: u64,
    keyframe_pending: bool,
    config_pending: bool,
}

impl<C: Capturer, E: Encoder<Input = C::Frame>> Pipeline<C, E> {
    pub fn new(capturer: C, encoder: E) -> Self {
        Pipeline { capturer, encoder, next_seq: 0, keyframe_pending: true, config_pending: true }
    }

    pub fn request_keyframe(&mut self) {
        self.keyframe_pending = true;
    }

    /// One capture attempt. `None` when the screen did not change or the
    /// encoder has nothing to give yet.
    pub fn step(&mut self, timeout_ms: u32, ts_us: u64) -> Result<Option<PipelineOut>, PlatformError> {
        if self.config_pending {
            self.config_pending = false;
            return Ok(Some(PipelineOut::Config(self.capturer.size())));
        }
        match self.capturer.next(timeout_ms)? {
            CaptureEvent::Timeout => Ok(None),
            CaptureEvent::Reset(size) => {
                self.encoder.reconfigure(size)?;
                self.keyframe_pending = true;
                Ok(Some(PipelineOut::Config(size)))
            }
            CaptureEvent::Frame(f) => {
                let force = std::mem::take(&mut self.keyframe_pending);
                let Some(e) = self.encoder.encode(&f, ts_us, force)? else {
                    return Ok(None);
                };
                let seq = self.next_seq;
                self.next_seq += 1;
                Ok(Some(PipelineOut::Frame(VideoFrame { seq, ts_us: e.ts_us, keyframe: e.keyframe, data: e.data })))
            }
        }
    }

    #[cfg(test)]
    fn encoder(&self) -> &E {
        &self.encoder
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use featherdesk_platform::{CaptureEvent, Capturer, EncodedFrame, Encoder, PlatformError, Size};
    use std::collections::VecDeque;

    const FULL: Size = Size { width: 1920, height: 1080 };
    const HD: Size = Size { width: 1280, height: 720 };

    struct FakeCapturer {
        size: Size,
        script: VecDeque<CaptureEvent<u32>>,
    }

    impl Capturer for FakeCapturer {
        type Frame = u32;
        fn size(&self) -> Size {
            self.size
        }
        fn next(&mut self, _timeout_ms: u32) -> Result<CaptureEvent<u32>, PlatformError> {
            let ev = self.script.pop_front().unwrap_or(CaptureEvent::Timeout);
            if let CaptureEvent::Reset(s) = ev {
                self.size = s;
            }
            Ok(ev)
        }
    }

    #[derive(Default)]
    struct FakeEncoder {
        forced: Vec<bool>,
        reconfigured: Vec<Size>,
    }

    impl Encoder for FakeEncoder {
        type Input = u32;
        fn encode(&mut self, input: &u32, ts_us: u64, force_keyframe: bool) -> Result<Option<EncodedFrame>, PlatformError> {
            self.forced.push(force_keyframe);
            Ok(Some(EncodedFrame { data: vec![*input as u8], keyframe: force_keyframe, ts_us }))
        }
        fn reconfigure(&mut self, size: Size) -> Result<(), PlatformError> {
            self.reconfigured.push(size);
            Ok(())
        }
    }

    fn pipeline(events: Vec<CaptureEvent<u32>>) -> Pipeline<FakeCapturer, FakeEncoder> {
        Pipeline::new(FakeCapturer { size: FULL, script: events.into() }, FakeEncoder::default())
    }

    fn frame(out: Option<PipelineOut>) -> featherdesk_proto::VideoFrame {
        match out {
            Some(PipelineOut::Frame(f)) => f,
            other => panic!("expected a frame, got {}", describe(&other)),
        }
    }

    fn describe(o: &Option<PipelineOut>) -> String {
        match o {
            None => "None".into(),
            Some(PipelineOut::Config(s)) => format!("Config({s:?})"),
            Some(PipelineOut::Frame(f)) => format!("Frame(seq {}, key {})", f.seq, f.keyframe),
        }
    }

    #[test]
    fn first_outputs_config_then_keyframe() {
        let mut p = pipeline(vec![CaptureEvent::Frame(1)]);
        assert!(matches!(p.step(10, 0).unwrap(), Some(PipelineOut::Config(s)) if s == FULL));
        let f = frame(p.step(10, 0).unwrap());
        assert!(f.keyframe);
        assert_eq!(f.seq, 0);
    }

    #[test]
    fn seq_increments() {
        let mut p = pipeline(vec![CaptureEvent::Frame(1), CaptureEvent::Frame(2), CaptureEvent::Frame(3)]);
        p.step(10, 0).unwrap(); // Config
        let seqs: Vec<u64> = (0..3).map(|i| frame(p.step(10, i).unwrap()).seq).collect();
        assert_eq!(seqs, vec![0, 1, 2]);
    }

    #[test]
    fn reset_reconfigures_and_forces_keyframe() {
        let mut p = pipeline(vec![
            CaptureEvent::Frame(1),
            CaptureEvent::Frame(2),
            CaptureEvent::Reset(HD),
            CaptureEvent::Frame(3),
        ]);
        p.step(10, 0).unwrap(); // Config
        assert!(frame(p.step(10, 1).unwrap()).keyframe); // first keyframe
        assert!(!frame(p.step(10, 2).unwrap()).keyframe);
        assert!(matches!(p.step(10, 3).unwrap(), Some(PipelineOut::Config(s)) if s == HD));
        assert!(frame(p.step(10, 4).unwrap()).keyframe);
        assert_eq!(p.encoder().reconfigured, vec![HD]);
    }

    #[test]
    fn timeout_yields_none() {
        let mut p = pipeline(vec![CaptureEvent::Timeout]);
        p.step(10, 0).unwrap(); // Config
        assert!(p.step(10, 1).unwrap().is_none());
    }

    #[test]
    fn request_keyframe_applies_once() {
        let mut p = pipeline((1..=4).map(CaptureEvent::Frame).collect());
        p.step(10, 0).unwrap(); // Config
        frame(p.step(10, 1).unwrap()); // initial keyframe
        assert!(!frame(p.step(10, 2).unwrap()).keyframe);
        p.request_keyframe();
        assert!(frame(p.step(10, 3).unwrap()).keyframe);
        assert!(!frame(p.step(10, 4).unwrap()).keyframe);
    }
}
