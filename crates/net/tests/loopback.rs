use std::net::SocketAddr;
use std::time::Duration;

use featherdesk_net::*;
use featherdesk_proto::{Message, VideoFrame};

fn any_local() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

#[test]
fn fingerprint_text_roundtrip() {
    let fp = Identity::generate().fingerprint();
    let text = fp.to_string();
    assert_eq!(text.len(), 64);
    assert_eq!(text, text.to_lowercase());
    assert_eq!(text.parse::<Fingerprint>().unwrap(), fp);
    assert!("xyz".parse::<Fingerprint>().is_err());
}

#[tokio::test(flavor = "current_thread")]
async fn connect_with_right_fingerprint() {
    let id = Identity::generate();
    let listener = Listener::bind(any_local(), &id).unwrap();
    let addr = listener.local_addr();
    let fp = id.fingerprint();

    let server = async {
        let s = listener.accept().await.unwrap();
        let got = s.recv().await.unwrap();
        s.send(&Message::RequestKeyframe).await.unwrap();
        (s, got)
    };
    let client = async {
        let c = connect(addr, fp).await.unwrap();
        c.send(&Message::VideoConfig { width: 1920, height: 1080 }).await.unwrap();
        let got = c.recv().await.unwrap();
        (c, got)
    };
    let ((_s, from_controller), (_c, from_client)) = tokio::join!(server, client);
    assert_eq!(from_controller, Some(Message::VideoConfig { width: 1920, height: 1080 }));
    assert_eq!(from_client, Some(Message::RequestKeyframe));
}

#[tokio::test(flavor = "current_thread")]
async fn wrong_fingerprint_rejected() {
    let id = Identity::generate();
    let other = Identity::generate();
    let listener = Listener::bind(any_local(), &id).unwrap();
    let addr = listener.local_addr();

    let _accept = tokio::spawn(async move {
        let _ = listener.accept().await;
    });
    let res = tokio::time::timeout(Duration::from_secs(10), connect(addr, other.fingerprint()))
        .await
        .expect("connect must fail fast, not hang");
    assert!(matches!(res, Err(NetError::FingerprintMismatch)), "got {:?}", res.err());
}

#[tokio::test(flavor = "current_thread")]
async fn frames_arrive() {
    let id = Identity::generate();
    let listener = Listener::bind(any_local(), &id).unwrap();
    let addr = listener.local_addr();
    let fp = id.fingerprint();

    let sender = async {
        let s = listener.accept().await.unwrap();
        for seq in 0..50u64 {
            let f = VideoFrame { seq, ts_us: seq * 33_000, keyframe: seq == 0, data: vec![seq as u8; 10_000] };
            s.send_frame(&f).await.unwrap();
        }
        s
    };
    let receiver = async {
        let c = connect(addr, fp).await.unwrap();
        let mut got = Vec::new();
        while got.len() < 50 {
            got.push(c.recv_frame().await.unwrap().expect("stream ended early"));
        }
        (c, got)
    };
    let (_s, (_c, mut got)) = tokio::join!(sender, receiver);
    got.sort_by_key(|f| f.seq);
    for (i, f) in got.iter().enumerate() {
        assert_eq!(f.seq, i as u64);
        assert_eq!(f.data, vec![i as u8; 10_000]);
        assert_eq!(f.keyframe, i == 0);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn peer_vanishes_detected() {
    let id = Identity::generate();
    let fp = id.fingerprint();
    let (addr_tx, addr_rx) = std::sync::mpsc::channel();
    let (go_tx, go_rx) = tokio::sync::oneshot::channel::<()>();

    // The client side lives on its own runtime in its own thread. Killing that
    // runtime stops its socket without sending CONNECTION_CLOSE, like a killed process.
    let peer = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let listener = Listener::bind(any_local(), &id).unwrap();
            addr_tx.send(listener.local_addr()).unwrap();
            let session = listener.accept().await.unwrap();
            go_rx.await.unwrap();
            std::mem::forget(session);
            std::mem::forget(listener);
        });
        drop(rt);
    });

    let addr = tokio::task::spawn_blocking(move || addr_rx.recv().unwrap()).await.unwrap();
    let controller = connect(addr, fp).await.unwrap();
    go_tx.send(()).unwrap();
    tokio::task::spawn_blocking(move || peer.join().unwrap()).await.unwrap();

    let res = tokio::time::timeout(Duration::from_secs(15), controller.recv()).await;
    let inner = res.expect("controller did not notice the vanished peer");
    assert!(matches!(inner, Err(_) | Ok(None)));
}

/// Review fix: a `recv_frame` future that is dropped mid-read (it lost a
/// `select!` race) must not lose the frame.
#[tokio::test(flavor = "current_thread")]
async fn recv_frame_is_cancel_safe() {
    let id = Identity::generate();
    let listener = Listener::bind(any_local(), &id).unwrap();
    let addr = listener.local_addr();
    let fp = id.fingerprint();

    let sender = async {
        let s = listener.accept().await.unwrap();
        for seq in 0..20u64 {
            let f = VideoFrame { seq, ts_us: 0, keyframe: false, data: vec![seq as u8; 200_000] };
            s.send_frame(&f).await.unwrap();
        }
        s
    };
    let receiver = async {
        let c = connect(addr, fp).await.unwrap();
        let mut got = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while got.len() < 20 {
            assert!(tokio::time::Instant::now() < deadline, "frames lost: got {} of 20", got.len());
            // Cancel the read very often, as a select! race would.
            if let Ok(f) = tokio::time::timeout(Duration::from_micros(200), c.recv_frame()).await {
                got.push(f.unwrap().unwrap());
            }
        }
        (c, got)
    };
    let (_s, (_c, mut got)) = tokio::join!(sender, receiver);
    got.sort_by_key(|f| f.seq);
    for (i, f) in got.iter().enumerate() {
        assert_eq!(f.seq, i as u64);
        assert_eq!(f.data, vec![i as u8; 200_000]);
    }
}

