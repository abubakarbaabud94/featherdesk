//! Sessions over iroh, offline: relays off, loopback addresses only.

use std::time::Duration;

use featherdesk_net::*;
use featherdesk_proto::{Message, VideoFrame};

fn offline() -> NetConfig {
    NetConfig { relays: Relays::Off, lookup: false, bind: Some("127.0.0.1:0".parse().unwrap()), ..NetConfig::default() }
}

async fn node(accept: &[&[u8]]) -> Node {
    Node::bind(SecretKey::generate(), &offline(), accept).await.unwrap()
}

/// A client node (accepting sessions) and a controller node.
async fn nodes() -> (Node, Node) {
    (node(&[ALPN]).await, node(&[]).await)
}

/// An authorized session: (client side, controller side).
async fn session_pair(client: &Node, controller: &Node) -> (Session, Session) {
    let secret = Secret::generate();
    let addr = client.addr().await;
    let accept = client.accept_authorized(controller.id(), &secret);
    let connect = async {
        let s = controller.connect(addr).await.unwrap();
        s.authenticate(&secret).await.unwrap();
        s
    };
    let (c, s) = tokio::join!(tokio::time::timeout(Duration::from_secs(10), accept), connect);
    (c.expect("accepted within 10 s").unwrap(), s)
}

#[test]
fn target_text_round_trips() {
    let id = SecretKey::generate().public();
    let bare = id.to_string();
    let t: Target = bare.parse().unwrap();
    assert_eq!(t, Target { id, direct: None });
    assert_eq!(t.to_string(), bare);

    let hinted = format!("{id}@127.0.0.1:9");
    let t: Target = hinted.parse().unwrap();
    assert_eq!(t, Target { id, direct: Some("127.0.0.1:9".parse().unwrap()) });
    assert_eq!(t.to_string(), hinted);

    assert_eq!("nope".parse::<Target>(), Err(BadTarget));
    assert_eq!(format!("{id}@nope").parse::<Target>(), Err(BadTarget));
}

#[test]
fn addr_codec_round_trips() {
    let id = SecretKey::generate().public();
    let relay: RelayUrl = "https://relay.example.com".parse().unwrap();
    let a = EndpointAddr::new(id)
        .with_relay_url(relay)
        .with_ip_addr("192.0.2.1:4433".parse().unwrap())
        .with_ip_addr("[2001:db8::1]:4433".parse().unwrap());
    assert_eq!(decode_addr(&encode_addr(&a)).unwrap(), a);
    assert!(decode_addr(&[0xff, 0x00, 0x13]).is_err());
}

#[tokio::test(flavor = "current_thread")]
async fn session_round_trip_with_auth() {
    let (client, controller) = nodes().await;
    let (c, s) = session_pair(&client, &controller).await;
    s.send(&Message::RequestKeyframe).await.unwrap();
    assert_eq!(c.recv().await.unwrap(), Some(Message::RequestKeyframe));
    let big = VideoFrame { seq: 1, ts_us: 2, keyframe: true, data: vec![7; 100_000] };
    c.send_frame(&big).await.unwrap();
    assert_eq!(s.recv_frame().await.unwrap(), Some(big));
}

/// Review Focus 3: a connection from any ID but the confirmed controller is
/// closed, even with the right secret, and the right one still gets in.
#[tokio::test(flavor = "current_thread")]
async fn accept_authorized_ignores_other_ids() {
    let (client, controller) = nodes().await;
    let stranger = node(&[]).await;
    let secret = Secret::generate();
    let addr = client.addr().await;
    let accepting = client.accept_authorized(controller.id(), &secret);
    let others = async {
        let seen = match stranger.connect(addr.clone()).await {
            Ok(s) => {
                let _ = s.authenticate(&secret).await;
                tokio::time::timeout(Duration::from_secs(5), s.recv()).await.expect("closed within 5 s")
            }
            Err(e) => Err(e),
        };
        let s = controller.connect(addr).await.unwrap();
        s.authenticate(&secret).await.unwrap();
        (seen, s)
    };
    let (accepted, (seen, _s)) = tokio::join!(tokio::time::timeout(Duration::from_secs(15), accepting), others);
    assert!(!matches!(seen, Ok(Some(_))), "the stranger got a message: {seen:?}");
    let session = accepted.expect("the controller is accepted within 15 s").unwrap();
    assert_eq!(session.remote_id(), controller.id());
}

