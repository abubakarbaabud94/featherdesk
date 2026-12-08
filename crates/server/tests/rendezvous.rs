#![cfg(feature = "fake-github")]
//! Rendezvous through an in-process server with the fake GitHub.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use featherdesk_net::{ControllerPake, Fingerprint, Identity, SignalLink, SignalListener, client_respond, connect_signal};
use featherdesk_proto::{GoneReason, SessionCode, Signal};
use featherdesk_server::github::FakeGitHub;
use featherdesk_server::rendezvous::serve_on;
use featherdesk_server::store::Store;

struct Server {
    addr: SocketAddr,
    fp: Fingerprint,
    store: Arc<Mutex<Store>>,
}

fn start() -> Server {
    let id = Identity::generate();
    let listener = SignalListener::bind("127.0.0.1:0".parse().unwrap(), &id).unwrap();
    let addr = listener.local_addr();
    let store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
    tokio::spawn(serve_on(listener, Arc::new(FakeGitHub), store.clone()));
    Server { addr, fp: id.fingerprint(), store }
}

async fn recv(link: &SignalLink) -> Signal {
    tokio::time::timeout(Duration::from_secs(3), link.recv()).await.expect("no signal within 3 s").unwrap().expect("link closed")
}

async fn client(s: &Server) -> (SignalLink, u32) {
    let link = connect_signal(s.addr, s.fp).await.unwrap();
    link.send(&Signal::Register).await.unwrap();
    let Signal::Registered { id } = recv(&link).await else { panic!("expected Registered") };
    (link, id)
}

async fn controller(s: &Server) -> SignalLink {
    let link = connect_signal(s.addr, s.fp).await.unwrap();
    link.send(&Signal::StartLogin).await.unwrap();
    assert!(matches!(recv(&link).await, Signal::LoginCode { .. }));
    assert!(matches!(recv(&link).await, Signal::LoggedIn { .. }));
    link
}

const SECRET: [u8; 4] = *b"K7QX";

/// Controller sends Connect; the client answers the PAKE. Returns the
/// controller's PAKE state and the client's view of the request.
async fn start_pake(ctl: &SignalLink, cli: &SignalLink, id: u32, ctl_secret: [u8; 4]) -> (u64, Signal) {
    let (pake, msg) = ControllerPake::start(&SessionCode { id, secret: ctl_secret });
    ctl.send(&Signal::Connect { id, pake: msg, addrs: vec![] }).await.unwrap();
    let req_signal = recv(cli).await;
    let Signal::Request { req, pake: msg_a, .. } = req_signal.clone() else { panic!("expected Request, got {req_signal:?}") };
    let fp = Fingerprint([5; 32]);
    let (_pending, msg_b, confirm) = client_respond(&SessionCode { id, secret: SECRET }, &msg_a, &fp).unwrap();
    cli.send(&Signal::PakeReply { req, pake: msg_b, confirm, fingerprint: fp.0 }).await.unwrap();
    let Signal::ClientPake { pake: b, confirm: c, fingerprint } = recv(ctl).await else { panic!("expected ClientPake") };
    match pake.finish(&b, &c, &Fingerprint(fingerprint)) {
        Ok((_keys, ctl_confirm)) => ctl.send(&Signal::ControllerConfirm { confirm: ctl_confirm }).await.unwrap(),
        Err(_) => ctl.send(&Signal::Cancel).await.unwrap(),
    }
    (req, req_signal)
}

#[tokio::test(flavor = "current_thread")]
async fn client_gets_a_valid_id() {
    let s = start();
    let (_c, id) = client(&s).await;
    assert!(featherdesk_proto::is_valid_id(id));
}

#[tokio::test(flavor = "current_thread")]
async fn reregister_gives_new_id() {
    let s = start();
    let (c, id) = client(&s).await;
    c.send(&Signal::Register).await.unwrap();
    let Signal::Registered { id: id2 } = recv(&c).await else { panic!() };
    assert_ne!(id, id2);
    let ctl = controller(&s).await;
    ctl.send(&Signal::Connect { id, pake: vec![1], addrs: vec![] }).await.unwrap();
    assert_eq!(recv(&ctl).await, Signal::NoSuchCode, "the old id is gone");
}

#[tokio::test(flavor = "current_thread")]
async fn unknown_id_is_no_such_code() {
    let s = start();
    let ctl = controller(&s).await;
    ctl.send(&Signal::Connect { id: 123_456_789, pake: vec![1], addrs: vec![] }).await.unwrap();
    assert_eq!(recv(&ctl).await, Signal::NoSuchCode);
}

