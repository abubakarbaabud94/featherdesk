//! The UDP relay: for sessions without a direct path. Each side binds by
//! sending a bind packet with its token from its session socket; after that
//! every datagram from one bound address goes, unchanged, to the other. The
//! relay never answers a datagram, so it cannot reflect or amplify traffic.
//! It sees only QUIC ciphertext.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use featherdesk_proto::parse_bind;
use ring::rand::{SecureRandom, SystemRandom};
use tokio::net::UdpSocket;

/// An allocation with no datagram for this long is removed.
pub const RELAY_IDLE: Duration = Duration::from_secs(30);

/// One session's place on the relay: a token for each side.
#[derive(Debug, Clone, Copy)]
pub struct Allocation {
    pub id: u64,
    pub client: [u8; 16],
    pub controller: [u8; 16],
}

/// What a session used of the relay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Usage {
    /// Payload bytes forwarded, both ways.
    pub bytes: u64,
    /// Both sides bound and at least one datagram was forwarded.
    pub relayed: bool,
}

#[derive(Clone)]
pub struct Relay {
    inner: Arc<Inner>,
}

struct Inner {
    socket: UdpSocket,
    addr: SocketAddr,
    idle: Duration,
    next_id: AtomicU64,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    allocs: HashMap<u64, Alloc>,
    /// Token: (allocation, side).
    tokens: HashMap<[u8; 16], (u64, usize)>,
    /// Bound address: (allocation, side).
    bound: HashMap<SocketAddr, (u64, usize)>,
}

struct Alloc {
    /// Side 0 = client, 1 = controller.
    tokens: [[u8; 16]; 2],
    addrs: [Option<SocketAddr>; 2],
    bytes: u64,
    forwarded: bool,
    last: Instant,
}

impl Alloc {
    fn usage(&self) -> Usage {
        Usage { bytes: self.bytes, relayed: self.forwarded && self.addrs.iter().all(Option::is_some) }
    }
}

impl State {
    fn remove(&mut self, id: u64) -> Option<Alloc> {
        let a = self.allocs.remove(&id)?;
        for t in &a.tokens {
            self.tokens.remove(t);
        }
        for addr in a.addrs.iter().flatten() {
            if self.bound.get(addr).is_some_and(|(i, _)| *i == id) {
                self.bound.remove(addr);
            }
        }
        Some(a)
    }

    /// Records that `src` holds `token`; moves the side if it was bound elsewhere.
    fn bind(&mut self, token: &[u8; 16], src: SocketAddr) {
        let Some(&(id, side)) = self.tokens.get(token) else { return };
        // An address stands for one side only.
        if let Some((other_id, other_side)) = self.bound.remove(&src) {
            if let Some(a) = self.allocs.get_mut(&other_id) {
                a.addrs[other_side] = None;
            }
        }
        let a = self.allocs.get_mut(&id).expect("tokens point at live allocations");
        if let Some(old) = a.addrs[side].replace(src) {
            if old != src {
                self.bound.remove(&old);
            }
        }
        a.last = Instant::now();
        self.bound.insert(src, (id, side));
    }

    /// Where a datagram of `len` bytes from `src` goes, if anywhere.
    fn route(&mut self, src: SocketAddr, len: usize) -> Option<SocketAddr> {
        let &(id, side) = self.bound.get(&src)?;
        let a = self.allocs.get_mut(&id)?;
        a.last = Instant::now();
        let dst = a.addrs[1 - side]?;
        a.bytes += len as u64;
        a.forwarded = true;
        Some(dst)
    }
}

fn random_token() -> [u8; 16] {
    let mut t = [0u8; 16];
    SystemRandom::new().fill(&mut t).expect("system randomness");
    t
}

impl Relay {
    pub async fn bind(addr: SocketAddr) -> anyhow::Result<Relay> {
        Relay::bind_with_idle(addr, RELAY_IDLE).await
    }

    /// Binds and starts forwarding; allocations idle for `idle` are removed.
    pub async fn bind_with_idle(addr: SocketAddr, idle: Duration) -> anyhow::Result<Relay> {
        let socket = UdpSocket::bind(addr).await?;
        let addr = socket.local_addr()?;
        let inner = Arc::new(Inner { socket, addr, idle, next_id: AtomicU64::new(1), state: Mutex::default() });
        tokio::spawn(forward(inner.clone()));
        tokio::spawn(sweep(inner.clone()));
        Ok(Relay { inner })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.inner.addr
    }

    /// A new allocation with two fresh tokens.
    pub fn allocate(&self) -> Allocation {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let (client, controller) = (random_token(), random_token());
        let mut st = self.inner.state.lock().unwrap();
        st.tokens.insert(client, (id, 0));
        st.tokens.insert(controller, (id, 1));
        st.allocs.insert(id, Alloc { tokens: [client, controller], addrs: [None, None], bytes: 0, forwarded: false, last: Instant::now() });
        Allocation { id, client, controller }
    }

    /// Ends an allocation; what it used (nothing if it is unknown or expired).
    pub fn release(&self, id: u64) -> Usage {
        self.inner.state.lock().unwrap().remove(id).map(|a| a.usage()).unwrap_or_default()
    }

    pub fn usage(&self, id: u64) -> Option<Usage> {
        self.inner.state.lock().unwrap().allocs.get(&id).map(Alloc::usage)
    }
}