/// Review fix: `shutdown` delivers the close to the peer even when the
/// caller's runtime ends right after, so the peer sees a clean end (None).
#[tokio::test(flavor = "current_thread")]
async fn shutdown_reaches_peer() {
    let id = Identity::generate();
    let listener = Listener::bind(any_local(), &id).unwrap();
    let addr = listener.local_addr();
    let fp = id.fingerprint();

    let controller = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let c = connect(addr, fp).await.unwrap();
            c.shutdown("bye").await;
        });
        drop(rt);
    });
    let client = listener.accept().await.unwrap();
    tokio::task::spawn_blocking(move || controller.join().unwrap()).await.unwrap();
    let res = tokio::time::timeout(Duration::from_secs(3), client.recv()).await;
    let msg = res.expect("peer did not see the close within 3 s");
    assert!(matches!(msg, Ok(None)), "expected a clean end, got {msg:?}");
}

/// Review fix: a receiver that stops reading must stall the sender after a
/// few frames, so a slow link drops frames instead of queueing seconds of video.
#[tokio::test(flavor = "current_thread")]
async fn sender_is_backpressured() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let id = Identity::generate();
    let listener = Listener::bind(any_local(), &id).unwrap();
    let addr = listener.local_addr();
    let fp = id.fingerprint();
    let sent = Arc::new(AtomicUsize::new(0));

    let (server, controller) = tokio::join!(listener.accept(), connect(addr, fp));
    let (server, _controller) = (server.unwrap(), controller.unwrap()); // controller never reads frames
    let counter = sent.clone();
    let sending = async move {
        for seq in 0..50u64 {
            let f = VideoFrame { seq, ts_us: 0, keyframe: false, data: vec![0; 50_000] };
            server.send_frame(&f).await.unwrap();
            counter.fetch_add(1, Ordering::SeqCst);
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(1), sending).await;
    let n = sent.load(Ordering::SeqCst);
    assert!(n <= MAX_FRAMES_IN_FLIGHT as usize, "sender queued {n} frames without the receiver reading");
}

/// Review fix: a message sent right before `shutdown` must still arrive
/// (the client's "restarting as administrator" notice, the controller's Bye).
#[tokio::test(flavor = "current_thread")]
async fn message_before_shutdown_is_delivered() {
    let id = Identity::generate();
    let listener = Listener::bind(any_local(), &id).unwrap();
    let addr = listener.local_addr();
    let fp = id.fingerprint();

    let controller = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let c = connect(addr, fp).await.unwrap();
            c.send(&Message::RestartingElevated).await.unwrap();
            c.shutdown("bye").await;
        });
        drop(rt);
    });
    let client = listener.accept().await.unwrap();
    tokio::task::spawn_blocking(move || controller.join().unwrap()).await.unwrap();
    let msg = tokio::time::timeout(Duration::from_secs(3), client.recv()).await.expect("nothing within 3 s");
    assert!(matches!(msg, Ok(Some(Message::RestartingElevated))), "got {msg:?}");
}

/// Review #2: the client must not take input from whoever reaches its port.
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
async fn controller_with_secret_is_accepted() {
    let id = Identity::generate();
    let listener = Listener::bind(any_local(), &id).unwrap();
    let (addr, fp, secret) = (listener.local_addr(), id.fingerprint(), Secret::generate());
    let controller = async {
        let c = connect(addr, fp).await.unwrap();
        c.authenticate(&secret).await.unwrap();
        c
    };
    let client = tokio::time::timeout(Duration::from_secs(3), listener.accept_authorized(&secret));
    let (_c, s) = tokio::join!(controller, client);
    assert!(s.expect("accepted within 3 s").is_ok());
}

#[tokio::test(flavor = "current_thread")]
async fn controller_without_secret_is_refused() {
    let id = Identity::generate();
    let listener = Listener::bind(any_local(), &id).unwrap();
    let (addr, fp, secret) = (listener.local_addr(), id.fingerprint(), Secret::generate());
    let intruder = async {
        let c = connect(addr, fp).await.unwrap();
        c.authenticate(&Secret::generate()).await.unwrap();
        // The client closes the connection on it.
        tokio::time::timeout(Duration::from_secs(3), c.recv()).await.expect("closed within 3 s")
    };
    let client = tokio::time::timeout(Duration::from_millis(1500), listener.accept_authorized(&secret));
    let (seen, accepted) = tokio::join!(intruder, client);
    assert!(accepted.is_err(), "a wrong secret must not give a session");
    assert!(!matches!(seen, Ok(Some(_))), "intruder got a message: {seen:?}");
}
