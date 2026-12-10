//! The admin CLI: `featherdesk-server --config <file> <command>`. It works
//! on the server's database directly, so it runs on the server machine, also
//! while the server runs.

use std::io::Write;

use anyhow::{Result, bail};

use crate::store::Store;

pub const USAGE: &str = "usage: featherdesk-server --config <file> [reports | sessions <user> | block <user> | unblock <user>]
  reports           reported accounts, most reports first
  sessions <user>   the last 20 requests of a user (login or GitHub id)
  block <user>      sign a user out and refuse their logins and requests
  unblock <user>    lift a block";

/// A command line the CLI does not understand; `main` exits with 2.
#[derive(Debug)]
pub struct UsageError;

impl std::fmt::Display for UsageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(USAGE)
    }
}

impl std::error::Error for UsageError {}

/// Runs one admin command (`args` without the `--config` pair), writing to `out`.
pub fn run(store: &Store, args: &[String], out: &mut dyn Write) -> Result<()> {
    let user = |i: usize| -> Result<(u64, String)> {
        let who = args.get(i).ok_or(UsageError)?;
        store.find_user(who)?.ok_or_else(|| anyhow::anyhow!("no such user: {who} (they must have logged in once)"))
    };
    match args.first().map(String::as_str) {
        Some("reports") if args.len() == 1 => {
            let rows = store.report_summary()?;
            if rows.is_empty() {
                writeln!(out, "no reports")?;
            }
            for r in rows {
                let blocked = if r.blocked { ", blocked" } else { "" };
                writeln!(out, "@{} (id {}): {} report(s), last {}{blocked}", r.login, r.github_id, r.reports, format_utc(r.last_at))?;
            }
        }
        Some("sessions") if args.len() <= 2 => {
            let (id, _) = user(1)?;
            for r in store.recent_sessions(id, 20)? {
                write!(out, "{}  {}", format_utc(r.at), r.outcome)?;
                match r.path {
                    // A featherdesk 0.1 row, which still knew the path and bytes.
                    Some(path) => write!(out, "  {path}  {} s  {:.1} MB", r.secs, r.bytes as f64 / 1e6)?,
                    None if r.outcome == "allowed" => write!(out, "  {} s", r.secs)?,
                    None => {}
                }
                writeln!(out)?;
            }
        }
        Some("block") if args.len() <= 2 => {
            let (id, login) = user(1)?;
            store.set_blocked(id, true)?;
            writeln!(out, "blocked @{login} (id {id}); they are signed out and cannot log in")?;
        }
        Some("unblock") if args.len() <= 2 => {
            let (id, login) = user(1)?;
            store.set_blocked(id, false)?;
            writeln!(out, "unblocked @{login} (id {id})")?;
        }
        _ => bail!(UsageError),
    }
    Ok(())
}

/// `secs` (Unix time) as "YYYY-MM-DD HH:MM UTC".
pub fn format_utc(secs: i64) -> String {
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Days to a civil date (H. Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02} UTC", rem / 3600, rem % 3600 / 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::GitHubUser;
    use crate::store::Ended;

    fn store() -> Store {
        let s = Store::open_in_memory().unwrap();
        s.upsert_user(&GitHubUser { id: 583231, login: "Octo".into(), name: None, created_at: "2011-01-25T18:44:36Z".into(), avatar_url: String::new() })
            .unwrap();
        s
    }

    fn admin(s: &Store, args: &[&str]) -> anyhow::Result<String> {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let mut out = Vec::new();
        run(s, &args, &mut out)?;
        Ok(String::from_utf8(out).unwrap())
    }

    #[test]
    fn format_utc_known_dates() {
        assert_eq!(format_utc(0), "1970-01-01 00:00 UTC");
        assert_eq!(format_utc(951_782_400), "2000-02-29 00:00 UTC");
        assert_eq!(format_utc(1_796_774_400), "2026-12-09 00:00 UTC");
        assert_eq!(format_utc(1_796_774_400 + 13 * 3600 + 5 * 60 + 59), "2026-12-09 13:05 UTC");
    }

    #[test]
    fn block_by_login() {
        let s = store();
        assert_eq!(admin(&s, &["block", "@octo"]).unwrap(), "blocked @Octo (id 583231); they are signed out and cannot log in\n");
        assert!(s.is_blocked(583231).unwrap());
        assert_eq!(admin(&s, &["unblock", "583231"]).unwrap(), "unblocked @Octo (id 583231)\n");
        assert!(!s.is_blocked(583231).unwrap());
    }

    #[test]
    fn unknown_user_is_an_error() {
        let e = admin(&store(), &["block", "nobody"]).unwrap_err();
        assert_eq!(e.to_string(), "no such user: nobody (they must have logged in once)");
    }

    #[test]
    fn missing_user_and_unknown_command_are_usage_errors() {
        assert!(admin(&store(), &["block"]).unwrap_err().to_string().starts_with("usage:"));
        assert!(admin(&store(), &["frobnicate"]).unwrap_err().to_string().starts_with("usage:"));
    }

    #[test]
    fn no_reports_says_so() {
        assert_eq!(admin(&store(), &["reports"]).unwrap(), "no reports\n");
    }

    #[test]
    fn reports_lists_counts() {
        let s = store();
        s.add_report(583231, "reporter").unwrap();
        s.add_report(583231, "reporter").unwrap();
        s.set_blocked(583231, true).unwrap();
        let out = admin(&s, &["reports"]).unwrap();
        assert!(out.starts_with("@Octo (id 583231): 2 report(s), last "), "{out}");
        assert!(out.ends_with(" UTC, blocked\n"), "{out}");
    }

    #[test]
    fn sessions_lists_newest_first() {
        let s = store();
        s.log_request(583231, 1_796_774_400, &Ended::Denied).unwrap();
        s.log_request(583231, 1_796_774_460, &Ended::Allowed { secs: 36 }).unwrap();
        assert_eq!(
            admin(&s, &["sessions", "octo"]).unwrap(),
            "2026-12-09 00:01 UTC  allowed  36 s\n2026-12-09 00:00 UTC  denied\n"
        );
    }
}
