# Plan 6 — Abuse safeguards Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A public featherdesk server can be run safely:
- young GitHub accounts and blocked accounts cannot sign in;
- each account has daily limits;
- reports reach an admin, who can block an account from a CLI;
- the server keeps a metadata-only log of every request and session;
- the TCP front cannot be flooded with tunnels.

**Architecture:** Everything is in the server, plus one new signal so the controller
can show a refusal without quitting.
- **Store:** a `sessions` table in the existing SQLite store records one row per
  request that reached a client (who, when, outcome, duration, path, bytes; never
  content). Daily limits are counted from that table over a rolling 24 hours.
- **Config:** limits live in a `[limits]` table of the server TOML, with defaults.
- **Login:** `login::run` refuses young and blocked accounts, and the serve loop
  rate-limits logins per IP.
- **Connect:** the registry refuses `Connect` from a blocked account or one over its
  request limit (new `Signal::Refused`). It gives no relay ticket once the account's
  relay minutes for the day are used up.
- **TCP front:** `Tunnels` caps tunnels per IP and in total.
- **Admin CLI:** `featherdesk-server --config <file> <command>` lists reports and
  sessions and blocks or unblocks accounts, working directly on the database.

**Tech Stack:** Rust 2024; the existing `rusqlite` store, `serde`/`toml` config,
tokio. No new crates.

