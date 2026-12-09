//! Messages between the apps and the featherdesk server, on the signal link.
//! The server forwards PAKE messages but never learns the code's secret part.

use std::net::SocketAddr;

use serde::{Deserialize, Serialize};

pub const SIGNAL_VERSION: u16 = 3;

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

/// Lets one side of a session use the server's UDP relay: the relay listens on
/// the server's IP (the one the app already uses) at `port`.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelayTicket {
    pub port: u16,
    pub token: [u8; 16],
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
    PakeReply { req: u64, pake: Vec<u8>, confirm: [u8; 32], fingerprint: [u8; 32] },
    /// The controller's confirmation was wrong: drop this request.
    Abandon { req: u64 },
    Answer { req: u64, allow: bool, addrs: Vec<SocketAddr> },
    Report { req: u64 },
    SessionOver { req: u64 },

    // Server → client.
    Registered { id: u32 },
    Request { req: u64, pake: Vec<u8>, controller: Profile },
    PakeConfirm { req: u64, confirm: [u8; 32] },
    Cancelled { req: u64 },
    /// After Allow: the controller's candidates to punch towards, and this
    /// client's relay ticket.
    Punch { req: u64, addrs: Vec<SocketAddr>, relay: Option<RelayTicket> },

    // Controller → server.
    Resume { token: [u8; 32] },
    StartLogin,
    /// `addrs`: the controller's local candidates.
    Connect { id: u32, pake: Vec<u8>, addrs: Vec<SocketAddr> },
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
    ClientPake { pake: Vec<u8>, confirm: [u8; 32], fingerprint: [u8; 32] },
    Allowed { addrs: Vec<SocketAddr>, relay: Option<RelayTicket> },
    Denied,
    Gone { reason: GoneReason },
}
