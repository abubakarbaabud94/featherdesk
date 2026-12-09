#![cfg(feature = "fake-github")]
//! Rendezvous through an in-process server with the fake GitHub.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use featherdesk_net::{ControllerPake, Fingerprint, Identity, SignalLink, SignalListener, client_respond, connect_signal};
use featherdesk_proto::{GoneReason, RelayTicket, SessionCode, Signal};
use featherdesk_server::github::FakeGitHub;
use featherdesk_server::relay::{Relay, Usage};
use featherdesk_server::config::Limits;
use featherdesk_server::rendezvous::{serve_limited, serve_on, session_summary};
use featherdesk_server::tcp::Tunnels;
use featherdesk_server::store::{Ended, SessionPath, Store};

struct Server {
    addr: SocketAddr,
    fp: Fingerprint,
    store: Arc<Mutex<Store>>,
}

fn start() -> Server {
    start_with(None)
}

fn start_with(relay: Option<Relay>) -> Server {
    let id = Identity::generate();
    let listener = SignalListener::bind("127.0.0.1:0".parse().unwrap(), &id).unwrap();
    let addr = listener.local_addr();
    let store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
    tokio::spawn(serve_on(listener, Arc::new(FakeGitHub), store.clone(), relay));
    Server { addr, fp: id.fingerprint(), store }
}

fn start_limited(limits: Limits, relay: Option<Relay>) -> Server {
    let id = Identity::generate();
    let listener = SignalListener::bind("127.0.0.1:0".parse().unwrap(), &id).unwrap();
    let addr = listener.local_addr();
    let store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
    tokio::spawn(serve_limited(listener, Arc::new(FakeGitHub), store.clone(), relay, Tunnels::default(), limits));
    Server { addr, fp: id.fingerprint(), store }
}

/// A fresh link's `StartLogin`; returns the server's answer after the login code.
async fn try_login(s: &Server) -> Signal {
    let link = connect_signal(s.addr, s.fp).await.unwrap();
    link.send(&Signal::StartLogin).await.unwrap();
    match recv(&link).await {
        Signal::LoginCode { .. } => recv(&link).await,
        other => other,
    }
}

async fn start_relay() -> (Server, Relay) {
    let relay = Relay::bind("127.0.0.1:0".parse().unwrap()).await.unwrap();
    (start_with(Some(relay.clone())), relay)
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
    start_pake_from(ctl, cli, id, ctl_secret, vec![]).await
}

