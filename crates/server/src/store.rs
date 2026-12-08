//! SQLite: users, login tokens (stored hashed) and reports.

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
";

fn now() -> i64 {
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
                "SELECT u.github_id, u.login, u.name, u.created_at, u.avatar_url FROM tokens t JOIN users u ON u.github_id = t.github_id WHERE t.hash = ?1",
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
}