#[tokio::test(flavor = "current_thread")]
async fn session_path_is_direct_on_loopback() {
    let (client, controller) = nodes().await;
    let (_c, s) = session_pair(&client, &controller).await;
    assert_eq!(s.path(), Path::Direct);
}

#[tokio::test(flavor = "current_thread")]
async fn frames_arrive() {
    let (client, controller) = nodes().await;
    let (c, s) = session_pair(&client, &controller).await;
    let sender = async {
        for seq in 0..50u64 {
            let f = VideoFrame { seq, ts_us: seq * 33_000, keyframe: seq == 0, data: vec![seq as u8; 10_000] };
            c.send_frame(&f).await.unwrap();
        }
    };
    let receiver = async {
        let mut got = Vec::new();
        while got.len() < 50 {
            got.push(s.recv_frame().await.unwrap().expect("stream ended early"));
        }
        got
    };
    let ((), mut got) = tokio::join!(sender, receiver);
    got.sort_by_key(|f| f.seq);
    for (i, f) in got.iter().enumerate() {
        assert_eq!(f.seq, i as u64);
        assert_eq!(f.data, vec![i as u8; 10_000]);
        assert_eq!(f.keyframe, i == 0);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn peer_vanishes_detected() {
    let controller = node(&[]).await;
    let ctl_id = controller.id();
    let secret = Secret::generate();
    let (addr_tx, addr_rx) = std::sync::mpsc::channel();
    let (go_tx, go_rx) = tokio::sync::oneshot::channel::<()>();

    // The client lives on its own runtime in its own thread. Killing that
    // runtime stops its socket without a CONNECTION_CLOSE, like a killed process.
    let peer = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let client = Node::bind(SecretKey::generate(), &offline(), &[ALPN]).await.unwrap();
            addr_tx.send(client.addr().await).unwrap();
            let session = client.accept_authorized(ctl_id, &secret).await.unwrap();
            go_rx.await.unwrap();
            std::mem::forget(session);
            std::mem::forget(client);
        });
        drop(rt);
    });

    let addr = tokio::task::spawn_blocking(move || addr_rx.recv().unwrap()).await.unwrap();
    let s = controller.connect(addr).await.unwrap();
    s.authenticate(&secret).await.unwrap();
    // Let the client accept before it vanishes.
    tokio::time::sleep(Duration::from_millis(300)).await;
    go_tx.send(()).unwrap();
    tokio::task::spawn_blocking(move || peer.join().unwrap()).await.unwrap();

    let res = tokio::time::timeout(Duration::from_secs(20), s.recv()).await;
    let inner = res.expect("controller did not notice the vanished peer");
    assert!(matches!(inner, Err(_) | Ok(None)));
}

/// A `recv_frame` future dropped mid-read (it lost a `select!` race) must not lose the frame.
#[tokio::test(flavor = "current_thread")]
async fn recv_frame_is_cancel_safe() {
    let (client, controller) = nodes().await;
    let (c, s) = session_pair(&client, &controller).await;
    let sender = async {
        for seq in 0..20u64 {
            let f = VideoFrame { seq, ts_us: 0, keyframe: false, data: vec![seq as u8; 200_000] };
            c.send_frame(&f).await.unwrap();
        }
    };
    let receiver = async {
        let mut got = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while got.len() < 20 {
            assert!(tokio::time::Instant::now() < deadline, "frames lost: got {} of 20", got.len());
            if let Ok(f) = tokio::time::timeout(Duration::from_micros(200), s.recv_frame()).await {
                got.push(f.unwrap().unwrap());
            }
        }
        got
    };
    let ((), mut got) = tokio::join!(sender, receiver);
    got.sort_by_key(|f| f.seq);
    for (i, f) in got.iter().enumerate() {
        assert_eq!(f.seq, i as u64);
        assert_eq!(f.data, vec![i as u8; 200_000]);
    }
}

