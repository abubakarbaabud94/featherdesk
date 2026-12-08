//! Platform-neutral traits for screen capture and video coding, plus the
//! Windows implementations. Ports to other systems add a sibling module.

mod geometry;
mod pressed;
#[cfg(windows)]
pub mod windows;

pub use geometry::{MAX_ENCODE_SIZE, Rect, Rotation, Size, encode_size, oriented, to_virtual_desk};
pub use pressed::{Injected, Tracker};

#[derive(thiserror::Error, Debug)]
pub enum PlatformError {
    #[error("display access lost")]
    AccessLost,
    #[error("no H.264 encoder available")]
    NoEncoder,
    #[error("no H.264 decoder available")]
    NoDecoder,
    #[error("{0}")]
    Os(String),
}

pub enum CaptureEvent<F> {
    Frame(F),
    Timeout,
    /// The screen changed; carries the NEW encode size.
    Reset(Size),
}

pub trait Capturer {
    type Frame;
    /// Current encode size.
    fn size(&self) -> Size;
    fn next(&mut self, timeout_ms: u32) -> Result<CaptureEvent<Self::Frame>, PlatformError>;
}

#[derive(Debug, Clone, PartialEq)]
pub struct EncodedFrame {
    pub data: Vec<u8>,
    pub keyframe: bool,
    pub ts_us: u64,
}

pub trait Encoder {
    type Input;
    fn encode(&mut self, input: &Self::Input, ts_us: u64, force_keyframe: bool)
    -> Result<Option<EncodedFrame>, PlatformError>;
    fn reconfigure(&mut self, size: Size) -> Result<(), PlatformError>;
    /// Output that became ready after `encode` returned (async encoders), if any.
    fn poll(&mut self) -> Result<Option<EncodedFrame>, PlatformError>;
}

pub trait Decoder {
    type Output;
    fn decode(&mut self, annexb: &[u8], ts_us: u64) -> Result<Option<Self::Output>, PlatformError>;
}
