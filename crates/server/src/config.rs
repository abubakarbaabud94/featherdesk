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
        assert!(Config::from_toml("listen = 5").is_err());
    }
}
