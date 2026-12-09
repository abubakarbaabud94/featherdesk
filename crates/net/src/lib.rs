//! featherdesk transport: QUIC sessions where the controller pins the client's
//! self-signed certificate by SHA-256 fingerprint.

mod framed;
mod identity;
mod pake;
mod peer;
mod secret;
mod session;
mod signal;
mod tunnel;
mod verify;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

pub use identity::{BadFingerprint, Fingerprint, Identity};
pub use pake::{ClientPending, ControllerPake, PakeError, PakeKeys, client_respond};
pub use peer::Peer;
pub use secret::{BadSecret, Secret};
pub use session::Session;
pub use signal::{SignalIncoming, SignalLink, SignalListener, connect_signal};
pub use tunnel::{TCP_ALPN, TUNNEL_WAIT, TunnelAcceptor, TunnelRead, TunnelWrite, UDP_WAIT, tunnel_connect};
#[doc(hidden)]
pub use signal::{SilentPeer, connect_silent};

pub const ALPN: &[u8] = b"featherdesk/1";
/// ALPN of the app ↔ server signal link; a session cannot open on it.
pub const SIGNAL_ALPN: &[u8] = b"featherdesk-signal/1";
/// Video frames a sender may have unread by the peer; more makes `send_frame` wait.
pub const MAX_FRAMES_IN_FLIGHT: u32 = 2;
const IDLE_TIMEOUT: Duration = Duration::from_secs(10);
const KEEP_ALIVE: Duration = Duration::from_secs(3);

#[derive(thiserror::Error, Debug)]
pub enum NetError {
    #[error("certificate fingerprint mismatch")]
    FingerprintMismatch,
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

// ring instead of aws-lc-rs: no C/CMake/NASM build chain and a smaller binary.
// Post-quantum key exchange is not needed for v1.
#[allow(deprecated)]
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn transport() -> Arc<quinn::TransportConfig> {
    let mut t = quinn::TransportConfig::default();
    t.max_idle_timeout(Some(IDLE_TIMEOUT.try_into().expect("10 s fits a VarInt")));
    t.keep_alive_interval(Some(KEEP_ALIVE));
    // Backpressure: the peer may have only this many frame streams open towards us,
    // so a slow link makes `send_frame` wait (and the sender drop frames) instead of
    // queueing seconds of video in send buffers.
    t.max_concurrent_uni_streams(MAX_FRAMES_IN_FLIGHT.into());
    // Short first guess: lost handshake packets (dropped by a NAT that is not
    // open yet while punching) are resent after ~0.3 s instead of ~1 s.
    t.initial_rtt(Duration::from_millis(100));
    Arc::new(t)
}

pub(crate) fn other(e: impl std::fmt::Display) -> NetError {
    NetError::Other(e.to_string())
}

pub(crate) const LISTENER_CLOSED: &str = "listener closed";
/// How long a new connection has to send the session secret.
const AUTH_WAIT: Duration = Duration::from_secs(5);

/// The client side: waits for a controller.
pub struct Listener {
    peer: Peer,
}

impl Listener {
    pub fn bind(addr: SocketAddr, id: &Identity) -> Result<Listener, NetError> {
        let peer = Peer::bind(addr)?;
        peer.accept_sessions(id)?;
        Ok(Listener { peer })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.peer.local_addr()
    }

    /// Waits for a controller that knows `secret`; see `Peer::accept_authorized`.
    pub async fn accept_authorized(&self, secret: &Secret) -> Result<Session, NetError> {
        self.peer.accept_authorized(secret).await
    }

    pub async fn accept(&self) -> Result<Session, NetError> {
        self.peer.accept().await
    }
}

pub(crate) fn unspecified_for(addr: SocketAddr) -> SocketAddr {
    if addr.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" }.parse().unwrap()
}

/// The controller side: connects to a client whose certificate has fingerprint `expected`.
pub async fn connect(addr: SocketAddr, expected: Fingerprint) -> Result<Session, NetError> {
    Peer::bind(unspecified_for(addr))?.connect(addr, expected).await
}

/// TLS and transport settings for accepting connections on `alpn` as `id`.
pub(crate) fn server_config(id: &Identity, alpn: &[u8]) -> Result<quinn::ServerConfig, NetError> {
    let cert = CertificateDer::from(id.cert_der.clone());
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(id.key_der.clone()));
    let mut tls = rustls::ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(other)?
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .map_err(other)?;
    tls.alpn_protocols = vec![alpn.to_vec()];
    let mut cfg = quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls).map_err(other)?));
    cfg.transport_config(transport());
    Ok(cfg)
}

/// A QUIC endpoint presenting `id`'s certificate and accepting only `alpn`.
pub(crate) fn server_endpoint(addr: SocketAddr, id: &Identity, alpn: &[u8]) -> Result<quinn::Endpoint, NetError> {
    quinn::Endpoint::server(server_config(id, alpn)?, addr).map_err(other)
}

/// Connects from `endpoint` to `addr`, pinning its certificate to `expected`, speaking `alpn`.
pub(crate) async fn client_connect(
    endpoint: &quinn::Endpoint,
    addr: SocketAddr,
    expected: Fingerprint,
    alpn: &[u8],
) -> Result<quinn::Connection, NetError> {
    let verifier = Arc::new(verify::PinnedVerifier::new(expected, provider()));
    let mismatched = verifier.mismatched.clone();
    let mut tls = rustls::ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(other)?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    tls.alpn_protocols = vec![alpn.to_vec()];
    let mut cfg = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls).map_err(other)?));
    cfg.transport_config(transport());

    let connecting = endpoint.connect_with(cfg, addr, "featherdesk").map_err(other)?;
    match connecting.await {
        Ok(c) => Ok(c),
        Err(_) if mismatched.load(Ordering::SeqCst) => Err(NetError::FingerprintMismatch),
        Err(e) => Err(session::conn_err(e)),
    }
}
