//! GitHub OAuth Device Flow and the user API, behind a trait so tests (and
//! the `fake-github` feature) can stand in for GitHub.

use std::future::Future;
use std::pin::Pin;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use serde::Deserialize;

pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = anyhow::Result<T>> + Send + 'a>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u32,
    pub interval: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenPoll {
    Pending,
    SlowDown,
    Token(String),
    Expired,
    Denied,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubUser {
    pub id: u64,
    pub login: String,
    pub name: Option<String>,
    /// RFC 3339, as GitHub sends it.
    pub created_at: String,
    pub avatar_url: String,
}

pub trait GitHub: Send + Sync {
    fn device_code(&self) -> BoxFut<'_, DeviceCode>;
    fn poll_token<'a>(&'a self, code: &'a DeviceCode) -> BoxFut<'a, TokenPoll>;
    fn user<'a>(&'a self, token: &'a str) -> BoxFut<'a, GitHubUser>;
    /// The avatar as a small (64 px) image.
    fn avatar<'a>(&'a self, url: &'a str) -> BoxFut<'a, Vec<u8>>;
}

#[derive(Deserialize)]
struct DeviceCodeJson {
    device_code: String,
    user_code: String,
    verification_uri: String,
    expires_in: u32,
    interval: u32,
}

pub fn parse_device_code(body: &str) -> anyhow::Result<DeviceCode> {
    let j: DeviceCodeJson = serde_json::from_str(body).with_context(|| format!("unexpected device code reply: {body}"))?;
    Ok(DeviceCode {
        device_code: j.device_code,
        user_code: j.user_code,
        verification_uri: j.verification_uri,
        expires_in: j.expires_in,
        interval: j.interval,
    })
}

#[derive(Deserialize)]
struct TokenJson {
    access_token: Option<String>,
    error: Option<String>,
}

pub fn parse_token_poll(body: &str) -> anyhow::Result<TokenPoll> {
    let j: TokenJson = serde_json::from_str(body).with_context(|| format!("unexpected token reply: {body}"))?;
    Ok(match (j.access_token, j.error.as_deref()) {
        (Some(t), _) => TokenPoll::Token(t),
        (None, Some("authorization_pending")) => TokenPoll::Pending,
        (None, Some("slow_down")) => TokenPoll::SlowDown,
        (None, Some("expired_token")) => TokenPoll::Expired,
        (None, Some("access_denied")) => TokenPoll::Denied,
        (None, Some(other)) => bail!("GitHub login error: {other}"),
        (None, None) => bail!("unexpected token reply: {body}"),
    })
}

#[derive(Deserialize)]
struct UserJson {
    id: u64,
    login: String,
    name: Option<String>,
    created_at: String,
    avatar_url: String,
}

pub fn parse_user(body: &str) -> anyhow::Result<GitHubUser> {
    let j: UserJson = serde_json::from_str(body).with_context(|| format!("unexpected user reply: {body}"))?;
    Ok(GitHubUser { id: j.id, login: j.login, name: j.name, created_at: j.created_at, avatar_url: j.avatar_url })
}

/// Seconds since 1970 for `YYYY-MM-DDTHH:MM:SSZ`.
fn parse_utc(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() != 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' || b[19] != b'Z' {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (hh, mm, ss) = (n(11..13)?, n(14..16)?, n(17..19)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Days from civil date (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hh * 3600 + mm * 60 + ss)
}

/// Whole days between GitHub's `created_at` and `now`; 0 if unreadable.
pub fn account_age_days(created_at: &str, now: SystemTime) -> u32 {
    let Some(t) = parse_utc(created_at) else { return 0 };
    let now = now.duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    ((now - t).max(0) / 86_400) as u32
}

/// The real GitHub.
pub struct HttpGitHub {
    client_id: String,
    api: String,
    web: String,
    http: reqwest::Client,
}

impl HttpGitHub {
    pub fn new(client_id: &str) -> anyhow::Result<HttpGitHub> {
        // ring, not aws-lc-rs: no C build chain (as in featherdesk-net).
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let http = reqwest::Client::builder()
            .user_agent("featherdesk-server")
            .timeout(std::time::Duration::from_secs(15))
            .build()?;
        Ok(HttpGitHub {
            client_id: client_id.to_string(),
            api: "https://api.github.com".into(),
            web: "https://github.com".into(),
            http,
        })
    }

    async fn post(&self, path: &str, body: serde_json::Value) -> anyhow::Result<String> {
        let r = self.http.post(format!("{}{path}", self.web)).header("Accept", "application/json").json(&body).send().await?;
        Ok(r.text().await?)
    }
}

impl GitHub for HttpGitHub {
    fn device_code(&self) -> BoxFut<'_, DeviceCode> {
        Box::pin(async move {
            let body = self.post("/login/device/code", serde_json::json!({ "client_id": self.client_id })).await?;
            parse_device_code(&body)
        })
    }

    fn poll_token<'a>(&'a self, code: &'a DeviceCode) -> BoxFut<'a, TokenPoll> {
        Box::pin(async move {
            let body = self
                .post(
                    "/login/oauth/access_token",
                    serde_json::json!({
                        "client_id": self.client_id,
                        "device_code": code.device_code,
                        "grant_type": "urn:ietf:params:oauth:grant-type:device_code",
                    }),
                )
                .await?;
            parse_token_poll(&body)
        })
    }

    fn user<'a>(&'a self, token: &'a str) -> BoxFut<'a, GitHubUser> {
        Box::pin(async move {
            let r = self
                .http
                .get(format!("{}/user", self.api))
                .bearer_auth(token)
                .header("Accept", "application/vnd.github+json")
                .send()
                .await?
                .error_for_status()?;
            parse_user(&r.text().await?)
        })
    }

    fn avatar<'a>(&'a self, url: &'a str) -> BoxFut<'a, Vec<u8>> {
        Box::pin(async move {
            let sep = if url.contains('?') { '&' } else { '?' };
            let r = self.http.get(format!("{url}{sep}s=64")).send().await?.error_for_status()?;
            Ok(r.bytes().await?.to_vec())
        })
    }
}

