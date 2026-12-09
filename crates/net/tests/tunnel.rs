//! TCP tunnels: QUIC datagrams through TLS to a stand-in for the server.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use featherdesk_net::*;
use featherdesk_proto::{Message, Signal, TunnelOpen, VideoFrame};
use tokio::net::TcpListener;
use tokio::sync::Mutex;

fn any_local() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

/// Copies frames from `r` to `w` until either ends.
async fn pipe(mut r: TunnelRead, mut w: TunnelWrite) {
    while let Ok(Some(d)) = r.recv().await {
        if w.send(&d).await.is_err() {
            break;
        }
    }
}

/// A mini relay: accepts two tunnels and pairs them. Returns its address, the
/// opens it saw, and a switch that drops both TCP streams.
async fn pairing_relay(id: &Identity) -> (SocketAddr, Arc<Mutex<Vec<TunnelOpen>>>, tokio::sync::oneshot::Sender<()>) {
    let tcp = TcpListener::bind(any_local()).await.unwrap();
    let addr = tcp.local_addr().unwrap();
    let acceptor = TunnelAcceptor::new(id).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (kill, killed) = tokio::sync::oneshot::channel::<()>();
    let opens = seen.clone();
    tokio::spawn(async move {
        let (s1, _) = tcp.accept().await.unwrap();
        let (o1, r1, w1) = acceptor.accept(s1).await.unwrap();
        let (s2, _) = tcp.accept().await.unwrap();
        let (o2, r2, w2) = acceptor.accept(s2).await.unwrap();
        opens.lock().await.extend([o1, o2]);
        tokio::select! {
            _ = pipe(r1, w2) => {}
            _ = pipe(r2, w1) => {}
            _ = killed => {}
        }
    });
    (addr, seen, kill)
}

