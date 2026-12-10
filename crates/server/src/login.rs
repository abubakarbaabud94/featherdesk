//! One controller's login over its signal link.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use featherdesk_net::SignalLink;
use featherdesk_proto::{Profile, Signal};

use crate::github::{GitHub, GitHubUser, TokenPoll, account_age_days};
use crate::store::Store;

/// Why a blocked account is refused, at login and at `Connect`.
pub const BLOCKED: &str = "this GitHub account is blocked on this server";

/// Largest avatar passed on to clients.
const MAX_AVATAR: usize = 64 * 1024;

/// What a client is shown about this user.
pub async fn profile(gh: &dyn GitHub, u: &GitHubUser) -> Profile {
    let avatar_png = match gh.avatar(&u.avatar_url).await {
        Ok(png) if png.len() <= MAX_AVATAR => png,
        Ok(_) => Vec::new(),
        Err(e) => {
            log::warn!("avatar of @{}: {e:#}", u.login);
            Vec::new()
        }
    };
    Profile {
        github_id: u.id,
        login: u.login.clone(),
        name: u.name.clone(),
        account_age_days: account_age_days(&u.created_at, SystemTime::now()),
        avatar_png,
    }
}

/// Handles a controller's login, starting from its `first` message
/// (`Resume` or `StartLogin`). Returns the user once `LoggedIn` was sent;
/// `None` after `LoginRequired`, `LoginFailed` or the controller leaving.
/// Accounts younger than `min_age_days`, and blocked ones, are refused.
pub async fn run(
    link: &SignalLink,
    first: Signal,
    gh: &dyn GitHub,
    store: &Arc<Mutex<Store>>,
    min_age_days: u32,
) -> anyhow::Result<Option<(GitHubUser, Profile)>> {
    match first {
        Signal::Resume { token } => {
            let user = store.lock().unwrap().user_for_token(&token)?;
            match user {
                Some(u) => {
                    let p = profile(gh, &u).await;
                    link.send(&Signal::LoggedIn { token, profile: p.clone() }).await?;
                    Ok(Some((u, p)))
                }
                None => {
                    link.send(&Signal::LoginRequired).await?;
                    Ok(None)
                }
            }
        }
        Signal::StartLogin => device_flow(link, gh, store, min_age_days).await,
        other => {
            link.send(&Signal::Error { reason: format!("expected a login, got {other:?}") }).await?;
            Ok(None)
        }
    }
}

/// Why `u` may not log in, if it may not.
fn refusal(s: &Store, u: &GitHubUser, min_age_days: u32) -> anyhow::Result<Option<String>> {
    if s.is_blocked(u.id)? {
        return Ok(Some(BLOCKED.into()));
    }
    let age = account_age_days(&u.created_at, SystemTime::now());
    if age < min_age_days {
        return Ok(Some(format!("this server accepts GitHub accounts at least {min_age_days} days old; yours is {age} days old")));
    }
    Ok(None)
}

