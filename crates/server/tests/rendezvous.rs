#![cfg(feature = "fake-github")]
//! Rendezvous through an in-process server with the fake GitHub, offline:
//! relays off, loopback only.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use featherdesk_net::{
    ControllerPake, EndpointAddr, NetConfig, Node, Relays, SecretKey, SignalLink, SignalListener, Target, client_respond, encode_addr,
};
use featherdesk_proto::{GoneReason, SessionCode, Signal, encode};
use featherdesk_server::config::Limits;
use featherdesk_server::github::FakeGitHub;
use featherdesk_server::rendezvous::{serve_limited, serve_on, session_summary};
use featherdesk_server::store::Store;

fn offline() -> NetConfig {
    NetConfig { relays: Relays::Off, lookup: false, bind: Some("127.0.0.1:0".parse().unwrap()), ..NetConfig::default() }
}

struct Server {
    target: Target,
    store: Arc<Mutex<Store>>,
    /// Every app's links come from this one node unless a test makes its own.
    app: Node,
}

async fn listener() -> (SignalListener, Target) {
    let l = SignalListener::bind(SecretKey::generate(), &offline()).await.unwrap();
    let target = Target { id: l.id(), direct: Some(l.local_addrs()[0]) };
    (l, target)
}

async fn app_node() -> Node {
    Node::bind(SecretKey::generate(), &offline(), &[]).await.unwrap()
}

async fn start() -> Server {
    let (l, target) = listener().await;
    let store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
    tokio::spawn(serve_on(l, Arc::new(FakeGitHub), store.clone()));
    Server { target, store, app: app_node().await }
}

async fn start_limited(limits: Limits) -> Server {
    let (l, target) = listener().await;
    let store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
    tokio::spawn(serve_limited(l, Arc::new(FakeGitHub), store.clone(), limits));
    Server { target, store, app: app_node().await }
}

async fn link_from(s: &Server, node: &Node) -> SignalLink {
    node.signal(&s.target).await.unwrap()
}

async fn link(s: &Server) -> SignalLink {
    link_from(s, &s.app).await
}

/// A fresh link's `StartLogin` from `node`; returns the server's answer after the login code.
async fn try_login_from(s: &Server, node: &Node) -> Signal {
    let link = link_from(s, node).await;
    link.send(&Signal::StartLogin).await.unwrap();
    match recv(&link).await {
        Signal::LoginCode { .. } => recv(&link).await,
        other => other,
    }
}

async fn try_login(s: &Server) -> Signal {
    try_login_from(s, &s.app).await
}

async fn recv(link: &SignalLink) -> Signal {
    tokio::time::timeout(Duration::from_secs(3), link.recv()).await.expect("no signal within 3 s").unwrap().expect("link closed")
}

async fn client(s: &Server) -> (SignalLink, u32) {
    let link = link(s).await;
    link.send(&Signal::Register).await.unwrap();
    let Signal::Registered { id } = recv(&link).await else { panic!("expected Registered") };
    (link, id)
}

async fn controller(s: &Server) -> SignalLink {
    let link = link(s).await;
    link.send(&Signal::StartLogin).await.unwrap();
    assert!(matches!(recv(&link).await, Signal::LoginCode { .. }));
    assert!(matches!(recv(&link).await, Signal::LoggedIn { .. }));
    link
}

const SECRET: [u8; 4] = *b"K7QX";

/// Controller sends Connect; the client answers the PAKE. Returns the
/// request and the client's view of it.
async fn start_pake(ctl: &SignalLink, cli: &SignalLink, id: u32, ctl_secret: [u8; 4]) -> (u64, Signal) {
    let (pake, msg) = ControllerPake::start(&SessionCode { id, secret: ctl_secret });
    ctl.send(&Signal::Connect { id, pake: msg }).await.unwrap();
    let req_signal = recv(cli).await;
    let Signal::Request { req, pake: msg_a, .. } = req_signal.clone() else { panic!("expected Request, got {req_signal:?}") };
    let session_id = SecretKey::generate().public();
    let (_pending, msg_b, confirm, commit) = client_respond(&SessionCode { id, secret: SECRET }, &msg_a, &session_id).unwrap();
    cli.send(&Signal::PakeReply { req, pake: msg_b, confirm, commit }).await.unwrap();
    let Signal::ClientPake { pake: b, confirm: c, .. } = recv(ctl).await else { panic!("expected ClientPake") };
    match pake.finish(&b, &c, &SecretKey::generate().public()) {
        Ok((_keys, ctl_confirm)) => ctl.send(&Signal::ControllerConfirm { confirm: ctl_confirm }).await.unwrap(),
        Err(_) => ctl.send(&Signal::Cancel).await.unwrap(),
    }
    (req, req_signal)
}

