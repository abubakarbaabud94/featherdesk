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
