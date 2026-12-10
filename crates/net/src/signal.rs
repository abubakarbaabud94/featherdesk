//! The app ↔ server signal link: one iroh connection on `SIGNAL_ALPN` with
//! one bi-stream of `Signal`s. The app dials the server's iroh ID, so the
//! server is pinned by the handshake itself.

use std::time::Duration;

use featherdesk_proto::{SIGNAL_VERSION, Signal};
use iroh::EndpointId;
use iroh::endpoint::Connection;

use crate::framed::Framed;
use crate::session::{CLOSE_GRACE, conn_err};
use crate::{LISTENER_CLOSED, NetConfig, NetError, Node, SIGNAL_ALPN, SecretKey, Target, other};

/// How long an app waits to reach the server (handshake and Hello).
pub const SIGNAL_WAIT: Duration = Duration::from_secs(10);
/// How long a new app has for the handshake and Hello, on the server.
const HANDSHAKE_WAIT: Duration = Duration::from_secs(5);

pub struct SignalLink {
    conn: Connection,
    ctl: Framed,
}

impl SignalLink {
    pub(crate) async fn open(conn: Connection) -> Result<SignalLink, NetError> {
        let (send, recv) = conn.open_bi().await.map_err(conn_err)?;
        let link = SignalLink { conn, ctl: Framed::new(send, recv) };
        link.send(&Signal::Hello { version: SIGNAL_VERSION }).await?;
        link.expect_hello().await?;
        Ok(link)
    }

    async fn accept(conn: Connection) -> Result<SignalLink, NetError> {
        let (send, recv) = conn.accept_bi().await.map_err(conn_err)?;
        let link = SignalLink { conn, ctl: Framed::new(send, recv) };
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

    /// The other side's iroh ID.
    pub fn remote_id(&self) -> EndpointId {
        self.conn.remote_id()
    }

    pub fn close(&self, reason: &str) {
        self.conn.close(0u32.into(), reason.as_bytes());
    }

    /// Delivers what was sent (at most 1 s), then closes.
    pub async fn shutdown(&self, reason: &str) {
        self.ctl.finish(Duration::from_secs(1)).await;
        self.close(reason);
        tokio::time::sleep(CLOSE_GRACE).await;
    }
}

/// The server side: accepts apps on the signal ALPN only.
pub struct SignalListener {
    node: Node,
}

impl SignalListener {
    pub async fn bind(key: SecretKey, cfg: &NetConfig) -> Result<SignalListener, NetError> {
        Ok(SignalListener { node: Node::bind(key, cfg, &[SIGNAL_ALPN]).await? })
    }

    pub fn id(&self) -> EndpointId {
        self.node.id()
    }

    pub fn local_addrs(&self) -> Vec<std::net::SocketAddr> {
        self.node.local_addrs()
    }

    /// Waits until the server is reachable through its relay (at most
    /// `crate::ADDR_WAIT`), so the first apps can find it.
    pub async fn ready(&self) {
        let _ = self.node.addr().await;
    }

    /// Next connection attempt, before its handshake. Only
    /// `Closed("listener closed")` is an error.
    pub async fn incoming(&self) -> Result<SignalIncoming, NetError> {
        let incoming = self.node.ep.accept().await.ok_or_else(|| NetError::Closed(LISTENER_CLOSED.into()))?;
        Ok(SignalIncoming { incoming })
    }

    pub async fn close(&self) {
        self.node.close().await;
    }
}

/// A connection attempt; `finish` runs its handshake and Hello.
pub struct SignalIncoming {
    incoming: iroh::endpoint::Incoming,
}

impl SignalIncoming {
    /// Handshake and Hello, within 5 s.
    pub async fn finish(self) -> Result<SignalLink, NetError> {
        let incoming = self.incoming;
        let done = async move {
            let conn = incoming.await.map_err(other)?;
            let pending = conn.clone();
            match SignalLink::accept(conn).await {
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

/// A peer that completes the handshake on the signal ALPN and then says
/// nothing (not even Hello). For tests of the server's accept loop only.
#[doc(hidden)]
pub struct SilentPeer {
    _node: Node,
    _conn: Connection,
}

#[doc(hidden)]
pub async fn connect_silent(server: &Target, cfg: &NetConfig) -> Result<SilentPeer, NetError> {
    let node = Node::bind(SecretKey::generate(), cfg, &[]).await?;
    let conn = node.ep.connect(server.addr(), SIGNAL_ALPN).await.map_err(other)?;
    Ok(SilentPeer { _node: node, _conn: conn })
}
