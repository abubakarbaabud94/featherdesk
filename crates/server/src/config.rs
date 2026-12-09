//! The server's one TOML file.

use std::net::SocketAddr;
use std::path::PathBuf;

use serde::Deserialize;

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub listen: SocketAddr,
    pub identity_file: PathBuf,
    pub database: PathBuf,
    pub github_client_id: String,
    /// UDP address of the relay for sessions without a direct path; none if absent.
    #[serde(default)]
    pub relay_listen: Option<SocketAddr>,
    /// Also serve TLS tunnels on TCP, same address and port as `listen`,
    /// for apps whose UDP is blocked.
    #[serde(default)]
    pub tcp_fallback: bool,
    /// Safeguards for a public server; every field has a default.
    #[serde(default)]
    pub limits: Limits,
}

/// The `[limits]` table.
#[derive(Deserialize, Debug, Clone, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    /// GitHub accounts younger than this cannot log in.
    pub min_account_age_days: u32,
    /// Requests (a `Connect` that reaches a client) per account per 24 hours.
    pub requests_per_day: u32,
    /// Relayed session minutes per account per 24 hours; checked at Allow.
    pub relay_minutes_per_day: u32,
    /// GitHub logins started per IP per hour.
    pub logins_per_ip_per_hour: u32,
    /// Open TCP tunnels per IP.
    pub tunnels_per_ip: usize,
    /// Open TCP tunnels in total.
    pub max_tunnels: usize,
    /// Days the metadata log and reports are kept.
    pub log_retention_days: u32,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            min_account_age_days: 30,
            requests_per_day: 50,
            relay_minutes_per_day: 120,
            logins_per_ip_per_hour: 10,
            tunnels_per_ip: 32,
            max_tunnels: 1000,
            log_retention_days: 90,
        }
    }
}

impl Config {
    pub fn from_toml(text: &str) -> anyhow::Result<Config> {
        Ok(toml::from_str(text)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_parses_example() {
        let c = Config::from_toml(include_str!("../../../docs/dev/server.example.toml")).unwrap();
        assert_eq!(c.listen, "127.0.0.1:47100".parse().unwrap());
        assert_eq!(c.identity_file, std::path::PathBuf::from("featherdesk-server.pem"));
        assert_eq!(c.database, std::path::PathBuf::from("featherdesk.db"));
        assert_eq!(c.github_client_id, "<your OAuth app client id>");
        assert_eq!(c.relay_listen, Some("127.0.0.1:47101".parse().unwrap()));
        assert!(c.tcp_fallback);
        let no_relay = Config::from_toml("listen = \"127.0.0.1:1\"
identity_file = \"a\"
database = \"b\"
github_client_id = \"c\"").unwrap();
        assert_eq!(no_relay.relay_listen, None);
        assert!(!no_relay.tcp_fallback);
        assert!(Config::from_toml("listen = 5").is_err());
        assert_eq!(c.limits, Limits::default());
    }

    const MINIMAL: &str = "listen = \"127.0.0.1:1\"
identity_file = \"a\"
database = \"b\"
github_client_id = \"c\"
";

    #[test]
    fn limits_default_when_absent() {
        let c = Config::from_toml(MINIMAL).unwrap();
        assert_eq!(c.limits, Limits::default());
        assert_eq!(c.limits.min_account_age_days, 30);
        assert_eq!(c.limits.requests_per_day, 50);
        assert_eq!(c.limits.relay_minutes_per_day, 120);
        assert_eq!(c.limits.logins_per_ip_per_hour, 10);
        assert_eq!(c.limits.tunnels_per_ip, 32);
        assert_eq!(c.limits.max_tunnels, 1000);
        assert_eq!(c.limits.log_retention_days, 90);
        let some = Config::from_toml(&format!("{MINIMAL}[limits]
requests_per_day = 5
")).unwrap();
        assert_eq!(some.limits, Limits { requests_per_day: 5, ..Limits::default() });
    }

    #[test]
    fn unknown_limit_is_rejected() {
        assert!(Config::from_toml(&format!("{MINIMAL}[limits]
foo = 1
")).is_err());
    }
}
