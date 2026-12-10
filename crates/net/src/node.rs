//! One iroh endpoint per role, how it is configured, and how the apps name the server.

use std::fmt;
use std::net::SocketAddr;
use std::str::FromStr;
use std::time::Duration;

use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, RelayUrl, SecretKey};
use tokio::task::JoinSet;

use crate::{ALPN, AUTH_WAIT, LISTENER_CLOSED, NetError, SIGNAL_ALPN, SIGNAL_WAIT, Secret, Session, SignalLink, other, transport};

/// How long `Node::addr` waits for a relay and the first direct addresses.
pub const ADDR_WAIT: Duration = Duration::from_secs(6);
/// How long a session connection may take to set up.
pub const SESSION_WAIT: Duration = Duration::from_secs(15);

/// Which relays a node uses when no direct path works.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Relays {
    /// n0's public relays (iroh's default).
    N0,
    /// Only these relays.
    Custom(Vec<RelayUrl>),
    /// No relays at all (tests on one machine).
    Off,
}

/// How a node reaches the network.
#[derive(Clone, Debug)]
pub struct NetConfig {
    pub relays: Relays,
    /// Publish this node's address and resolve others' through n0's address lookup.
    pub lookup: bool,
    /// Use only relays, never a direct path (tests, `--force-relay`).
    pub relay_only: bool,
    /// Bind the IPv4 socket here (tests use `127.0.0.1:0`); default: any address, any port.
    pub bind: Option<SocketAddr>,
    /// Accept a relay's self-signed certificate. Tests on one machine only:
    /// needs the `insecure-relay` feature, otherwise `Node::bind` fails.
    pub insecure_relay_tls: bool,
}

impl Default for NetConfig {
    fn default() -> NetConfig {
        NetConfig { relays: Relays::N0, lookup: true, relay_only: false, bind: None, insecure_relay_tls: false }
    }
}

/// The server as the apps name it: its iroh ID, plus a direct address hint
/// for tests on one machine. Text form: `<id>` or `<id>@<ip:port>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub id: EndpointId,
    pub direct: Option<SocketAddr>,
}

impl Target {
    pub fn addr(&self) -> EndpointAddr {
        let a = EndpointAddr::new(self.id);
        match self.direct {
            Some(d) => a.with_ip_addr(d),
            None => a,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BadTarget;

impl fmt::Display for BadTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("expected the server's ID (as the server prints it), optionally followed by @<ip:port>")
    }
}

impl std::error::Error for BadTarget {}

impl FromStr for Target {
    type Err = BadTarget;

    fn from_str(s: &str) -> Result<Target, BadTarget> {
        let s = s.trim();
        let (id, direct) = match s.split_once('@') {
            Some((id, addr)) => (id, Some(addr.parse::<SocketAddr>().map_err(|_| BadTarget)?)),
            None => (s, None),
        };
        let id = id.parse::<EndpointId>().map_err(|_| BadTarget)?;
        Ok(Target { id, direct })
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.direct {
            Some(d) => write!(f, "{}@{d}", self.id),
            None => write!(f, "{}", self.id),
        }
    }
}

/// An iroh address as bytes, to carry inside a signal.
pub fn encode_addr(a: &EndpointAddr) -> Vec<u8> {
    postcard::to_allocvec(a).expect("an address always serializes")
}

pub fn decode_addr(b: &[u8]) -> Result<EndpointAddr, NetError> {
    postcard::from_bytes(b).map_err(|e| NetError::Other(format!("bad address: {e}")))
}

/// One iroh endpoint: an ID, its sockets and relay link.
pub struct Node {
    pub(crate) ep: Endpoint,
    relays_on: bool,
    /// Our own relays when they are not n0's: hints for a server named by
    /// `<id>@<ip:port>`, which is otherwise unreachable without lookup when
    /// this node may not use IP (`relay_only`).
    relay_hints: Vec<RelayUrl>,
}

impl Node {
    /// A node with `key` accepting the ALPNs in `accept` (none: it only dials).
    pub async fn bind(key: SecretKey, cfg: &NetConfig, accept: &[&[u8]]) -> Result<Node, NetError> {
        let mut b = if cfg.lookup { Endpoint::builder(presets::N0) } else { Endpoint::builder(presets::Minimal) };
        b = b
            .secret_key(key)
            .alpns(accept.iter().map(|a| a.to_vec()).collect())
            .transport_config(transport())
            .relay_mode(match &cfg.relays {
                Relays::N0 => RelayMode::Default,
                Relays::Custom(urls) => RelayMode::custom(urls.iter().cloned()),
                Relays::Off => RelayMode::Disabled,
            });
        if let Some(addr) = cfg.bind {
            b = b.bind_addr(addr).map_err(other)?;
        }
        if cfg.relay_only {
            b = b.clear_ip_transports();
        }
        if cfg.insecure_relay_tls {
            #[cfg(feature = "insecure-relay")]
            {
                b = b.ca_tls_config(iroh::tls::CaTlsConfig::insecure_skip_verify());
            }
            #[cfg(not(feature = "insecure-relay"))]
            return Err(NetError::Other("this build cannot trust a self-signed relay (feature insecure-relay)".into()));
        }
        let ep = b.bind().await.map_err(other)?;
        let relay_hints = match &cfg.relays {
            Relays::Custom(urls) => urls.clone(),
            _ => Vec::new(),
        };
        Ok(Node { ep, relays_on: cfg.relays != Relays::Off, relay_hints })
    }