async fn device_flow(link: &SignalLink, gh: &dyn GitHub, store: &Arc<Mutex<Store>>, min_age_days: u32) -> anyhow::Result<Option<(GitHubUser, Profile)>> {
    let code = match gh.device_code().await {
        Ok(c) => c,
        Err(e) => {
            log::warn!("GitHub device code: {e:#}");
            link.send(&Signal::LoginFailed { reason: "GitHub is not reachable from the server".into() }).await?;
            return Ok(None);
        }
    };
    link.send(&Signal::LoginCode {
        user_code: code.user_code.clone(),
        verification_uri: code.verification_uri.clone(),
        expires_in_s: code.expires_in,
    })
    .await?;
    let deadline = Instant::now() + Duration::from_secs(code.expires_in.into());
    let mut interval = Duration::from_secs(code.interval.into());
    loop {
        // Wait, but stop at once if the controller goes away or cancels.
        tokio::select! {
            _ = tokio::time::sleep(interval) => {}
            m = link.recv() => {
                log::info!("login abandoned ({m:?})");
                return Ok(None);
            }
        }
        if Instant::now() > deadline {
            link.send(&Signal::LoginFailed { reason: "the login code expired; try again".into() }).await?;
            return Ok(None);
        }
        match gh.poll_token(&code).await {
            Ok(TokenPoll::Pending) => {}
            Ok(TokenPoll::SlowDown) => interval += Duration::from_secs(5),
            Ok(TokenPoll::Expired) => {
                link.send(&Signal::LoginFailed { reason: "the login code expired; try again".into() }).await?;
                return Ok(None);
            }
            Ok(TokenPoll::Denied) => {
                link.send(&Signal::LoginFailed { reason: "the login was cancelled on GitHub".into() }).await?;
                return Ok(None);
            }
            Ok(TokenPoll::Token(t)) => {
                // The GitHub token is used once here and then dropped.
                let u = gh.user(&t).await?;
                // Recorded even when refused, so an admin can find the account.
                let refused = {
                    let s = store.lock().unwrap();
                    s.upsert_user(&u)?;
                    refusal(&s, &u, min_age_days)?
                };
                if let Some(reason) = refused {
                    log::info!("login of @{} refused: {reason}", u.login);
                    link.send(&Signal::LoginFailed { reason }).await?;
                    return Ok(None);
                }
                let token = store.lock().unwrap().issue_token(u.id)?;
                let p = profile(gh, &u).await;
                link.send(&Signal::LoggedIn { token, profile: p.clone() }).await?;
                log::info!("controller @{} logged in", u.login);
                return Ok(Some((u, p)));
            }
            Err(e) => {
                log::warn!("GitHub token poll: {e:#}");
                link.send(&Signal::LoginFailed { reason: "GitHub login failed on the server".into() }).await?;
                return Ok(None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::FakeGitHub;
    use crate::store::Store;
    use featherdesk_net::{NetConfig, Node, Relays, SecretKey, SignalLink, SignalListener, Target};
    use featherdesk_proto::Signal;
    use std::sync::{Arc, Mutex};

    /// The server end, the app end, and what keeps both endpoints open.
    async fn pair() -> (SignalLink, SignalLink, (SignalListener, Node)) {
        let cfg = NetConfig { relays: Relays::Off, lookup: false, bind: Some("127.0.0.1:0".parse().unwrap()), ..NetConfig::default() };
        let l = SignalListener::bind(SecretKey::generate(), &cfg).await.unwrap();
        let app = Node::bind(SecretKey::generate(), &cfg, &[]).await.unwrap();
        let target = Target { id: l.id(), direct: Some(l.local_addrs()[0]) };
        let (s, a) = tokio::join!(async { l.incoming().await.unwrap().finish().await }, app.signal(&target));
        (s.unwrap(), a.unwrap(), (l, app))
    }

    #[tokio::test(flavor = "current_thread")]
    async fn unknown_token_requires_login() {
        let (server, app, _keep) = pair().await;
        let store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
        app.send(&Signal::Resume { token: [9; 32] }).await.unwrap();
        let first = server.recv().await.unwrap().unwrap();
        let user = run(&server, first, &FakeGitHub, &store, 30).await.unwrap();
        assert!(user.is_none());
        assert_eq!(app.recv().await.unwrap(), Some(Signal::LoginRequired));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn fake_login_issues_token() {
        let (server, app, _keep) = pair().await;
        let store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
        app.send(&Signal::StartLogin).await.unwrap();
        let first = server.recv().await.unwrap().unwrap();
        let (user, _) = run(&server, first, &FakeGitHub, &store, 30).await.unwrap().expect("logged in");
        assert_eq!(user.login, "fake-helper");
        assert!(matches!(app.recv().await.unwrap(), Some(Signal::LoginCode { .. })));
        let Some(Signal::LoggedIn { token, profile }) = app.recv().await.unwrap() else { panic!("expected LoggedIn") };
        assert_eq!(profile.login, "fake-helper");
        assert!(!profile.avatar_png.is_empty());
        assert_eq!(store.lock().unwrap().user_for_token(&token).unwrap().map(|u| u.id), Some(1));

        // The token resumes on a new link.
        let (server2, app2, _keep2) = pair().await;
        app2.send(&Signal::Resume { token }).await.unwrap();
        let first = server2.recv().await.unwrap().unwrap();
        assert!(run(&server2, first, &FakeGitHub, &store, 30).await.unwrap().is_some());
        assert!(matches!(app2.recv().await.unwrap(), Some(Signal::LoggedIn { .. })));
    }
}