**Spec:** `docs/superpowers/specs/2026-12-07-featherdesk-design.md` (§4 scammers line,
§6.4 storage/config, §7 all, §8). Roadmap row 6:
`docs/superpowers/plans/2026-12-07-roadmap.md` ("Account-age check, limits, reports,
admin block CLI, metadata log"). Carried over from the Plan 5 review: caps on TCP
tunnels and smaller per-tunnel buffers.

## Global Constraints

- "Reject GitHub accounts younger than N days (default 30)."
- "Per-account limits on sessions per day and relay minutes per day (direct P2P sessions cost the server almost nothing and may be limited more loosely)."
- "All limits configurable in the server TOML; defaults are the builder's call within these".
- "**Report** button on the client (in the request dialog and the session banner) sends a report to the server; admins (configured GitHub logins) can block a GitHub id. Blocked ids cannot log in. Admin interface v1: a CLI subcommand on the server binary."
- "Server logs metadata only (who, when, duration, direct/relay, bytes) — never content."
- "Storage: SQLite (users, blocks, reports, daily usage). One file."
- "Every session requires an explicit **Allow** click on the client." Nothing here may weaken that.
- "No credentials in repo; `.gitignore` covers configs, `.env`, databases, logs."
- Server idle ≤ 15 MB (Release, Task Manager Memory).
- Nothing pushed or published without the owner's explicit permission. Commits end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

## Decisions this plan makes (owner: please check)

1. **"Sessions per day" counts requests.** A request is a `Connect` to an existing,
   free code, whether or not it was then allowed. Default 50 per account per rolling
   24 hours. Counting only allowed sessions would let a scammer ring through codes
   without limit, while an honest helper rarely needs 50 attempts a day.
2. **Relay minutes are checked at Allow.** Default 120 minutes per rolling 24 hours.
   Once they are used up, the next session gets no relay ticket. It still works where
   a direct path exists, which matches "direct P2P sessions … may be limited more
   loosely". A session that is already running is not cut off, so one session can
   overrun the budget.
3. **Rolling 24 hours, not calendar days.** This avoids time-zone questions and a
   midnight reset rush.
4. **No `admins` list in the config.** The v1 admin interface is a CLI on the server
   machine, so whoever can run it with the server's config and database is the admin.
   A list of GitHub logins would decide nothing until an in-app admin UI exists. The
   spec's "admins (configured GitHub logins)" is left for that later UI.
5. **Blocking signs the account out everywhere.** `block` deletes its login tokens, so
   a running controller is refused at its next `Connect`, and its next start must log
   in again, which is refused. A session already running is not cut: it is
   end-to-end between the two apps, and the client user can press **Stop** or
   **Report** in the banner.
6. **Refusals at `Connect` use a new `Signal::Refused { reason }`.** The controller
   shows the reason and stays signed in. Today `Signal::Error` would end the
   controller. `SIGNAL_VERSION` goes to 3, and apps and server ship together.
7. **Logins are rate-limited per IP** (default 10 device flows an hour). The server's
   GitHub OAuth app shares GitHub's rate limits, so one abuser could otherwise starve
   every login.
8. **Retention:** session rows and reports older than 90 days (configurable) are
   deleted at start and once a day. Reports keep the reporter's IP, which is personal
   data.
9. **TCP tunnel caps:** default 32 per IP (an office behind one NAT with several
   helpers on TCP) and 1000 in total. A tunnel over the cap is closed at once.

## Review Focus

- The admin CLI running while the server holds the database open: the CLI's write
  must wait for the lock, not fail with "database is locked". Test: Task 1
  `second_connection_waits_for_lock`.
- Rows just outside the 24-hour window must not count; rows just inside must count.
  Test: Task 1 `usage_counts_only_last_24_hours`.
- A controller already signed in when it is blocked: its next `Connect` is refused
  with the blocked reason, and the client sees no request. Test: Task 3
  `blocked_controller_is_refused_at_connect`.
- Relay budget used up: `Allowed` and `Punch` carry `relay: None`, and the session can
  still go direct. Test: Task 3 `no_relay_ticket_after_relay_minutes`.
- A tunnel over the cap is closed at once, while tunnels under it keep working. Test:
  Task 4 `tunnels_over_per_ip_cap_are_closed`.

---

### Task 1: Metadata log, usage, blocks (`store`)

**Files:**
- Modify: `crates/server/src/store.rs`
- Test: unit tests in `store.rs`

**Interfaces:**
- Produces (all on `Store`; `now`/`since`/`before` are Unix seconds):
  - `pub enum SessionPath { Direct, Relay, TcpRelay }`, stored as `'direct'`, `'relay'`, `'tcp relay'`.
  - `pub enum Ended { Allowed { secs: u64, path: SessionPath, bytes: u64 }, Denied, Reported, WrongCode, Cancelled, ClientLeft }`. The `outcome` column is `'allowed'`, `'denied'`, `'reported'`, `'wrong code'`, `'cancelled'` or `'client left'`.
  - `fn log_request(&self, github_id: u64, at: i64, ended: &Ended) -> Result<()>` writes into the new table `sessions(id INTEGER PRIMARY KEY, github_id INTEGER NOT NULL, at INTEGER NOT NULL, outcome TEXT NOT NULL, path TEXT, secs INTEGER NOT NULL, bytes INTEGER NOT NULL)`, plus an index on `(github_id, at)`.
  - `fn requests_since(&self, github_id: u64, since: i64) -> Result<u32>`: rows with `at >= since`.
  - `fn relay_secs_since(&self, github_id: u64, since: i64) -> Result<u64>`: the sum of `secs` over those rows whose path is `relay` or `tcp relay`.
  - `fn is_blocked(&self, github_id: u64) -> Result<bool>`.
  - `fn set_blocked(&self, github_id: u64, blocked: bool) -> Result<()>`. Blocking also deletes the account's rows in `tokens`.
  - `fn find_user(&self, who: &str) -> Result<Option<(u64, String)>>`: by login (case-insensitive, leading `@` ignored) or by numeric id.
  - `pub struct ReportRow { pub github_id: u64, pub login: String, pub reports: u32, pub last_at: i64, pub blocked: bool }` and `fn report_summary(&self) -> Result<Vec<ReportRow>>`, most reports first.
  - `pub struct SessionRow { pub at: i64, pub outcome: String, pub path: Option<String>, pub secs: u64, pub bytes: u64 }` and `fn recent_sessions(&self, github_id: u64, limit: u32) -> Result<Vec<SessionRow>>`, newest first.
  - `fn prune(&self, before: i64) -> Result<usize>`: deletes `sessions` and `reports` rows with `at < before`, and returns how many.
  - `user_for_token` returns `None` for a blocked user.
  - `init` sets `busy_timeout` to 5 s.

- [ ] **Step 1: Write the failing tests:**
  - `logged_requests_are_counted`: log `Denied` and `Allowed{60, Relay, 10}` → `requests_since` = 2, `relay_secs_since` = 60. A `Direct` row adds 0 relay seconds.
  - `usage_counts_only_last_24_hours`: rows at `now - 86_401` and `now - 86_399`, with `since = now - 86_400`. Only the second counts, for both functions.
  - `blocking_deletes_tokens`: after `issue_token` then `set_blocked(id, true)`, `user_for_token` is `None` and `is_blocked` is true. `set_blocked(id, false)` clears the flag but tokens stay gone.
  - `find_user_by_login_or_id`: `"@Octo"`, `"octo"` and `"583231"` all find the user. `"nobody"` gives `None`.
  - `report_summary_orders_by_count`.
  - `prune_drops_old_rows_only`.
  - `second_connection_waits_for_lock`: two `Store::open` on one temp file (under `std::env::temp_dir()`, removed at the end). Connection A starts `BEGIN IMMEDIATE`, and a thread commits it after 300 ms. Connection B's `set_blocked` succeeds after that.
- [ ] **Step 2: Run** `cargo test -p featherdesk-server --lib store` — Expected: FAIL (unresolved names).
- [ ] **Step 3: Implement** the items above (schema additions use `CREATE … IF NOT EXISTS`, so existing databases upgrade in place).
- [ ] **Step 4: Run** `cargo test -p featherdesk-server --lib store` — Expected: PASS.
- [ ] **Step 5: Commit** `feat(server): metadata log, usage counts and blocks in the store`.

### Task 2: Limits in the config, login gates

**Files:**
- Modify: `crates/server/src/config.rs`, `crates/server/src/login.rs`, `crates/server/src/rendezvous.rs`, `crates/server/src/main.rs`, `docs/dev/server.example.toml`
- Test: `config.rs` unit test, `crates/server/tests/rendezvous.rs`

**Interfaces:**
- Consumes: Task 1 `is_blocked`, the blocked-aware `user_for_token`.
- Produces:
  - `pub struct Limits` in `config.rs` (`Deserialize`, `Debug`, `Clone`, `PartialEq`, `#[serde(default, deny_unknown_fields)]`, `Default`), with fields and defaults:
    - `min_account_age_days: u32` = 30
    - `requests_per_day: u32` = 50
    - `relay_minutes_per_day: u32` = 120
    - `logins_per_ip_per_hour: u32` = 10
    - `tunnels_per_ip: usize` = 32
    - `max_tunnels: usize` = 1000
    - `log_retention_days: u32` = 90
  - `Config.limits: Limits` (`#[serde(default)]`, TOML table `[limits]`).
  - `pub async fn serve_limited(listener, gh, store, relay, tunnels, limits: Limits)` in `rendezvous.rs`. `serve_with` delegates to it with `Limits::default()`, so existing callers keep working.
  - `login::run(link, first, gh, store, min_age_days: u32)`.
- Exact refusal texts (all sent as `Signal::LoginFailed { reason }`):
  - age: `"this server accepts GitHub accounts at least {min} days old; yours is {age} days old"`
  - blocked: `"this GitHub account is blocked on this server"`
  - rate: `"too many logins from your network; try again in an hour"`
- Behaviour:
  - The device flow checks age and blocked after `gh.user`, before `upsert_user`/`issue_token`. A refused account gets no token, but its user row is still upserted, so admins can find it.
  - `Resume` gets `LoginRequired` for a blocked account (its tokens are gone), as today.
  - The login rate limit applies to `StartLogin` only. It counts in memory per IP over a sliding hour. The IP is the real one: `Registry::seen(&link).0.ip()`, so tunnelled apps count by their own address.

- [ ] **Step 1: Write the failing tests.**
  - `config_parses_example` now also asserts that the example's `[limits]` equals `Limits::default()`.
  - New `limits_default_when_absent`.
  - New `unknown_limit_is_rejected`: `[limits]\nfoo = 1` → error.
  - In `tests/rendezvous.rs`, using `serve_limited`:
    - `young_account_cannot_log_in`: `min_account_age_days = 100_000` → `StartLogin` gets `LoginFailed` whose reason contains `"days old"`, and nothing in `tokens`.
    - `blocked_account_cannot_log_in`: log in once, then `set_blocked`, then a fresh link's `StartLogin` gets `LoginFailed` with the blocked text.
    - `login_rate_limited_per_ip`: `logins_per_ip_per_hour = 2`. The third `StartLogin` from 127.0.0.1 gets the rate text.
- [ ] **Step 2: Run** `cargo test -p featherdesk-server --features fake-github` — Expected: FAIL (unresolved `Limits`, `serve_limited`).
- [ ] **Step 3: Implement.**
  - `main.rs` passes `cfg.limits` to `serve_limited`.
  - At start, and then every 24 h in a spawned task, main calls `store.prune(now - log_retention_days * 86_400)` and logs `"pruned {n} old log rows"` when n > 0.
  - Add `[limits]` with every default and a comment per line to `server.example.toml`.
- [ ] **Step 4: Run** `cargo test -p featherdesk-server --features fake-github` — Expected: PASS.
- [ ] **Step 5: Commit** `feat(server): account-age and block checks at login, login rate limit`.

### Task 3: Request limits, relay budget, metadata log (`rendezvous`, `proto`)

**Files:**
- Modify: `crates/proto/src/signal.rs`, `crates/server/src/rendezvous.rs`
- Test: `crates/server/tests/rendezvous.rs`, the `proto` signal round-trip test

**Interfaces:**
- Consumes: Task 1 `log_request`, `requests_since`, `relay_secs_since`, `is_blocked`, `Ended`, `SessionPath`. Task 2 `Limits`, `serve_limited`.
- Produces:
  - `Signal::Refused { reason: String }` (server → controller). `SIGNAL_VERSION = 3`.
  - The `Registry` holds `Limits`.
  - `drop_request(&self, inner, req, to_controller, ended: Ended)`. Every call site names its outcome:
    - wrong code → `WrongCode`
    - deny → `Denied`
    - report → `Reported`; a report from the session banner, after Allow, is logged as `Reported` as well
    - client gone before Allow → `ClientLeft`
    - controller left or cancelled before Allow → `Cancelled`
    - `SessionOver`, or the client leaving after Allow → `Allowed { secs, path, bytes }`. `path` is `Direct` unless the usage says relayed, and then `Relay` or `TcpRelay`.
    - `drop_request` calls `store.log_request` (a failure is logged and not fatal) and keeps the existing `session_summary` log line.
- Behaviour at `Connect`, before the client sees anything:
  - A blocked account is sent `Refused` with the blocked text from Task 2.
  - An account with `requests_since(now - 86_400) >= requests_per_day` is sent `Refused { "you have reached this server's limit of {n} requests in 24 hours; try again later" }`.
  - Neither creates a request nor logs a row.
  - Lock order stays `inner` → `store`, as `drop_request` already uses it. Do the `Connect` checks' store reads before locking `inner`, releasing the store first. Never hold the store lock across an `.await`.
- Behaviour at Allow:
  - If `relay_secs_since(now - 86_400) >= relay_minutes_per_day * 60`, no allocation is made, both tickets are `None`, and the server logs `"@{login} has used its relay minutes for today; no relay for this session"`.

- [ ] **Step 1: Write the failing tests** in `tests/rendezvous.rs` (via `serve_limited`):
  - `request_limit_refuses_connect`: `requests_per_day = 1`. The first `Connect` reaches the client, then deny. The second gets `Refused` containing `"limit of 1"`, and the client receives no `Request`.
  - `blocked_controller_is_refused_at_connect`: log in, `set_blocked`, `Connect` → `Refused` with the blocked text. The client gets nothing within 500 ms.
  - `no_relay_ticket_after_relay_minutes`: with a relay and `relay_minutes_per_day = 1`, pre-log `Allowed{60, Relay, 1}` for the fake user. After Allow, `Allowed.relay == None` and `Punch.relay == None`.
  - `requests_are_logged`: a deny then a wrong code then an allowed and over session give three rows, with outcomes `denied`, `wrong code` and `allowed` (via `recent_sessions`).
  - Extend the `proto` round-trip test with `Refused`.
- [ ] **Step 2: Run** `cargo test -p featherdesk-server --features fake-github` and `cargo test -p featherdesk-proto` — Expected: FAIL.
- [ ] **Step 3: Implement** the behaviour above.
- [ ] **Step 4: Run** `cargo test -p featherdesk-server --features fake-github`, `cargo test -p featherdesk-proto` — Expected: PASS.
- [ ] **Step 5: Commit** `feat(server): per-account request limit, relay budget, metadata log`.

### Task 4: Caps on TCP tunnels (`tcp`)

**Files:**
- Modify: `crates/server/src/tcp.rs`, `crates/server/src/main.rs`
- Test: `crates/server/tests/tcp.rs`

**Interfaces:**
- Consumes: Task 2 `Limits.tunnels_per_ip`, `Limits.max_tunnels`.
- Produces:
  - `Tunnels::with_caps(per_ip: usize, total: usize) -> Tunnels`. `Tunnels::default()` uses 32 and 1000.
  - `TcpFront::serve` takes a slot for the peer's IP before the TLS handshake. Without one it drops the TCP stream at once and logs at debug level `"tcp {from}: over the tunnel cap, closed"`. The slot is a guard that frees itself on drop, so it lasts as long as the tunnel's task.
  - `signal_pipe`'s receive buffer shrinks from 64 KB to 2 KB (`PIPE_BUF = 2048`). QUIC datagrams are below 1500 bytes.
  - `main.rs` builds `Tunnels::with_caps(cfg.limits.tunnels_per_ip, cfg.limits.max_tunnels)`.

- [ ] **Step 1: Write the failing tests** in `tests/tcp.rs`:
  - `tunnels_over_per_ip_cap_are_closed`: `Tunnels::with_caps(2, 100)`. Two signal tunnels register, and a third raw `TcpStream` is closed within 1 s. After one of the first two is dropped, a new tunnel registers.
  - `tunnels_over_total_cap_are_closed`: `with_caps(100, 1)`, the same shape.
  - The `start` helper takes the `Tunnels` to use.
- [ ] **Step 2: Run** `cargo test -p featherdesk-server --features fake-github --test tcp` — Expected: FAIL (no `with_caps`).
- [ ] **Step 3: Implement** the items above.
- [ ] **Step 4: Run** `cargo test -p featherdesk-server --features fake-github` — Expected: PASS.
- [ ] **Step 5: Commit** `feat(server): cap TCP tunnels per IP and in total`.

### Task 5: Admin CLI (`admin`)

**Files:**
- Create: `crates/server/src/admin.rs`
- Modify: `crates/server/src/lib.rs`, `crates/server/src/main.rs`
- Test: unit tests in `admin.rs`

**Interfaces:**
- Consumes: Task 1 `find_user`, `set_blocked`, `report_summary`, `recent_sessions`.
- Produces:
  - `pub fn run(store: &Store, args: &[String], out: &mut dyn std::io::Write) -> anyhow::Result<()>`.
  - `pub fn format_utc(secs: i64) -> String`, returning `"YYYY-MM-DD HH:MM UTC"` (days-to-civil date arithmetic, no new crate).
  - Usage: `featherdesk-server --config <file> [reports | sessions <user> | block <user> | unblock <user>]`.
  - With a command, `main` opens only the database (no identity, no sockets), runs `admin::run` with stdout, and exits.
  - Unknown commands and missing `<user>` print the usage and exit 2.
- Exact output lines:
  - `reports`, one line per row: `@{login} (id {id}): {n} report(s), last {format_utc(last_at)}` plus `, blocked` when blocked. Prints `no reports` when there are none.
  - `sessions <user>`, at most 20 rows, newest first: `{format_utc(at)}  {outcome}` and, for allowed rows, `  {path}  {secs} s  {bytes/1e6:.1} MB`.
  - `block <user>`: `blocked @{login} (id {id}); they are signed out and cannot log in`.
  - `unblock <user>`: `unblocked @{login} (id {id})`.
  - An unknown user is the error `no such user: {user} (they must have logged in once)`.

- [ ] **Step 1: Write the failing tests:**
  - `format_utc_known_dates`: 0 → `"1970-01-01 00:00 UTC"`, 951_782_400 → `"2000-02-29 00:00 UTC"`, 1_796_774_400 → `"2026-12-09 00:00 UTC"`.
  - `block_by_login`: the output equals the exact line, and `is_blocked` is true.
  - `unknown_user_is_an_error`.
  - `reports_lists_counts`.
  - `sessions_lists_newest_first`.
  - `no_reports_says_so`.
- [ ] **Step 2: Run** `cargo test -p featherdesk-server --lib admin` — Expected: FAIL.
- [ ] **Step 3: Implement** `admin.rs` and the `main.rs` dispatch (commands come after the `--config` pair).
- [ ] **Step 4: Run** `cargo test -p featherdesk-server --features fake-github` — Expected: PASS.
- [ ] **Step 5: Commit** `feat(server): admin CLI for reports, sessions and blocks`.

### Task 6: Controller shows refusals

**Files:**
- Modify: `crates/controller/src/connect.rs`, `crates/controller/src/main.rs`
- Test: unit tests in `connect.rs`

**Interfaces:**
- Consumes: Task 3 `Signal::Refused`, `serve_limited`.
- Produces: `Outcome::Refused(String)`. `outcome_text` becomes `fn outcome_text(o: &Outcome) -> String`, and for `Refused` it returns `"The server refused: {reason}"`. After a refusal the controller stays signed in and the code box is usable.

- [ ] **Step 1: Write the failing test** `refused_connect_is_an_outcome`: a server with `requests_per_day = 0` and a registered client. `connect::run` returns `Outcome::Refused(r)` with `r` containing `"limit of 0"`.
- [ ] **Step 2: Run** `cargo test -p featherdesk-controller connect` — Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test -p featherdesk-controller` — Expected: PASS.
- [ ] **Step 5: Commit** `feat(controller): show the server's refusal and stay signed in`.

### Task 7: End to end on one PC, docs, memory

**Files:**
- Create: `scripts/e2e-admin.ps1`, `docs/dev/admin.md`
- Modify: `scripts/fd-common.ps1` (an `Invoke-FdAdmin $Repo $Log <args>` helper that runs the fake-github server exe with `--config $Log\server.toml` plus the args, and returns its stdout), `README.md`, `docs/dev/session-test.md`

- [ ] **Step 1: Write `e2e-admin.ps1`.** It follows `e2e-session.ps1`. Checks:
  1. After one allowed session (Allow clicked, the controller is closed), `sessions fake-helper` lists one `allowed` row.
  2. After a second request where the client clicks **Report**, `reports` prints `@fake-helper (id …): 1 report(s)`.
  3. `block fake-helper` prints the blocked line. A new controller (fresh APPDATA, so a new device flow) exits with the blocked text in its log, and the client sees no dialog within 5 s.
  4. `unblock fake-helper` prints the unblocked line, and a new controller signs in (`signed in as @fake-helper` in its log).

  Expected: 4 PASS lines, exit 0. Rerun `e2e-session.ps1`, `e2e-relay.ps1` and `e2e-tcp.ps1` — Expected: all PASS.
- [ ] **Step 2: Docs.**
  - `docs/dev/admin.md`: what is logged (and that it is never content), retention, each limit with its default, every CLI command with an example output line, and how to block someone found through a report.
  - `README.md`: Plan 6 status line and a short "Safeguards" section.
  - `session-test.md`: the e2e-admin checks and a Plan 6 row for server memory.
- [ ] **Step 3: Measure** server memory idle and with a TCP-relayed session (the Plan 5 method). Expected: ≤ 15 MB idle.
- [ ] **Step 4: Commit** `test: admin CLI end to end on one PC; docs`.
