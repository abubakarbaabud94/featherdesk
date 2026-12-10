//! Asking a client to connect, by its session code, over the signal link,
//! then connecting to it through iroh.

use anyhow::{Context, Result, bail};
use featherdesk_net::{ControllerPake, EndpointAddr, EndpointId, Node, PakeKeys, Path, Secret, Session, SignalLink, decode_addr};
use featherdesk_proto::{GoneReason, SessionCode, Signal};

#[derive(Debug)]
pub enum Outcome {
    /// The user clicked Allow: connect to `client` (its ID is the one the
    /// client committed to in the PAKE) and authenticate with `auth`.
    Allowed { client: EndpointAddr, auth: Secret },
    Denied,
    WrongCode,
    NoSuchCode,
    Busy,
    Gone(GoneReason),
    /// The server would not pass the request on (a limit, or a blocked account).
    Refused(String),
}

/// Sends the request for `code` and waits for the client's answer.
/// `own_id` is the ID this controller dials from (the PAKE binds it).
pub async fn run(link: &SignalLink, code: SessionCode, own_id: EndpointId) -> Result<Outcome> {
    let (pake, msg) = ControllerPake::start(&code);
    link.send(&Signal::Connect { id: code.id, pake: msg }).await?;
    let mut pake = Some(pake);
    // Set once the client proved it knows the code: the keys, and its
    // commitment to the session ID it will send after Allow.
    let mut proven: Option<(PakeKeys, [u8; 32])> = None;
    loop {
        let msg = match link.recv().await? {
            Some(m) => m,
            None => bail!("the server closed the connection"),
        };
        match msg {
            Signal::ClientPake { pake: b, confirm, commit } => {
                let Some(p) = pake.take() else { bail!("the server sent a second PAKE answer") };
                match p.finish(&b, &confirm, &own_id) {
                    Ok((keys, mine)) => {
                        link.send(&Signal::ControllerConfirm { confirm: mine }).await?;
                        proven = Some((keys, commit));
                    }
                    Err(_) => {
                        link.send(&Signal::Cancel).await?;
                        return Ok(Outcome::WrongCode);
                    }
                }
            }
            Signal::Allowed { addr } => {
                let Some((keys, commit)) = proven else { bail!("allowed before the code was checked") };
                // The address must be of the session the client committed to:
                // otherwise the server (or someone on it) swapped the client.
                let client = decode_addr(&addr).ok().filter(|c| keys.check_client(&c.id, &commit).is_ok());
                let Some(client) = client else {
                    log::warn!("the client's session ID does not match its PAKE commitment");
                    link.send(&Signal::Cancel).await?;
                    return Ok(Outcome::WrongCode);
                };
                return Ok(Outcome::Allowed { client, auth: keys.auth });
            }
            Signal::Denied => return Ok(Outcome::Denied),
            Signal::NoSuchCode => return Ok(Outcome::NoSuchCode),
            Signal::Busy => return Ok(Outcome::Busy),
            Signal::Refused { reason } => return Ok(Outcome::Refused(reason)),
            Signal::Gone { reason: GoneReason::WrongCode } => return Ok(Outcome::WrongCode),
            Signal::Gone { reason } => return Ok(Outcome::Gone(reason)),
            Signal::Error { reason } => bail!("the server said: {reason}"),
            other => log::debug!("server: ignoring {other:?}"),
        }
    }
}

/// How a path reads in the log and the window.
pub fn path_text(p: Path) -> &'static str {
    match p {
        Path::Direct => "direct",
        Path::Relay => "relay",
    }
}

