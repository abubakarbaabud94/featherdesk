//! The app ↔ server link over iroh, offline.

use std::time::{Duration, Instant};

use featherdesk_net::*;
use featherdesk_proto::Signal;

fn offline() -> NetConfig {
    NetConfig { relays: Relays::Off, lookup: false, bind: Some("127.0.0.1:0".parse().unwrap()), ..NetConfig::default() }
}

async fn listener() -> (SignalListener, Target) {
    let l = SignalListener::bind(SecretKey::generate(), &offline()).await.unwrap();
    let target = Target { id: l.id(), direct: Some(l.local_addrs()[0]) };
    (l, target)
}

#[tokio::test(flavor = "current_thread")]
async fn signal_link_pins_the_server_id() {
    let (l, target) = listener().await;
    let app = Node::bind(SecretKey::generate(), &offline(), &[]).await.unwrap();
    let server = async {
        let link = l.incoming().await.unwrap().finish().await.unwrap();
        let got = link.recv().await.unwrap();
        link.send(&Signal::Registered { id: 123_456_789 }).await.unwrap();
        (link, got)
    };
    let client = async {
        let link = app.signal(&target).await.unwrap();
        link.send(&Signal::Register).await.unwrap();
        let got = link.recv().await.unwrap();
        (link, got)
    };
    let ((s, from_app), (a, from_server)) = tokio::join!(server, client);
    assert_eq!(from_app, Some(Signal::Register));
    assert_eq!(from_server, Some(Signal::Registered { id: 123_456_789 }));
    assert_eq!(s.remote_id(), app.id());
    assert_eq!(a.remote_id(), l.id());

    // Same address, another ID: refused.
    let wrong = Target { id: SecretKey::generate().public(), direct: target.direct };
    let r = tokio::time::timeout(Duration::from_secs(15), app.signal(&wrong)).await.expect("fails, not hangs");
    assert!(r.is_err(), "connected to the wrong server");
}

/// Review Focus 1: no server there → an error within `SIGNAL_WAIT`, not a hang.
#[tokio::test(flavor = "current_thread")]
async fn signal_to_absent_server_times_out() {
    let closed = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = closed.local_addr().unwrap();
    drop(closed);
    let app = Node::bind(SecretKey::generate(), &offline(), &[]).await.unwrap();
    let target = Target { id: SecretKey::generate().public(), direct: Some(addr) };
    let start = Instant::now();
    let r = tokio::time::timeout(SIGNAL_WAIT + Duration::from_secs(2), app.signal(&target)).await;
    assert!(matches!(r, Ok(Err(_))), "expected an error within {:?}", SIGNAL_WAIT + Duration::from_secs(2));
    assert!(start.elapsed() <= SIGNAL_WAIT + Duration::from_secs(2));
}

#[tokio::test(flavor = "current_thread")]
async fn session_cannot_connect_to_signal_listener() {
    let (l, target) = listener().await;
    let _server = tokio::spawn(async move {
        while let Ok(i) = l.incoming().await {
            let _ = i.finish().await;
        }
    });
    let app = Node::bind(SecretKey::generate(), &offline(), &[]).await.unwrap();
    let addr = EndpointAddr::new(target.id).with_ip_addr(target.direct.unwrap());
    let r = tokio::time::timeout(Duration::from_secs(10), app.connect(addr)).await;
    assert!(matches!(r, Ok(Err(_))), "a session must not open on the signal ALPN");
}
