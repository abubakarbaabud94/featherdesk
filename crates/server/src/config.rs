//! The server's one TOML file.

use std::net::SocketAddr;
use std::path::PathBuf;

use serde::Deserialize;

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The server's iroh secret key (64 hex), created on first start. Its
    /// public half is the server ID the apps are built with.
    #[serde(default = "default_key_file")]
    pub secret_key_file: PathBuf,
    pub database: PathBuf,
    pub github_client_id: String,
    /// Bind the server's IPv4 socket here; default: any address, a random port.
    #[serde(default)]
    pub bind: Option<SocketAddr>,
    /// Relay URLs. Absent: n0's public relays. `[]`: none (tests on one machine).
    #[serde(default)]
    pub relays: Option<Vec<String>>,
    /// Publish the server's address through n0's address lookup, so apps
    /// can find it by its ID alone.
    #[serde(default = "yes")]
    pub address_lookup: bool,
    /// Safeguards for a public server; every field has a default.
    #[serde(default)]
    pub limits: Limits,
}

fn default_key_file() -> PathBuf {
    PathBuf::from("featherdesk-server.key")
}

fn yes() -> bool {
    true
}

/// The `[limits]` table.
#[derive(Deserialize, Debug, Clone, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    /// GitHub accounts younger than this cannot log in.
    pub min_account_age_days: u32,
    /// Requests (a `Connect` that reaches a client) per account per 24 hours.
    pub requests_per_day: u32,
    /// GitHub logins started per app (iroh ID) per hour.
    pub logins_per_id_per_hour: u32,
    /// GitHub logins started per hour in total.
    pub logins_per_hour: u32,
    /// Days the metadata log and reports are kept.
    pub log_retention_days: u32,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits { min_account_age_days: 30, requests_per_day: 50, logins_per_id_per_hour: 5, logins_per_hour: 300, log_retention_days: 90 }
    }
}

/// Keys of featherdesk 0.1 that 0.2 no longer has.
const REMOVED: &[&str] = &["listen", "relay_listen", "tcp_fallback", "identity_file"];
const REMOVED_LIMITS: &[&str] = &["relay_minutes_per_day", "logins_per_ip_per_hour", "tunnels_per_ip", "max_tunnels"];

impl Config {
    /// The config with relative `secret_key_file` and `database` taken from
    /// `dir` (the config file's folder), not the working directory.
    pub fn anchored(mut self, dir: &std::path::Path) -> Config {
        for p in [&mut self.secret_key_file, &mut self.database] {
            if p.is_relative() {
                *p = dir.join(&*p);
            }
        }
        self
    }

    pub fn from_toml(text: &str) -> anyhow::Result<Config> {
        if let Ok(table) = text.parse::<toml::Table>() {
            let limits = table.get("limits").and_then(|l| l.as_table());
            let old = REMOVED
                .iter()
                .find(|k| table.contains_key(**k))
                .or_else(|| REMOVED_LIMITS.iter().find(|k| limits.is_some_and(|l| l.contains_key(**k))));
            if let Some(k) = old {
                anyhow::bail!("`{k}` is no longer a setting: featherdesk 0.2 runs on iroh and needs no ports, relay or TCP front of its own; see docs/self-host.md");
            }
        }
        Ok(toml::from_str(text)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &str = "database = \"b\"
github_client_id = \"c\"
";

    #[test]
    fn config_parses_example() {
        let c = Config::from_toml(include_str!("../../../docs/dev/server.example.toml")).unwrap();
        assert_eq!(c.secret_key_file, PathBuf::from("featherdesk-server.key"));
        assert_eq!(c.database, PathBuf::from("featherdesk.db"));
        assert_eq!(c.github_client_id, "<your OAuth app client id>");
        assert_eq!(c.limits, Limits::default());
        assert!(Config::from_toml("database = 5").is_err());
    }

    /// A key file found by the working directory would change with how the
    /// server is started (a service, a scheduled task) and silently make a
    /// new server ID: relative paths are taken from the config file's folder.
    #[test]
    fn relative_paths_are_beside_the_config() {
        let dir = std::path::Path::new("/srv/fd");
        let c = Config::from_toml(MINIMAL).unwrap().anchored(dir);
        assert_eq!(c.secret_key_file, dir.join("featherdesk-server.key"));
        assert_eq!(c.database, dir.join("b"));
        let abs = if cfg!(windows) { "C:/keys/k.key" } else { "/keys/k.key" };
        let c = Config::from_toml(&format!("{MINIMAL}secret_key_file = \"{abs}\"\n")).unwrap().anchored(dir);
        assert_eq!(c.secret_key_file, PathBuf::from(abs));
    }

    #[test]
    fn defaults_match_the_spec() {
        let c = Config::from_toml(MINIMAL).unwrap();
        assert_eq!(c.secret_key_file, PathBuf::from("featherdesk-server.key"));
        assert_eq!(c.relays, None);
        assert!(c.address_lookup);
        assert_eq!(c.bind, None);
        let l = c.limits;
        assert_eq!((l.min_account_age_days, l.requests_per_day, l.logins_per_id_per_hour, l.logins_per_hour, l.log_retention_days), (30, 50, 5, 300, 90));
        let some = Config::from_toml(&format!("{MINIMAL}relays = []\naddress_lookup = false\n[limits]\nrequests_per_day = 5\n")).unwrap();
        assert_eq!(some.relays, Some(vec![]));
        assert!(!some.address_lookup);
        assert_eq!(some.limits, Limits { requests_per_day: 5, ..Limits::default() });
    }

    /// Review Focus 5.
    #[test]
    fn old_config_keys_explain_themselves() {
        for (text, key) in [
            (format!("listen = \"x\"\n{MINIMAL}"), "listen"),
            (format!("identity_file = \"a\"\n{MINIMAL}"), "identity_file"),
            (format!("tcp_fallback = true\n{MINIMAL}"), "tcp_fallback"),
            (format!("{MINIMAL}[limits]\nrelay_minutes_per_day = 1\n"), "relay_minutes_per_day"),
            (format!("{MINIMAL}[limits]\nmax_tunnels = 1\n"), "max_tunnels"),
        ] {
            let e = Config::from_toml(&text).unwrap_err().to_string();
            assert!(e.contains(key) && e.contains("docs/self-host.md"), "{key}: {e}");
        }
    }

    #[test]
    fn unknown_limit_is_rejected() {
        assert!(Config::from_toml(&format!("{MINIMAL}[limits]\nfoo = 1\n")).is_err());
    }
}
