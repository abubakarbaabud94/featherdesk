//! Asking a client to connect, by its session code, over the signal link.

use std::net::{IpAddr, SocketAddr};

use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use featherdesk_net::{ControllerPake, Fingerprint, Peer, Secret, Session, SignalLink};
use featherdesk_proto::{GoneReason, MAX_CANDIDATES, RelayTicket, SessionCode, Signal, TunnelOpen};

#[derive(Debug)]
pub enum Outcome {
    /// The user clicked Allow: connect to `addrs` (or through the relay),
    /// pinned to `client_fp`, and authenticate with `auth`.
    Allowed {
        addrs: Vec<SocketAddr>,
        relay: Option<RelayTicket>,
        client_fp: Fingerprint,
        auth: Secret,
    },
    Denied,
    WrongCode,
    NoSuchCode,
    Busy,
    Gone(GoneReason),
    /// The server would not pass the request on (a limit, or a blocked account).
    Refused(String),
}

/// This controller's local candidate: the address it reaches the server
/// from, on its socket's port (the server adds the address it sees). None
/// over a TCP tunnel: there is no UDP socket to reach.
fn own_candidates(link: &SignalLink) -> Vec<SocketAddr> {
    if link.is_tunnel() {
        return vec![];
    }
    match link.local_ip() {
        Some(ip) if ip.is_ipv4() => vec![SocketAddr::new(ip, link.local_port())],
        _ => vec![],
    }
}

/// Sends the request for `code` and waits for the client's answer.
pub async fn run(link: &SignalLink, code: SessionCode) -> Result<Outcome> {
    let (pake, msg) = ControllerPake::start(&code);
    link.send(&Signal::Connect {
        id: code.id,
        pake: msg,
        addrs: own_candidates(link),
    })
    .await?;
    let mut pake = Some(pake);
    // Set once the client proved it knows the code.
    let mut proven: Option<(Fingerprint, Secret)> = None;
    loop {
        let msg = match link.recv().await? {
            Some(m) => m,
            None => bail!("the server closed the connection"),
        };
        match msg {
            Signal::ClientPake {
                pake: b,
                confirm,
                fingerprint,
            } => {
                let Some(p) = pake.take() else {
                    bail!("the server sent a second PAKE answer")
                };
                let fp = Fingerprint(fingerprint);
                match p.finish(&b, &confirm, &fp) {
                    Ok((keys, mine)) => {
                        link.send(&Signal::ControllerConfirm { confirm: mine })
                            .await?;
                        proven = Some((fp, keys.auth));
                    }
                    Err(_) => {
                        link.send(&Signal::Cancel).await?;
                        return Ok(Outcome::WrongCode);
                    }
                }
            }
            Signal::Allowed { addrs, relay } => {
                let Some((client_fp, auth)) = proven else {
                    bail!("allowed before the code was checked")
                };
                return Ok(Outcome::Allowed {
                    addrs,
                    relay,
                    client_fp,
                    auth,
                });
            }
            Signal::Denied => return Ok(Outcome::Denied),
            Signal::NoSuchCode => return Ok(Outcome::NoSuchCode),
            Signal::Busy => return Ok(Outcome::Busy),
            Signal::Refused { reason } => return Ok(Outcome::Refused(reason)),
            Signal::Gone {
                reason: GoneReason::WrongCode,
            } => return Ok(Outcome::WrongCode),
            Signal::Gone { reason } => return Ok(Outcome::Gone(reason)),
            Signal::Error { reason } => bail!("the server said: {reason}"),
            other => log::debug!("server: ignoring {other:?}"),
        }
    }
}

pub const DIRECT_WAIT: Duration = Duration::from_secs(3);
pub const RELAY_WAIT: Duration = Duration::from_secs(5);
pub const TCP_WAIT: Duration = Duration::from_secs(5);

/// The server, as the user gave it: its address (UDP and TCP) and certificate.
#[derive(Debug, Clone, Copy)]
pub struct ServerAddr {
    pub addr: SocketAddr,
    pub fp: Fingerprint,
}

/// How the session reached the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Path {
    Direct(SocketAddr),
    Relay,
    TcpRelay,
}

