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
    /// Last captured picture, re-encoded when a keyframe is wanted but the screen is still.
    last: Option<C::Frame>,
    next_seq: u64,
    keyframe_pending: bool,
    config_pending: bool,
}

impl<C: Capturer, E: Encoder<Input = C::Frame>> Pipeline<C, E>
where
    C::Frame: Clone,
{
    pub fn new(capturer: C, encoder: E) -> Self {
        Pipeline { capturer, encoder, last: None, next_seq: 0, keyframe_pending: true, config_pending: true }
    }

    /// The capturer, e.g. to read where the monitor is after a `Config`.
    pub fn capturer(&self) -> &C {
        &self.capturer
    }

    /// The encoder, e.g. to change its bitrate.
    pub fn encoder_mut(&mut self) -> &mut E {
        &mut self.encoder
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
            CaptureEvent::Timeout => {
                // Output an async encoder finished late comes first.
                if let Some(e) = self.encoder.poll()? {
                    return Ok(Some(self.emit(e)));
                }
                // A keyframe was asked for but nothing changed: re-send the last picture.
                match self.last.clone() {
                    Some(f) if self.keyframe_pending => self.encode(&f, ts_us),
                    _ => Ok(None),
                }
            }
            CaptureEvent::Reset(size) => {
                self.encoder.reconfigure(size)?;
                self.keyframe_pending = true;
                self.last = None;
                Ok(Some(PipelineOut::Config(size)))
            }
            CaptureEvent::Frame(f) => {
                let out = self.encode(&f, ts_us);
                self.last = Some(f);
                out
            }
        }
    }

    fn encode(&mut self, f: &C::Frame, ts_us: u64) -> Result<Option<PipelineOut>, PlatformError> {
        let force = std::mem::take(&mut self.keyframe_pending);
        Ok(self.encoder.encode(f, ts_us, force)?.map(|e| self.emit(e)))
    }

    fn emit(&mut self, e: featherdesk_platform::EncodedFrame) -> PipelineOut {
        let seq = self.next_seq;
        self.next_seq += 1;
        PipelineOut::Frame(VideoFrame { seq, ts_us: e.ts_us, keyframe: e.keyframe, data: e.data })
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
        /// When set, output is only available from `poll` (a late async encoder).
        lag: bool,
        late: VecDeque<EncodedFrame>,
    }

    impl Encoder for FakeEncoder {
        type Input = u32;
        fn encode(&mut self, input: &u32, ts_us: u64, force_keyframe: bool) -> Result<Option<EncodedFrame>, PlatformError> {
            self.forced.push(force_keyframe);
            let out = EncodedFrame { data: vec![*input as u8], keyframe: force_keyframe, ts_us };
            if self.lag {
                self.late.push_back(out);
                return Ok(None);
            }
            Ok(Some(out))
        }
        fn poll(&mut self) -> Result<Option<EncodedFrame>, PlatformError> {
            Ok(self.late.pop_front())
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

    #[test]
    fn still_screen_keyframe_request_reencodes_last() {
        let mut p = pipeline(vec![CaptureEvent::Frame(7), CaptureEvent::Timeout]);
        p.step(10, 0).unwrap(); // Config
        frame(p.step(10, 1).unwrap()); // initial keyframe
        p.request_keyframe();
        // Nothing changes on screen, but a keyframe was asked for: re-send the last picture.
        let f = frame(p.step(10, 2).unwrap());
        assert!(f.keyframe);
        assert_eq!(f.data, vec![7]);
        assert_eq!(f.seq, 1);
        // Asked once, answered once.
        assert!(p.step(10, 3).unwrap().is_none());
    }

    #[test]
    fn late_output_drained_on_timeout() {
        let mut p = Pipeline::new(
            FakeCapturer { size: FULL, script: vec![CaptureEvent::Frame(1), CaptureEvent::Timeout].into() },
            FakeEncoder { lag: true, ..Default::default() },
        );
        p.step(10, 0).unwrap(); // Config
        assert!(p.step(10, 1).unwrap().is_none()); // encoder still busy
        let f = frame(p.step(10, 2).unwrap()); // screen still, late output arrives
        assert!(f.keyframe);
        assert_eq!(f.seq, 0);
    }
}
