//! Asking a client to connect, by its session code, over the signal link.

use std::net::SocketAddr;

use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use featherdesk_net::{ControllerPake, Fingerprint, Secret, Session, SignalLink, connect};
use featherdesk_proto::{GoneReason, SessionCode, Signal};

#[derive(Debug)]
pub enum Outcome {
    /// The user clicked Allow: connect to `addrs`, pinned to `client_fp`,
    /// and authenticate with `auth`.
    Allowed {
        addrs: Vec<SocketAddr>,
        client_fp: Fingerprint,
        auth: Secret,
    },
    Denied,
    WrongCode,
    NoSuchCode,
    Busy,
    Gone(GoneReason),
}

/// Sends the request for `code` and waits for the client's answer.
pub async fn run(link: &SignalLink, code: SessionCode) -> Result<Outcome> {
    let (pake, msg) = ControllerPake::start(&code);
    link.send(&Signal::Connect {
        id: code.id,
        pake: msg,
        addrs: vec![],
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
            Signal::Allowed { addrs, .. } => {
                let Some((client_fp, auth)) = proven else {
                    bail!("allowed before the code was checked")
                };
                return Ok(Outcome::Allowed {
                    addrs,
                    client_fp,
                    auth,
                });
            }
            Signal::Denied => return Ok(Outcome::Denied),
            Signal::NoSuchCode => return Ok(Outcome::NoSuchCode),
            Signal::Busy => return Ok(Outcome::Busy),
            Signal::Gone {
                reason: GoneReason::WrongCode,
            } => return Ok(Outcome::WrongCode),
            Signal::Gone { reason } => return Ok(Outcome::Gone(reason)),
            Signal::Error { reason } => bail!("the server said: {reason}"),
            other => log::debug!("server: ignoring {other:?}"),
        }
    }
}

/// How long each of the client's addresses gets.
const DIAL_TIMEOUT: Duration = Duration::from_secs(2);

/// Connects directly to the client: each address in turn, pinned to its
/// certificate, then proves the session key.
pub async fn dial(addrs: &[SocketAddr], client_fp: Fingerprint, auth: &Secret) -> Result<Session> {
    let mut last = anyhow!("the client sent no address");
    for &addr in addrs {
        match tokio::time::timeout(DIAL_TIMEOUT, connect(addr, client_fp)).await {
            Ok(Ok(session)) => {
                session
                    .authenticate(auth)
                    .await
                    .context("cannot authenticate to the client")?;
                log::info!("connected to {addr}");
                return Ok(session);
            }
            Ok(Err(e)) => last = anyhow!("{addr}: {e}"),
            Err(_) => last = anyhow!("{addr}: no answer within {} s", DIAL_TIMEOUT.as_secs()),
        }
        log::debug!("dial: {last}");
    }
    Err(last.context("cannot reach the other computer"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    use featherdesk_net::{Identity, SignalListener, client_respond, connect_signal};
    use featherdesk_server::github::FakeGitHub;
    use featherdesk_server::rendezvous::serve_on;
    use featherdesk_server::store::Store;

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
}
