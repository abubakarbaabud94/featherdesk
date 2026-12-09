//! After Allow: making the client reachable for the controller. The client
//! punches towards the controller's candidates (opening its own NAT for the
//! controller's handshake) and binds itself to the server's relay in case no
//! direct path works.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use featherdesk_net::{Fingerprint, NetError, Peer, SignalLink};
use featherdesk_proto::{MAX_CANDIDATES, RelayTicket, TunnelOpen};

/// How often to punch, and for how long.
pub const PUNCH_EVERY: Duration = Duration::from_millis(100);
pub const PUNCH_FOR: Duration = Duration::from_secs(10);
/// How often to (re)bind to the relay.
pub const BIND_EVERY: Duration = Duration::from_millis(500);

/// The client's own candidates for its session socket on `port`.
pub fn candidates(local_ip: Option<IpAddr>, port: u16) -> Vec<SocketAddr> {
    let loopback = SocketAddr::from(([127, 0, 0, 1], port));
    let mut out = Vec::with_capacity(2);
    if let Some(ip) = local_ip.filter(IpAddr::is_ipv4) {
        out.push(SocketAddr::new(ip, port));
    }
    if !out.contains(&loopback) {
        out.push(loopback);
    }
    out
}

/// Punches towards `to` and binds to `relay` until aborted.
pub async fn reach_out(peer: Peer, mut to: Vec<SocketAddr>, relay: Option<(SocketAddr, [u8; 16])>) {
    to.truncate(MAX_CANDIDATES);
    let start = tokio::time::Instant::now();
    let mut punch = tokio::time::interval(PUNCH_EVERY);
    let mut bind = tokio::time::interval(BIND_EVERY);
    loop {
        tokio::select! {
            _ = punch.tick(), if start.elapsed() < PUNCH_FOR => peer.punch(&to),
            _ = bind.tick() => match relay {
                Some((addr, token)) => peer.relay_bind(addr, &token),
                None if start.elapsed() >= PUNCH_FOR => return,
                None => {}
            },
        }
    }
}

/// For a client on a TCP link (no UDP): its end of the relay allocation,
/// through a TCP tunnel to the server it is linked to. Sessions are
/// accepted on the returned peer.
pub async fn relay_tunnel(link: &SignalLink, server_fp: Fingerprint, ticket: RelayTicket) -> Result<Peer, NetError> {
    Peer::tunnel(link.remote_addr(), server_fp, TunnelOpen::Relay { token: ticket.token }).await
}

/// A running `reach_out`, stopped when replaced or dropped.
#[derive(Default)]
pub struct Reaching(Option<tokio::task::JoinHandle<()>>);

impl Reaching {
    pub fn start(&mut self, peer: Peer, to: Vec<SocketAddr>, relay: Option<(SocketAddr, [u8; 16])>) {
        if let Some(old) = self.0.replace(tokio::spawn(reach_out(peer, to, relay))) {
            old.abort();
        }
    }
}