async fn start_pake_from(ctl: &SignalLink, cli: &SignalLink, id: u32, ctl_secret: [u8; 4], addrs: Vec<SocketAddr>) -> (u64, Signal) {
    let (pake, msg) = ControllerPake::start(&SessionCode { id, secret: ctl_secret });
    ctl.send(&Signal::Connect { id, pake: msg, addrs }).await.unwrap();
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

/// A client and a controller through PAKE to the client's PakeConfirm.
async fn confirmed(s: &Server, ctl_addrs: Vec<SocketAddr>) -> (SignalLink, SignalLink, u64) {
    let (cli, id) = client(s).await;
    let ctl = controller(s).await;
    let (req, _) = start_pake_from(&ctl, &cli, id, SECRET, ctl_addrs).await;
    assert!(matches!(recv(&cli).await, Signal::PakeConfirm { .. }));
    (cli, ctl, req)
}

#[tokio::test(flavor = "current_thread")]
async fn allow_exchanges_candidates_both_ways() {
    let (s, relay) = start_relay().await;
    let ctl_local: SocketAddr = "10.1.2.3:4000".parse().unwrap();
    let cli_local: SocketAddr = "192.168.1.5:5000".parse().unwrap();
    let (cli, ctl, req) = confirmed(&s, vec![ctl_local]).await;
    cli.send(&Signal::Answer { req, allow: true, addrs: vec![cli_local] }).await.unwrap();

    let Signal::Allowed { addrs, relay: Some(RelayTicket { port: p1, token: t1 }) } = recv(&ctl).await else {
        panic!("expected Allowed with a ticket")
    };
    assert!(addrs.contains(&cli_local), "{addrs:?}");
    // What the server saw of the client's link: its local port, on loopback here.
    let cli_seen = SocketAddr::from(([127, 0, 0, 1], cli.local_port()));
    assert!(addrs.contains(&cli_seen), "{addrs:?} lacks {cli_seen}");

    let Signal::Punch { req: r, addrs, relay: Some(RelayTicket { port: p2, token: t2 }) } = recv(&cli).await else {
        panic!("expected Punch with a ticket")
    };
    assert_eq!(r, req);
    assert!(addrs.contains(&ctl_local), "{addrs:?}");
    let ctl_seen = SocketAddr::from(([127, 0, 0, 1], ctl.local_port()));
    assert!(addrs.contains(&ctl_seen), "{addrs:?} lacks {ctl_seen}");

    assert_eq!(p1, relay.local_addr().port());
    assert_eq!(p2, relay.local_addr().port());
    assert_ne!(t1, t2);
}

#[tokio::test(flavor = "current_thread")]
async fn allow_without_relay_offers_none() {
    let s = start();
    let (cli, ctl, req) = confirmed(&s, vec![]).await;
    cli.send(&Signal::Answer { req, allow: true, addrs: vec![] }).await.unwrap();
    assert!(matches!(recv(&ctl).await, Signal::Allowed { relay: None, .. }));
    assert!(matches!(recv(&cli).await, Signal::Punch { relay: None, .. }));
}

#[tokio::test(flavor = "current_thread")]
async fn ipv6_candidates_are_dropped() {
    let s = start();
    let (cli, _ctl, req) = confirmed(&s, vec!["[::1]:4000".parse().unwrap(), "10.0.0.2:4000".parse().unwrap()]).await;
    cli.send(&Signal::Answer { req, allow: true, addrs: vec![] }).await.unwrap();
    let Signal::Punch { addrs, .. } = recv(&cli).await else { panic!("expected Punch") };
    assert!(addrs.iter().all(SocketAddr::is_ipv4), "{addrs:?}");
    assert!(addrs.contains(&"10.0.0.2:4000".parse().unwrap()));
}

#[tokio::test(flavor = "current_thread")]
async fn session_over_releases_relay() {
    let (s, relay) = start_relay().await;
    let (cli, _ctl, req) = confirmed(&s, vec![]).await;
    cli.send(&Signal::Answer { req, allow: true, addrs: vec![] }).await.unwrap();
    let _punch = recv(&cli).await;
    // A fresh relay's first allocation has id 1.
    assert!(relay.usage(1).is_some());
    cli.send(&Signal::SessionOver { req }).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(relay.usage(1), None);
}

#[tokio::test(flavor = "current_thread")]
async fn client_gone_after_allow_releases_relay() {
    let (s, relay) = start_relay().await;
    let (cli, _ctl, req) = confirmed(&s, vec![]).await;
    cli.send(&Signal::Answer { req, allow: true, addrs: vec![] }).await.unwrap();
    let _punch = recv(&cli).await;
    assert!(relay.usage(1).is_some());
    cli.close("bye");
    drop(cli);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(relay.usage(1), None);
}

#[test]
fn summary_names_path_and_bytes() {
    assert_eq!(session_summary("a", 123_456_789, 75, Usage::default()), "session @a \u{2192} 123456789: 75 s, direct");
    assert_eq!(
        session_summary("a", 123_456_789, 75, Usage { bytes: 2_400_000, relayed: true, tcp: false }),
        "session @a \u{2192} 123456789: 75 s, relay, 2.4 MB"
    );
    assert_eq!(
        session_summary("a", 123_456_789, 75, Usage { bytes: 2_400_000, relayed: true, tcp: true }),
        "session @a \u{2192} 123456789: 75 s, tcp relay, 2.4 MB"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn answer_before_confirm_reveals_nothing() {
    let (s, relay) = start_relay().await;
    let (cli, id) = client(&s).await;
    let ctl = controller(&s).await;
    let (_pake, msg) = ControllerPake::start(&SessionCode { id, secret: SECRET });
    ctl.send(&Signal::Connect { id, pake: msg, addrs: vec!["10.1.2.3:4000".parse().unwrap()] }).await.unwrap();
    let Signal::Request { req, .. } = recv(&cli).await else { panic!("expected Request") };
    // A rogue client says yes before anyone proved the code.
    cli.send(&Signal::Answer { req, allow: true, addrs: vec![] }).await.unwrap();
    let got = tokio::time::timeout(Duration::from_millis(500), cli.recv()).await;
    assert!(got.is_err(), "client got {got:?}");
    let got = tokio::time::timeout(Duration::from_millis(200), ctl.recv()).await;
    assert!(got.is_err(), "controller got {got:?}");
    assert_eq!(relay.usage(1), None, "nothing allocated");
}

#[tokio::test(flavor = "current_thread")]
async fn second_answer_allocates_nothing() {
    let (s, relay) = start_relay().await;
    let (cli, _ctl, req) = confirmed(&s, vec![]).await;
    cli.send(&Signal::Answer { req, allow: true, addrs: vec![] }).await.unwrap();
    assert!(matches!(recv(&cli).await, Signal::Punch { .. }));
    cli.send(&Signal::Answer { req, allow: true, addrs: vec![] }).await.unwrap();
    let got = tokio::time::timeout(Duration::from_millis(500), cli.recv()).await;
    assert!(got.is_err(), "client got {got:?}");
    assert!(relay.usage(1).is_some());
    assert_eq!(relay.usage(2), None, "one allocation per request");
}

#[tokio::test(flavor = "current_thread")]
async fn candidate_lists_are_capped() {
    let s = start();
    let many: Vec<SocketAddr> = (1..=100u16).map(|p| SocketAddr::from(([10, 0, 0, 1], p))).collect();
    let (cli, ctl, req) = confirmed(&s, many.clone()).await;
    cli.send(&Signal::Answer { req, allow: true, addrs: many }).await.unwrap();
    let Signal::Allowed { addrs: to_ctl, .. } = recv(&ctl).await else { panic!("expected Allowed") };
    let Signal::Punch { addrs: to_cli, .. } = recv(&cli).await else { panic!("expected Punch") };
    for (addrs, seen) in [(to_ctl, cli.local_port()), (to_cli, ctl.local_port())] {
        assert!(addrs.len() <= featherdesk_proto::MAX_CANDIDATES, "{} candidates", addrs.len());
        assert!(addrs.contains(&SocketAddr::from(([127, 0, 0, 1], seen))), "the observed address is kept: {addrs:?}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn young_account_cannot_log_in() {
    let s = start_limited(Limits { min_account_age_days: 100_000, ..Limits::default() }, None);
    let Signal::LoginFailed { reason } = try_login(&s).await else { panic!("expected LoginFailed") };
    assert!(reason.contains("at least 100000 days old"), "{reason}");
    assert!(reason.contains("days old"), "{reason}");
}

#[tokio::test(flavor = "current_thread")]
async fn blocked_account_cannot_log_in() {
    let s = start_limited(Limits::default(), None);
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
async fn login_rate_limited_per_ip() {
    let s = start_limited(Limits { logins_per_ip_per_hour: 2, ..Limits::default() }, None);
    assert!(matches!(try_login(&s).await, Signal::LoggedIn { .. }));
    assert!(matches!(try_login(&s).await, Signal::LoggedIn { .. }));
    let Signal::LoginFailed { reason } = try_login(&s).await else { panic!("expected LoginFailed") };
    assert_eq!(reason, "too many logins from your network; try again in an hour");
}

fn fake_id(s: &Server) -> u64 {
    s.store.lock().unwrap().find_user("fake-helper").unwrap().expect("logged in once").0
}

#[tokio::test(flavor = "current_thread")]
async fn request_limit_refuses_connect() {
    let s = start_limited(Limits { requests_per_day: 1, ..Limits::default() }, None);
    let (cli, ctl, req) = confirmed(&s, vec![]).await;
    cli.send(&Signal::Answer { req, allow: false, addrs: vec![] }).await.unwrap();
    assert_eq!(recv(&ctl).await, Signal::Denied);
    let (_, id) = client(&s).await;
    let (pake, msg) = ControllerPake::start(&SessionCode { id, secret: SECRET });
    ctl.send(&Signal::Connect { id, pake: msg, addrs: vec![] }).await.unwrap();
    let Signal::Refused { reason } = recv(&ctl).await else { panic!("expected Refused") };
    assert!(reason.contains("limit of 1"), "{reason}");
    assert!(tokio::time::timeout(Duration::from_millis(500), cli.recv()).await.is_err(), "the client heard something");
    drop(pake);
}

#[tokio::test(flavor = "current_thread")]
async fn blocked_controller_is_refused_at_connect() {
    let s = start_limited(Limits::default(), None);
    let (cli, id) = client(&s).await;
    let ctl = controller(&s).await;
    let fid = fake_id(&s);
    s.store.lock().unwrap().set_blocked(fid, true).unwrap();
    let (pake, msg) = ControllerPake::start(&SessionCode { id, secret: SECRET });
    ctl.send(&Signal::Connect { id, pake: msg, addrs: vec![] }).await.unwrap();
    assert_eq!(recv(&ctl).await, Signal::Refused { reason: "this GitHub account is blocked on this server".into() });
    assert!(tokio::time::timeout(Duration::from_millis(500), cli.recv()).await.is_err(), "the client heard something");
    drop(pake);
}

#[tokio::test(flavor = "current_thread")]
async fn no_relay_ticket_after_relay_minutes() {
    let relay = Relay::bind("127.0.0.1:0".parse().unwrap()).await.unwrap();
    let s = start_limited(Limits { relay_minutes_per_day: 1, ..Limits::default() }, Some(relay));
    let (cli, ctl, req) = confirmed(&s, vec![]).await;
    let fid = fake_id(&s);
    let now = featherdesk_server::store::now();
    s.store.lock().unwrap().log_request(fid, now, &Ended::Allowed { secs: 60, path: SessionPath::Relay, bytes: 1 }).unwrap();
    cli.send(&Signal::Answer { req, allow: true, addrs: vec![] }).await.unwrap();
    assert!(matches!(recv(&ctl).await, Signal::Allowed { relay: None, .. }));
    assert!(matches!(recv(&cli).await, Signal::Punch { relay: None, .. }));
}

#[tokio::test(flavor = "current_thread")]
async fn requests_are_logged() {
    let s = start_limited(Limits::default(), None);
    // Denied.
    let (cli, ctl, req) = confirmed(&s, vec![]).await;
    cli.send(&Signal::Answer { req, allow: false, addrs: vec![] }).await.unwrap();
    assert_eq!(recv(&ctl).await, Signal::Denied);
    // Wrong code: the client abandons.
    let (cli2, id2) = client(&s).await;
    let (pake, msg) = ControllerPake::start(&SessionCode { id: id2, secret: SECRET });
    ctl.send(&Signal::Connect { id: id2, pake: msg, addrs: vec![] }).await.unwrap();
    let Signal::Request { req: req2, .. } = recv(&cli2).await else { panic!("expected Request") };
    cli2.send(&Signal::Abandon { req: req2 }).await.unwrap();
    assert_eq!(recv(&ctl).await, Signal::Gone { reason: GoneReason::WrongCode });
    drop(pake);
    // Allowed, then over.
    let (cli3, ctl3, req3) = confirmed(&s, vec![]).await;
    cli3.send(&Signal::Answer { req: req3, allow: true, addrs: vec![] }).await.unwrap();
    assert!(matches!(recv(&ctl3).await, Signal::Allowed { .. }));
    cli3.send(&Signal::SessionOver { req: req3 }).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let fid = fake_id(&s);
    let rows = s.store.lock().unwrap().recent_sessions(fid, 20).unwrap();
    let outcomes: Vec<&str> = rows.iter().map(|r| r.outcome.as_str()).collect();
    assert_eq!(outcomes, ["allowed", "wrong code", "denied"]);
    assert_eq!(rows[0].path.as_deref(), Some("direct"));
}

#[tokio::test(flavor = "current_thread")]
async fn pending_requests_count_toward_the_limit() {
    let s = start_limited(Limits { requests_per_day: 1, ..Limits::default() }, None);
    // A first request, still waiting for its client.
    let (_cli, _ctl, _req) = confirmed(&s, vec![]).await;
    // A second link of the same account asks another client.
    let (cli2, id2) = client(&s).await;
    let ctl2 = controller(&s).await;
    let (pake, msg) = ControllerPake::start(&SessionCode { id: id2, secret: SECRET });
    ctl2.send(&Signal::Connect { id: id2, pake: msg, addrs: vec![] }).await.unwrap();
    let Signal::Refused { reason } = recv(&ctl2).await else { panic!("expected Refused") };
    assert!(reason.contains("limit of 1"), "{reason}");
    assert!(tokio::time::timeout(Duration::from_millis(500), cli2.recv()).await.is_err(), "the client heard something");
    drop(pake);
}

async fn allow(s: &Server) -> (SignalLink, SignalLink, Option<featherdesk_proto::RelayTicket>) {
    let (cli, ctl, req) = confirmed(s, vec![]).await;
    cli.send(&Signal::Answer { req, allow: true, addrs: vec![] }).await.unwrap();
    let Signal::Allowed { relay, .. } = recv(&ctl).await else { panic!("expected Allowed") };
    (cli, ctl, relay)
}

#[tokio::test(flavor = "current_thread")]
async fn running_relayed_session_counts_toward_relay_minutes() {
    let relay = Relay::bind("127.0.0.1:0".parse().unwrap()).await.unwrap();
    let s = start_limited(Limits { relay_minutes_per_day: 1, ..Limits::default() }, Some(relay));
    let (_c, _k, _) = confirmed(&s, vec![]).await; // logs the fake user in
    let fid = fake_id(&s);
    let now = featherdesk_server::store::now();
    s.store.lock().unwrap().log_request(fid, now, &Ended::Allowed { secs: 59, path: SessionPath::Relay, bytes: 1 }).unwrap();
    let (_c1, _k1, first) = allow(&s).await;
    assert!(first.is_some(), "59 s used: a relay is still offered");
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let (_c2, _k2, second) = allow(&s).await;
    assert!(second.is_none(), "59 s logged + 1 s running: no relay left");
}

#[tokio::test(flavor = "current_thread")]
async fn relayed_sessions_at_once_are_capped() {
    let relay = Relay::bind("127.0.0.1:0".parse().unwrap()).await.unwrap();
    let s = start_limited(Limits::default(), Some(relay));
    let (_c1, _k1, a) = allow(&s).await;
    let (_c2, _k2, b) = allow(&s).await;
    let (_c3, _k3, c) = allow(&s).await;
    assert!(a.is_some() && b.is_some(), "two relayed sessions at once are fine");
    assert!(c.is_none(), "a third relayed session at once gets no relay");
}
