//! One UDP socket per app, for both its signal link to the server and its
//! session. The address the server sees for the link is then the NAT mapping
//! the session uses, which is what hole punching needs. Raw datagrams (punches,
//! relay binds) go out of the same socket.

use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;

use featherdesk_proto::{Message, PUNCH, bind_packet};
use tokio::task::JoinSet;

use crate::{
    ALPN, AUTH_WAIT, Fingerprint, Identity, LISTENER_CLOSED, NetError, SIGNAL_ALPN, Secret, Session, SignalLink, client_connect, other,
    server_config, session,
};

#[derive(Clone)]
pub struct Peer {
    endpoint: quinn::Endpoint,
    raw: Arc<UdpSocket>,
}

impl Peer {
    /// A socket on `addr` (use port 0). It accepts no sessions until `accept_sessions`.
    pub fn bind(addr: SocketAddr) -> Result<Peer, NetError> {
        let socket = UdpSocket::bind(addr).map_err(other)?;
        let raw = socket.try_clone().map_err(other)?;
        let endpoint = quinn::Endpoint::new(quinn::EndpointConfig::default(), None, socket, Arc::new(quinn::TokioRuntime)).map_err(other)?;
        Ok(Peer { endpoint, raw: Arc::new(raw) })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.endpoint.local_addr().expect("bound endpoint has an address")
    }

    /// Accept sessions presenting `id`; replaces any earlier identity.
    pub fn accept_sessions(&self, id: &Identity) -> Result<(), NetError> {
        self.endpoint.set_server_config(Some(server_config(id, ALPN)?));
        Ok(())
    }

    /// Accept no more sessions (incoming connections are refused). Call it
    /// when the wait for a controller ends: between sessions nobody reads
    /// the queue of incoming connections.
    pub fn stop_sessions(&self) {
        self.endpoint.set_server_config(None);
    }

    /// The signal link to the server whose certificate has fingerprint `fp`.
    pub async fn signal(&self, server: SocketAddr, fp: Fingerprint) -> Result<SignalLink, NetError> {
        let conn = client_connect(&self.endpoint, server, fp, SIGNAL_ALPN).await?;
        SignalLink::open(self.endpoint.clone(), conn).await
    }

    /// A session with the client at `addr` whose certificate has fingerprint `fp`.
    pub async fn connect(&self, addr: SocketAddr, fp: Fingerprint) -> Result<Session, NetError> {
        let conn = client_connect(&self.endpoint, addr, fp, ALPN).await?;
        Session::open(self.endpoint.clone(), conn).await
    }

    /// Next session, any controller (no secret check).
    pub async fn accept(&self) -> Result<Session, NetError> {
        let incoming = self.endpoint.accept().await.ok_or_else(|| NetError::Closed(LISTENER_CLOSED.into()))?;
        let conn = incoming.await.map_err(session::conn_err)?;
        Session::accept(self.endpoint.clone(), conn).await
    }

    /// Waits for a controller that knows `secret`. Each connection is checked
    /// in its own task (handshake, then `Auth` within 5 s), so a silent one
    /// does not hold up the next. The first to prove the secret wins; the
    /// others are closed.
    pub async fn accept_authorized(&self, secret: &Secret) -> Result<Session, NetError> {
        let mut checks: JoinSet<Option<Session>> = JoinSet::new();
        loop {
            tokio::select! {
                incoming = self.endpoint.accept() => {
                    let Some(incoming) = incoming else { return Err(NetError::Closed(LISTENER_CLOSED.into())) };
                    let endpoint = self.endpoint.clone();
                    let secret = *secret;
                    checks.spawn(async move { check(endpoint, incoming, secret).await });
                }
                Some(done) = checks.join_next() => {
                    if let Ok(Some(session)) = done {
                        return Ok(session);
                    }
                }
            }
        }
    }

    /// One punch datagram to each address; errors are ignored.
    pub fn punch(&self, to: &[SocketAddr]) {
        for a in to {
            let _ = self.raw.send_to(&PUNCH, a);
        }
    }

    /// One relay bind packet; errors are ignored.
    pub fn relay_bind(&self, relay: SocketAddr, token: &[u8; 16]) {
        let _ = self.raw.send_to(&bind_packet(token), relay);
    }
}

/// Handshake and `Auth` for one incoming connection; `None` if it fails.
async fn check(endpoint: quinn::Endpoint, incoming: quinn::Incoming, secret: Secret) -> Option<Session> {
    let r = tokio::time::timeout(AUTH_WAIT, async {
        let conn = incoming.await.map_err(session::conn_err)?;
        let s = Session::accept(endpoint, conn).await?;
        let m = s.recv().await?;
        Ok::<_, NetError>((s, m))
    })
    .await;
    match r {
        Ok(Ok((s, Some(Message::Auth { secret: got })))) if secret.matches(&got) => Some(s),
        Ok(Ok((s, _))) => {
            log::warn!("refused a controller without the session secret");
            s.close("not authorized");
            None
        }
        Ok(Err(e)) => {
            log::warn!("refused a connection: {e}");
            None
        }
        Err(_) => {
            log::warn!("refused a connection: no secret within {} s", AUTH_WAIT.as_secs());
            None
        }
    }
}