/// A client's session address, as it would send it after Allow.
fn some_addr() -> Vec<u8> {
    encode_addr(&EndpointAddr::new(SecretKey::generate().public()).with_ip_addr("192.0.2.7:4433".parse().unwrap()))
}

#[tokio::test(flavor = "current_thread")]
async fn client_gets_a_valid_id() {
    let s = start().await;
    let (_c, id) = client(&s).await;
    assert!(featherdesk_proto::is_valid_id(id));
}

#[tokio::test(flavor = "current_thread")]
async fn reregister_gives_new_id() {
    let s = start().await;
    let (c, id) = client(&s).await;
    c.send(&Signal::Register).await.unwrap();
    let Signal::Registered { id: id2 } = recv(&c).await else { panic!() };
    assert_ne!(id, id2);
    let ctl = controller(&s).await;
    ctl.send(&Signal::Connect { id, pake: vec![1] }).await.unwrap();
    assert_eq!(recv(&ctl).await, Signal::NoSuchCode, "the old id is gone");
}

#[tokio::test(flavor = "current_thread")]
async fn unknown_id_is_no_such_code() {
    let s = start().await;
    let ctl = controller(&s).await;
    ctl.send(&Signal::Connect { id: 123_456_789, pake: vec![1] }).await.unwrap();
    assert_eq!(recv(&ctl).await, Signal::NoSuchCode);
}

#[tokio::test(flavor = "current_thread")]
async fn full_exchange_allows() {
    let s = start().await;
    let (cli, id) = client(&s).await;
    let ctl = controller(&s).await;
    let (req, req_signal) = start_pake(&ctl, &cli, id, SECRET).await;
    let Signal::Request { controller: profile, .. } = req_signal else { unreachable!() };
    assert_eq!(profile.login, "fake-helper");
    assert!(!profile.avatar_png.is_empty());
    assert!(matches!(recv(&cli).await, Signal::PakeConfirm { req: r, .. } if r == req));
    let addr = some_addr();
    cli.send(&Signal::Answer { req, allow: true, addr: addr.clone() }).await.unwrap();
    assert_eq!(recv(&ctl).await, Signal::Allowed { addr });
}

#[tokio::test(flavor = "current_thread")]
async fn client_leaving_after_allow_is_silent() {
    let s = start().await;
    let (cli, id) = client(&s).await;
    let ctl = controller(&s).await;
    let (req, _) = start_pake(&ctl, &cli, id, SECRET).await;
    let _confirm = recv(&cli).await;
    cli.send(&Signal::Answer { req, allow: true, addr: some_addr() }).await.unwrap();
    assert!(matches!(recv(&ctl).await, Signal::Allowed { .. }));
    // They are in the direct session now; its end is theirs to see.
    cli.close("bye");
    drop(cli);
    let late = tokio::time::timeout(Duration::from_millis(500), ctl.recv()).await;
    assert!(late.is_err(), "controller got {late:?}");
}

#[tokio::test(flavor = "current_thread")]
async fn silent_peer_does_not_block_others() {
    let s = start().await;
    // Completes the QUIC handshake, then never sends Hello.
    let _silent = featherdesk_net::connect_silent(&s.target, &offline()).await.unwrap();
    let registered = tokio::time::timeout(Duration::from_secs(3), client(&s)).await;
    assert!(registered.is_ok(), "a silent peer kept others out");
}

#[tokio::test(flavor = "current_thread")]
async fn deny_is_denied() {
    let s = start().await;
    let (cli, id) = client(&s).await;
    let ctl = controller(&s).await;
    let (req, _) = start_pake(&ctl, &cli, id, SECRET).await;
    let _confirm = recv(&cli).await;
    cli.send(&Signal::Answer { req, allow: false, addr: vec![] }).await.unwrap();
    assert_eq!(recv(&ctl).await, Signal::Denied);
}

