//! SQLite: users, login tokens (stored hashed), reports, blocks, and the
//! metadata log of requests and sessions (never content).

use std::net::IpAddr;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use ring::digest::{SHA256, digest};
use ring::rand::{SecureRandom, SystemRandom};
use rusqlite::{Connection, OptionalExtension, params};

use crate::github::GitHubUser;

pub struct Store {
    pub(crate) conn: Connection,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS users (
    github_id INTEGER PRIMARY KEY,
    login TEXT NOT NULL,
    name TEXT,
    created_at TEXT NOT NULL,
    avatar_url TEXT NOT NULL,
    first_seen INTEGER NOT NULL,
    blocked INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS tokens (
    hash BLOB PRIMARY KEY,
    github_id INTEGER NOT NULL,
    created INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS reports (
    id INTEGER PRIMARY KEY,
    github_id INTEGER NOT NULL,
    reporter_ip TEXT NOT NULL,
    at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS sessions (
    id INTEGER PRIMARY KEY,
    github_id INTEGER NOT NULL,
    at INTEGER NOT NULL,
    outcome TEXT NOT NULL,
    path TEXT,
    secs INTEGER NOT NULL,
    bytes INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS sessions_by_user ON sessions (github_id, at);
";

/// How an allowed session travelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionPath {
    Direct,
    Relay,
    TcpRelay,
}

impl SessionPath {
    fn as_str(self) -> &'static str {
        match self {
            SessionPath::Direct => "direct",
            SessionPath::Relay => "relay",
            SessionPath::TcpRelay => "tcp relay",
        }
    }
}

/// How a request that reached a client ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    Allowed { secs: u64, path: SessionPath, bytes: u64 },
    Denied,
    Reported,
    WrongCode,
    Cancelled,
    ClientLeft,
}

impl Ended {
    fn outcome(&self) -> &'static str {
        match self {
            Ended::Allowed { .. } => "allowed",
            Ended::Denied => "denied",
            Ended::Reported => "reported",
            Ended::WrongCode => "wrong code",
            Ended::Cancelled => "cancelled",
            Ended::ClientLeft => "client left",
        }
    }
}

/// One reported account, for the admin.
#[derive(Debug, Clone, PartialEq)]
pub struct ReportRow {
    pub github_id: u64,
    pub login: String,
    pub reports: u32,
    pub last_at: i64,
    pub blocked: bool,
}

/// One logged request, for the admin.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionRow {
    pub at: i64,
    pub outcome: String,
    pub path: Option<String>,
    pub secs: u64,
    pub bytes: u64,
}

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn hash(token: &[u8; 32]) -> Vec<u8> {
    digest(&SHA256, token).as_ref().to_vec()
}

impl Store {
    pub fn open(path: &Path) -> anyhow::Result<Store> {
        Store::init(Connection::open(path)?)
    }

