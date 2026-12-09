//! The app ↔ server signal link: one QUIC connection with one bi-stream of
//! `Signal`s. The app pins the server's certificate fingerprint.

use std::net::{IpAddr, SocketAddr, UdpSocket};

use featherdesk_proto::{SIGNAL_VERSION, Signal};

use crate::framed::Framed;
use crate::{Fingerprint, Identity, LISTENER_CLOSED, NetError, Peer, SIGNAL_ALPN, client_connect, server_endpoint, session};

pub struct SignalLink {
    _endpoint: quinn::Endpoint,
    conn: quinn::Connection,
    ctl: Framed,
    /// Runs through a TCP tunnel (UDP was blocked).
    pub(crate) tunnel: bool,
}

impl SignalLink {
    pub(crate) async fn open(endpoint: quinn::Endpoint, conn: quinn::Connection) -> Result<SignalLink, NetError> {
        let (send, recv) = conn.open_bi().await.map_err(session::conn_err)?;
        let link = SignalLink { _endpoint: endpoint, conn, ctl: Framed::new(send, recv), tunnel: false };
        link.send(&Signal::Hello { version: SIGNAL_VERSION }).await?;
        link.expect_hello().await?;
        Ok(link)
    }

    async fn accept(endpoint: quinn::Endpoint, conn: quinn::Connection) -> Result<SignalLink, NetError> {
        let (send, recv) = conn.accept_bi().await.map_err(session::conn_err)?;
        let link = SignalLink { _endpoint: endpoint, conn, ctl: Framed::new(send, recv), tunnel: false };
        link.expect_hello().await?;
        link.send(&Signal::Hello { version: SIGNAL_VERSION }).await?;
        Ok(link)
    }

    async fn expect_hello(&self) -> Result<(), NetError> {
        match self.recv().await? {
            Some(Signal::Hello { version }) if version == SIGNAL_VERSION => Ok(()),
            Some(Signal::Hello { version }) => {
                self.close("signal version mismatch");
                Err(NetError::VersionMismatch { ours: SIGNAL_VERSION, theirs: version })
            }
            Some(other) => Err(NetError::Other(format!("expected Hello, got {other:?}"))),
            None => Err(NetError::Closed("closed before Hello".into())),
        }
    }

    pub async fn send(&self, m: &Signal) -> Result<(), NetError> {
        self.ctl.send(m).await
    }

    /// Next signal; `None` when the peer closed cleanly.
    pub async fn recv(&self) -> Result<Option<Signal>, NetError> {
        self.ctl.recv().await
    }

    /// This link runs through a TCP tunnel: the app has no UDP path, so
    /// it has no candidates and its sessions go through the TCP relay.
    pub fn is_tunnel(&self) -> bool {
        self.tunnel
    }

    /// The port of this app's socket (the session uses the same one).
    pub fn local_port(&self) -> u16 {
        self._endpoint.local_addr().map(|a| a.port()).unwrap_or(0)
    }

    pub fn remote_addr(&self) -> SocketAddr {
        self.conn.remote_address()
    }

    /// The local address this machine uses to reach the peer (the route's
    /// source address, not the socket's 0.0.0.0).
    pub fn local_ip(&self) -> Option<IpAddr> {
        let remote = self.remote_addr();
        let bind: SocketAddr = if remote.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" }.parse().ok()?;
        let s = UdpSocket::bind(bind).ok()?;
        s.connect(remote).ok()?;
        Some(s.local_addr().ok()?.ip())
    }

    pub fn close(&self, reason: &str) {
        self.conn.close(0u32.into(), reason.as_bytes());
    }

    /// Delivers what was sent (at most 1 s), then closes.
    pub async fn shutdown(&self, reason: &str) {
        self.ctl.finish(std::time::Duration::from_secs(1)).await;
        self.close(reason);
    }
}

/// The server side: accepts apps on the signal ALPN.
pub struct SignalListener {
    endpoint: quinn::Endpoint,
}

impl SignalListener {
    pub fn bind(addr: SocketAddr, id: &Identity) -> Result<SignalListener, NetError> {
        Ok(SignalListener { endpoint: server_endpoint(addr, id, SIGNAL_ALPN)? })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.endpoint.local_addr().expect("bound endpoint has an address")
    }

    /// Next app that completed the handshake and Hello. Failed handshakes are
    /// returned as errors; only `Closed("listener closed")` ends the listener.
    /// One at a time: a server should use `incoming` and finish each apart.
    pub async fn accept(&self) -> Result<SignalLink, NetError> {
        self.incoming().await?.finish().await
    }

    /// Next connection attempt, before its handshake. Only
    /// `Closed("listener closed")` is an error.
    pub async fn incoming(&self) -> Result<SignalIncoming, NetError> {
        let incoming = self.endpoint.accept().await.ok_or_else(|| NetError::Closed(LISTENER_CLOSED.into()))?;
        Ok(SignalIncoming { endpoint: self.endpoint.clone(), incoming })
    }
}

/// How long a new app has for the QUIC handshake and Hello.
const HANDSHAKE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// A connection attempt; `finish` runs its handshake and Hello.
pub struct SignalIncoming {
    endpoint: quinn::Endpoint,
    incoming: quinn::Incoming,
}

impl SignalIncoming {
    /// Handshake and Hello, within 5 s.
    pub async fn finish(self) -> Result<SignalLink, NetError> {
        let endpoint = self.endpoint;
        let incoming = self.incoming;
        let done = async move {
            let conn = incoming.await.map_err(session::conn_err)?;
            let pending = conn.clone();
            match SignalLink::accept(endpoint, conn).await {
                Ok(link) => Ok(link),
                Err(e) => {
                    pending.close(0u32.into(), b"handshake failed");
                    Err(e)
                }
            }
        };
        match tokio::time::timeout(HANDSHAKE_WAIT, done).await {
            Ok(r) => r,
            Err(_) => Err(NetError::Other("no Hello within 5 s".into())),
        }
    }
}

/// The app side: connects to the server whose certificate has fingerprint `server`.
pub async fn connect_signal(addr: SocketAddr, server: Fingerprint) -> Result<SignalLink, NetError> {
    let bind: SocketAddr = if addr.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" }.parse().unwrap();
    Peer::bind(bind)?.signal(addr, server).await
}

/// A peer that completes the QUIC handshake on the signal ALPN and then says
/// nothing (not even Hello). For tests of the server's accept loop only.
#[doc(hidden)]
pub struct SilentPeer {
    _endpoint: quinn::Endpoint,
    _conn: quinn::Connection,
}

#[doc(hidden)]
pub async fn connect_silent(addr: SocketAddr, server: Fingerprint) -> Result<SilentPeer, NetError> {
    let bind: SocketAddr = if addr.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" }.parse().unwrap();
    let endpoint = quinn::Endpoint::client(bind).map_err(crate::other)?;
    let conn = client_connect(&endpoint, addr, server, SIGNAL_ALPN).await?;
    Ok(SilentPeer { _endpoint: endpoint, _conn: conn })
}
