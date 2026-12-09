//! Signing in through the server with GitHub, and the stored login token.
//!
//! The server's token is kept in `%APPDATA%\featherdesk\login.bin`,
//! encrypted with DPAPI for the current Windows user.

use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use featherdesk_net::{Fingerprint, Peer, SignalLink};
use featherdesk_proto::{Profile, Signal};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows::core::w;

/// Encrypts `data` for the current Windows user (DPAPI).
pub fn protect(data: &[u8]) -> Result<Vec<u8>> {
    let input = blob(data);
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(
            &input,
            w!("featherdesk login"),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
        .context("CryptProtectData failed")?;
        Ok(take(out))
    }
}

/// Decrypts what `protect` returned, for the same user.
pub fn unprotect(data: &[u8]) -> Result<Vec<u8>> {
    let input = blob(data);
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
        .context("CryptUnprotectData failed")?;
        Ok(take(out))
    }
}

fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    }
}

/// Copies a blob DPAPI allocated, then frees it.
unsafe fn take(b: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    unsafe {
        let v = std::slice::from_raw_parts(b.pbData, b.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(b.pbData as *mut _)));
        v
    }
}

/// The file holding the protected login token.
pub struct TokenFile {
    path: PathBuf,
}

impl TokenFile {
    pub fn at(path: PathBuf) -> TokenFile {
        TokenFile { path }
    }

    /// `%APPDATA%\featherdesk\login.bin`.
    pub fn default_location() -> Result<TokenFile> {
        let appdata = std::env::var_os("APPDATA").context("APPDATA is not set")?;
        Ok(TokenFile::at(
            PathBuf::from(appdata).join("featherdesk").join("login.bin"),
        ))
    }

    /// The stored token; `None` when there is none or it cannot be read.
    pub fn load(&self) -> Option<[u8; 32]> {
        let sealed = std::fs::read(&self.path).ok()?;
        match unprotect(&sealed) {
            Ok(t) => t.try_into().ok(),
            Err(e) => {
                log::warn!("ignoring the stored login: {e:#}");
                None
            }
        }
    }

    pub fn save(&self, token: &[u8; 32]) -> Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("cannot create {}", dir.display()))?;
        }
        std::fs::write(&self.path, protect(token)?)
            .with_context(|| format!("cannot write {}", self.path.display()))
    }

    pub fn delete(&self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// What the login shows to the user.
pub trait LoginUi {
    /// GitHub's device code, and the page where it is entered.
    fn login_code(&self, user_code: &str, verification_uri: &str);
}

/// A link to the server: `first` if given (a fresh one), else a new one.
async fn open(
    peer: &Peer,
    first: &mut Option<SignalLink>,
    server: SocketAddr,
    fp: Fingerprint,
) -> Result<SignalLink> {
    match first.take() {
        Some(link) => Ok(link),
        None => peer
            .signal(server, fp)
            .await
            .context("cannot reach the server"),
    }
}

/// Signs in: resumes with the stored token, or runs GitHub's device flow.
/// Uses `first` (a link nothing was sent on yet) before opening others.
/// Returns the signal link (logged in) and this user's profile.
pub async fn ensure(
    peer: &Peer,
    mut first: Option<SignalLink>,
    server: SocketAddr,
    fp: Fingerprint,
    tokens: &TokenFile,
    ui: &impl LoginUi,
) -> Result<(SignalLink, Profile)> {
    if let Some(token) = tokens.load() {
        let link = open(peer, &mut first, server, fp).await?;
        link.send(&Signal::Resume { token }).await?;
        match next(&link).await? {
            Signal::LoggedIn { token, profile } => {
                tokens.save(&token)?;
                return Ok((link, profile));
            }
            // The server closes this link; log in on a new one.
            Signal::LoginRequired => tokens.delete(),
            other => bail!("unexpected answer from the server: {other:?}"),
        }
    }
    let link = open(peer, &mut first, server, fp).await?;
    link.send(&Signal::StartLogin).await?;
    loop {
        match next(&link).await? {
            Signal::LoginCode {
                user_code,
                verification_uri,
                ..
            } => ui.login_code(&user_code, &verification_uri),
            Signal::LoggedIn { token, profile } => {
                tokens.save(&token)?;
                return Ok((link, profile));
            }
            Signal::LoginFailed { reason } => bail!("GitHub login failed: {reason}"),
            other => bail!("unexpected answer from the server: {other:?}"),
        }
    }
}

/// The next message; an error when the server closed the link.
async fn next(link: &SignalLink) -> Result<Signal> {
    match link.recv().await? {
        Some(Signal::Error { reason }) => bail!("the server said: {reason}"),
        Some(m) => Ok(m),
        None => bail!("the server closed the connection"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::sync::{Arc, Mutex};

    use featherdesk_net::{Identity, SignalListener};
    use featherdesk_server::github::FakeGitHub;
    use featherdesk_server::rendezvous::serve_on;
    use featherdesk_server::store::Store;

    #[test]
    fn dpapi_roundtrip() {
        let sealed = protect(b"abc").unwrap();
        assert_ne!(sealed, b"abc");
        assert_eq!(unprotect(&sealed).unwrap(), b"abc");
        assert!(unprotect(b"garbage").is_err());
    }

    #[derive(Default)]
    struct Recorder(RefCell<Vec<String>>);

    impl LoginUi for Recorder {
        fn login_code(&self, user_code: &str, _uri: &str) {
            self.0.borrow_mut().push(user_code.to_string());
        }
    }

    pub(crate) fn temp_file(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("featherdesk-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("login.bin")
    }

    #[tokio::test]
    async fn stale_token_starts_login() {
        let id = Identity::generate();
        let listener = SignalListener::bind("127.0.0.1:0".parse().unwrap(), &id).unwrap();
        let addr = listener.local_addr();
        tokio::spawn(serve_on(
            listener,
            Arc::new(FakeGitHub),
            Arc::new(Mutex::new(Store::open_in_memory().unwrap())),
            None,
        ));

        let peer = featherdesk_net::Peer::bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let tokens = TokenFile::at(temp_file("stale"));
        tokens.save(&[9; 32]).unwrap();
        let ui = Recorder::default();
        let (_link, profile) = ensure(&peer, None, addr, id.fingerprint(), &tokens, &ui)
            .await
            .unwrap();
        assert_eq!(profile.login, "fake-helper");
        assert_eq!(
            ui.0.borrow().as_slice(),
            ["FAKE-0000"],
            "the device flow ran"
        );
        let saved = tokens.load().expect("a new token was saved");
        assert_ne!(saved, [9; 32]);

        // The saved token now resumes without a new login.
        let ui2 = Recorder::default();
        let (_link, again) = ensure(&peer, None, addr, id.fingerprint(), &tokens, &ui2)
            .await
            .unwrap();
        assert_eq!(again.login, "fake-helper");
        assert!(ui2.0.borrow().is_empty());
    }
}