/// Connects to the allowed client: directly, else through the server's UDP
/// relay, else through its TCP relay. A peer on a TCP tunnel (no UDP) goes
/// straight to the TCP relay.
#[allow(clippy::too_many_arguments)]
pub async fn establish(
    peer: &Peer,
    server: &ServerAddr,
    addrs: &[SocketAddr],
    relay: Option<RelayTicket>,
    client_fp: Fingerprint,
    auth: &Secret,
    force_relay: bool,
    status: &dyn Fn(&str),
) -> Result<(Session, Path)> {
    if !peer.is_tunnel() && !force_relay && !addrs.is_empty() {
        // Our first packets towards them open our side of the NAT.
        peer.punch(addrs);
        match tokio::time::timeout(DIRECT_WAIT, race(peer, addrs, client_fp, *auth)).await {
            Ok(Ok((session, addr))) => {
                log::info!("connected directly to {addr}");
                return Ok((session, Path::Direct(addr)));
            }
            Ok(Err(e)) => log::info!("no direct path: {e:#}"),
            Err(_) => log::info!("no direct path within {} s", DIRECT_WAIT.as_secs()),
        }
    }
    let Some(ticket) = relay else {
        bail!("cannot reach the other computer, and the server offers no relay")
    };
    if !peer.is_tunnel() {
        status("Connecting through the server\u{2026}");
        match udp_relay(peer, server.addr.ip(), ticket, client_fp, auth).await {
            Ok(session) => return Ok((session, Path::Relay)),
            Err(e) => log::info!("UDP relay failed: {e:#}"),
        }
    }
    status("Connecting through the server (TCP)\u{2026}");
    let through = async {
        let tunnel = Peer::tunnel(
            server.addr,
            server.fp,
            TunnelOpen::Relay {
                token: ticket.token,
            },
        )
        .await?;
        let session = tunnel.connect(server.addr, client_fp).await?;
        session.authenticate(auth).await?;
        Ok::<_, anyhow::Error>(session)
    };
    match tokio::time::timeout(TCP_WAIT, through).await {
        Ok(Ok(session)) => {
            log::info!("connected through the TCP relay");
            Ok((session, Path::TcpRelay))
        }
        Ok(Err(e)) => Err(e.context("cannot reach the other computer, even through the server")),
        Err(_) => bail!("cannot reach the other computer, even through the server"),
    }
}

/// Binds to the UDP relay at `server_ip` and connects through it.
async fn udp_relay(
    peer: &Peer,
    server_ip: IpAddr,
    ticket: RelayTicket,
    client_fp: Fingerprint,
    auth: &Secret,
) -> Result<Session> {
    let relay_addr = SocketAddr::new(server_ip, ticket.port);
    let through = async {
        let binding = async {
            loop {
                peer.relay_bind(relay_addr, &ticket.token);
                tokio::time::sleep(RELAY_BIND_EVERY).await;
            }
        };
        let connecting = async {
            let session = peer.connect(relay_addr, client_fp).await?;
            session.authenticate(auth).await?;
            Ok::<_, anyhow::Error>(session)
        };
        tokio::select! {
            // The bind goes out before the first handshake packet.
            biased;
            never = binding => never,
            r = connecting => r,
        }
    };
    match tokio::time::timeout(RELAY_WAIT, through).await {
        Ok(Ok(session)) => {
            log::info!("connected through the relay");
            Ok(session)
        }
        Ok(Err(e)) => Err(e),
        Err(_) => bail!(
            "no answer through the UDP relay within {} s",
            RELAY_WAIT.as_secs()
        ),
    }
}

/// How often the controller (re)binds to the relay while connecting.
const RELAY_BIND_EVERY: Duration = Duration::from_millis(200);

