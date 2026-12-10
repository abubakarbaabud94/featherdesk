//! Sessions through a relay running on this machine (iroh's test relay).

use std::time::Duration;

use featherdesk_net::*;

mod iroh_relay_guard {
    /// Keeps the test relay running while held.
    #[allow(dead_code)]
    pub struct Guard(pub Box<dyn std::any::Any + Send>);
}

async fn relay_nodes() -> (Node, Node, iroh_relay_guard::Guard) {
    let (_map, url, guard) = iroh::test_utils::run_relay_server().await.unwrap();
    let cfg = NetConfig {
        relays: Relays::Custom(vec![url]),
        lookup: false,
        relay_only: true,
        bind: Some("127.0.0.1:0".parse().unwrap()),
        insecure_relay_tls: true,
    };
    let client = Node::bind(SecretKey::generate(), &cfg, &[ALPN]).await.unwrap();
    let controller = Node::bind(SecretKey::generate(), &cfg, &[]).await.unwrap();
    (client, controller, iroh_relay_guard::Guard(Box::new(guard)))
}

async fn session(client: &Node, controller: &Node) -> Session {
    let secret = Secret::generate();
    let addr = client.addr().await;
    assert!(addr.relay_urls().next().is_some(), "the client's address names its relay: {addr:?}");
    let accept = client.accept_authorized(controller.id(), &secret);
    let connect = async {
        let s = controller.connect(addr).await.unwrap();
        s.authenticate(&secret).await.unwrap();
        s
    };
    let (c, s) = tokio::join!(tokio::time::timeout(Duration::from_secs(15), accept), connect);
    c.expect("accepted within 15 s").unwrap();
    s
}

#[tokio::test(flavor = "current_thread")]
async fn session_through_local_relay() {
    let (client, controller, _relay) = relay_nodes().await;
    let s = session(&client, &controller).await;
    s.send(&featherdesk_proto::Message::RequestKeyframe).await.unwrap();
    assert_eq!(s.path(), Path::Relay);
}

#[tokio::test(flavor = "current_thread")]
async fn relay_only_never_goes_direct() {
    let (client, controller, _relay) = relay_nodes().await;
    let s = session(&client, &controller).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(s.path(), Path::Relay);
}

/// A relay-only node reaches a server named as `<id>@<ip:port>` (no lookup):
/// the server's IP is useless to it, so it must try the relays it shares.
#[tokio::test(flavor = "current_thread")]
async fn relay_only_node_reaches_server_by_target() {
    let (_map, url, guard) = iroh::test_utils::run_relay_server().await.unwrap();
    let _guard = iroh_relay_guard::Guard(Box::new(guard));
    let cfg = |relay_only| NetConfig {
        relays: Relays::Custom(vec![url.clone()]),
        lookup: false,
        relay_only,
        bind: Some("127.0.0.1:0".parse().unwrap()),
        insecure_relay_tls: true,
    };
    let server = SignalListener::bind(SecretKey::generate(), &cfg(false)).await.unwrap();
    server.ready().await;
    let target = Target { id: server.id(), direct: Some(server.local_addrs()[0]) };
    let node = Node::bind(SecretKey::generate(), &cfg(true), &[]).await.unwrap();
    let (link, incoming) = tokio::join!(node.signal(&target), tokio::time::timeout(Duration::from_secs(20), async { server.incoming().await.unwrap().finish().await }));
    assert_eq!(link.expect("reached the server through the relay").remote_id(), server.id());
    incoming.expect("the server saw the link").unwrap();
}
