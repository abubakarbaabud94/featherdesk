//! The server these apps use when none is given on the command line: set when
//! building (`FEATHERDESK_SERVER`, `FEATHERDESK_SERVER_FINGERPRINT`), see
//! `scripts/release.ps1`.

use std::io;
use std::net::{SocketAddr, ToSocketAddrs};

/// The built-in server's `host:port`, if this build has one.
pub const SERVER: Option<&str> = option_env!("FEATHERDESK_SERVER");
/// The built-in server's fingerprint (64 hex), if this build has one.
pub const SERVER_FINGERPRINT: Option<&str> = option_env!("FEATHERDESK_SERVER_FINGERPRINT");

/// A line for `--help` naming the built-in server, if there is one.
pub fn usage_note() -> String {
    match SERVER {
        Some(s) => format!("
  --server and --server-fingerprint default to the built-in server {s}"),
        None => String::new(),
    }
}

/// The value given on the command line, else the built-in one.
pub fn pick(arg: Option<String>, builtin: Option<&str>) -> Option<String> {
    arg.or_else(|| builtin.map(str::to_owned))
}

/// `host:port` in form, without looking the name up: the apps look it up
/// each time they connect, so a network that is not up yet is retried.
pub fn valid_address(s: &str) -> bool {
    match s.rsplit_once(':') {
        Some((host, port)) => !host.is_empty() && !host.contains(char::is_whitespace) && port.parse::<u16>().is_ok(),
        None => false,
    }
}

/// The first IPv4 address of `host_port` (v1 is IPv4 only, and `localhost`
/// resolves to `::1` first on Windows).
pub fn resolve_v4(host_port: &str) -> io::Result<SocketAddr> {
    host_port
        .to_socket_addrs()?
        .find(SocketAddr::is_ipv4)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no IPv4 address for {host_port}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_prefers_argument_then_builtin() {
        assert_eq!(pick(Some("a:1".into()), Some("b:2")).as_deref(), Some("a:1"));
        assert_eq!(pick(None, Some("b:2")).as_deref(), Some("b:2"));
        assert_eq!(pick(None, None), None);
    }

    #[test]
    fn address_is_checked_without_lookup() {
        assert!(valid_address("no-such-host.invalid:47100"));
        assert!(valid_address("127.0.0.1:443"));
        assert!(!valid_address("nohost"));
        assert!(!valid_address("host:99999"));
        assert!(!valid_address(":443"));
    }

    #[test]
    fn resolve_v4_skips_ipv6() {
        assert_eq!(resolve_v4("localhost:47100").unwrap(), "127.0.0.1:47100".parse().unwrap());
        assert_eq!(resolve_v4("127.0.0.1:9").unwrap().port(), 9);
        assert!(resolve_v4("[::1]:9").is_err());
    }
}