/// Logs everyone in at once as `fake-helper`: tests and scripts only.
#[cfg(any(test, feature = "fake-github"))]
pub struct FakeGitHub;

/// A 1×1 grey PNG.
#[cfg(any(test, feature = "fake-github"))]
pub const FAKE_AVATAR: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01,
    0x00, 0x00, 0x00, 0x01, 0x08, 0x00, 0x00, 0x00, 0x00, 0x3A, 0x7E, 0x9B, 0x55, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41,
    0x54, 0x78, 0x9C, 0x63, 0x68, 0x00, 0x00, 0x00, 0x82, 0x00, 0x81, 0x77, 0xCD, 0x72, 0xB6, 0x00, 0x00, 0x00, 0x00, 0x49,
    0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];

#[cfg(any(test, feature = "fake-github"))]
impl GitHub for FakeGitHub {
    fn device_code(&self) -> BoxFut<'_, DeviceCode> {
        Box::pin(async {
            Ok(DeviceCode {
                device_code: "fake".into(),
                user_code: "FAKE-0000".into(),
                verification_uri: "https://github.com/login/device".into(),
                expires_in: 60,
                interval: 0,
            })
        })
    }

    fn poll_token<'a>(&'a self, _code: &'a DeviceCode) -> BoxFut<'a, TokenPoll> {
        Box::pin(async { Ok(TokenPoll::Token("fake-token".into())) })
    }

    fn user<'a>(&'a self, _token: &'a str) -> BoxFut<'a, GitHubUser> {
        Box::pin(async {
            Ok(GitHubUser {
                id: 1,
                login: "fake-helper".into(),
                name: Some("Fake Helper".into()),
                created_at: "2020-01-01T00:00:00Z".into(),
                avatar_url: "https://example.invalid/avatar".into(),
            })
        })
    }

    fn avatar<'a>(&'a self, _url: &'a str) -> BoxFut<'a, Vec<u8>> {
        Box::pin(async { Ok(FAKE_AVATAR.to_vec()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn parses_device_code() {
        let d = parse_device_code(
            r#"{"device_code":"3584d83530557fdd1f46af8289938c8ef79f9dc5","user_code":"WDJB-MJHT","verification_uri":"https://github.com/login/device","expires_in":900,"interval":5}"#,
        )
        .unwrap();
        assert_eq!(d.device_code, "3584d83530557fdd1f46af8289938c8ef79f9dc5");
        assert_eq!(d.user_code, "WDJB-MJHT");
        assert_eq!(d.verification_uri, "https://github.com/login/device");
        assert_eq!((d.expires_in, d.interval), (900, 5));
    }

    #[test]
    fn parses_token_poll_states() {
        let e = |code: &str| parse_token_poll(&format!(r#"{{"error":"{code}","error_description":"x"}}"#)).unwrap();
        assert_eq!(e("authorization_pending"), TokenPoll::Pending);
        assert_eq!(e("slow_down"), TokenPoll::SlowDown);
        assert_eq!(e("expired_token"), TokenPoll::Expired);
        assert_eq!(e("access_denied"), TokenPoll::Denied);
        assert_eq!(
            parse_token_poll(r#"{"access_token":"gho_abc","token_type":"bearer","scope":""}"#).unwrap(),
            TokenPoll::Token("gho_abc".into())
        );
        assert!(parse_token_poll(r#"{"error":"incorrect_client_credentials"}"#).is_err());
    }

    #[test]
    fn parses_user() {
        let u = parse_user(
            r#"{"login":"octocat","id":583231,"name":"The Octocat","avatar_url":"https://avatars.githubusercontent.com/u/583231?v=4","created_at":"2011-01-25T18:44:36Z"}"#,
        )
        .unwrap();
        assert_eq!(u.id, 583231);
        assert_eq!(u.login, "octocat");
        assert_eq!(u.name.as_deref(), Some("The Octocat"));
        assert_eq!(u.created_at, "2011-01-25T18:44:36Z");
        let no_name = parse_user(r#"{"login":"x","id":1,"name":null,"avatar_url":"","created_at":"2020-01-01T00:00:00Z"}"#).unwrap();
        assert_eq!(no_name.name, None);
    }

    #[test]
    fn account_age_counts_days() {
        // 2026-12-08T00:00:00Z
        let now = UNIX_EPOCH + Duration::from_secs(1_796_688_000);
        assert_eq!(account_age_days("2026-12-01T00:00:00Z", now), 7);
        assert_eq!(account_age_days("2026-12-07T23:00:00Z", now), 0);
        assert_eq!(account_age_days("not a date", now), 0);
    }
}