#[tokio::test(flavor = "current_thread")]
async fn wrong_secret_never_reaches_the_client_dialog() {
    let s = start().await;
    let (cli, id) = client(&s).await;
    let ctl = controller(&s).await;
    let (req, _) = start_pake(&ctl, &cli, id, *b"K7QY").await;
    // The controller noticed and cancelled: no PakeConfirm ever reaches the client.
    assert_eq!(recv(&cli).await, Signal::Cancelled { req });
}

#[tokio::test(flavor = "current_thread")]
async fn client_abandon_tells_controller_wrong_code() {
    let s = start().await;
    let (cli, id) = client(&s).await;
    let ctl = controller(&s).await;
    let (req, _) = start_pake(&ctl, &cli, id, SECRET).await;
    let _confirm = recv(&cli).await;
    cli.send(&Signal::Abandon { req }).await.unwrap();
    assert_eq!(recv(&ctl).await, Signal::Gone { reason: GoneReason::WrongCode });
}

#[tokio::test(flavor = "current_thread")]
async fn second_controller_gets_busy() {
    let s = start().await;
    let (cli, id) = client(&s).await;
    let ctl = controller(&s).await;
    let (pake, msg) = ControllerPake::start(&SessionCode { id, secret: SECRET });
    ctl.send(&Signal::Connect { id, pake: msg }).await.unwrap();
    assert!(matches!(recv(&cli).await, Signal::Request { .. }));
    let ctl2 = controller(&s).await;
    ctl2.send(&Signal::Connect { id, pake: vec![1] }).await.unwrap();
    assert_eq!(recv(&ctl2).await, Signal::Busy);
    drop(pake);
}

#[tokio::test(flavor = "current_thread")]
async fn client_gone_while_waiting_tells_controller() {
    let s = start().await;
    let (cli, id) = client(&s).await;
    let ctl = controller(&s).await;
    let (pake, msg) = ControllerPake::start(&SessionCode { id, secret: SECRET });
    ctl.send(&Signal::Connect { id, pake: msg }).await.unwrap();
    assert!(matches!(recv(&cli).await, Signal::Request { .. }));
    cli.close("bye");
    drop(cli);
    assert_eq!(recv(&ctl).await, Signal::Gone { reason: GoneReason::Closed });
    drop(pake);
}

#[tokio::test(flavor = "current_thread")]
async fn report_is_stored() {
    let s = start().await;
    let (cli, id) = client(&s).await;
    let ctl = controller(&s).await;
    let (req, _) = start_pake(&ctl, &cli, id, SECRET).await;
    let _confirm = recv(&cli).await;
    cli.send(&Signal::Report { req }).await.unwrap();
    assert_eq!(recv(&ctl).await, Signal::Denied);
    assert_eq!(s.store.lock().unwrap().report_count(1).unwrap(), 1);
}

/// A client and a controller through PAKE to the client's PakeConfirm.
async fn confirmed(s: &Server) -> (SignalLink, SignalLink, u64) {
    let (cli, id) = client(s).await;
    let ctl = controller(s).await;
    let (req, _) = start_pake(&ctl, &cli, id, SECRET).await;
    assert!(matches!(recv(&cli).await, Signal::PakeConfirm { .. }));
    (cli, ctl, req)
}

#[tokio::test(flavor = "current_thread")]
async fn request_carries_controller_id() {
    let s = start().await;
    let (cli, id) = client(&s).await;
    let ctl_node = app_node().await;
    let ctl = link_from(&s, &ctl_node).await;
    ctl.send(&Signal::StartLogin).await.unwrap();
    assert!(matches!(recv(&ctl).await, Signal::LoginCode { .. }));
    assert!(matches!(recv(&ctl).await, Signal::LoggedIn { .. }));
    let (_pake, msg) = ControllerPake::start(&SessionCode { id, secret: SECRET });
    ctl.send(&Signal::Connect { id, pake: msg }).await.unwrap();
    let Signal::Request { controller_id, .. } = recv(&cli).await else { panic!("expected Request") };
    assert_eq!(&controller_id, ctl_node.id().as_bytes());
}

