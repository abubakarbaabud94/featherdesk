//! The server (and relays) these apps use when none is given on the command
//! line: set when building (`FEATHERDESK_SERVER`, `FEATHERDESK_RELAYS`), see
//! `scripts/release.ps1`.

use crate::{NetConfig, RelayUrl, Relays, Target};

/// The built-in server's ID (`<id>` or `<id>@<ip:port>`), if this build has one.
pub const SERVER: Option<&str> = option_env!("FEATHERDESK_SERVER");
/// The built-in relays (comma-separated URLs); absent or empty: n0's.
pub const RELAYS: Option<&str> = option_env!("FEATHERDESK_RELAYS");

/// A line for `--help` naming the built-in server, if there is one.
pub fn usage_note() -> String {
    match SERVER {
        Some(s) => format!("\n  --server defaults to the built-in server {s}"),
        None => String::new(),
    }
}

/// The server to use: the command line's, else the built-in one.
pub fn pick_server(arg: Option<String>, built_in: Option<&'static str>) -> Option<String> {
    arg.or_else(|| built_in.map(str::to_owned))
}

/// Whether `s` names a server (its ID, optionally `@<ip:port>`).
pub fn valid_target(s: &str) -> bool {
    s.parse::<Target>().is_ok()
}

/// The relays a build was made with.
pub fn relays(built_in: Option<&'static str>) -> Result<Relays, String> {
    let list = built_in.unwrap_or("").trim();
    if list.is_empty() {
        return Ok(Relays::N0);
    }
    list.split(',')
        .map(|u| u.trim().parse::<RelayUrl>().map_err(|_| format!("bad relay URL in FEATHERDESK_RELAYS: {u}")))
        .collect::<Result<Vec<_>, _>>()
        .map(Relays::Custom)
}

/// The network settings of an app: the hidden test flags `--no-relay`
/// (no relays, no address lookup) and `--relay <url>` (repeatable) win over
/// the relays the build was made with.
pub fn net_config(no_relay: bool, relay_args: &[String]) -> Result<NetConfig, String> {
    if no_relay {
        return Ok(NetConfig { relays: Relays::Off, lookup: false, ..NetConfig::default() });
    }
    let relays = if relay_args.is_empty() {
        relays(RELAYS)?
    } else {
        Relays::Custom(relay_args.iter().map(|u| u.parse::<RelayUrl>().map_err(|_| format!("bad --relay URL: {u}"))).collect::<Result<_, _>>()?)
    };
    Ok(NetConfig { relays, ..NetConfig::default() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argument_wins_over_built_in() {
        assert_eq!(pick_server(Some("a".into()), Some("b")), Some("a".into()));
        assert_eq!(pick_server(None, Some("b")), Some("b".into()));
        assert_eq!(pick_server(None, None), None);
    }

    #[test]
    fn relays_parse() {
        assert_eq!(relays(None), Ok(Relays::N0));
        assert_eq!(relays(Some("")), Ok(Relays::N0));
        let Ok(Relays::Custom(list)) = relays(Some("https://a.example,https://b.example")) else { panic!("expected Custom") };
        assert_eq!(list.len(), 2);
        assert!(relays(Some("nope")).is_err());
    }

    #[test]
    fn test_flags_pick_the_relays() {
        let off = net_config(true, &[]).unwrap();
        assert_eq!((off.relays, off.lookup), (Relays::Off, false));
        let custom = net_config(false, &["https://r.example".to_string()]).unwrap();
        assert!(matches!(custom.relays, Relays::Custom(ref l) if l.len() == 1) && custom.lookup);
        assert!(net_config(false, &["nope".to_string()]).is_err());
    }

    #[test]
    fn valid_target_needs_an_id() {
        let id = crate::SecretKey::generate().public();
        assert!(valid_target(&id.to_string()));
        assert!(valid_target(&format!("{id}@127.0.0.1:9")));
        assert!(!valid_target("example.com:47100"));
        assert!(!valid_target(""));
    }
}
