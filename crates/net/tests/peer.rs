use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use featherdesk_net::*;
use featherdesk_proto::{Message, PUNCH, Signal, parse_bind};

fn any_local() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

fn local_port(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

fn raw_socket() -> UdpSocket {
    let s = UdpSocket::bind(any_local()).unwrap();
    s.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
    s
}

#[tokio::test(flavor = "current_thread")]
async fn signal_and_session_share_one_port() {
    let server_id = Identity::generate();
    let listener = SignalListener::bind(any_local(), &server_id).unwrap();
    let server_addr = listener.local_addr();
    let server = tokio::spawn(async move {
        let link = listener.accept().await.unwrap();
        let seen = link.remote_addr();
        let got = link.recv().await.unwrap();
        (link, seen, got)
    });

    let client = Peer::bind(any_local()).unwrap();
    let link = client.signal(server_addr, server_id.fingerprint()).await.unwrap();
    let client_id = Identity::generate();
    client.accept_sessions(&client_id).unwrap();
    let port = client.local_addr().port();

    let secret = Secret::generate();
    let accepting = {
        let client = client.clone();
        tokio::spawn(async move { client.accept_authorized(&secret).await })
    };
    let controller = Peer::bind(any_local()).unwrap();
    let session = controller.connect(local_port(port), client_id.fingerprint()).await.unwrap();
    session.authenticate(&secret).await.unwrap();
    let _accepted = accepting.await.unwrap().unwrap();

    link.send(&Signal::Register).await.unwrap();
    let (_link, seen, got) = server.await.unwrap();
    assert_eq!(seen.port(), port);
    assert_eq!(got, Some(Signal::Register));
}

#[tokio::test(flavor = "current_thread")]
async fn punch_reaches_raw_socket() {
    let peer = Peer::bind(any_local()).unwrap();
    let raw = raw_socket();
    peer.punch(&[raw.local_addr().unwrap()]);
    let mut buf = [0u8; 64];
    let (n, from) = raw.recv_from(&mut buf).unwrap();
    assert_eq!(&buf[..n], &PUNCH);
    assert_eq!(from.port(), peer.local_addr().port());
}

#[tokio::test(flavor = "current_thread")]
async fn relay_bind_sends_bind_packet() {
    let peer = Peer::bind(any_local()).unwrap();
    let raw = raw_socket();
    peer.relay_bind(raw.local_addr().unwrap(), &[5u8; 16]);
    let mut buf = [0u8; 64];
    let (n, from) = raw.recv_from(&mut buf).unwrap();
    assert_eq!(parse_bind(&buf[..n]), Some([5u8; 16]));
    assert_eq!(from.port(), peer.local_addr().port());
}

#[tokio::test(flavor = "current_thread")]
async fn silent_connection_does_not_block_authorized_one() {
    let client = Peer::bind(any_local()).unwrap();
    let id = Identity::generate();
    client.accept_sessions(&id).unwrap();
    let addr = local_port(client.local_addr().port());
    let secret = Secret::generate();
    let start = Instant::now();
    let accepting = {
        let client = client.clone();
        tokio::spawn(async move { client.accept_authorized(&secret).await })
    };

    // A connects and never authenticates.
    let a = Peer::bind(any_local()).unwrap();
    let _silent = a.connect(addr, id.fingerprint()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    // B connects and authenticates.
    let b = Peer::bind(any_local()).unwrap();
    let good = b.connect(addr, id.fingerprint()).await.unwrap();
    good.authenticate(&secret).await.unwrap();

    let won = tokio::time::timeout(Duration::from_secs(3), accepting).await.unwrap().unwrap().unwrap();
    assert!(start.elapsed() < Duration::from_secs(1), "took {:?}", start.elapsed());
    good.send(&Message::VideoConfig { width: 1, height: 1 }).await.unwrap();
    assert_eq!(won.recv().await.unwrap(), Some(Message::VideoConfig { width: 1, height: 1 }));
}

#[tokio::test(flavor = "current_thread")]
async fn new_identity_is_used_for_next_session() {
    let client = Peer::bind(any_local()).unwrap();
    let id1 = Identity::generate();
    let id2 = Identity::generate();
    client.accept_sessions(&id1).unwrap();
    client.accept_sessions(&id2).unwrap();
    let addr = local_port(client.local_addr().port());
    let _accepting = {
        let client = client.clone();
        tokio::spawn(async move { client.accept_authorized(&Secret::generate()).await })
    };
    let controller = Peer::bind(any_local()).unwrap();
    assert!(matches!(controller.connect(addr, id1.fingerprint()).await, Err(NetError::FingerprintMismatch)));
    assert!(controller.connect(addr, id2.fingerprint()).await.is_ok());
}

#[tokio::test(flavor = "current_thread")]
async fn shutdown_with_signal_link_open_is_quick() {
    let server_id = Identity::generate();
    let listener = SignalListener::bind(any_local(), &server_id).unwrap();
    let server_addr = listener.local_addr();
    let _server = tokio::spawn(async move {
        let link = listener.accept().await.unwrap();
        let _ = link.recv().await;
    });

    let client = Peer::bind(any_local()).unwrap();
    let _link = client.signal(server_addr, server_id.fingerprint()).await.unwrap();
    let id = Identity::generate();
    client.accept_sessions(&id).unwrap();
    let secret = Secret::generate();
    let accepting = {
        let client = client.clone();
        tokio::spawn(async move { client.accept_authorized(&secret).await })
    };
    let controller = Peer::bind(any_local()).unwrap();
    let theirs = controller.connect(local_port(client.local_addr().port()), id.fingerprint()).await.unwrap();
    theirs.authenticate(&secret).await.unwrap();
    let mine = accepting.await.unwrap().unwrap();

    let start = Instant::now();
    mine.shutdown("done").await;
    assert!(start.elapsed() < Duration::from_millis(500), "took {:?}", start.elapsed());
    let r = tokio::time::timeout(Duration::from_secs(2), theirs.recv()).await.unwrap();
    assert!(matches!(r, Ok(None)), "{r:?}");
}

#[tokio::test(flavor = "current_thread")]
async fn stopped_peer_accepts_no_sessions() {
    let client = Peer::bind(any_local()).unwrap();
    let id = Identity::generate();
    client.accept_sessions(&id).unwrap();
    client.stop_sessions();
    let controller = Peer::bind(any_local()).unwrap();
    let r = tokio::time::timeout(Duration::from_secs(2), controller.connect(local_port(client.local_addr().port()), id.fingerprint())).await;
    assert!(!matches!(r, Ok(Ok(_))), "a stopped peer accepted a session");
}