#[tokio::test(flavor = "current_thread")]
async fn allowed_forwards_client_addr_only_after_allow() {
    let s = start().await;
    let (cli, id) = client(&s).await;
    let ctl = controller(&s).await;
    let client_session = app_node().await;
    let addr = encode_addr(&client_session.addr().await);
    let (req, _) = start_pake(&ctl, &cli, id, SECRET).await;
    assert!(matches!(recv(&cli).await, Signal::PakeConfirm { .. }));
    // Nothing more reached the controller yet; what it did get (ClientPake) lacks the address.
    let early = tokio::time::timeout(Duration::from_millis(300), ctl.recv()).await;
    assert!(early.is_err(), "controller got {early:?} before Allow");
    cli.send(&Signal::Answer { req, allow: true, addr: addr.clone() }).await.unwrap();
    let got = recv(&ctl).await;
    assert_eq!(got, Signal::Allowed { addr: addr.clone() });
    assert!(encode(&got).windows(addr.len()).any(|w| w == addr.as_slice()));
}

#[tokio::test(flavor = "current_thread")]
async fn answer_before_confirm_reveals_nothing() {
    let s = start().await;
    let (cli, id) = client(&s).await;
    let ctl = controller(&s).await;
    let (_pake, msg) = ControllerPake::start(&SessionCode { id, secret: SECRET });
    ctl.send(&Signal::Connect { id, pake: msg }).await.unwrap();
    let Signal::Request { req, .. } = recv(&cli).await else { panic!("expected Request") };
    // A rogue client says yes before anyone proved the code.
    cli.send(&Signal::Answer { req, allow: true, addr: some_addr() }).await.unwrap();
    let got = tokio::time::timeout(Duration::from_millis(500), ctl.recv()).await;
    assert!(got.is_err(), "controller got {got:?}");
}

#[tokio::test(flavor = "current_thread")]
async fn second_answer_sends_nothing_more() {
    let s = start().await;
    let (cli, ctl, req) = confirmed(&s).await;
    cli.send(&Signal::Answer { req, allow: true, addr: some_addr() }).await.unwrap();
    assert!(matches!(recv(&ctl).await, Signal::Allowed { .. }));
    cli.send(&Signal::Answer { req, allow: true, addr: some_addr() }).await.unwrap();
    let got = tokio::time::timeout(Duration::from_millis(500), ctl.recv()).await;
    assert!(got.is_err(), "controller got {got:?}");
}

#[test]
fn summary_names_login_client_and_time() {
    assert_eq!(session_summary("a", 123_456_789, 75), "session @a \u{2192} 123456789: 75 s");
}

#[tokio::test(flavor = "current_thread")]
async fn young_account_cannot_log_in() {
    let s = start_limited(Limits { min_account_age_days: 100_000, ..Limits::default() }).await;
    let Signal::LoginFailed { reason } = try_login(&s).await else { panic!("expected LoginFailed") };
    assert!(reason.contains("at least 100000 days old"), "{reason}");
    assert!(reason.contains("days old"), "{reason}");
}

#[tokio::test(flavor = "current_thread")]
async fn blocked_account_cannot_log_in() {
    let s = start_limited(Limits::default()).await;
    assert!(matches!(try_login(&s).await, Signal::LoggedIn { .. }));
    {
        let st = s.store.lock().unwrap();
        let (id, _) = st.find_user("fake-helper").unwrap().unwrap();
        st.set_blocked(id, true).unwrap();
    }
    let Signal::LoginFailed { reason } = try_login(&s).await else { panic!("expected LoginFailed") };
    assert_eq!(reason, "this GitHub account is blocked on this server");
}

#[tokio::test(flavor = "current_thread")]
async fn logins_limited_per_id_and_overall() {
    let s = start_limited(Limits { logins_per_id_per_hour: 2, logins_per_hour: 3, ..Limits::default() }).await;
    let refused = "too many logins; try again in an hour";
    let Signal::LoggedIn { token, .. } = try_login(&s).await else { panic!("expected LoggedIn") };
    assert!(matches!(try_login(&s).await, Signal::LoggedIn { .. }));
    assert_eq!(try_login(&s).await, Signal::LoginFailed { reason: refused.into() }, "3rd from one ID");
    let second = app_node().await;
    assert!(matches!(try_login_from(&s, &second).await, Signal::LoggedIn { .. }), "a second ID gets one more");
    let third = app_node().await;
    assert_eq!(try_login_from(&s, &third).await, Signal::LoginFailed { reason: refused.into() }, "4th overall");
    // Resume is not a login.
    let link = link_from(&s, &third).await;
    link.send(&Signal::Resume { token }).await.unwrap();
    assert!(matches!(recv(&link).await, Signal::LoggedIn { .. }));
}

fn fake_id(s: &Server) -> u64 {
    s.store.lock().unwrap().find_user("fake-helper").unwrap().expect("logged in once").0
}