/// `shutdown` delivers the close even when the caller's runtime ends right
/// after, so the peer sees a clean end (None).
#[tokio::test(flavor = "current_thread")]
async fn shutdown_reaches_peer() {
    let client = node(&[ALPN]).await;
    let secret = Secret::generate();
    let addr = client.addr().await;
    let ctl_key = SecretKey::generate();
    let ctl_id = ctl_key.public();
    let controller = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let n = Node::bind(ctl_key, &offline(), &[]).await.unwrap();
            let s = n.connect(addr).await.unwrap();
            s.authenticate(&secret).await.unwrap();
            s.shutdown("bye").await;
        });
        drop(rt);
    });
    let c = client.accept_authorized(ctl_id, &secret).await.unwrap();
    tokio::task::spawn_blocking(move || controller.join().unwrap()).await.unwrap();
    let res = tokio::time::timeout(Duration::from_secs(3), c.recv()).await;
    let msg = res.expect("peer did not see the close within 3 s");
    assert!(matches!(msg, Ok(None)), "expected a clean end, got {msg:?}");
}

/// A receiver that stops reading must stall the sender after a few frames.
#[tokio::test(flavor = "current_thread")]
async fn sender_is_backpressured() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (client, controller) = nodes().await;
    let (c, _s) = session_pair(&client, &controller).await; // the controller never reads frames
    let sent = Arc::new(AtomicUsize::new(0));
    let counter = sent.clone();
    let sending = async move {
        for seq in 0..50u64 {
            let f = VideoFrame { seq, ts_us: 0, keyframe: false, data: vec![0; 50_000] };
            c.send_frame(&f).await.unwrap();
            counter.fetch_add(1, Ordering::SeqCst);
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(1), sending).await;
    let n = sent.load(Ordering::SeqCst);
    assert!(n <= MAX_FRAMES_IN_FLIGHT as usize, "sender queued {n} frames without the receiver reading");
}

/// A message sent right before `shutdown` must still arrive.
#[tokio::test(flavor = "current_thread")]
async fn message_before_shutdown_is_delivered() {
    let client = node(&[ALPN]).await;
    let secret = Secret::generate();
    let addr = client.addr().await;
    let ctl_key = SecretKey::generate();
    let ctl_id = ctl_key.public();
    let controller = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let n = Node::bind(ctl_key, &offline(), &[]).await.unwrap();
            let s = n.connect(addr).await.unwrap();
            s.authenticate(&secret).await.unwrap();
            s.send(&Message::RestartingElevated).await.unwrap();
            s.shutdown("bye").await;
        });
        drop(rt);
    });
    let c = client.accept_authorized(ctl_id, &secret).await.unwrap();
    tokio::task::spawn_blocking(move || controller.join().unwrap()).await.unwrap();
    let msg = tokio::time::timeout(Duration::from_secs(3), c.recv()).await.expect("nothing within 3 s");
    assert!(matches!(msg, Ok(Some(Message::RestartingElevated))), "got {msg:?}");
}

#[test]
fn secret_text_roundtrip() {
    let s = Secret::generate();
    let text = s.to_string();
    assert_eq!(text.len(), 32);
    assert_eq!(text.parse::<Secret>().unwrap(), s);
    assert_ne!(Secret::generate(), s);
    assert!("abc".parse::<Secret>().is_err());
}

#[tokio::test(flavor = "current_thread")]
async fn controller_without_secret_is_refused() {
    let (client, controller) = nodes().await;
    let secret = Secret::generate();
    let addr = client.addr().await;
    let intruder = async {
        let s = controller.connect(addr).await.unwrap();
        s.authenticate(&Secret::generate()).await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), s.recv()).await.expect("closed within 3 s")
    };
    let accepting = tokio::time::timeout(Duration::from_millis(1500), client.accept_authorized(controller.id(), &secret));
    let (seen, accepted) = tokio::join!(intruder, accepting);
    assert!(accepted.is_err(), "a wrong secret must not give a session");
    assert!(!matches!(seen, Ok(Some(_))), "intruder got a message: {seen:?}");
}
