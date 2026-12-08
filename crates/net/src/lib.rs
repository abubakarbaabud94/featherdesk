//! featherdesk transport: QUIC sessions where the controller pins the client's
//! self-signed certificate by SHA-256 fingerprint.

mod framed;
mod identity;
mod pake;
mod secret;
mod session;
mod signal;
mod verify;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

pub use identity::{BadFingerprint, Fingerprint, Identity};
pub use pake::{ClientPending, ControllerPake, PakeError, PakeKeys, client_respond};
pub use secret::{BadSecret, Secret};
pub use session::Session;
pub use signal::{SignalIncoming, SignalLink, SignalListener, connect_signal};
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
    endpoint: quinn::Endpoint,
}

impl Listener {
    pub fn bind(addr: SocketAddr, id: &Identity) -> Result<Listener, NetError> {
        Ok(Listener { endpoint: server_endpoint(addr, id, ALPN)? })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.endpoint.local_addr().expect("bound endpoint has an address")
    }

    /// Waits for a controller that knows `secret`. Connections that fail the
    /// handshake, or do not send the secret within 5 s, are closed and the
    /// wait goes on.
    pub async fn accept_authorized(&self, secret: &Secret) -> Result<Session, NetError> {
        loop {
            let session = match self.accept().await {
                Ok(s) => s,
                Err(NetError::Closed(r)) if r == LISTENER_CLOSED => return Err(NetError::Closed(r)),
                Err(e) => {
                    log::warn!("refused a connection: {e}");
                    continue;
                }
            };
            match tokio::time::timeout(AUTH_WAIT, session.recv()).await {
                Ok(Ok(Some(featherdesk_proto::Message::Auth { secret: s }))) if secret.matches(&s) => return Ok(session),
                _ => {
                    log::warn!("refused a controller without the session secret");
                    session.close("not authorized");
                }
            }
        }
    }

    pub async fn accept(&self) -> Result<Session, NetError> {
        let incoming = self.endpoint.accept().await.ok_or_else(|| NetError::Closed(LISTENER_CLOSED.into()))?;
        let conn = incoming.await.map_err(session::conn_err)?;
        Session::accept(self.endpoint.clone(), conn).await
    }
}

/// The controller side: connects to a client whose certificate has fingerprint `expected`.
pub async fn connect(addr: SocketAddr, expected: Fingerprint) -> Result<Session, NetError> {
    let (endpoint, conn) = client_connect(addr, expected, ALPN).await?;
    Session::open(endpoint, conn).await
}

/// A QUIC endpoint presenting `id`'s certificate and accepting only `alpn`.
pub(crate) fn server_endpoint(addr: SocketAddr, id: &Identity, alpn: &[u8]) -> Result<quinn::Endpoint, NetError> {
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
    quinn::Endpoint::server(cfg, addr).map_err(other)
}

/// Connects to `addr`, pinning its certificate to `expected`, speaking `alpn`.
pub(crate) async fn client_connect(
    addr: SocketAddr,
    expected: Fingerprint,
    alpn: &[u8],
) -> Result<(quinn::Endpoint, quinn::Connection), NetError> {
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

    let bind: SocketAddr = if addr.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" }.parse().unwrap();
    let mut endpoint = quinn::Endpoint::client(bind).map_err(other)?;
    endpoint.set_default_client_config(cfg);
    let connecting = endpoint.connect(addr, "featherdesk").map_err(other)?;
    match connecting.await {
        Ok(c) => Ok((endpoint, c)),
        Err(_) if mismatched.load(Ordering::SeqCst) => Err(NetError::FingerprintMismatch),
        Err(e) => Err(session::conn_err(e)),
    }
}