    pub fn id(&self) -> EndpointId {
        self.ep.id()
    }

    /// This node's address for others: its relay (waiting at most
    /// `ADDR_WAIT` for one) and its direct addresses as known now.
    pub async fn addr(&self) -> EndpointAddr {
        if self.relays_on {
            let _ = tokio::time::timeout(ADDR_WAIT, self.ep.online()).await;
        }
        let deadline = tokio::time::Instant::now() + ADDR_WAIT;
        loop {
            let a = self.ep.addr();
            if !a.is_empty() || tokio::time::Instant::now() >= deadline {
                return a;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// The local sockets (tests use them as direct hints).
    pub fn local_addrs(&self) -> Vec<SocketAddr> {
        self.ep.bound_sockets()
    }

    pub async fn close(&self) {
        self.ep.close().await;
    }

    /// The signal link to `server`, pinned to its ID: connected and past
    /// Hello within `SIGNAL_WAIT`, or an error.
    pub async fn signal(&self, server: &Target) -> Result<SignalLink, NetError> {
        tokio::time::timeout(SIGNAL_WAIT, async {
            let addr = self.relay_hints.iter().fold(server.addr(), |a, u| a.with_relay_url(u.clone()));
            let conn = self.ep.connect(addr, SIGNAL_ALPN).await.map_err(other)?;
            SignalLink::open(conn).await
        })
        .await
        .map_err(|_| NetError::Timeout)?
    }

    /// A session with the client at `client` (its ID is pinned).
    pub async fn connect(&self, client: EndpointAddr) -> Result<Session, NetError> {
        tokio::time::timeout(SESSION_WAIT, async {
            let conn = self.ep.connect(client, ALPN).await.map_err(other)?;
            Session::open(conn).await
        })
        .await
        .map_err(|_| NetError::Timeout)?
    }

    /// Waits for the controller `controller` with `secret`. A connection
    /// from any other ID is closed at once; each candidate is checked in
    /// its own task (handshake, then `Auth` within 5 s), so a silent one
    /// does not hold up the next. The first to prove the secret wins.
    pub async fn accept_authorized(&self, controller: EndpointId, secret: &Secret) -> Result<Session, NetError> {
        let mut checks: JoinSet<Option<Session>> = JoinSet::new();
        loop {
            tokio::select! {
                incoming = self.ep.accept() => {
                    let Some(incoming) = incoming else { return Err(NetError::Closed(LISTENER_CLOSED.into())) };
                    let secret = *secret;
                    checks.spawn(async move { check(incoming, controller, secret).await });
                }
                Some(done) = checks.join_next() => {
                    if let Ok(Some(session)) = done {
                        return Ok(session);
                    }
                }
            }
        }
    }
}

/// Handshake, ID and `Auth` for one incoming connection; `None` if any fails.
async fn check(incoming: iroh::endpoint::Incoming, controller: EndpointId, secret: Secret) -> Option<Session> {
    let r = tokio::time::timeout(AUTH_WAIT, async {
        let conn = incoming.await.map_err(other)?;
        if conn.remote_id() != controller {
            conn.close(0u32.into(), b"not expected");
            return Err(NetError::WrongPeer);
        }
        let s = Session::accept(conn).await?;
        let m = s.recv().await?;
        Ok::<_, NetError>((s, m))
    })
    .await;
    match r {
        Ok(Ok((s, Some(featherdesk_proto::Message::Auth { secret: got })))) if secret.matches(&got) => Some(s),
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