/// Connects to the allowed client (directly or through a relay, as iroh
/// finds) and proves the session key.
pub async fn establish(node: &Node, client: EndpointAddr, auth: &Secret) -> Result<Session> {
    let session = node.connect(client).await.context("cannot reach the other computer")?;
    session.authenticate(auth).await.context("cannot reach the other computer")?;
    log::info!("connected ({})", path_text(session.path()));
    Ok(session)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use featherdesk_net::{ALPN, NetConfig, Relays, SecretKey, SignalListener, Target, client_respond, encode_addr};
    use featherdesk_server::github::FakeGitHub;
    use featherdesk_server::rendezvous::serve_on;
    use featherdesk_server::store::Store;

    const SECRET: [u8; 4] = *b"K7QX";

    fn offline() -> NetConfig {
        NetConfig { relays: Relays::Off, lookup: false, bind: Some("127.0.0.1:0".parse().unwrap()), ..NetConfig::default() }
    }

    async fn recv(link: &SignalLink) -> Signal {
        tokio::time::timeout(Duration::from_secs(3), link.recv()).await.expect("no signal within 3 s").unwrap().expect("link closed")
    }

    async fn node(accept: &[&[u8]]) -> Node {
        Node::bind(SecretKey::generate(), &offline(), accept).await.unwrap()
    }

    /// An in-process server (fake GitHub) and its target.
    async fn server() -> Target {
        let l = SignalListener::bind(SecretKey::generate(), &offline()).await.unwrap();
        let target = Target { id: l.id(), direct: Some(l.local_addrs()[0]) };
        tokio::spawn(serve_on(l, Arc::new(FakeGitHub), Arc::new(Mutex::new(Store::open_in_memory().unwrap()))));
        target
    }

    async fn logged_in(node: &Node, target: &Target) -> SignalLink {
        let ctl = node.signal(target).await.unwrap();
        ctl.send(&Signal::StartLogin).await.unwrap();
        assert!(matches!(recv(&ctl).await, Signal::LoginCode { .. }));
        assert!(matches!(recv(&ctl).await, Signal::LoggedIn { .. }));
        ctl
    }

    /// A client that answers one request after a good PAKE (as the real one
    /// does), offering `session`'s address on Allow.
    async fn fake_client(link: SignalLink, id: u32, session: EndpointAddr, allow: bool) {
        let code = SessionCode { id, secret: SECRET };
        let Signal::Request { req, pake, controller_id, .. } = recv(&link).await else { panic!("expected Request") };
        let (pending, msg_b, confirm, commit) = client_respond(&code, &pake, &session.id).unwrap();
        link.send(&Signal::PakeReply { req, pake: msg_b, confirm, commit }).await.unwrap();
        match tokio::time::timeout(Duration::from_secs(3), link.recv()).await {
            Ok(Ok(Some(Signal::PakeConfirm { req, confirm }))) => {
                assert!(pending.verify(&EndpointId::from_bytes(&controller_id).unwrap(), &confirm).is_ok());
                let addr = if allow { encode_addr(&session) } else { vec![] };
                link.send(&Signal::Answer { req, allow, addr }).await.unwrap();
            }
            Ok(Ok(Some(Signal::Cancelled { .. }))) => {}
            other => panic!("client got {other:?}"),
        }
        // Keep the link open until the test ends.
        let _ = link.recv().await;
    }

    async fn registered(node: &Node, target: &Target) -> (SignalLink, u32) {
        let cli = node.signal(target).await.unwrap();
        cli.send(&Signal::Register).await.unwrap();
        let Signal::Registered { id } = recv(&cli).await else { panic!("expected Registered") };
        (cli, id)
    }

    #[tokio::test(flavor = "current_thread")]
    async fn refused_connect_is_an_outcome() {
        use featherdesk_server::config::Limits;
        use featherdesk_server::rendezvous::serve_limited;
        let l = SignalListener::bind(SecretKey::generate(), &offline()).await.unwrap();
        let target = Target { id: l.id(), direct: Some(l.local_addrs()[0]) };
        let limits = Limits { requests_per_day: 0, ..Limits::default() };
        tokio::spawn(serve_limited(l, Arc::new(FakeGitHub), Arc::new(Mutex::new(Store::open_in_memory().unwrap())), limits));
        let me = node(&[]).await;
        let ctl = logged_in(&me, &target).await;
        let (_cli, id) = registered(&node(&[]).await, &target).await;
        let out = run(&ctl, SessionCode { id, secret: SECRET }, me.id()).await.unwrap();
        let Outcome::Refused(reason) = out else { panic!("expected Refused, got {out:?}") };
        assert!(reason.contains("limit of 0"), "{reason}");
    }

    /// The whole flow: outcomes for Allow, Deny and a wrong code, and a
    /// session to the allowed client's session node.
    #[tokio::test(flavor = "current_thread")]
    async fn full_flow() {
        let target = server().await;
        let me = node(&[]).await;
        let ctl = logged_in(&me, &target).await;
        let apps = node(&[]).await;
        for (allow, ctl_secret, want) in [(true, SECRET, "allowed"), (false, SECRET, "denied"), (true, *b"2222", "wrong")] {
            let session_node = node(&[ALPN]).await;
            let session_addr = session_node.addr().await;
            let (cli, id) = registered(&apps, &target).await;
            let task = tokio::spawn(fake_client(cli, id, session_addr.clone(), allow));
            let out = run(&ctl, SessionCode { id, secret: ctl_secret }, me.id()).await.unwrap();
            match (want, out) {
                ("allowed", Outcome::Allowed { client, auth }) => {
                    assert_eq!(client, session_addr);
                    let accepting = session_node.accept_authorized(me.id(), &auth);
                    let (theirs, mine) = tokio::join!(accepting, establish(&me, client, &auth));
                    let (theirs, mine) = (theirs.unwrap(), mine.unwrap());
                    assert_eq!(theirs.remote_id(), me.id());
                    assert_eq!(mine.path(), Path::Direct);
                }
                ("denied", Outcome::Denied) | ("wrong", Outcome::WrongCode) => {}
                (want, out) => panic!("{want}: got {out:?}"),
            }
            task.abort();
        }
        let out = run(&ctl, SessionCode { id: 111_111_111, secret: SECRET }, me.id()).await.unwrap();
        assert!(matches!(out, Outcome::NoSuchCode), "{out:?}");
    }

    /// A server that passes the controller an address of another session
    /// than the one the client committed to: refused, and no connection.
    #[tokio::test(flavor = "current_thread")]
    async fn wrong_commit_is_refused() {
        let l = SignalListener::bind(SecretKey::generate(), &offline()).await.unwrap();
        let target = Target { id: l.id(), direct: Some(l.local_addrs()[0]) };
        let me = node(&[]).await;
        // The rogue server plays the client's part itself, committing to one
        // session ID and then sending another (which it would control).
        let committed = SecretKey::generate().public();
        let swapped = node(&[ALPN]).await;
        let swapped_addr = swapped.addr().await;
        let rogue = async {
            let link = l.incoming().await.unwrap().finish().await.unwrap();
            let Signal::Connect { id, pake } = recv(&link).await else { panic!("expected Connect") };
            let (pending, msg_b, confirm, commit) = client_respond(&SessionCode { id, secret: SECRET }, &pake, &committed).unwrap();
            link.send(&Signal::ClientPake { pake: msg_b, confirm, commit }).await.unwrap();
            let Signal::ControllerConfirm { confirm } = recv(&link).await else { panic!("expected ControllerConfirm") };
            assert!(pending.verify(&me.id(), &confirm).is_ok());
            link.send(&Signal::Allowed { addr: encode_addr(&swapped_addr) }).await.unwrap();
            let after = recv(&link).await;
            (link, after)
        };
        let asking = async {
            let ctl = me.signal(&target).await.unwrap();
            let out = run(&ctl, SessionCode { id: 123_456_789, secret: SECRET }, me.id()).await;
            (ctl, out)
        };
        let ((_link, after), (_ctl, out)) = tokio::join!(rogue, asking);
        assert!(matches!(out, Ok(Outcome::WrongCode)), "{out:?}");
        assert_eq!(after, Signal::Cancel);
        // Nobody tried the swapped session.
        let tried = tokio::time::timeout(Duration::from_millis(300), swapped.accept_authorized(me.id(), &Secret::generate())).await;
        assert!(tried.is_err(), "the controller connected to the swapped session");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn force_relay_goes_through_relay() {
        let (_map, url, _relay) = iroh::test_utils::run_relay_server().await.unwrap();
        let cfg = |relay_only| NetConfig {
            relays: Relays::Custom(vec![url.clone()]),
            lookup: false,
            relay_only,
            bind: Some("127.0.0.1:0".parse().unwrap()),
            insecure_relay_tls: true,
        };
        let client = Node::bind(SecretKey::generate(), &cfg(false), &[ALPN]).await.unwrap();
        let me = Node::bind(SecretKey::generate(), &cfg(true), &[]).await.unwrap();
        let auth = Secret::generate();
        // Name the relay outright: the client's own address may not carry it
        // yet, and a relay-only node with no relay to try would wait forever.
        let addr = client.addr().await.with_relay_url(url.clone());
        let both = async { tokio::join!(client.accept_authorized(me.id(), &auth), establish(&me, addr, &auth)) };
        let (theirs, mine) = tokio::time::timeout(Duration::from_secs(30), both).await.expect("no relay session in 30 s");
        theirs.unwrap();
        assert_eq!(mine.unwrap().path(), Path::Relay);
    }
}