#[tokio::test(flavor = "current_thread")]
async fn full_exchange_allows() {
    let s = start();
    let (cli, id) = client(&s).await;
    let ctl = controller(&s).await;
    let (req, req_signal) = start_pake(&ctl, &cli, id, SECRET).await;
    let Signal::Request { controller: profile, .. } = req_signal else { unreachable!() };
    assert_eq!(profile.login, "fake-helper");
    assert!(!profile.avatar_png.is_empty());
    assert!(matches!(recv(&cli).await, Signal::PakeConfirm { req: r, .. } if r == req));
    let addr: SocketAddr = "127.0.0.1:5555".parse().unwrap();
    cli.send(&Signal::Answer { req, allow: true, addrs: vec![addr] }).await.unwrap();
    let Signal::Allowed { addrs, .. } = recv(&ctl).await else { panic!("expected Allowed") };
    assert!(addrs.contains(&addr));
}

#[tokio::test(flavor = "current_thread")]
async fn client_leaving_after_allow_is_silent() {
    let s = start();
    let (cli, id) = client(&s).await;
    let ctl = controller(&s).await;
    let (req, _) = start_pake(&ctl, &cli, id, SECRET).await;
    let _confirm = recv(&cli).await;
    cli.send(&Signal::Answer { req, allow: true, addrs: vec![] }).await.unwrap();
    assert!(matches!(recv(&ctl).await, Signal::Allowed { .. }));
    // They are in the direct session now; its end is theirs to see.
    cli.close("bye");
    drop(cli);
    let late = tokio::time::timeout(Duration::from_millis(500), ctl.recv()).await;
    assert!(late.is_err(), "controller got {late:?}");
}

#[tokio::test(flavor = "current_thread")]
async fn silent_peer_does_not_block_others() {
    let s = start();
    // Completes the QUIC handshake, then never sends Hello.
    let _silent = featherdesk_net::connect_silent(s.addr, s.fp).await.unwrap();
    let registered = tokio::time::timeout(Duration::from_secs(3), client(&s)).await;
    assert!(registered.is_ok(), "a silent peer kept others out");
}

#[tokio::test(flavor = "current_thread")]
async fn deny_is_denied() {
    let s = start();
    let (cli, id) = client(&s).await;
    let ctl = controller(&s).await;
    let (req, _) = start_pake(&ctl, &cli, id, SECRET).await;
    let _confirm = recv(&cli).await;
    cli.send(&Signal::Answer { req, allow: false, addrs: vec![] }).await.unwrap();
    assert_eq!(recv(&ctl).await, Signal::Denied);
}

#[tokio::test(flavor = "current_thread")]
async fn wrong_secret_never_reaches_the_client_dialog() {
    let s = start();
    let (cli, id) = client(&s).await;
    let ctl = controller(&s).await;
    let (req, _) = start_pake(&ctl, &cli, id, *b"K7QY").await;
    // The controller noticed and cancelled: no PakeConfirm ever reaches the client.
    assert_eq!(recv(&cli).await, Signal::Cancelled { req });
}

#[tokio::test(flavor = "current_thread")]
async fn client_abandon_tells_controller_wrong_code() {
    let s = start();
    let (cli, id) = client(&s).await;
    let ctl = controller(&s).await;
    let (req, _) = start_pake(&ctl, &cli, id, SECRET).await;
    let _confirm = recv(&cli).await;
    cli.send(&Signal::Abandon { req }).await.unwrap();
    assert_eq!(recv(&ctl).await, Signal::Gone { reason: GoneReason::WrongCode });
}

#[tokio::test(flavor = "current_thread")]
async fn second_controller_gets_busy() {
    let s = start();
    let (cli, id) = client(&s).await;
    let ctl = controller(&s).await;
    let (pake, msg) = ControllerPake::start(&SessionCode { id, secret: SECRET });
    ctl.send(&Signal::Connect { id, pake: msg, addrs: vec![] }).await.unwrap();
    assert!(matches!(recv(&cli).await, Signal::Request { .. }));
    let ctl2 = controller(&s).await;
    ctl2.send(&Signal::Connect { id, pake: vec![1], addrs: vec![] }).await.unwrap();
    assert_eq!(recv(&ctl2).await, Signal::Busy);
    drop(pake);
}

#[tokio::test(flavor = "current_thread")]
async fn client_gone_while_waiting_tells_controller() {
    let s = start();
    let (cli, id) = client(&s).await;
    let ctl = controller(&s).await;
    let (pake, msg) = ControllerPake::start(&SessionCode { id, secret: SECRET });
    ctl.send(&Signal::Connect { id, pake: msg, addrs: vec![] }).await.unwrap();
    assert!(matches!(recv(&cli).await, Signal::Request { .. }));
    cli.close("bye");
    drop(cli);
    assert_eq!(recv(&ctl).await, Signal::Gone { reason: GoneReason::Closed });
    drop(pake);
}

#[tokio::test(flavor = "current_thread")]
async fn report_is_stored() {
    let s = start();
    let (cli, id) = client(&s).await;
    let ctl = controller(&s).await;
    let (req, _) = start_pake(&ctl, &cli, id, SECRET).await;
    let _confirm = recv(&cli).await;
    cli.send(&Signal::Report { req }).await.unwrap();
    assert_eq!(recv(&ctl).await, Signal::Denied);
    assert_eq!(s.store.lock().unwrap().report_count(1).unwrap(), 1);
}
