//! featherdesk wire protocol: control messages and video frames.
//!
//! Control messages travel on one QUIC bi-stream, each prefixed with a
//! little-endian `u32` length. A video frame fills one QUIC uni-stream on its
//! own, so it carries no prefix.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

mod code;
mod relay;
mod signal;

pub use code::*;
pub use relay::*;
pub use signal::*;

pub const PROTOCOL_VERSION: u16 = 4;
pub const MAX_MESSAGE_LEN: usize = 8 * 1024 * 1024;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum Message {
    Hello { version: u16 },
    /// Video is always H.264 Annex-B in v1.
    VideoConfig { width: u32, height: u32 },
    RequestKeyframe,
    Bye { reason: String },
    /// Controller → client: one mouse or keyboard event.
    Input(InputEvent),
    /// Client → controller: input was refused because an elevated window
    /// (or the secure desktop) is in front.
    InputBlocked,
    /// Client → controller: the client is relaunching as administrator and
    /// this session is about to end.
    RestartingElevated,
    /// Controller → client, first after Hello: the client's one-time secret.
    Auth { secret: [u8; 16] },
    /// Client → controller: the client's monitors, and which one is shown.
    /// Sent when the session starts and whenever capture is reopened.
    Monitors { list: Vec<MonitorInfo>, current: u8 },
    /// Controller → client: show monitor `index` of the last `Monitors` list.
    SelectMonitor { index: u8 },
}

/// One monitor of the client, in desktop pixels.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct MonitorInfo {
    pub width: u32,
    pub height: u32,
    pub primary: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    X1,
    X2,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputEvent {
    /// Position on the remote picture: 0..=65535 from the left/top edge to
    /// the right/bottom edge.
    MouseMove { x: u16, y: u16 },
    MouseButton { button: MouseButton, down: bool },
    /// Windows wheel units: 120 per notch.
    Wheel { delta: i16, horizontal: bool },
    /// Hardware scan code; `extended` is the E0 prefix (arrows, right Ctrl...).
    Key { scan: u16, extended: bool, down: bool },
    /// Release every key and button the controller is holding down.
    ReleaseAll,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct VideoFrame {
    pub seq: u64,
    pub ts_us: u64,
    pub keyframe: bool,
    pub data: Vec<u8>,
}

#[derive(thiserror::Error, Debug, PartialEq)]
pub enum ProtoError {
    #[error("incomplete")]
    Incomplete,
    #[error("message too large: {0}")]
    TooLarge(usize),
    #[error("malformed: {0}")]
    Malformed(String),
}

/// Encodes any message with a little-endian `u32` length prefix.
pub fn encode<T: Serialize>(m: &T) -> Vec<u8> {
    let body = postcard::to_allocvec(m).expect("protocol types always serialize");
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    out
}

pub fn encode_message(m: &Message) -> Vec<u8> {
    encode(m)
}

/// Decodes one length-prefixed message from the front of `buf`.
/// Returns the message and the number of bytes it occupied.
pub fn decode_message(buf: &[u8]) -> Result<(Message, usize), ProtoError> {
    decode(buf)
}

/// Decodes one length-prefixed value of any protocol type.
pub fn decode<T: DeserializeOwned>(buf: &[u8]) -> Result<(T, usize), ProtoError> {
    let Some(prefix) = buf.get(..4) else {
        return Err(ProtoError::Incomplete);
    };
    let len = u32::from_le_bytes(prefix.try_into().unwrap()) as usize;
    if len > MAX_MESSAGE_LEN {
        return Err(ProtoError::TooLarge(len));
    }
    let Some(body) = buf.get(4..4 + len) else {
        return Err(ProtoError::Incomplete);
    };
    let m = postcard::from_bytes(body).map_err(|e| ProtoError::Malformed(e.to_string()))?;
    Ok((m, 4 + len))
}

pub fn encode_frame(f: &VideoFrame) -> Vec<u8> {
    postcard::to_allocvec(f).expect("VideoFrame always serializes")
}

pub fn decode_frame(buf: &[u8]) -> Result<VideoFrame, ProtoError> {
    postcard::from_bytes(buf).map_err(|e| ProtoError::Malformed(e.to_string()))
}