    pub fn open_in_memory() -> anyhow::Result<Store> {
        Store::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> anyhow::Result<Store> {
        // The admin CLI and the server share the file: wait for each other's writes.
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(SCHEMA)?;
        Ok(Store { conn })
    }

    pub fn upsert_user(&self, u: &GitHubUser) -> anyhow::Result<()> {
        self.conn.execute(
            "INSERT INTO users (github_id, login, name, created_at, avatar_url, first_seen) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(github_id) DO UPDATE SET login = ?2, name = ?3, created_at = ?4, avatar_url = ?5",
            params![u.id as i64, u.login, u.name, u.created_at, u.avatar_url, now()],
        )?;
        Ok(())
    }

    /// A new random login token for `github_id`; only its SHA-256 is stored.
    pub fn issue_token(&self, github_id: u64) -> anyhow::Result<[u8; 32]> {
        let mut t = [0u8; 32];
        SystemRandom::new().fill(&mut t).map_err(|_| anyhow::anyhow!("no system randomness"))?;
        self.conn.execute("INSERT INTO tokens (hash, github_id, created) VALUES (?1, ?2, ?3)", params![hash(&t), github_id as i64, now()])?;
        Ok(t)
    }

    pub fn user_for_token(&self, token: &[u8; 32]) -> anyhow::Result<Option<GitHubUser>> {
        Ok(self
            .conn
            .query_row(
                "SELECT u.github_id, u.login, u.name, u.created_at, u.avatar_url FROM tokens t JOIN users u ON u.github_id = t.github_id WHERE t.hash = ?1 AND u.blocked = 0",
                params![hash(token)],
                |r| {
                    Ok(GitHubUser {
                        id: r.get::<_, i64>(0)? as u64,
                        login: r.get(1)?,
                        name: r.get(2)?,
                        created_at: r.get(3)?,
                        avatar_url: r.get(4)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn add_report(&self, github_id: u64, reporter_ip: IpAddr) -> anyhow::Result<()> {
        self.conn.execute(
            "INSERT INTO reports (github_id, reporter_ip, at) VALUES (?1, ?2, ?3)",
            params![github_id as i64, reporter_ip.to_string(), now()],
        )?;
        Ok(())
    }

    pub fn report_count(&self, github_id: u64) -> anyhow::Result<u32> {
        Ok(self.conn.query_row("SELECT COUNT(*) FROM reports WHERE github_id = ?1", params![github_id as i64], |r| r.get(0))?)
    }

    /// Logs how a request by `github_id` that reached a client ended.
    pub fn log_request(&self, github_id: u64, at: i64, ended: &Ended) -> anyhow::Result<()> {
        let (path, secs, bytes) = match ended {
            Ended::Allowed { secs, path, bytes } => (Some(path.as_str()), *secs, *bytes),
            _ => (None, 0, 0),
        };
        self.conn.execute(
            "INSERT INTO sessions (github_id, at, outcome, path, secs, bytes) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![github_id as i64, at, ended.outcome(), path, secs as i64, bytes as i64],
        )?;
        Ok(())
    }

    /// Requests by `github_id` logged at or after `since`.
    pub fn requests_since(&self, github_id: u64, since: i64) -> anyhow::Result<u32> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM sessions WHERE github_id = ?1 AND at >= ?2",
            params![github_id as i64, since],
            |r| r.get(0),
        )?)
    }

    /// Seconds of relayed sessions by `github_id` logged at or after `since`.
    pub fn relay_secs_since(&self, github_id: u64, since: i64) -> anyhow::Result<u64> {
        let secs: i64 = self.conn.query_row(
            "SELECT COALESCE(SUM(secs), 0) FROM sessions WHERE github_id = ?1 AND at >= ?2 AND path IN ('relay', 'tcp relay')",
            params![github_id as i64, since],
            |r| r.get(0),
        )?;
        Ok(secs.max(0) as u64)
    }

    pub fn is_blocked(&self, github_id: u64) -> anyhow::Result<bool> {
        Ok(self
            .conn
            .query_row("SELECT blocked FROM users WHERE github_id = ?1", params![github_id as i64], |r| r.get::<_, i64>(0))
            .optional()?
            .is_some_and(|b| b != 0))
    }

    /// Blocks or unblocks `github_id`. Blocking also signs it out everywhere.
    pub fn set_blocked(&self, github_id: u64, blocked: bool) -> anyhow::Result<()> {
        self.conn.execute("UPDATE users SET blocked = ?2 WHERE github_id = ?1", params![github_id as i64, blocked as i64])?;
        if blocked {
            self.conn.execute("DELETE FROM tokens WHERE github_id = ?1", params![github_id as i64])?;
        }
        Ok(())
    }

    /// A user by login (any case, `@` optional) or numeric id.
    pub fn find_user(&self, who: &str) -> anyhow::Result<Option<(u64, String)>> {
        let who = who.trim_start_matches('@');
        let row = |r: &rusqlite::Row| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?));
        if let Ok(id) = who.parse::<u64>() {
            let found = self.conn.query_row("SELECT github_id, login FROM users WHERE github_id = ?1", params![id as i64], row).optional()?;
            if found.is_some() {
                return Ok(found);
            }
        }
        Ok(self.conn.query_row("SELECT github_id, login FROM users WHERE login = ?1 COLLATE NOCASE", params![who], row).optional()?)
    }

    /// Reported accounts, most reports first.
    pub fn report_summary(&self) -> anyhow::Result<Vec<ReportRow>> {
        let mut q = self.conn.prepare(
            "SELECT r.github_id, COALESCE(u.login, '?'), COUNT(*), MAX(r.at), COALESCE(u.blocked, 0)
             FROM reports r LEFT JOIN users u ON u.github_id = r.github_id
             GROUP BY r.github_id ORDER BY COUNT(*) DESC, MAX(r.at) DESC",
        )?;
        let rows = q.query_map([], |r| {
            Ok(ReportRow {
                github_id: r.get::<_, i64>(0)? as u64,
                login: r.get(1)?,
                reports: r.get(2)?,
                last_at: r.get(3)?,
                blocked: r.get::<_, i64>(4)? != 0,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The last `limit` logged requests of `github_id`, newest first.
    pub fn recent_sessions(&self, github_id: u64, limit: u32) -> anyhow::Result<Vec<SessionRow>> {
        let mut q = self.conn.prepare("SELECT at, outcome, path, secs, bytes FROM sessions WHERE github_id = ?1 ORDER BY at DESC, id DESC LIMIT ?2")?;
        let rows = q.query_map(params![github_id as i64, limit], |r| {
            Ok(SessionRow {
                at: r.get(0)?,
                outcome: r.get(1)?,
                path: r.get(2)?,
                secs: r.get::<_, i64>(3)?.max(0) as u64,
                bytes: r.get::<_, i64>(4)?.max(0) as u64,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Deletes logged requests and reports older than `before`; returns how many.
    pub fn prune(&self, before: i64) -> anyhow::Result<usize> {
        let a = self.conn.execute("DELETE FROM sessions WHERE at < ?1", params![before])?;
        let b = self.conn.execute("DELETE FROM reports WHERE at < ?1", params![before])?;
        Ok(a + b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::GitHubUser;

    fn user() -> GitHubUser {
        GitHubUser { id: 7, login: "helper".into(), name: None, created_at: "2020-01-01T00:00:00Z".into(), avatar_url: String::new() }
    }

    #[test]
    fn token_is_stored_hashed() {
        let s = Store::open_in_memory().unwrap();
        s.upsert_user(&user()).unwrap();
        let t = s.issue_token(7).unwrap();
        assert_eq!(s.user_for_token(&t).unwrap().map(|u| u.login), Some("helper".into()));
        assert_eq!(s.user_for_token(&[0; 32]).unwrap().map(|u| u.login), None);
        let stored: Vec<u8> = s.conn.query_row("SELECT hash FROM tokens", [], |r| r.get(0)).unwrap();
        assert_ne!(stored, t.to_vec());
    }

    #[test]
    fn reports_are_counted() {
        let s = Store::open_in_memory().unwrap();
        s.upsert_user(&user()).unwrap();
        s.add_report(7, "127.0.0.1".parse().unwrap()).unwrap();
        s.add_report(7, "127.0.0.1".parse().unwrap()).unwrap();
        assert_eq!(s.report_count(7).unwrap(), 2);
        assert_eq!(s.report_count(8).unwrap(), 0);
    }

    fn octo() -> GitHubUser {
        GitHubUser { id: 583231, login: "Octo".into(), name: None, created_at: "2011-01-25T18:44:36Z".into(), avatar_url: String::new() }
    }

    #[test]
    fn logged_requests_are_counted() {
        let s = Store::open_in_memory().unwrap();
        let now = 1_000_000;
        s.log_request(7, now, &Ended::Denied).unwrap();
        s.log_request(7, now, &Ended::Allowed { secs: 60, path: SessionPath::Relay, bytes: 10 }).unwrap();
        s.log_request(7, now, &Ended::Allowed { secs: 30, path: SessionPath::Direct, bytes: 0 }).unwrap();
        s.log_request(8, now, &Ended::Allowed { secs: 99, path: SessionPath::TcpRelay, bytes: 1 }).unwrap();
        assert_eq!(s.requests_since(7, now - 10).unwrap(), 3);
        assert_eq!(s.relay_secs_since(7, now - 10).unwrap(), 60);
        assert_eq!(s.relay_secs_since(8, now - 10).unwrap(), 99);
    }

    #[test]
    fn usage_counts_only_last_24_hours() {
        let s = Store::open_in_memory().unwrap();
        let now = 1_000_000;
        let relayed = Ended::Allowed { secs: 60, path: SessionPath::Relay, bytes: 1 };
        s.log_request(7, now - 86_401, &relayed).unwrap();
        s.log_request(7, now - 86_399, &relayed).unwrap();
        assert_eq!(s.requests_since(7, now - 86_400).unwrap(), 1);
        assert_eq!(s.relay_secs_since(7, now - 86_400).unwrap(), 60);
    }

    #[test]
    fn blocking_deletes_tokens() {
        let s = Store::open_in_memory().unwrap();
        s.upsert_user(&user()).unwrap();
        let t = s.issue_token(7).unwrap();
        assert!(!s.is_blocked(7).unwrap());
        s.set_blocked(7, true).unwrap();
        assert!(s.is_blocked(7).unwrap());
        assert!(s.user_for_token(&t).unwrap().is_none());
        s.set_blocked(7, false).unwrap();
        assert!(!s.is_blocked(7).unwrap());
        assert!(s.user_for_token(&t).unwrap().is_none());
    }

    #[test]
    fn blocked_user_has_no_token_login() {
        let s = Store::open_in_memory().unwrap();
        s.upsert_user(&user()).unwrap();
        s.set_blocked(7, true).unwrap();
        let t = s.issue_token(7).unwrap();
        assert!(s.user_for_token(&t).unwrap().is_none());
    }

    #[test]
    fn find_user_by_login_or_id() {
        let s = Store::open_in_memory().unwrap();
        s.upsert_user(&octo()).unwrap();
        let want = Some((583231, "Octo".to_string()));
        assert_eq!(s.find_user("@Octo").unwrap(), want);
        assert_eq!(s.find_user("octo").unwrap(), want);
        assert_eq!(s.find_user("583231").unwrap(), want);
        assert_eq!(s.find_user("nobody").unwrap(), None);
    }

    #[test]
    fn report_summary_orders_by_count() {
        let s = Store::open_in_memory().unwrap();
        s.upsert_user(&user()).unwrap();
        s.upsert_user(&octo()).unwrap();
        let ip = "127.0.0.1".parse().unwrap();
        s.add_report(7, ip).unwrap();
        s.add_report(583231, ip).unwrap();
        s.add_report(583231, ip).unwrap();
        s.set_blocked(583231, true).unwrap();
        let rows = s.report_summary().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].github_id, rows[0].login.as_str(), rows[0].reports, rows[0].blocked), (583231, "Octo", 2, true));
        assert_eq!((rows[1].github_id, rows[1].reports, rows[1].blocked), (7, 1, false));
        assert!(rows[0].last_at > 0);
    }

    #[test]
    fn recent_sessions_newest_first() {
        let s = Store::open_in_memory().unwrap();
        s.log_request(7, 100, &Ended::Denied).unwrap();
        s.log_request(7, 200, &Ended::Allowed { secs: 5, path: SessionPath::TcpRelay, bytes: 2_000_000 }).unwrap();
        s.log_request(8, 300, &Ended::WrongCode).unwrap();
        let rows = s.recent_sessions(7, 20).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].at, rows[0].outcome.as_str(), rows[0].path.as_deref(), rows[0].secs, rows[0].bytes), (200, "allowed", Some("tcp relay"), 5, 2_000_000));
        assert_eq!((rows[1].outcome.as_str(), rows[1].path.as_deref()), ("denied", None));
        assert_eq!(s.recent_sessions(7, 1).unwrap().len(), 1);
    }

    #[test]
    fn outcomes_are_stored_as_text() {
        let s = Store::open_in_memory().unwrap();
        for (i, e) in [Ended::Denied, Ended::Reported, Ended::WrongCode, Ended::Cancelled, Ended::ClientLeft].iter().enumerate() {
            s.log_request(7, i as i64, e).unwrap();
        }
        let got: Vec<String> = s.recent_sessions(7, 20).unwrap().into_iter().rev().map(|r| r.outcome).collect();
        assert_eq!(got, ["denied", "reported", "wrong code", "cancelled", "client left"]);
    }

    #[test]
    fn prune_drops_old_rows_only() {
        let s = Store::open_in_memory().unwrap();
        s.log_request(7, 100, &Ended::Denied).unwrap();
        s.log_request(7, 300, &Ended::Denied).unwrap();
        s.add_report(7, "127.0.0.1".parse().unwrap()).unwrap();
        s.add_report(7, "127.0.0.1".parse().unwrap()).unwrap();
        s.conn.execute("UPDATE reports SET at = 100 WHERE id = 1", []).unwrap();
        s.conn.execute("UPDATE reports SET at = 300 WHERE id = 2", []).unwrap();
        assert_eq!(s.prune(200).unwrap(), 2);
        assert_eq!(s.requests_since(7, 0).unwrap(), 1);
        assert_eq!(s.report_count(7).unwrap(), 1);
    }

    #[test]
    fn second_connection_waits_for_lock() {
        let path = std::env::temp_dir().join(format!("featherdesk-lock-test-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let a = Store::open(&path).unwrap();
        a.upsert_user(&user()).unwrap();
        a.conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        let b_path = path.clone();
        let b = std::thread::spawn(move || {
            let b = Store::open(&b_path).unwrap();
            b.set_blocked(7, true)
        });
        std::thread::sleep(std::time::Duration::from_millis(300));
        a.conn.execute_batch("COMMIT").unwrap();
        b.join().unwrap().unwrap();
        assert!(a.is_blocked(7).unwrap());
        drop(a);
        let _ = std::fs::remove_file(&path);
    }
}
