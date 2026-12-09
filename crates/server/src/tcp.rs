//! The TCP front, for apps whose UDP is blocked: TLS tunnels on the signal
//! port number (443 in production). A `Signal` tunnel is piped to the QUIC
//! signal endpoint through a local UDP socket; a `Relay` tunnel becomes one
//! end of a relay allocation. Anything else is closed within `TUNNEL_WAIT`.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use featherdesk_net::{Identity, TunnelAcceptor, TunnelRead, TunnelWrite};
use featherdesk_proto::{TUNNEL_IDLE_SECS, TunnelOpen};
use tokio::net::{TcpListener, TcpStream, UdpSocket};

use crate::relay::Relay;

/// Which signal links come through a tunnel: the local address the signal
/// endpoint sees for each, and the app's real TCP address.
#[derive(Clone, Default)]
pub struct Tunnels(Arc<Mutex<HashMap<SocketAddr, SocketAddr>>>);

impl Tunnels {
    /// The app's real address, if `seen` is one of our tunnel pipes.
    pub fn real(&self, seen: SocketAddr) -> Option<SocketAddr> {
        self.0.lock().unwrap().get(&seen).copied()
    }

    fn insert(&self, pipe: SocketAddr, real: SocketAddr) {
        self.0.lock().unwrap().insert(pipe, real);
    }

    fn remove(&self, pipe: SocketAddr) {
        self.0.lock().unwrap().remove(&pipe);
    }
}

pub struct TcpFront {
    addr: SocketAddr,
}

impl TcpFront {
    /// Listens on TCP `addr` and serves tunnels: signal ones to the QUIC
    /// endpoint at `signal`, relay ones to `relay` (closed if there is none).
    pub async fn bind(addr: SocketAddr, id: &Identity, signal: SocketAddr, relay: Option<Relay>, tunnels: Tunnels) -> anyhow::Result<TcpFront> {
        let tcp = TcpListener::bind(addr).await?;
        let addr = tcp.local_addr()?;
        let acceptor = Arc::new(TunnelAcceptor::new(id)?);
        tokio::spawn(async move {
            loop {
                let (stream, from) = match tcp.accept().await {
                    Ok(c) => c,
                    Err(e) => {
                        log::debug!("tcp accept: {e}");
                        tokio::time::sleep(Duration::from_millis(10)).await;
                        continue;
                    }
                };
                let (acceptor, relay, tunnels) = (acceptor.clone(), relay.clone(), tunnels.clone());
                tokio::spawn(serve(stream, from, acceptor, signal, relay, tunnels));
            }
        });
        Ok(TcpFront { addr })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }
}

async fn serve(stream: TcpStream, from: SocketAddr, acceptor: Arc<TunnelAcceptor>, signal: SocketAddr, relay: Option<Relay>, tunnels: Tunnels) {
    let (open, r, w) = match acceptor.accept(stream).await {
        Ok(t) => t,
        Err(e) => return log::debug!("tcp {from}: refused: {e}"),
    };
    match open {
        TunnelOpen::Signal => signal_pipe(r, w, from, signal, tunnels).await,
        TunnelOpen::Relay { token } => match relay.as_ref().and_then(|r| r.attach(&token)) {
            Some(end) => relay_pipe(r, w, end).await,
            None => log::debug!("tcp {from}: no relay allocation for that token"),
        },
    }
}

/// The address to reach the signal endpoint at from this machine.
fn reachable(signal: SocketAddr) -> SocketAddr {
    let ip = match signal.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        ip => ip,
    };
    SocketAddr::new(ip, signal.port())
}

/// Pipes a signal tunnel to the QUIC endpoint until either side ends or
/// nothing passes for `TUNNEL_IDLE_SECS`.
async fn signal_pipe(mut r: TunnelRead, mut w: TunnelWrite, from: SocketAddr, signal: SocketAddr, tunnels: Tunnels) {
    let target = reachable(signal);
    let udp = match UdpSocket::bind(SocketAddr::new(target.ip(), 0)).await {
        Ok(u) => u,
        Err(e) => return log::warn!("tcp {from}: no local socket: {e}"),
    };
    if let Err(e) = udp.connect(target).await {
        return log::warn!("tcp {from}: cannot reach the signal endpoint: {e}");
    }
    let Ok(pipe) = udp.local_addr() else { return };
    tunnels.insert(pipe, from);
    let idle = Duration::from_secs(TUNNEL_IDLE_SECS);
    let deadline = tokio::time::sleep(idle);
    tokio::pin!(deadline);
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        tokio::select! {
            d = r.recv() => match d {
                Ok(Some(d)) => {
                    deadline.as_mut().reset(tokio::time::Instant::now() + idle);
                    let _ = udp.send(&d).await;
                }
                _ => break,
            },
            n = udp.recv(&mut buf) => match n {
                Ok(n) => {
                    deadline.as_mut().reset(tokio::time::Instant::now() + idle);
                    if w.send(&buf[..n]).await.is_err() {
                        break;
                    }
                }
                // Windows reports an earlier send's ICMP error here.
                Err(e) => log::debug!("tcp {from}: signal pipe: {e}"),
            },
            _ = &mut deadline => {
                log::debug!("tcp {from}: idle, closing");
                break;
            }
        }
    }
    tunnels.remove(pipe);
}

/// Pipes a relay tunnel to its allocation end until either side ends.
async fn relay_pipe(mut r: TunnelRead, mut w: TunnelWrite, mut end: crate::relay::RelayEnd) {
    loop {
        tokio::select! {
            d = r.recv() => match d {
                Ok(Some(d)) => end.forward(&d),
                _ => break,
            },
            d = end.recv() => match d {
                Some(d) => if w.send(&d).await.is_err() { break },
                None => break,
            },
        }
    }
}
