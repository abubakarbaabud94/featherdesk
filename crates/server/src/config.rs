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
    }
}
