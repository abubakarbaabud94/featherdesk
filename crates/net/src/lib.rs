//! featherdesk transport over iroh: every app and the server are iroh
//! endpoints, named and pinned by their IDs. Sessions go direct when hole
//! punching works and through a relay otherwise; relays see only ciphertext.

pub mod builtin;
mod framed;
mod node;
mod pake;
mod secret;
mod session;
mod signal;

use std::time::Duration;

pub use iroh::{EndpointAddr, EndpointId, RelayUrl, SecretKey};
pub use node::{ADDR_WAIT, BadTarget, NetConfig, Node, Relays, SESSION_WAIT, Target, decode_addr, encode_addr};
pub use pake::{ClientPending, ControllerPake, PakeError, PakeKeys, client_respond};
pub use secret::{BadSecret, Secret};
pub use session::{Path, Session};
pub use signal::{SIGNAL_WAIT, SignalIncoming, SignalLink, SignalListener};
#[doc(hidden)]
pub use signal::{SilentPeer, connect_silent};

/// ALPN of sessions (controller → client).
/// Log filter for the binaries: info, but iroh and its QUIC stack only at
/// warn (at info they log every packet). `RUST_LOG` is layered on top, so it
/// can still turn them up by name.
pub const LOG_FILTER: &str = "info,iroh=warn,iroh_relay=warn,noq=warn,noq_proto=warn,tracing=warn";

pub const ALPN: &[u8] = b"featherdesk/2";
/// ALPN of the app ↔ server signal link; a session cannot open on it.
pub const SIGNAL_ALPN: &[u8] = b"featherdesk-signal/2";
/// Video frames a sender may have unread by the peer; more makes `send_frame` wait.
pub const MAX_FRAMES_IN_FLIGHT: u32 = 2;
const IDLE_TIMEOUT: Duration = Duration::from_secs(10);
const KEEP_ALIVE: Duration = Duration::from_secs(3);

#[derive(thiserror::Error, Debug)]
pub enum NetError {
    /// The peer is not the one expected (another iroh ID).
    #[error("not the expected peer")]
    WrongPeer,
    #[error("protocol version mismatch: ours {ours}, theirs {theirs}")]
    VersionMismatch { ours: u16, theirs: u16 },
    #[error("peer closed: {0}")]
    Closed(String),
    #[error("timed out")]
    Timeout,
    #[error(transparent)]
    Proto(#[from] featherdesk_proto::ProtoError),
    #[error("{0}")]
    Other(String),
}

/// QUIC settings for every connection.
fn transport() -> iroh::endpoint::QuicTransportConfig {
    use iroh::endpoint::{IdleTimeout, QuicTransportConfig, VarInt};
    QuicTransportConfig::builder()
        .max_idle_timeout(Some(IdleTimeout::try_from(IDLE_TIMEOUT).expect("10 s fits")))
        .keep_alive_interval(KEEP_ALIVE)
        // Backpressure: the peer may have only this many frame streams open towards us,
        // so a slow link makes `send_frame` wait (and the sender drop frames) instead of
        // queueing seconds of video in send buffers.
        .max_concurrent_uni_streams(VarInt::from_u32(MAX_FRAMES_IN_FLIGHT))
        .build()
}

pub(crate) fn other(e: impl std::fmt::Display) -> NetError {
    NetError::Other(e.to_string())
}

pub(crate) const LISTENER_CLOSED: &str = "listener closed";
/// How long a new session connection has to send the session secret.
const AUTH_WAIT: Duration = Duration::from_secs(5);