#[tokio::test(flavor = "current_thread")]
async fn request_limit_refuses_connect() {
    let s = start_limited(Limits { requests_per_day: 1, ..Limits::default() }).await;
    let (cli, ctl, req) = confirmed(&s).await;
    cli.send(&Signal::Answer { req, allow: false, addr: vec![] }).await.unwrap();
    assert_eq!(recv(&ctl).await, Signal::Denied);
    let (_, id) = client(&s).await;
    let (pake, msg) = ControllerPake::start(&SessionCode { id, secret: SECRET });
    ctl.send(&Signal::Connect { id, pake: msg }).await.unwrap();
    let Signal::Refused { reason } = recv(&ctl).await else { panic!("expected Refused") };
    assert!(reason.contains("limit of 1"), "{reason}");
    assert!(tokio::time::timeout(Duration::from_millis(500), cli.recv()).await.is_err(), "the client heard something");
    drop(pake);
}

#[tokio::test(flavor = "current_thread")]
async fn blocked_controller_is_refused_at_connect() {
    let s = start_limited(Limits::default()).await;
    let (cli, id) = client(&s).await;
    let ctl = controller(&s).await;
    let fid = fake_id(&s);
    s.store.lock().unwrap().set_blocked(fid, true).unwrap();
    let (pake, msg) = ControllerPake::start(&SessionCode { id, secret: SECRET });
    ctl.send(&Signal::Connect { id, pake: msg }).await.unwrap();
    assert_eq!(recv(&ctl).await, Signal::Refused { reason: "this GitHub account is blocked on this server".into() });
    assert!(tokio::time::timeout(Duration::from_millis(500), cli.recv()).await.is_err(), "the client heard something");
    drop(pake);
}

#[tokio::test(flavor = "current_thread")]
async fn requests_are_logged() {
    let s = start_limited(Limits::default()).await;
    // Denied.
    let (cli, ctl, req) = confirmed(&s).await;
    cli.send(&Signal::Answer { req, allow: false, addr: vec![] }).await.unwrap();
    assert_eq!(recv(&ctl).await, Signal::Denied);
    // Wrong code: the client abandons.
    let (cli2, id2) = client(&s).await;
    let (pake, msg) = ControllerPake::start(&SessionCode { id: id2, secret: SECRET });
    ctl.send(&Signal::Connect { id: id2, pake: msg }).await.unwrap();
    let Signal::Request { req: req2, .. } = recv(&cli2).await else { panic!("expected Request") };
    cli2.send(&Signal::Abandon { req: req2 }).await.unwrap();
    assert_eq!(recv(&ctl).await, Signal::Gone { reason: GoneReason::WrongCode });
    drop(pake);
    // Allowed, then over.
    let (cli3, ctl3, req3) = confirmed(&s).await;
    cli3.send(&Signal::Answer { req: req3, allow: true, addr: some_addr() }).await.unwrap();
    assert!(matches!(recv(&ctl3).await, Signal::Allowed { .. }));
    cli3.send(&Signal::SessionOver { req: req3 }).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let fid = fake_id(&s);
    let rows = s.store.lock().unwrap().recent_sessions(fid, 20).unwrap();
    let outcomes: Vec<&str> = rows.iter().map(|r| r.outcome.as_str()).collect();
    assert_eq!(outcomes, ["allowed", "wrong code", "denied"]);
    assert_eq!(rows[0].path, None);
}

#[tokio::test(flavor = "current_thread")]
async fn pending_requests_count_toward_the_limit() {
    let s = start_limited(Limits { requests_per_day: 1, ..Limits::default() }).await;
    // A first request, still waiting for its client.
    let (_cli, _ctl, _req) = confirmed(&s).await;
    // A second link of the same account asks another client.
    let (cli2, id2) = client(&s).await;
    let ctl2 = controller(&s).await;
    let (pake, msg) = ControllerPake::start(&SessionCode { id: id2, secret: SECRET });
    ctl2.send(&Signal::Connect { id: id2, pake: msg }).await.unwrap();
    let Signal::Refused { reason } = recv(&ctl2).await else { panic!("expected Refused") };
    assert!(reason.contains("limit of 1"), "{reason}");
    assert!(tokio::time::timeout(Duration::from_millis(500), cli2.recv()).await.is_err(), "the client heard something");
    drop(pake);
}
