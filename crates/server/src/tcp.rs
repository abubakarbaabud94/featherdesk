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
use tokio::sync::mpsc;

use crate::relay::Relay;

/// The TCP tunnels: which signal links come through one (the local address
/// the signal endpoint sees for each, and the app's real TCP address), and
/// how many are open per IP and in total.
#[derive(Clone)]
pub struct Tunnels(Arc<TunnelState>);

struct TunnelState {
    pipes: Mutex<HashMap<SocketAddr, SocketAddr>>,
    open: Mutex<OpenCount>,
    per_ip: usize,
    total: usize,
}

#[derive(Default)]
struct OpenCount {
    by_ip: HashMap<IpAddr, usize>,
    total: usize,
}

impl Default for Tunnels {
    fn default() -> Tunnels {
        Tunnels::with_caps(32, 1000)
    }
}

/// One open tunnel's place under the caps; freed on drop.
struct Slot {
    tunnels: Tunnels,
    ip: IpAddr,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut open = self.tunnels.0.open.lock().unwrap();
        open.total -= 1;
        if let Some(n) = open.by_ip.get_mut(&self.ip) {
            *n -= 1;
            if *n == 0 {
                open.by_ip.remove(&self.ip);
            }
        }
    }
}

impl Tunnels {
    /// At most `per_ip` open tunnels from one IP and `total` in all.
    pub fn with_caps(per_ip: usize, total: usize) -> Tunnels {
        Tunnels(Arc::new(TunnelState { pipes: Mutex::default(), open: Mutex::default(), per_ip, total }))
    }

    /// The app's real address, if `seen` is one of our tunnel pipes.
    pub fn real(&self, seen: SocketAddr) -> Option<SocketAddr> {
        self.0.pipes.lock().unwrap().get(&seen).copied()
    }

    fn insert(&self, pipe: SocketAddr, real: SocketAddr) {
        self.0.pipes.lock().unwrap().insert(pipe, real);
    }

    fn remove(&self, pipe: SocketAddr) {
        self.0.pipes.lock().unwrap().remove(&pipe);
    }

    /// A place for one more tunnel from `ip`, if the caps allow it.
    fn admit(&self, ip: IpAddr) -> Option<Slot> {
        let mut open = self.0.open.lock().unwrap();
        let from_ip = open.by_ip.get(&ip).copied().unwrap_or(0);
        if open.total >= self.0.total || from_ip >= self.0.per_ip {
            return None;
        }
        open.total += 1;
        *open.by_ip.entry(ip).or_default() += 1;
        Some(Slot { tunnels: self.clone(), ip })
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
                let Some(slot) = tunnels.admit(from.ip()) else {
                    log::debug!("tcp {from}: over the tunnel cap, closed");
                    drop(stream);
                    continue;
                };
                let (acceptor, relay, tunnels) = (acceptor.clone(), relay.clone(), tunnels.clone());
                tokio::spawn(async move {
                    serve(stream, from, acceptor, signal, relay, tunnels).await;
                    drop(slot);
                });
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
            Some(end) => relay_pipe(r, w, end, from).await,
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
async fn signal_pipe(mut r: TunnelRead, w: TunnelWrite, from: SocketAddr, signal: SocketAddr, tunnels: Tunnels) {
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
    let mut buf = vec![0u8; PIPE_BUF];
    let (out, writer) = spawn_writer(w, from);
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
                    if !queue(&out, &buf[..n]) {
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
            _ = out.closed() => break,
        }
    }
    writer.abort();
    tunnels.remove(pipe);
}

/// Pipes a relay tunnel to its allocation end until either side ends.
async fn relay_pipe(mut r: TunnelRead, w: TunnelWrite, mut end: crate::relay::RelayEnd, from: SocketAddr) {
    let (out, writer) = spawn_writer(w, from);
    loop {
        tokio::select! {
            d = r.recv() => match d {
                Ok(Some(d)) => end.forward(&d),
                _ => break,
            },
            d = end.recv() => match d {
                Some(d) => if !queue(&out, &d) { break },
                None => break,
            },
            _ = out.closed() => break,
        }
    }
    writer.abort();
}

/// A signal pipe's receive buffer: QUIC datagrams stay below 1500 bytes.
const PIPE_BUF: usize = 2048;

/// Datagrams waiting for a tunnel's writer; more are dropped, as on a full
/// UDP path.
const WRITE_QUEUE: usize = 64;
/// A tunnel whose app takes nothing for this long is closed.
const WRITE_WAIT: Duration = Duration::from_secs(10);

/// Writes to a tunnel on its own task, so a slow reader on the app's side
/// never stops what the app sends from being read. The task ends (closing
/// the queue) when a write fails or stalls for `WRITE_WAIT`.
fn spawn_writer(mut w: TunnelWrite, from: SocketAddr) -> (mpsc::Sender<Vec<u8>>, tokio::task::JoinHandle<()>) {
    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(WRITE_QUEUE);
    let task = tokio::spawn(async move {
        while let Some(d) = rx.recv().await {
            match tokio::time::timeout(WRITE_WAIT, w.send(&d)).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => return log::debug!("tcp {from}: write: {e}"),
                Err(_) => return log::debug!("tcp {from}: the app takes nothing, closing"),
            }
        }
    });
    (tx, task)
}

/// Queues `d` for the writer; false once the writer has ended.
fn queue(out: &mpsc::Sender<Vec<u8>>, d: &[u8]) -> bool {
    match out.try_send(d.to_vec()) {
        Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => true,
        Err(mpsc::error::TrySendError::Closed(_)) => false,
    }
}