impl Drop for Reaching {
    fn drop(&mut self) {
        if let Some(t) = self.0.take() {
            t.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use featherdesk_proto::{PUNCH, parse_bind};
    use std::net::UdpSocket;

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    #[test]
    fn candidates_include_lan_and_loopback() {
        let lan: IpAddr = "192.168.1.5".parse().unwrap();
        assert_eq!(candidates(Some(lan), 7000), vec![addr("192.168.1.5:7000"), addr("127.0.0.1:7000")]);
        assert_eq!(candidates(Some("127.0.0.1".parse().unwrap()), 7000), vec![addr("127.0.0.1:7000")]);
        assert_eq!(candidates(None, 7000), vec![addr("127.0.0.1:7000")]);
        assert_eq!(candidates(Some("fe80::1".parse().unwrap()), 7000), vec![addr("127.0.0.1:7000")]);
    }

    /// Counts datagrams on `s` until it has been quiet for its read timeout.
    fn drain(s: &UdpSocket, want: impl Fn(&[u8]) -> bool) -> usize {
        let mut buf = [0u8; 64];
        let mut n = 0;
        while let Ok((len, _)) = s.recv_from(&mut buf) {
            if want(&buf[..len]) {
                n += 1;
            }
        }
        n
    }

    #[tokio::test(flavor = "current_thread")]
    async fn reach_out_punches_and_binds() {
        let controller = UdpSocket::bind("127.0.0.1:0").unwrap();
        let relay = UdpSocket::bind("127.0.0.1:0").unwrap();
        for s in [&controller, &relay] {
            s.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
        }
        let peer = Peer::bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let token = [4u8; 16];
        let task = tokio::spawn(reach_out(peer, vec![controller.local_addr().unwrap()], Some((relay.local_addr().unwrap(), token))));
        tokio::time::sleep(Duration::from_millis(650)).await;
        task.abort();
        let _ = task.await;

        let punches = drain(&controller, |d| d == PUNCH);
        let binds = drain(&relay, |d| parse_bind(d) == Some(token));
        assert!(punches >= 5, "{punches} punches");
        assert!(binds >= 2, "{binds} binds");
        // Nothing after the abort (drain already waited 300 ms of quiet).
        assert_eq!(drain(&controller, |_| true), 0);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn reach_out_punches_at_most_max_candidates() {
        let targets: Vec<UdpSocket> = (0..MAX_CANDIDATES + 3).map(|_| UdpSocket::bind("127.0.0.1:0").unwrap()).collect();
        for s in &targets {
            s.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
        }
        let peer = Peer::bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let to = targets.iter().map(|s| s.local_addr().unwrap()).collect();
        let task = tokio::spawn(reach_out(peer, to, None));
        tokio::time::sleep(Duration::from_millis(250)).await;
        task.abort();
        let reached = targets.iter().filter(|s| drain(s, |d| d == PUNCH) > 0).count();
        assert_eq!(reached, MAX_CANDIDATES);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn relay_tunnel_accepts_controller_session() {
        use featherdesk_net::{Identity, Secret, SignalListener};
        use featherdesk_proto::RelayTicket;
        use featherdesk_server::github::FakeGitHub;
        use featherdesk_server::relay::Relay;
        use featherdesk_server::rendezvous::serve_with;
        use featherdesk_server::store::Store;
        use featherdesk_server::tcp::{TcpFront, Tunnels};
        use std::sync::{Arc, Mutex};

        let id = Identity::generate();
        let relay = Relay::bind(addr("127.0.0.1:0")).await.unwrap();
        let tunnels = Tunnels::default();
        // The TCP front on the signal port number (retry: Windows reserves some TCP ranges).
        let (listener, front) = loop {
            let listener = SignalListener::bind(addr("127.0.0.1:0"), &id).unwrap();
            let at = listener.local_addr();
            if let Ok(front) = TcpFront::bind(at, &id, at, Some(relay.clone()), tunnels.clone()).await {
                break (listener, front);
            }
        };
        let store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
        tokio::spawn(serve_with(listener, Arc::new(FakeGitHub), store, Some(relay.clone()), tunnels));
        let al = relay.allocate();

        let (_signal_peer, link) = Peer::reach(front.local_addr(), id.fingerprint(), true).await.unwrap();
        let ticket = RelayTicket { port: relay.local_addr().port(), token: al.client };
        let peer = relay_tunnel(&link, id.fingerprint(), ticket).await.unwrap();
        let client_id = Identity::generate();
        peer.accept_sessions(&client_id).unwrap();
        let secret = Secret::generate();
        let accepting = tokio::spawn(async move { peer.accept_authorized(&secret).await });

        let controller = Peer::bind(addr("127.0.0.1:0")).unwrap();
        controller.relay_bind(relay.local_addr(), &al.controller);
        tokio::time::sleep(Duration::from_millis(50)).await;
        let session = controller.connect(relay.local_addr(), client_id.fingerprint()).await.unwrap();
        session.authenticate(&secret).await.unwrap();
        assert!(accepting.await.unwrap().is_ok());
        assert!(relay.usage(al.id).unwrap().tcp);
    }
}