/// Connects to every address at once; the first handshake that completes
/// wins and the other attempts are dropped. Only the winner is then
/// authenticated, so the client (which takes the first connection that
/// proves the key) ends up on the same one.
async fn race(
    peer: &Peer,
    addrs: &[SocketAddr],
    client_fp: Fingerprint,
    auth: Secret,
) -> Result<(Session, SocketAddr)> {
    let mut tries = tokio::task::JoinSet::new();
    for &addr in addrs.iter().take(MAX_CANDIDATES) {
        let peer = peer.clone();
        tries.spawn(async move { peer.connect(addr, client_fp).await.map(|s| (s, addr)) });
    }
    let mut last = anyhow!("the client sent no address");
    while let Some(done) = tries.join_next().await {
        match done {
            Ok(Ok((session, addr))) => {
                drop(tries);
                session.authenticate(&auth).await?;
                return Ok((session, addr));
            }
            Ok(Err(e)) => last = anyhow!("{e}"),
            Err(e) => last = anyhow!("{e}"),
        }
        log::debug!("direct: {last}");
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    use featherdesk_net::Peer;
    use featherdesk_net::{Identity, SignalListener, client_respond, connect_signal};
    use featherdesk_proto::{Message, RelayTicket};
    use featherdesk_server::github::FakeGitHub;
    use featherdesk_server::relay::Relay;
    use featherdesk_server::rendezvous::{serve_on, serve_with};
    use featherdesk_server::store::Store;
    use featherdesk_server::tcp::{TcpFront, Tunnels};
    use std::time::Instant;

    const SECRET: [u8; 4] = *b"K7QX";

    async fn recv(link: &SignalLink) -> Signal {
        tokio::time::timeout(Duration::from_secs(3), link.recv())
            .await
            .expect("no signal within 3 s")
            .unwrap()
            .expect("link closed")
    }

    /// A client that answers one request: `Some(allow)` after a good PAKE,
    /// or gives up on a bad one (as the real client does).
    async fn fake_client(link: SignalLink, id: u32, fp: Fingerprint, allow: bool) {
        let code = SessionCode { id, secret: SECRET };
        let Signal::Request { req, pake, .. } = recv(&link).await else {
            panic!("expected Request")
        };
        let (pending, msg_b, confirm) = client_respond(&code, &pake, &fp).unwrap();
        link.send(&Signal::PakeReply {
            req,
            pake: msg_b,
            confirm,
            fingerprint: fp.0,
        })
        .await
        .unwrap();
        match tokio::time::timeout(Duration::from_secs(3), link.recv()).await {
            Ok(Ok(Some(Signal::PakeConfirm { req, confirm }))) => {
                assert!(pending.verify(&confirm).is_ok());
                let addrs = vec!["127.0.0.1:4000".parse().unwrap()];
                link.send(&Signal::Answer { req, allow, addrs })
                    .await
                    .unwrap();
            }
            Ok(Ok(Some(Signal::Cancelled { .. }))) => {}
            other => panic!("client got {other:?}"),
        }
        // Keep the link open until the test ends.
        let _ = link.recv().await;
    }

    #[tokio::test]
    async fn refused_connect_is_an_outcome() {
        use featherdesk_server::config::Limits;
        use featherdesk_server::rendezvous::serve_limited;
        let id = Identity::generate();
        let listener = SignalListener::bind("127.0.0.1:0".parse().unwrap(), &id).unwrap();
        let (addr, sfp) = (listener.local_addr(), id.fingerprint());
        let limits = Limits {
            requests_per_day: 0,
            ..Limits::default()
        };
        tokio::spawn(serve_limited(
            listener,
            Arc::new(FakeGitHub),
            Arc::new(Mutex::new(Store::open_in_memory().unwrap())),
            None,
            Tunnels::default(),
            limits,
        ));
        let ctl = connect_signal(addr, sfp).await.unwrap();
        ctl.send(&Signal::StartLogin).await.unwrap();
        assert!(matches!(recv(&ctl).await, Signal::LoginCode { .. }));
        assert!(matches!(recv(&ctl).await, Signal::LoggedIn { .. }));
        let cli = connect_signal(addr, sfp).await.unwrap();
        cli.send(&Signal::Register).await.unwrap();
        let Signal::Registered { id } = recv(&cli).await else {
            panic!("expected Registered")
        };
        let out = run(&ctl, SessionCode { id, secret: SECRET }).await.unwrap();
        let Outcome::Refused(reason) = out else {
            panic!("expected Refused, got {out:?}")
        };
        assert!(reason.contains("limit of 0"), "{reason}");
    }

    #[tokio::test]
    async fn connect_maps_outcomes() {
        let id = Identity::generate();
        let listener = SignalListener::bind("127.0.0.1:0".parse().unwrap(), &id).unwrap();
        let (addr, sfp) = (listener.local_addr(), id.fingerprint());
        tokio::spawn(serve_on(
            listener,
            Arc::new(FakeGitHub),
            Arc::new(Mutex::new(Store::open_in_memory().unwrap())),
            None,
        ));

        let ctl = connect_signal(addr, sfp).await.unwrap();
        ctl.send(&Signal::StartLogin).await.unwrap();
        assert!(matches!(recv(&ctl).await, Signal::LoginCode { .. }));
        assert!(matches!(recv(&ctl).await, Signal::LoggedIn { .. }));

        let client_fp = Fingerprint([5; 32]);
        for (allow, ctl_secret, want) in [
            (true, SECRET, "allowed"),
            (false, SECRET, "denied"),
            (true, *b"2222", "wrong"),
        ] {
            let cli = connect_signal(addr, sfp).await.unwrap();
            cli.send(&Signal::Register).await.unwrap();
            let Signal::Registered { id } = recv(&cli).await else {
                panic!("expected Registered")
            };
            let task = tokio::spawn(fake_client(cli, id, client_fp, allow));
            let out = run(
                &ctl,
                SessionCode {
                    id,
                    secret: ctl_secret,
                },
            )
            .await
            .unwrap();
            match (want, &out) {
                (
                    "allowed",
                    Outcome::Allowed {
                        addrs,
                        client_fp: fp,
                        ..
                    },
                ) => {
                    assert_eq!(*fp, client_fp);
                    assert_eq!(addrs[0], "127.0.0.1:4000".parse().unwrap());
                }
                ("denied", Outcome::Denied) | ("wrong", Outcome::WrongCode) => {}
                _ => panic!("{want}: got {out:?}"),
            }
            task.abort();
        }

        let out = run(
            &ctl,
            SessionCode {
                id: 111_111_111,
                secret: SECRET,
            },
        )
        .await
        .unwrap();
        assert!(matches!(out, Outcome::NoSuchCode), "{out:?}");
    }

    fn local(port: u16) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], port))
    }

    /// A client socket accepting one authorized session (spawned).
    fn client_peer(
        auth: Secret,
    ) -> (
        Peer,
        Fingerprint,
        tokio::task::JoinHandle<Result<Session, featherdesk_net::NetError>>,
    ) {
        let peer = Peer::bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let id = Identity::generate();
        peer.accept_sessions(&id).unwrap();
        let accepting = {
            let peer = peer.clone();
            tokio::spawn(async move { peer.accept_authorized(&auth).await })
        };
        (peer, id.fingerprint(), accepting)
    }

    fn any() -> Peer {
        Peer::bind("0.0.0.0:0".parse().unwrap()).unwrap()
    }

    const DEAD: &str = "192.0.2.1:9"; // TEST-NET-1: never answers

    /// A server address for tests that never reach its TCP front.
    fn local_server() -> ServerAddr {
        ServerAddr {
            addr: local(1),
            fp: Fingerprint([0; 32]),
        }
    }

    /// A relay with one allocation (client bound by UDP) and a TCP front
    /// serving it. The ticket names `udp_port` as the relay's UDP port.
    async fn tcp_relay_setup(
        cli: &Peer,
        udp_port: Option<u16>,
    ) -> (Relay, u64, RelayTicket, ServerAddr) {
        let relay = Relay::bind("127.0.0.1:0".parse().unwrap()).await.unwrap();
        let al = relay.allocate();
        cli.relay_bind(relay.local_addr(), &al.client);
        let id = Identity::generate();
        // The signal pipe is not used here.
        let front = TcpFront::bind(
            local(0),
            &id,
            local(1),
            Some(relay.clone()),
            Tunnels::default(),
        )
        .await
        .unwrap();
        let ticket = RelayTicket {
            port: udp_port.unwrap_or(relay.local_addr().port()),
            token: al.controller,
        };
        (
            relay,
            al.id,
            ticket,
            ServerAddr {
                addr: front.local_addr(),
                fp: id.fingerprint(),
            },
        )
    }

    /// Sends a message each way over a new session pair.
    async fn talk(mine: &Session, theirs: &Session) {
        mine.send(&Message::RequestKeyframe).await.unwrap();
        assert_eq!(theirs.recv().await.unwrap(), Some(Message::RequestKeyframe));
        theirs.send(&Message::InputBlocked).await.unwrap();
        assert_eq!(mine.recv().await.unwrap(), Some(Message::InputBlocked));
    }

    #[tokio::test]
    async fn falls_back_to_tcp_relay_when_udp_relay_is_dead() {
        let auth = Secret::generate();
        let (cli, fp, accepting) = client_peer(auth);
        // A UDP port that takes datagrams and never answers.
        let dead = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let (relay, id, ticket, server) =
            tcp_relay_setup(&cli, Some(dead.local_addr().unwrap().port())).await;
        let said = Mutex::new(Vec::<String>::new());
        let (session, path) =
            establish(&any(), &server, &[], Some(ticket), fp, &auth, false, &|s| {
                said.lock().unwrap().push(s.to_string())
            })
            .await
            .unwrap();
        assert_eq!(path, Path::TcpRelay);
        talk(&session, &accepting.await.unwrap().unwrap()).await;
        assert!(relay.usage(id).unwrap().tcp);
        assert!(
            said.lock()
                .unwrap()
                .iter()
                .any(|s| s == "Connecting through the server (TCP)\u{2026}"),
            "{said:?}"
        );
    }

    #[tokio::test]
    async fn tunnel_peer_goes_straight_to_tcp_relay() {
        let auth = Secret::generate();
        let (cli, fp, accepting) = client_peer(auth);
        let good = local(cli.local_addr().port());
        let (_relay, _id, ticket, server) = tcp_relay_setup(&cli, None).await;
        let me = Peer::tunnel(
            server.addr,
            server.fp,
            featherdesk_proto::TunnelOpen::Signal,
        )
        .await
        .unwrap();
        let start = Instant::now();
        let (_session, path) = establish(
            &me,
            &server,
            &[good],
            Some(ticket),
            fp,
            &auth,
            false,
            &|_| {},
        )
        .await
        .unwrap();
        assert_eq!(path, Path::TcpRelay);
        assert!(start.elapsed() < DIRECT_WAIT, "took {:?}", start.elapsed());
        assert!(accepting.await.unwrap().is_ok());
    }

    #[tokio::test]
    async fn udp_client_tcp_controller_session() {
        let auth = Secret::generate();
        let (cli, fp, accepting) = client_peer(auth);
        let (_relay, _id, ticket, server) = tcp_relay_setup(&cli, None).await;
        let me = Peer::tunnel(
            server.addr,
            server.fp,
            featherdesk_proto::TunnelOpen::Signal,
        )
        .await
        .unwrap();
        let (session, _) = establish(&me, &server, &[], Some(ticket), fp, &auth, false, &|_| {})
            .await
            .unwrap();
        talk(&session, &accepting.await.unwrap().unwrap()).await;
    }

    #[tokio::test]
    async fn own_candidates_empty_on_tunnel() {
        let id = Identity::generate();
        let tunnels = Tunnels::default();
        let listener = SignalListener::bind("127.0.0.1:0".parse().unwrap(), &id).unwrap();
        let signal = listener.local_addr();
        let front = TcpFront::bind(local(0), &id, signal, None, tunnels.clone())
            .await
            .unwrap();
        tokio::spawn(serve_with(
            listener,
            Arc::new(FakeGitHub),
            Arc::new(Mutex::new(Store::open_in_memory().unwrap())),
            None,
            tunnels,
        ));
        let (_peer, tcp) = Peer::reach(front.local_addr(), id.fingerprint(), true)
            .await
            .unwrap();
        assert!(own_candidates(&tcp).is_empty());
        let udp = connect_signal(signal, id.fingerprint()).await.unwrap();
        assert_eq!(own_candidates(&udp).len(), 1);
    }

    #[tokio::test]
    async fn direct_race_picks_reachable_address() {
        let auth = Secret::generate();
        let (cli, fp, accepting) = client_peer(auth);
        let good = local(cli.local_addr().port());
        let addrs = [local(9), DEAD.parse().unwrap(), good];
        let start = Instant::now();
        let (session, path) = establish(
            &any(),
            &local_server(),
            &addrs,
            None,
            fp,
            &auth,
            false,
            &|_| {},
        )
        .await
        .unwrap();
        assert!(
            start.elapsed() < Duration::from_millis(1500),
            "took {:?}",
            start.elapsed()
        );
        assert_eq!(path, Path::Direct(good));
        let theirs = accepting.await.unwrap().unwrap();
        session
            .send(&Message::VideoConfig {
                width: 1,
                height: 1,
            })
            .await
            .unwrap();
        assert_eq!(
            theirs.recv().await.unwrap(),
            Some(Message::VideoConfig {
                width: 1,
                height: 1
            })
        );
    }

    /// A relay with one allocation, the client already bound to it.
    async fn relay_setup(cli: &Peer) -> (Relay, u64, RelayTicket) {
        let relay = Relay::bind("127.0.0.1:0".parse().unwrap()).await.unwrap();
        let al = relay.allocate();
        cli.relay_bind(relay.local_addr(), &al.client);
        let ticket = RelayTicket {
            port: relay.local_addr().port(),
            token: al.controller,
        };
        (relay, al.id, ticket)
    }

    #[tokio::test]
    async fn falls_back_to_relay_when_direct_fails() {
        let auth = Secret::generate();
        let (cli, fp, accepting) = client_peer(auth);
        let (relay, id, ticket) = relay_setup(&cli).await;
        let said = Mutex::new(Vec::<String>::new());
        let start = Instant::now();
        let (session, path) = establish(
            &any(),
            &local_server(),
            &[DEAD.parse().unwrap()],
            Some(ticket),
            fp,
            &auth,
            false,
            &|s| said.lock().unwrap().push(s.to_string()),
        )
        .await
        .unwrap();
        assert!(
            start.elapsed() < DIRECT_WAIT + Duration::from_secs(2),
            "took {:?}",
            start.elapsed()
        );
        assert_eq!(path, Path::Relay);
        let theirs = accepting.await.unwrap().unwrap();
        session
            .send(&Message::VideoConfig {
                width: 1,
                height: 1,
            })
            .await
            .unwrap();
        assert_eq!(
            theirs.recv().await.unwrap(),
            Some(Message::VideoConfig {
                width: 1,
                height: 1
            })
        );
        assert!(relay.usage(id).unwrap().relayed);
        assert!(
            said.lock()
                .unwrap()
                .iter()
                .any(|s| s == "Connecting through the server…"),
            "{said:?}"
        );
    }

    #[tokio::test]
    async fn force_relay_skips_direct() {
        let auth = Secret::generate();
        let (cli, fp, accepting) = client_peer(auth);
        let (_relay, _id, ticket) = relay_setup(&cli).await;
        let good = local(cli.local_addr().port());
        let start = Instant::now();
        let (_session, path) = establish(
            &any(),
            &local_server(),
            &[good],
            Some(ticket),
            fp,
            &auth,
            true,
            &|_| {},
        )
        .await
        .unwrap();
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "took {:?}",
            start.elapsed()
        );
        assert_eq!(path, Path::Relay);
        assert!(accepting.await.unwrap().is_ok());
    }

    #[tokio::test]
    async fn no_relay_and_no_direct_is_an_error() {
        let auth = Secret::generate();
        let start = Instant::now();
        let r = establish(
            &any(),
            &local_server(),
            &[DEAD.parse().unwrap()],
            None,
            Fingerprint([1; 32]),
            &auth,
            false,
            &|_| {},
        )
        .await;
        let e = format!("{:#}", r.err().expect("must fail"));
        assert!(e.contains("offers no relay"), "{e}");
        let t = start.elapsed();
        assert!(
            t >= DIRECT_WAIT - Duration::from_millis(100)
                && t < DIRECT_WAIT + Duration::from_secs(1),
            "took {t:?}"
        );
    }

    /// Two candidates reach the same client (as LAN and loopback do on one
    /// PC): both sides must end up on the same connection, every time.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn two_good_addresses_give_one_agreed_session() {
        for round in 0..20 {
            let auth = Secret::generate();
            let (cli, fp, accepting) = client_peer(auth);
            let good = local(cli.local_addr().port());
            let (mine, _) = establish(
                &any(),
                &local_server(),
                &[good, good],
                None,
                fp,
                &auth,
                false,
                &|_| {},
            )
            .await
            .unwrap();
            let theirs = accepting.await.unwrap().unwrap();
            theirs
                .send(&Message::VideoConfig {
                    width: round,
                    height: 1,
                })
                .await
                .unwrap();
            let got = tokio::time::timeout(Duration::from_secs(2), mine.recv()).await;
            assert!(
                matches!(got, Ok(Ok(Some(Message::VideoConfig { width, .. }))) if width == round),
                "round {round}: {got:?}"
            );
        }
    }

    #[tokio::test]
    async fn establish_tries_at_most_max_candidates() {
        let auth = Secret::generate();
        let (cli, fp, _accepting) = client_peer(auth);
        let mut addrs = vec![DEAD.parse().unwrap(); featherdesk_proto::MAX_CANDIDATES];
        addrs.push(local(cli.local_addr().port()));
        let r = establish(
            &any(),
            &local_server(),
            &addrs,
            None,
            fp,
            &auth,
            false,
            &|_| {},
        )
        .await;
        assert!(r.is_err(), "the address past the cap was dialled");
    }
}