/// A stand-in server: QUIC signal listener on UDP port P, and on TCP port P a
/// front that pipes `Signal` tunnels to it through a local UDP socket.
async fn signal_server(id: &Identity) -> SocketAddr {
    // The same port number over UDP and TCP. Windows reserves some TCP port
    // ranges, so take a TCP port first and retry if UDP has it taken.
    let (tcp, listener) = loop {
        let tcp = TcpListener::bind(any_local()).await.unwrap();
        if let Ok(l) = SignalListener::bind(tcp.local_addr().unwrap(), id) {
            break (tcp, l);
        }
    };
    let addr = listener.local_addr();
    tokio::spawn(async move {
        while let Ok(link) = listener.accept().await {
            tokio::spawn(async move {
                // Keep the link open; answer nothing.
                let _ = link.recv().await;
            });
        }
    });
    let acceptor = TunnelAcceptor::new(id).unwrap();
    tokio::spawn(async move {
        loop {
            let (s, _) = tcp.accept().await.unwrap();
            let (open, mut r, mut w) = acceptor.accept(s).await.unwrap();
            assert_eq!(open, TunnelOpen::Signal);
            let udp = Arc::new(tokio::net::UdpSocket::bind(any_local()).await.unwrap());
            udp.connect(addr).await.unwrap();
            let u2 = udp.clone();
            tokio::spawn(async move {
                while let Ok(Some(d)) = r.recv().await {
                    let _ = u2.send(&d).await;
                }
            });
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                while let Ok(n) = udp.recv(&mut buf).await {
                    if w.send(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    addr
}

#[tokio::test(flavor = "current_thread")]
async fn tunnel_carries_datagrams_both_ways() {
    let id = Identity::generate();
    let tcp = TcpListener::bind(any_local()).await.unwrap();
    let addr = tcp.local_addr().unwrap();
    let acceptor = TunnelAcceptor::new(&id).unwrap();
    let server = tokio::spawn(async move {
        let (s, _) = tcp.accept().await.unwrap();
        let (open, mut r, mut w) = acceptor.accept(s).await.unwrap();
        let got = r.recv().await.unwrap().unwrap();
        w.send(b"pong").await.unwrap();
        let _ = r.recv().await;
        (open, got)
    });
    let (mut r, mut w) = tunnel_connect(addr, id.fingerprint(), TunnelOpen::Relay { token: [5; 16] }).await.unwrap();
    w.send(b"ping").await.unwrap();
    assert_eq!(r.recv().await.unwrap().as_deref(), Some(&b"pong"[..]));
    drop((r, w));
    let (open, got) = server.await.unwrap();
    assert_eq!(open, TunnelOpen::Relay { token: [5; 16] });
    assert_eq!(got, b"ping");
}

/// Two peers on tunnels, paired by the mini relay, with a session between them.
async fn tunnelled_session() -> (Session, Session, Arc<Mutex<Vec<TunnelOpen>>>, tokio::sync::oneshot::Sender<()>) {
    let server_id = Identity::generate();
    let (relay, opens, kill) = pairing_relay(&server_id).await;
    let client = Peer::tunnel(relay, server_id.fingerprint(), TunnelOpen::Relay { token: [1; 16] }).await.unwrap();
    let controller = Peer::tunnel(relay, server_id.fingerprint(), TunnelOpen::Relay { token: [2; 16] }).await.unwrap();
    assert!(client.is_tunnel() && controller.is_tunnel());
    let client_id = Identity::generate();
    client.accept_sessions(&client_id).unwrap();
    let secret = Secret::generate();
    let accepting = tokio::spawn(async move { client.accept_authorized(&secret).await });
    let s = controller.connect(relay, client_id.fingerprint()).await.unwrap();
    s.authenticate(&secret).await.unwrap();
    let c = accepting.await.unwrap().unwrap();
    (s, c, opens, kill)
}

#[tokio::test(flavor = "current_thread")]
async fn session_over_tunnels() {
    let (ctl, cli, opens, _kill) = tunnelled_session().await;
    assert_eq!(*opens.lock().await, vec![TunnelOpen::Relay { token: [1; 16] }, TunnelOpen::Relay { token: [2; 16] }]);
    ctl.send(&Message::RequestKeyframe).await.unwrap();
    assert!(matches!(cli.recv().await.unwrap(), Some(Message::RequestKeyframe)));
    let frame = VideoFrame { seq: 1, ts_us: 7, keyframe: true, data: (0..200_000).map(|i| i as u8).collect() };
    cli.send_frame(&frame).await.unwrap();
    assert_eq!(ctl.recv_frame().await.unwrap(), Some(frame));
}

#[tokio::test(flavor = "current_thread")]
async fn tunnel_pins_server_fingerprint() {
    let server_id = Identity::generate();
    let (relay, _, _kill) = pairing_relay(&server_id).await;
    let wrong = Identity::generate().fingerprint();
    let r = Peer::tunnel(relay, wrong, TunnelOpen::Signal).await;
    assert!(matches!(r, Err(NetError::FingerprintMismatch)), "{:?}", r.err());
}

#[tokio::test(flavor = "current_thread")]
async fn dropped_tunnel_ends_session() {
    let (ctl, cli, _, kill) = tunnelled_session().await;
    let _ = kill.send(());
    let start = Instant::now();
    let ends = async {
        while let Ok(Some(_)) = ctl.recv().await {}
        while let Ok(Some(_)) = cli.recv().await {}
    };
    tokio::time::timeout(Duration::from_secs(12), ends).await.expect("both sides see the end");
    assert!(start.elapsed() < Duration::from_secs(12));
}

#[tokio::test(flavor = "current_thread")]
async fn reach_prefers_udp() {
    let id = Identity::generate();
    let server = signal_server(&id).await;
    let (peer, link) = Peer::reach(server, id.fingerprint(), false).await.unwrap();
    assert!(!peer.is_tunnel());
    assert!(!link.is_tunnel());
    link.send(&Signal::Register).await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn reach_with_force_tcp_uses_tunnel() {
    let id = Identity::generate();
    let server = signal_server(&id).await;
    let (peer, link) = Peer::reach(server, id.fingerprint(), true).await.unwrap();
    assert!(peer.is_tunnel());
    assert!(link.is_tunnel());
    assert_eq!(link.remote_addr(), server);
    link.send(&Signal::Register).await.unwrap();
}
