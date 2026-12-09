#![cfg(feature = "fake-github")]
//! The server's TCP front: signal links and relay ends through TLS tunnels.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use featherdesk_net::{
    ControllerPake, Fingerprint, Identity, Peer, Secret, SignalLink, SignalListener, TUNNEL_WAIT, UDP_WAIT, client_respond, connect_signal,
    tunnel_connect,
};
use featherdesk_proto::{Message, SessionCode, Signal, TunnelOpen};
use featherdesk_server::github::FakeGitHub;
use featherdesk_server::relay::Relay;
use featherdesk_server::rendezvous::serve_with;
use featherdesk_server::store::Store;
use featherdesk_server::tcp::{TcpFront, Tunnels};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

struct Server {
    /// The signal port, on UDP and (same number) on TCP.
    addr: SocketAddr,
    fp: Fingerprint,
    relay: Option<Relay>,
}

fn any_local() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

/// A server with its TCP front on the signal port number. Windows reserves
/// some TCP ranges, so retry until a port is free on both.
async fn start(relay: Option<Relay>) -> Server {
    start_with(relay, Tunnels::default()).await
}

async fn start_with(relay: Option<Relay>, tunnels: Tunnels) -> Server {
    let id = Identity::generate();
    loop {
        let listener = SignalListener::bind(any_local(), &id).unwrap();
        let addr = listener.local_addr();
        if TcpFront::bind(addr, &id, addr, relay.clone(), tunnels.clone()).await.is_err() {
            continue;
        }
        let store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
        tokio::spawn(serve_with(listener, Arc::new(FakeGitHub), store, relay.clone(), tunnels));
        return Server { addr, fp: id.fingerprint(), relay };
    }
}

async fn recv(link: &SignalLink) -> Signal {
    tokio::time::timeout(Duration::from_secs(3), link.recv()).await.expect("no signal within 3 s").unwrap().expect("link closed")
}

async fn tcp_link(s: &Server) -> SignalLink {
    let peer = Peer::tunnel(s.addr, s.fp, TunnelOpen::Signal).await.unwrap();
    peer.signal(s.addr, s.fp).await.unwrap()
}

async fn register(link: &SignalLink) -> u32 {
    link.send(&Signal::Register).await.unwrap();
    let Signal::Registered { id } = recv(link).await else { panic!("expected Registered") };
    id
}

