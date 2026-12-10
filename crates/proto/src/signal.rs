//! Messages between the apps and the featherdesk server, on the signal link.
//! The server forwards PAKE messages but never learns the code's secret part.

use serde::{Deserialize, Serialize};

pub const SIGNAL_VERSION: u16 = 4;

/// Who is asking to connect, as the server verified it with GitHub.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Profile {
    pub github_id: u64,
    pub login: String,
    pub name: Option<String>,
    pub account_age_days: u32,
    /// Small PNG (about 64×64); empty when unavailable.
    pub avatar_png: Vec<u8>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoneReason {
    /// The client closed featherdesk or lost its server link.
    Closed,
    /// The PAKE failed on the client's side.
    WrongCode,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum Signal {
    // Both ways.
    Hello { version: u16 },
    Error { reason: String },

    // Client → server.
    /// Asks for a new ID (first, and again after every session or failed attempt).
    Register,
    /// `commit`: binds the client's session ID without revealing it (see `PakeKeys::check_client`).
    PakeReply { req: u64, pake: Vec<u8>, confirm: [u8; 32], commit: [u8; 32] },
    /// The controller's confirmation was wrong: drop this request.
    Abandon { req: u64 },
    /// `addr`: on Allow, the client's session address (`encode_addr`); empty on Deny.
    Answer { req: u64, allow: bool, addr: Vec<u8> },
    Report { req: u64 },
    SessionOver { req: u64 },

    // Server → client.
    Registered { id: u32 },
    /// `controller_id`: the iroh ID the controller dials from, as the server saw it.
    Request { req: u64, pake: Vec<u8>, controller: Profile, controller_id: [u8; 32] },
    PakeConfirm { req: u64, confirm: [u8; 32] },
    Cancelled { req: u64 },

    // Controller → server.
    Resume { token: [u8; 32] },
    StartLogin,
    Connect { id: u32, pake: Vec<u8> },
    ControllerConfirm { confirm: [u8; 32] },
    Cancel,

    // Server → controller.
    LoginCode { user_code: String, verification_uri: String, expires_in_s: u32 },
    LoggedIn { token: [u8; 32], profile: Profile },
    LoginRequired,
    LoginFailed { reason: String },
    NoSuchCode,
    Busy,
    /// The server will not pass this request on (a limit, or a blocked account).
    Refused { reason: String },
    ClientPake { pake: Vec<u8>, confirm: [u8; 32], commit: [u8; 32] },
    /// The client's session address (`encode_addr`), sent only after Allow.
    Allowed { addr: Vec<u8> },
    Denied,
    Gone { reason: GoneReason },
}
