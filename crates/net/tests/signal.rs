use std::net::SocketAddr;

use featherdesk_net::*;
use featherdesk_proto::Signal;

fn any_local() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn signal_link_roundtrip() {
    let id = Identity::generate();
    let listener = SignalListener::bind(any_local(), &id).unwrap();
    let addr = listener.local_addr();
    let server = async {
        let link = listener.accept().await.unwrap();
        let got = link.recv().await.unwrap();
        link.send(&Signal::Registered { id: 123_456_789 }).await.unwrap();
        (link, got)
    };
    let app = async {
        let link = connect_signal(addr, id.fingerprint()).await.unwrap();
        link.send(&Signal::Register).await.unwrap();
        let got = link.recv().await.unwrap();
        (link, got)
    };
    let ((s, from_app), (a, from_server)) = tokio::join!(server, app);
    assert_eq!(from_app, Some(Signal::Register));
    assert_eq!(from_server, Some(Signal::Registered { id: 123_456_789 }));
    assert!(s.remote_addr().ip().is_loopback());
    assert!(a.remote_addr().ip().is_loopback());
    assert!(a.local_ip().unwrap().is_loopback());
}

#[tokio::test(flavor = "current_thread")]
async fn signal_wrong_fingerprint_is_refused() {
    let listener = SignalListener::bind(any_local(), &Identity::generate()).unwrap();
    let addr = listener.local_addr();
    let _server = tokio::spawn(async move {
        let _ = listener.accept().await;
    });
    let r = connect_signal(addr, Identity::generate().fingerprint()).await;
    assert!(matches!(r, Err(NetError::FingerprintMismatch)), "{:?}", r.err());
}

#[tokio::test(flavor = "current_thread")]
async fn session_cannot_connect_to_signal_listener() {
    let id = Identity::generate();
    let listener = SignalListener::bind(any_local(), &id).unwrap();
    let addr = listener.local_addr();
    let _server = tokio::spawn(async move {
        let _ = listener.accept().await;
    });
    let r = tokio::time::timeout(std::time::Duration::from_secs(5), connect(addr, id.fingerprint())).await;
    assert!(matches!(r, Ok(Err(_))), "a session must not open on the signal ALPN");
}