/// A closed connection reads as EOF or an error within `wait`.
async fn closed_within(mut s: TcpStream, wait: Duration) -> bool {
    let mut buf = [0u8; 256];
    let end = async {
        loop {
            match s.read(&mut buf).await {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
        }
    };
    tokio::time::timeout(wait, end).await.is_ok()
}

#[tokio::test(flavor = "current_thread")]
async fn signal_over_tcp_registers() {
    let s = start(None).await;
    let link = tcp_link(&s).await;
    assert!(link.is_tunnel());
    assert!(featherdesk_proto::is_valid_id(register(&link).await));
}

#[tokio::test(flavor = "current_thread")]
async fn reach_falls_back_to_tcp() {
    let id = Identity::generate();
    let listener = SignalListener::bind(any_local(), &id).unwrap();
    let signal = listener.local_addr();
    let store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
    let tunnels = Tunnels::default();
    // The TCP front is on a port with no UDP listener: UDP gets no answer.
    let front = TcpFront::bind(any_local(), &id, signal, None, tunnels.clone()).await.unwrap();
    tokio::spawn(serve_with(listener, Arc::new(FakeGitHub), store, None, tunnels));
    let start = Instant::now();
    let (peer, link) = Peer::reach(front.local_addr(), id.fingerprint(), false).await.unwrap();
    assert!(peer.is_tunnel());
    assert!(start.elapsed() < UDP_WAIT + Duration::from_secs(2));
    register(&link).await;
}

const SECRET: [u8; 4] = *b"K7QX";

/// PAKE and Allow between `ctl` and `cli`, the client sending `cli_addrs`.
/// Returns what the controller and the client heard.
async fn allow(ctl: &SignalLink, cli: &SignalLink, id: u32, cli_addrs: Vec<SocketAddr>) -> (Signal, Signal) {
    let (pake, msg) = ControllerPake::start(&SessionCode { id, secret: SECRET });
    ctl.send(&Signal::Connect { id, pake: msg, addrs: vec![] }).await.unwrap();
    let Signal::Request { req, pake: msg_a, .. } = recv(cli).await else { panic!("expected Request") };
    let fp = Fingerprint([5; 32]);
    let (_pending, msg_b, confirm) = client_respond(&SessionCode { id, secret: SECRET }, &msg_a, &fp).unwrap();
    cli.send(&Signal::PakeReply { req, pake: msg_b, confirm, fingerprint: fp.0 }).await.unwrap();
    let Signal::ClientPake { pake: b, confirm: c, fingerprint } = recv(ctl).await else { panic!("expected ClientPake") };
    let (_keys, mine) = pake.finish(&b, &c, &Fingerprint(fingerprint)).unwrap();
    ctl.send(&Signal::ControllerConfirm { confirm: mine }).await.unwrap();
    assert!(matches!(recv(cli).await, Signal::PakeConfirm { .. }));
    cli.send(&Signal::Answer { req, allow: true, addrs: cli_addrs }).await.unwrap();
    (recv(ctl).await, recv(cli).await)
}

async fn logged_in_controller(s: &Server) -> SignalLink {
    let link = connect_signal(s.addr, s.fp).await.unwrap();
    link.send(&Signal::StartLogin).await.unwrap();
    assert!(matches!(recv(&link).await, Signal::LoginCode { .. }));
    assert!(matches!(recv(&link).await, Signal::LoggedIn { .. }));
    link
}

#[tokio::test(flavor = "current_thread")]
async fn tunnelled_app_sends_no_observed_candidate() {
    let s = start(None).await;
    let cli = tcp_link(&s).await;
    let id = register(&cli).await;
    let ctl = logged_in_controller(&s).await;
    let (to_ctl, to_cli) = allow(&ctl, &cli, id, vec![]).await;
    assert_eq!(to_ctl, Signal::Allowed { addrs: vec![], relay: None });
    let Signal::Punch { addrs, .. } = to_cli else { panic!("expected Punch, got {to_cli:?}") };
    assert_eq!(addrs.len(), 1, "the controller (UDP) still has the address the server saw");
}

#[tokio::test(flavor = "current_thread")]
async fn relay_tunnel_session_with_udp_side() {
    let relay = Relay::bind(any_local()).await.unwrap();
    let s = start(Some(relay)).await;
    let al = s.relay.as_ref().unwrap().allocate();
    let relay_addr = s.relay.as_ref().unwrap().local_addr();

    let client = Peer::bind(any_local()).unwrap();
    client.relay_bind(relay_addr, &al.client);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let client_id = Identity::generate();
    client.accept_sessions(&client_id).unwrap();
    let secret = Secret::generate();
    let accepting = tokio::spawn(async move { client.accept_authorized(&secret).await });

    let controller = Peer::tunnel(s.addr, s.fp, TunnelOpen::Relay { token: al.controller }).await.unwrap();
    let ctl = controller.connect(s.addr, client_id.fingerprint()).await.unwrap();
    ctl.authenticate(&secret).await.unwrap();
    let cli = accepting.await.unwrap().unwrap();
    ctl.send(&Message::RequestKeyframe).await.unwrap();
    assert!(matches!(cli.recv().await.unwrap(), Some(Message::RequestKeyframe)));
    cli.send(&Message::InputBlocked).await.unwrap();
    assert!(matches!(ctl.recv().await.unwrap(), Some(Message::InputBlocked)));
    assert!(s.relay.as_ref().unwrap().usage(al.id).unwrap().tcp);
}

#[tokio::test(flavor = "current_thread")]
async fn garbage_on_tcp_port_is_closed() {
    let s = start(None).await;
    let mut raw = TcpStream::connect(s.addr).await.unwrap();
    raw.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
    assert!(closed_within(raw, Duration::from_secs(5)).await);
    let link = tcp_link(&s).await;
    register(&link).await;
}

#[tokio::test(flavor = "current_thread")]
async fn silent_tcp_connection_times_out() {
    let s = start(None).await;
    let raw = TcpStream::connect(s.addr).await.unwrap();
    assert!(closed_within(raw, TUNNEL_WAIT + Duration::from_secs(1)).await);
}

#[tokio::test(flavor = "current_thread")]
async fn relay_tunnel_without_relay_is_closed() {
    let s = start(None).await;
    let (mut r, _w) = tunnel_connect(s.addr, s.fp, TunnelOpen::Relay { token: [1; 16] }).await.unwrap();
    let got = tokio::time::timeout(Duration::from_secs(2), r.recv()).await.expect("closed within 2 s");
    assert!(matches!(got, Ok(None) | Err(_)));
}

/// A relay end whose app stops reading (a saturated downlink) must still get
/// what that app sends through to the other side.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stalled_reader_does_not_block_its_sends() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let relay = Relay::bind(any_local()).await.unwrap();
    let s = start(Some(relay)).await;
    let r = s.relay.as_ref().unwrap();
    let al = r.allocate();
    let relay_addr = r.local_addr();

    let udp = std::net::UdpSocket::bind(any_local()).unwrap();
    udp.send_to(&featherdesk_proto::bind_packet(&al.client), relay_addr).unwrap();
    // The controller's tunnel: it sends, but never reads.
    let (_never_read, mut w) = tunnel_connect(s.addr, s.fp, TunnelOpen::Relay { token: al.controller }).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;

    // The client floods video towards the controller until the test ends.
    let stop = Arc::new(AtomicBool::new(false));
    let flood = {
        let (udp, stop) = (udp.try_clone().unwrap(), stop.clone());
        std::thread::spawn(move || {
            let d = [7u8; 1200];
            while !stop.load(Ordering::Relaxed) {
                let _ = udp.send_to(&d, relay_addr);
            }
        })
    };
    tokio::time::sleep(Duration::from_secs(2)).await;

    w.send(b"input").await.unwrap();
    udp.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let mut buf = [0u8; 2048];
    let got = udp.recv_from(&mut buf).map(|(n, _)| buf[..n].to_vec());
    stop.store(true, Ordering::Relaxed);
    flood.join().unwrap();
    assert_eq!(got.ok().as_deref(), Some(&b"input"[..]));
}

/// A raw signal tunnel (no QUIC on it); dropping it closes the TCP stream at once.
async fn raw_tunnel(s: &Server) -> (featherdesk_net::TunnelRead, featherdesk_net::TunnelWrite) {
    tunnel_connect(s.addr, s.fp, TunnelOpen::Signal).await.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tunnels_over_per_ip_cap_are_closed() {
    let s = start_with(None, Tunnels::with_caps(2, 100)).await;
    let a = tcp_link(&s).await;
    register(&a).await;
    let b = raw_tunnel(&s).await;
    let over = TcpStream::connect(s.addr).await.unwrap();
    assert!(closed_within(over, Duration::from_secs(1)).await, "a third tunnel from one IP stayed open");
    drop(b);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let c = tcp_link(&s).await;
    register(&c).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tunnels_over_total_cap_are_closed() {
    let s = start_with(None, Tunnels::with_caps(100, 1)).await;
    let a = raw_tunnel(&s).await;
    let over = TcpStream::connect(s.addr).await.unwrap();
    assert!(closed_within(over, Duration::from_secs(1)).await, "a tunnel over the total cap stayed open");
    drop(a);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let c = tcp_link(&s).await;
    register(&c).await;
}