async fn forward(inner: Arc<Inner>) {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let (n, src) = match inner.socket.recv_from(&mut buf).await {
            Ok(r) => r,
            // Windows reports an earlier send's ICMP "port unreachable" here.
            Err(e) => {
                log::debug!("relay recv: {e}");
                continue;
            }
        };
        let d = &buf[..n];
        let dst = {
            let mut st = inner.state.lock().unwrap();
            if let Some(token) = parse_bind(d) {
                st.bind(&token, src);
                None
            } else {
                st.route(src, n)
            }
        };
        if let Some(dst) = dst {
            if let Err(e) = inner.socket.send_to(d, dst).await {
                log::debug!("relay send to {dst}: {e}");
            }
        }
    }
}

async fn sweep(inner: Arc<Inner>) {
    let every = (inner.idle / 3).max(Duration::from_millis(10));
    loop {
        tokio::time::sleep(every).await;
        let mut st = inner.state.lock().unwrap();
        let stale: Vec<u64> = st.allocs.iter().filter(|(_, a)| a.last.elapsed() > inner.idle).map(|(id, _)| *id).collect();
        for id in stale {
            st.remove(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use featherdesk_proto::bind_packet;

    fn sock() -> std::net::UdpSocket {
        let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        s.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
        s
    }

    fn get(s: &std::net::UdpSocket) -> Option<Vec<u8>> {
        let mut buf = [0u8; 2048];
        s.recv_from(&mut buf).ok().map(|(n, _)| buf[..n].to_vec())
    }

    async fn relay() -> Relay {
        Relay::bind("127.0.0.1:0".parse().unwrap()).await.unwrap()
    }

    /// Sends a bind and gives the relay a moment to take it.
    async fn bind(s: &std::net::UdpSocket, r: &Relay, token: &[u8; 16]) {
        s.send_to(&bind_packet(token), r.local_addr()).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn relay_forwards_between_bound_peers() {
        let r = relay().await;
        let al = r.allocate();
        let (a, b) = (sock(), sock());
        bind(&a, &r, &al.client).await;
        bind(&b, &r, &al.controller).await;
        a.send_to(b"hi", r.local_addr()).unwrap();
        assert_eq!(get(&b).as_deref(), Some(&b"hi"[..]));
        b.send_to(b"yo", r.local_addr()).unwrap();
        assert_eq!(get(&a).as_deref(), Some(&b"yo"[..]));
        assert_eq!(r.usage(al.id), Some(Usage { bytes: 4, relayed: true }));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unbound_source_is_dropped() {
        let r = relay().await;
        let al = r.allocate();
        let (a, b, c) = (sock(), sock(), sock());
        bind(&a, &r, &al.client).await;
        c.send_to(b"spoof", r.local_addr()).unwrap();
        assert_eq!(get(&a), None);
        assert_eq!(get(&c), None);
        // Before the other side binds, nothing goes anywhere.
        a.send_to(b"early", r.local_addr()).unwrap();
        assert_eq!(get(&a), None);
        bind(&b, &r, &al.controller).await;
        assert_eq!(get(&b), None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unknown_token_binds_nothing() {
        let r = relay().await;
        let al = r.allocate();
        let (a, b) = (sock(), sock());
        bind(&a, &r, &al.client).await;
        bind(&b, &r, &[0xEE; 16]).await;
        b.send_to(b"x", r.local_addr()).unwrap();
        assert_eq!(get(&a), None);
        a.send_to(b"y", r.local_addr()).unwrap();
        assert_eq!(get(&b), None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn rebind_moves_side() {
        let r = relay().await;
        let al = r.allocate();
        let (a, a2, b) = (sock(), sock(), sock());
        bind(&a, &r, &al.client).await;
        bind(&b, &r, &al.controller).await;
        bind(&a2, &r, &al.client).await;
        b.send_to(b"to-client", r.local_addr()).unwrap();
        assert_eq!(get(&a2).as_deref(), Some(&b"to-client"[..]));
        assert_eq!(get(&a), None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn released_allocation_stops_forwarding() {
        let r = relay().await;
        let al = r.allocate();
        let (a, b) = (sock(), sock());
        bind(&a, &r, &al.client).await;
        bind(&b, &r, &al.controller).await;
        a.send_to(b"abc", r.local_addr()).unwrap();
        assert!(get(&b).is_some());
        assert_eq!(r.release(al.id), Usage { bytes: 3, relayed: true });
        assert_eq!(r.usage(al.id), None);
        a.send_to(b"abc", r.local_addr()).unwrap();
        assert_eq!(get(&b), None);
        assert_eq!(r.release(al.id), Usage::default());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn idle_allocation_expires() {
        let r = Relay::bind_with_idle("127.0.0.1:0".parse().unwrap(), Duration::from_millis(200)).await.unwrap();
        let al = r.allocate();
        assert!(r.usage(al.id).is_some());
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(r.usage(al.id), None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn relay_survives_send_to_closed_port() {
        let r = relay().await;
        let al = r.allocate();
        let a = sock();
        {
            let b = sock();
            bind(&a, &r, &al.client).await;
            bind(&b, &r, &al.controller).await;
        } // b is gone: forwarding to it draws ICMP port unreachable.
        for _ in 0..3 {
            a.send_to(b"lost", r.local_addr()).unwrap();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        let al2 = r.allocate();
        let (c, d) = (sock(), sock());
        bind(&c, &r, &al2.client).await;
        bind(&d, &r, &al2.controller).await;
        c.send_to(b"still here", r.local_addr()).unwrap();
        assert_eq!(get(&d).as_deref(), Some(&b"still here"[..]));
    }
}
