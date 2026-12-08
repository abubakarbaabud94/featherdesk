# Plan 3 — Server core, GitHub login, session codes, Allow Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Client and controller meet through a featherdesk server by session code;
the controller logs in with GitHub; a session starts only after a PAKE on the code
succeeds and the client user clicks **Allow**.

**Architecture:** A new `featherdesk-server` binary speaks one QUIC "signal" link
(own ALPN) to every app: it registers clients and hands out 9-digit IDs, runs the
GitHub Device Flow for controllers and issues its own login token (SQLite), and
forwards SPAKE2 messages between a controller and the client whose ID it typed. The
4-character code secret never reaches the server. After the PAKE both sides hold a
key that authenticates the client's certificate fingerprint and derives the
`Message::Auth` secret; on Allow the server passes the client's addresses and the
controller connects directly (same QUIC session as Plan 2). NAT traversal is Plan 4,
so Plan 3 works on one PC or one LAN.

**Tech Stack:** Rust 2024; quinn 0.11 + rustls (ring) via `featherdesk-net`;
`spake2` (RustCrypto, Ed25519 group); `ring` HMAC; `rusqlite` (bundled);
`reqwest` (rustls, json) on the server only; `toml`; Win32 via `windows` 0.101
(WIC for the avatar, DPAPI for the stored token).

**Spec:** `docs/superpowers/specs/2026-12-07-featherdesk-design.md` (§6.1–6.4, §7, §8).
Roadmap row 3: `docs/superpowers/plans/2026-12-07-roadmap.md`.

## Global Constraints

- "Every session requires an explicit **Allow** click on the client. No exceptions." Anti-goal: "Any path to a session without the client clicking Allow."
- "A wrong secret never pops a dialog on the client. After a failed attempt or an ended session the client rotates its code."
- "the secret part never leaves the client and controller — the server only sees the ID".
- "A server that can read screen content or inject input" is an anti-goal; the server only forwards signalling.
- "No Flutter, Electron, webview, Qt, or GUI framework. Plain Win32 only."
- Request dialog shows "avatar + `@login`, warning text, **Allow** / **Deny** / **Report**", account age, and "Don't allow people you don't know."
- Banner while active: "`@login` is viewing your screen — [Stop]" (plus Report, §7). Closing the client ends everything.
- Client: "No files written except an optional log in `%TEMP%`. No registry, no autostart."
- Controller token stored "Windows Credential Manager or DPAPI-protected file"; the GitHub token is not stored.
- Server config: "one TOML file … Secrets (if any) from environment variables, never committed." Storage: "SQLite (users, blocks, reports, daily usage). One file."
- Server logs metadata only, never content.
- Targets (Release, Task Manager Memory): client idle ≤ 10 MB, controller idle ≤ 15 MB, server idle ≤ 15 MB; client exe ≤ 5 MB.
- Nothing pushed or published without the owner's explicit permission. Commits end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

## Decisions this plan makes (owner: please check)

1. **The server runs the GitHub Device Flow** (requests the device code, polls GitHub,
   reads `GET /user`, discards the GitHub token) and relays the user code to the
   controller. Spec §6.3 has the controller send its GitHub token to the server once;
   this way the GitHub token never touches the controller, and the controller needs
   no HTTPS client (lighter). Same OAuth app client id (server TOML), no secret.
2. **No HTTPS API:** login, codes, PAKE relay and reports all go over the QUIC signal
   link (spec §6.4 allows "UDP socket (or QUIC)"). The TCP 443 path is Plan 5.
3. **Server identity is pinned by fingerprint** in Plan 3 (`--server <host:port>
   --server-fingerprint <hex>` on both apps); a baked-in default server with a real
   certificate comes with deployment (Plan 7).
4. **Direct mode is removed:** the Plan 2 `--listen` client with a printed
   fingerprint/secret had no Allow step, which the spec forbids. Tests use a local
   server instead; a `fake-github` cargo feature (off by default) on the server makes
   login automatic for scripts.
5. **Code format:** `123 456 789 · K7QX` — ID 100 000 000–999 999 999 from the
   server; secret 4 chars from `23456789ABCDEFGHJKLMNPQRSTUVWXYZ` (no 0/1/I/O), made
   by the client. Parsing ignores spaces, `-`, `·`, `.` and case.
6. **After "Restart as administrator"** the elevated client registers again and shows
   a new code; the controller is told "they restarted as administrator — ask for the
   new code".
7. **The controller exits after a session**, as in Plan 2. The client stays open and
   shows a fresh code after every session or failed attempt.

## Review Focus

1. Typo in the code (wrong secret) → controller says "Wrong code" within a few seconds; the client shows nothing and switches to a new code. *(Task 5 `wrong_secret_never_reaches_the_client_dialog`, Task 3 `wrong_secret_fails_confirmation`)*
2. Client closed (or its link drops) while the controller waits for Allow → the controller is told "They closed featherdesk" instead of waiting forever. *(Task 5 `client_gone_while_waiting_tells_controller`)*
3. Two controllers type the same code → the second gets "Busy", the first is unaffected. *(Task 5 `second_controller_gets_busy`)*
4. Stored login token unknown to the server (deleted DB, other server) → controller drops it and starts GitHub login instead of failing. *(Task 4 `unknown_token_requires_login`, Task 7 `stale_token_starts_login`)*
5. Server unreachable or the client's server link drops → client says "Can't reach the server, retrying…" and registers again (new code) when it is back; no crash, no exit. *(Task 6 `reconnect_delay_backs_off_and_caps`)*

---

### Task 1: Session code, signal messages, generic framing (`proto`)

**Files:**
- Create: `crates/proto/src/code.rs`, `crates/proto/src/signal.rs`
- Modify: `crates/proto/src/lib.rs` (modules, generic `encode`/`decode`, `PROTOCOL_VERSION = 3`)
- Test: `crates/proto/tests/framing.rs`, unit tests in `code.rs`

**Interfaces:**
- Produces:
  - `pub struct SessionCode { pub id: u32, pub secret: [u8; 4] }` (secret = ASCII from the alphabet); `impl Display` → `"123 456 789 · K7QX"`; `impl FromStr` (err `BadCode`); `SessionCode::new_secret(rng: impl FnMut() -> u8) -> [u8; 4]`; `pub const SECRET_ALPHABET: &[u8; 32]`; `pub fn is_valid_id(id: u32) -> bool` (100_000_000..=999_999_999).
  - `pub fn encode<T: Serialize>(m: &T) -> Vec<u8>` and `pub fn decode<T: DeserializeOwned>(buf: &[u8]) -> Result<(T, usize), ProtoError>` (same u32-LE length prefix and `MAX_MESSAGE_LEN`); `encode_message`/`decode_message` become wrappers.
  - `pub const SIGNAL_VERSION: u16 = 1;`
  - `pub struct Profile { pub github_id: u64, pub login: String, pub name: Option<String>, pub account_age_days: u32, pub avatar_png: Vec<u8> }`
  - `pub enum Signal` (Serialize, Deserialize, Debug, Clone, PartialEq) — exact variants:
    - both ways: `Hello { version: u16 }`, `Error { reason: String }`
    - client → server: `Register`, `PakeReply { req: u64, pake: Vec<u8>, confirm: [u8; 32], fingerprint: [u8; 32] }`, `Abandon { req: u64 }`, `Answer { req: u64, allow: bool, addrs: Vec<SocketAddr> }`, `Report { req: u64 }`, `SessionOver { req: u64 }`
    - server → client: `Registered { id: u32 }`, `Request { req: u64, pake: Vec<u8>, controller: Profile }`, `PakeConfirm { req: u64, confirm: [u8; 32] }`, `Cancelled { req: u64 }`
    - controller → server: `Resume { token: [u8; 32] }`, `StartLogin`, `Connect { id: u32, pake: Vec<u8> }`, `ControllerConfirm { confirm: [u8; 32] }`, `Cancel`
    - server → controller: `LoginCode { user_code: String, verification_uri: String, expires_in_s: u32 }`, `LoggedIn { token: [u8; 32], profile: Profile }`, `LoginRequired`, `LoginFailed { reason: String }`, `NoSuchCode`, `Busy`, `ClientPake { pake: Vec<u8>, confirm: [u8; 32], fingerprint: [u8; 32] }`, `Allowed { addrs: Vec<SocketAddr> }`, `Denied`, `Gone { reason: GoneReason }`
  - `pub enum GoneReason { Closed, WrongCode }`
  - `Message` gains nothing; `PROTOCOL_VERSION` becomes 3 (Auth secret is now derived).

- [ ] **Step 1: Write the failing tests**

In `code.rs`:
```rust
#[test] fn code_displays_grouped() {
    let c = SessionCode { id: 123_456_789, secret: *b"K7QX" };
    assert_eq!(c.to_string(), "123 456 789 · K7QX");
}
#[test] fn code_parses_loose_input() {
    for s in ["123 456 789 · K7QX", "123456789k7qx", "123-456-789 k7qx", " 123.456.789  K7QX "] {
        assert_eq!(s.parse::<SessionCode>(), Ok(SessionCode { id: 123_456_789, secret: *b"K7QX" }), "{s}");
    }
}
#[test] fn code_rejects_bad_input() {
    for s in ["", "12345678K7QX", "1234567890K7QX", "123456789K7Q", "123456789K7Q0", "099999999K7QX"] {
        assert!(s.parse::<SessionCode>().is_err(), "{s}");
    }
}
#[test] fn secret_uses_alphabet_only() {
    let mut n = 0u8;
    let s = SessionCode::new_secret(|| { n = n.wrapping_add(77); n });
    assert!(s.iter().all(|c| SECRET_ALPHABET.contains(c)));
}
```
In `tests/framing.rs`: `signal_roundtrip` encodes and decodes one of every `Signal` variant (including a `Profile` with a 3-byte `avatar_png` and `addrs` with one IPv4 and one IPv6 address) and asserts equality; `protocol_version_is_3`.

- [ ] **Step 2: Run** `cargo test -p featherdesk-proto` — Expected: compile errors (`SessionCode`, `Signal` not found).
- [ ] **Step 3: Implement** `code.rs`, `signal.rs`, generic `encode`/`decode`. Parsing: keep ASCII alphanumerics, uppercase; first 9 must be digits forming a valid ID, then exactly 4 chars from the alphabet. `new_secret` maps each byte `b % 32` into the alphabet (callers pass a CSPRNG).
- [ ] **Step 4: Run** `cargo test -p featherdesk-proto` — Expected: all pass.
- [ ] **Step 5: Commit** `feat(proto): session codes and server signal messages`.

### Task 2: Signal link, persistent server identity (`net`)

**Files:**
- Create: `crates/net/src/framed.rs`, `crates/net/src/signal.rs`
- Modify: `crates/net/src/session.rs` (use `Framed`), `crates/net/src/identity.rs` (PEM), `crates/net/src/lib.rs`, `crates/net/Cargo.toml` (`rustls-pki-types` with `std`, `serde`)
- Test: `crates/net/tests/signal.rs`, unit test in `identity.rs`

**Interfaces:**
- Consumes: `featherdesk_proto::{Signal, SIGNAL_VERSION, encode, decode}`.
- Produces:
  - `pub(crate) struct Framed` (send/recv halves of one bi-stream) with `async fn send<T: Serialize>(&self, &T)` and `async fn recv<T: DeserializeOwned>(&self) -> Result<Option<T>, NetError>`; `Session` keeps its public API on top of it.
  - `pub const SIGNAL_ALPN: &[u8] = b"featherdesk-signal/1";`
  - `pub struct SignalLink` with `async fn send(&self, &Signal) -> Result<(), NetError>`, `async fn recv(&self) -> Result<Option<Signal>, NetError>`, `fn remote_addr(&self) -> SocketAddr`, `fn local_ip(&self) -> Option<IpAddr>` (the address this side used), `fn close(&self, reason: &str)`. Hello exchange (`Signal::Hello { version: SIGNAL_VERSION }`, mismatch → `NetError::VersionMismatch`) happens inside open/accept, like `Session`.
  - `pub struct SignalListener` with `fn bind(addr, &Identity) -> Result<Self, NetError>`, `fn local_addr(&self)`, `async fn accept(&self) -> Result<SignalLink, NetError>` (the app side opens the bi-stream and speaks first).
  - `pub async fn connect_signal(addr: SocketAddr, server: Fingerprint) -> Result<SignalLink, NetError>`.
  - `Identity::to_pem(&self) -> String` (CERTIFICATE + PRIVATE KEY blocks) and `Identity::from_pem(&str) -> Result<Identity, NetError>`.

- [ ] **Step 1: Write the failing tests** — `identity_pem_roundtrip` (fingerprint equal after `from_pem(to_pem())`; garbage → `Err`); in `tests/signal.rs`: `signal_link_roundtrip` (listener on `127.0.0.1:0`, app connects with the right fingerprint, sends `Signal::Register`, server receives it, replies `Registered { id: 123_456_789 }`, app receives it; `remote_addr().ip()` is loopback on both ends), `signal_wrong_fingerprint_is_refused` (`NetError::FingerprintMismatch`), `session_cannot_connect_to_signal_listener` (`net::connect` to a `SignalListener` fails: ALPN differs).
- [ ] **Step 2: Run** `cargo test -p featherdesk-net` — Expected: compile errors.
- [ ] **Step 3: Implement.** Extract the reader/writer from `Session` into `Framed` without changing behaviour (all existing net tests must keep passing). Listener/connect code is shared with the session path, parameterised by ALPN.
- [ ] **Step 4: Run** `cargo test -p featherdesk-net` — Expected: old 12 + new tests pass.
- [ ] **Step 5: Commit** `feat(net): signal link to the server and PEM identity`.

### Task 3: PAKE on the session code (`net`)

**Files:**
- Create: `crates/net/src/pake.rs`
- Modify: `crates/net/src/lib.rs`, `crates/net/Cargo.toml` (`spake2` latest 0.4.x with default features; record the version in the commit message)
- Test: unit tests in `pake.rs`

**Interfaces:**
- Consumes: `SessionCode`, `Fingerprint`, `Secret`.
- Produces:
  - `pub struct ControllerPake` — `fn start(code: &SessionCode) -> (ControllerPake, Vec<u8>)`; `fn finish(self, client_pake: &[u8], client_confirm: &[u8; 32], client_fp: &Fingerprint) -> Result<(PakeKeys, [u8; 32]), PakeError>` (returns the controller's confirm to send).
  - `pub fn client_respond(code: &SessionCode, controller_pake: &[u8], own_fp: &Fingerprint) -> Result<(ClientPending, Vec<u8>, [u8; 32]), PakeError>` (pending state, client's SPAKE2 message, client confirm).
  - `impl ClientPending { fn verify(self, controller_confirm: &[u8; 32]) -> Result<PakeKeys, PakeError> }`
  - `pub struct PakeKeys { pub auth: Secret }` — the secret the controller sends in `Message::Auth` on the direct connection.
  - `pub enum PakeError { WrongCode, Malformed }`

Key schedule (both sides): password = `format!("{:09}:{}", code.id, secret as str)`; SPAKE2 `Ed25519Group`, controller is side A with identity `b"featherdesk controller"`, client side B with `b"featherdesk client"`. With `k` = SPAKE2 key and HMAC-SHA256 (`ring::hmac`):
`client_confirm = HMAC(k, b"fd client confirm" ‖ client_fp)`,
`controller_confirm = HMAC(k, b"fd controller confirm" ‖ client_fp)`,
`auth = HMAC(k, b"fd session auth")[..16]`. Verification uses `ring::hmac::verify` (constant time).

- [ ] **Step 1: Write the failing tests** — `same_code_agrees` (full exchange succeeds; both `auth` equal), `wrong_secret_fails_confirmation` (controller code `K7QX`, client `K7QY` → controller `finish` = `Err(WrongCode)`), `swapped_fingerprint_fails` (client confirm made for fp A, controller checks against fp B → `WrongCode`; this is the server-in-the-middle case), `client_rejects_bad_controller_confirm` (`verify(&[0; 32])` → `WrongCode`), `garbage_pake_is_malformed` (`client_respond(.., &[1, 2, 3], ..)` → `Malformed`).
- [ ] **Step 2: Run** `cargo test -p featherdesk-net pake` — Expected: compile errors.
- [ ] **Step 3: Implement** `pake.rs`.
- [ ] **Step 4: Run** `cargo test -p featherdesk-net` — Expected: all pass.
- [ ] **Step 5: Commit** `feat(net): SPAKE2 on the session code binds the client certificate`.

### Task 4: Server core — config, store, GitHub login (`server`)

**Files:**
- Create: `crates/server/Cargo.toml` (bin `featherdesk-server`; deps: featherdesk-proto, featherdesk-net, tokio `rt-multi-thread macros sync time signal`, rusqlite `bundled`, reqwest `default-features = false, features = ["rustls-tls", "json"]`, serde, serde_json, toml, anyhow, log, env_logger, ring; feature `fake-github = []`), `crates/server/src/{main.rs,config.rs,store.rs,github.rs,login.rs}`, `docs/dev/server.example.toml`
- Modify: `.gitignore` (`*.db`, `featherdesk-server.toml`, `*.pem`)
- Test: unit tests in each module

**Interfaces:**
- Consumes: `Signal`, `Profile`, `Identity`.
- Produces:
  - `pub struct Config { pub listen: SocketAddr, pub identity_file: PathBuf, pub database: PathBuf, pub github_client_id: String }`, `Config::from_toml(&str) -> anyhow::Result<Config>`. Keys in TOML: `listen`, `identity_file`, `database`, `github_client_id` (example file uses `127.0.0.1:47100`, `featherdesk-server.pem`, `featherdesk.db`, `"<your OAuth app client id>"`).
  - `pub struct Store` (rusqlite `Connection`, `open(path)`, `open_in_memory()`): tables `users(github_id INTEGER PRIMARY KEY, login TEXT, name TEXT, created_at TEXT, avatar_url TEXT, first_seen TEXT, blocked INTEGER NOT NULL DEFAULT 0)`, `tokens(hash BLOB PRIMARY KEY, github_id INTEGER, created TEXT)`, `reports(id INTEGER PRIMARY KEY, github_id INTEGER, reporter_ip TEXT, at TEXT)`. Methods: `upsert_user(&GitHubUser)`, `issue_token(github_id) -> [u8; 32]` (stores SHA-256 of the token, never the token), `user_for_token(&[u8; 32]) -> Option<GitHubUser>`, `add_report(github_id, reporter_ip: IpAddr)`, `report_count(github_id) -> u32`.
  - `pub struct GitHubUser { pub id: u64, pub login: String, pub name: Option<String>, pub created_at: String /* RFC 3339 */, pub avatar_url: String }`
  - `pub trait GitHub: Send + Sync` (async-fn-in-trait, boxed future if needed): `device_code() -> Result<DeviceCode>`, `poll_token(&DeviceCode) -> Result<TokenPoll>`, `user(token: &str) -> Result<GitHubUser>`, `avatar(url: &str) -> Result<Vec<u8>>` (fetches `url` with `&s=64`).
  - `pub struct DeviceCode { pub device_code: String, pub user_code: String, pub verification_uri: String, pub expires_in: u32, pub interval: u32 }`; `pub enum TokenPoll { Pending, SlowDown, Token(String), Expired, Denied }`.
  - `pub struct HttpGitHub { client_id, api: String /* https://api.github.com */, web: String /* https://github.com */ }` implementing `GitHub`; pure parsers `parse_device_code(&str)`, `parse_token_poll(&str)`, `parse_user(&str)` (GitHub's JSON: `error` values `authorization_pending`, `slow_down`, `expired_token`, `access_denied`).
  - `#[cfg(feature = "fake-github")] pub struct FakeGitHub` (also `#[cfg(test)]`): immediately returns a token for user `{ id: 1, login: "fake-helper", created_at: "2020-01-01T00:00:00Z" }` and a 1×1 PNG avatar.
  - `pub fn account_age_days(created_at: &str, now: SystemTime) -> u32`.
  - `login::run(link: &SignalLink, gh: &dyn GitHub, store: &Store) -> Result<Option<GitHubUser>>`: handles one controller's `Resume`/`StartLogin` until `LoggedIn` (returns the user) or failure (`LoginRequired`/`LoginFailed` sent, returns `None`). Polls at `interval` seconds, +5 s after `SlowDown`, gives up at `expires_in`.

- [ ] **Step 1: Write the failing tests** — `config_parses_example` (parses `docs/dev/server.example.toml` via `include_str!`), `parses_device_code`, `parses_token_poll_states` (each of the four `error` strings plus an `access_token` body), `parses_user`, `token_is_stored_hashed` (issued token resolves to the user; raw token bytes do not appear in the `tokens` table), `unknown_token_requires_login` (`login::run` with `Resume { token: [9; 32] }` on an empty store sends `LoginRequired`), `fake_login_issues_token` (`StartLogin` with `FakeGitHub` → `LoginCode` then `LoggedIn` whose token resolves in the store and whose profile login is `fake-helper`), `account_age_counts_days` (`"2026-12-01T00:00:00Z"` vs 2026-12-08 → 7). Login tests use a `SignalListener`/`connect_signal` pair on loopback.
- [ ] **Step 2: Run** `cargo test -p featherdesk-server` — Expected: compile errors.
- [ ] **Step 3: Implement** the modules. `main.rs` only parses `--config <file>` for now and loads the config (creating the identity file on first start and printing `fingerprint: <hex>`).
- [ ] **Step 4: Run** `cargo test -p featherdesk-server --features fake-github` — Expected: all pass.
- [ ] **Step 5: Commit** `feat(server): config, SQLite store and GitHub device-flow login`.

### Task 5: Server rendezvous (`server`)

**Files:**
- Create: `crates/server/src/rendezvous.rs`
- Modify: `crates/server/src/main.rs` (accept loop: first message `Register` → client task; `Resume`/`StartLogin` → login then controller task)
- Test: `crates/server/tests/rendezvous.rs` (in-process server on `127.0.0.1:0` with `FakeGitHub`; test helpers drive fake client/controller `SignalLink`s and real PAKE from Task 3)

**Interfaces:**
- Consumes: Tasks 1–4.
- Produces:
  - `pub struct Registry` (`Arc<Mutex<…>>` inside): `register(link) -> u32` (random unused valid ID; `Register` again frees the old ID and returns a new one), routing of `Connect` → `Request { req, pake, controller: Profile }` with a fresh `req`, `PakeReply` → `ClientPake`, `ControllerConfirm` → `PakeConfirm`, `Answer` → `Allowed { addrs }` / `Denied`, `Abandon` → `Gone { WrongCode }`, `Report` → store report + `Denied`.
  - `pub async fn serve(cfg: Config, gh: Arc<dyn GitHub>) -> anyhow::Result<()>` and `pub async fn serve_on(listener: SignalListener, gh, store) ` used by tests.
  - Rules: one pending or active request per client (`Busy` to a second controller); unknown ID → `NoSuchCode`; client link closed while a request is pending → controller gets `Gone { Closed }`; controller link closed → client gets `Cancelled { req }`; `Allowed.addrs` = the client's `addrs` plus `observed_ip:port_of_first_addr` when not already listed. `SessionOver { req }` clears the pending/active state. The controller's `Profile` is built once at login (avatar fetched with `GitHub::avatar`, dropped if over 64 KB) and attached to every `Request` it causes.
  - Log lines: metadata only (`client {id} registered`, `controller @{login} → {id}: allowed|denied|wrong code|busy`).

- [ ] **Step 1: Write the failing tests** — `client_gets_a_valid_id`, `unknown_id_is_no_such_code`, `full_exchange_allows` (controller logs in with the fake, connects with the right code, fake client answers PAKE and `allow: true` with `addrs = [127.0.0.1:5555]` → controller gets `ClientPake`, then `Allowed { addrs }` containing `127.0.0.1:5555`; the `Request` the client saw has `controller.login == "fake-helper"`), `deny_is_denied`, `wrong_secret_never_reaches_the_client_dialog` (controller uses `K7QY`; controller's `finish` fails, it sends `Cancel`; the fake client gets `Request` but its `verify` is never reached because no `PakeConfirm` arrives — assert it receives `Cancelled` and nothing else), `second_controller_gets_busy`, `client_gone_while_waiting_tells_controller` (drop the client link after `Request` → controller gets `Gone { reason: Closed }` within 2 s), `report_is_stored` (`report_count(1) == 1`, controller gets `Denied`), `reregister_gives_new_id`.
- [ ] **Step 2: Run** `cargo test -p featherdesk-server --features fake-github --test rendezvous` — Expected: compile errors.
- [ ] **Step 3: Implement** `rendezvous.rs` and the accept loop in `main.rs` (`featherdesk-server --config <file>`; `fake-github` builds use `FakeGitHub` and log a loud warning at start).
- [ ] **Step 4: Run** `cargo test -p featherdesk-server --features fake-github` — Expected: all pass.
- [ ] **Step 5: Commit** `feat(server): rendezvous by session code`.

### Task 6: Client through the server — code, request dialog, banner

**Files:**
- Create: `crates/client/src/signal.rs` (server link state machine), `crates/client/src/request.rs` (request dialog + avatar via WIC), `crates/client/src/reconnect.rs`
- Modify: `crates/client/src/main.rs` (args `--server <host:port> --server-fingerprint <hex>`; drop `--listen`, printed fingerprint and secret), `crates/client/src/ui.rs` (states), `crates/client/Cargo.toml` (windows features `Win32_Graphics_Imaging`, `Win32_System_Com`)
- Test: unit tests in `signal.rs`, `reconnect.rs`, `request.rs`

**Interfaces:**
- Consumes: `connect_signal`, `client_respond`, `ClientPending::verify`, `Listener::accept_authorized(&PakeKeys.auth)`, `SessionCode`, `Signal`, `Profile`.
- Produces:
  - `reconnect::delay(attempt: u32) -> Duration`: 1 s, 2 s, 4 s, then 8 s cap.
  - `signal::Step` — pure decision function `fn on_signal(state: &mut ClientState, msg: Signal) -> Vec<Action>` with `enum Action { Send(Signal), ShowCode(SessionCode), ShowRequest { req: u64, controller: Profile }, CloseRequest, StartSession { req: u64, auth: Secret }, NewCode }`, holding the pending `ClientPending` between `Request` and `PakeConfirm`. On PAKE failure: `Send(Abandon)` + `NewCode` (sends `Register`), and no `ShowRequest`.
  - `request::age_text(days: u32) -> String`: `"new account (3 days old)"` under 30 days, `"account 5 months old"`, `"account 3 years old"`.
  - `request::decode_avatar(png: &[u8]) -> Option<HBITMAP>` (WIC; `None` → a grey placeholder square).
- UI (plain Win32, extends the Plan 2 status window, 360 px wide):
  - Waiting: large code text `123 456 789 · K7QX`, line "Tell this code to the person helping you.", buttons Restart as administrator / Stop.
  - Request (a separate topmost dialog, 64×64 avatar): `@login (Name)`, age text, "wants to see and control this computer.", "Don't allow people you don't know.", buttons **Allow** / **Deny** / **Report**. Default button: Deny. Closing the dialog = Deny.
  - Active: the main window becomes the banner "@login is viewing your screen" with **Stop** and **Report**, topmost.
  - Server unreachable: "Can't reach the server, retrying…".
- Flow: on Allow the client binds `Listener` on `0.0.0.0:0` before answering, sends `Answer { allow: true, addrs }` with `addrs` = listener port on `link.local_ip()` and on `127.0.0.1`, then `accept_authorized(&auth)` with a 30 s timeout; the session runs as in Plan 2; afterwards `SessionOver` + `Register` → new code. Report = `Report` + close dialog (no session). Restart as administrator: the old copy behaves as in Plan 2 (during a session it sends `RestartingElevated` on the direct connection, then exits, which also closes its server link); the elevated copy registers and shows a new code.

- [ ] **Step 1: Write the failing tests** — `reconnect_delay_backs_off_and_caps` (`[1, 2, 4, 8, 8]` s for attempts 0–4); `registered_shows_code` (`Registered { id }` → `ShowCode` with that id and a 4-char secret from the alphabet); `good_pake_shows_request_after_confirm` (run a `ControllerPake` against the state machine: `Request` → only `Send(PakeReply)`, no `ShowRequest`; matching `PakeConfirm` → `ShowRequest` with the profile); `wrong_code_never_shows_request` (controller with a different secret: after its bad `PakeConfirm` the actions are `Send(Abandon)` and `NewCode`, never `ShowRequest`); `cancelled_closes_request`; `age_text_buckets` (3 → "new account (3 days old)", 150 → "account 5 months old", 1100 → "account 3 years old"); `decode_avatar_reads_png` (a 1×1 PNG constant → `Some`), `decode_avatar_rejects_garbage`.
- [ ] **Step 2: Run** `cargo test -p featherdesk-client` — Expected: compile errors.
- [ ] **Step 3: Implement** the modules and wire them into `main.rs`/`ui.rs`. The client's QUIC identity is generated per code (new `Identity` on every `Register`) so a rotated code also rotates the certificate.
- [ ] **Step 4: Run** `cargo test -p featherdesk-client` — Expected: all pass (Plan 2 tests included).
- [ ] **Step 5: Commit** `feat(client): session code, Allow/Deny/Report and banner through the server`.

### Task 7: Controller — GitHub login, code entry, connect

**Files:**
- Create: `crates/controller/src/login.rs` (token file + login flow), `crates/controller/src/connect.rs` (signal link: PAKE, waiting for Allow), `crates/controller/src/start_ui.rs` (login/connect window)
- Modify: `crates/controller/src/main.rs` (args `--server`, `--server-fingerprint`, optional `--code "<code>"` for scripts, `--logout`; drop `--connect/--fingerprint/--secret`), `crates/controller/Cargo.toml` (windows features `Win32_Security_Cryptography`, `Win32_UI_Shell`, `Win32_System_Memory`)
- Test: unit tests in `login.rs`, `connect.rs`

**Interfaces:**
- Consumes: `connect_signal`, `ControllerPake`, `SessionCode`, `Signal`, `net::connect` + `Session::authenticate`.
- Produces:
  - `login::protect(&[u8]) -> Result<Vec<u8>>` / `login::unprotect(&[u8]) -> Result<Vec<u8>>` (DPAPI `CryptProtectData`/`CryptUnprotectData`, current user); token file `%APPDATA%\featherdesk\login.bin` holding the protected 32-byte token.
  - `login::ensure(link: &SignalLink, store: &TokenFile, ui: &impl LoginUi) -> Result<Profile>`: `Resume` with a stored token; `LoginRequired` → delete the file, `StartLogin`, show `LoginCode` (user code + "Open github.com/login/device" button that opens `verification_uri` with `ShellExecuteW`), wait for `LoggedIn` → save token. `LoginFailed { reason }` → error shown in the window.
  - `connect::run(link, code: SessionCode) -> Result<Outcome>` where `enum Outcome { Allowed { addrs: Vec<SocketAddr>, client_fp: Fingerprint, auth: Secret }, Denied, WrongCode, NoSuchCode, Busy, Gone(GoneReason) }`; on `ClientPake` failure it sends `Cancel` and returns `WrongCode`.
  - Then `net::connect` to each address in order (2 s timeout each, pinned to `client_fp`), `authenticate(&auth)`, and run the Plan 2 viewer.
  - Start window (plain Win32, 360 px): "Signed in as @login", code edit box, **Connect**, **Log out**; status line for "Waiting for them to click Allow…", "They said no.", "Wrong code — check it with them.", "No such code.", "Someone else is already connecting.", "They closed featherdesk.", "They restarted as administrator — ask for the new code.".
- [ ] **Step 1: Write the failing tests** — `dpapi_roundtrip` (`unprotect(protect(b"abc")) == b"abc"`, and `unprotect(b"garbage")` is `Err`); `stale_token_starts_login` (against an in-process server from Task 5 with `FakeGitHub`, a token file with an unknown token → `ensure` sends `StartLogin`, ends with the fake profile and replaces the file); `connect_maps_outcomes` (in-process server + scripted fake client: allow → `Allowed` with the client's fp; deny → `Denied`; wrong secret → `WrongCode`; unknown id → `NoSuchCode`). The controller crate gains a dev-dependency on `featherdesk-server` with `fake-github` for these tests.
- [ ] **Step 2: Run** `cargo test -p featherdesk` — Expected: compile errors.
- [ ] **Step 3: Implement** the modules and the start window; the viewer from Plan 2 is reused unchanged after `Allowed`. A `RestartingElevated` during the session shows the "restarted as administrator — ask for the new code" message, then exits.
- [ ] **Step 4: Run** `cargo test -p featherdesk` — Expected: all pass (Plan 2 tests included).
- [ ] **Step 5: Commit** `feat(controller): GitHub login and connecting by session code`.

### Task 8: End to end, docs, memory

**Files:**
- Create: `scripts/e2e-session.ps1`, `docs/dev/session-test.md`
- Modify: `scripts/e2e-input.ps1` (start a fake-github server and connect by code), `scripts/measure-mem.ps1` (add the server process), `README.md`
- Test: the scripts

**Interfaces:** consumes all earlier tasks.

- [ ] **Step 1: Write `scripts/e2e-session.ps1`** — builds `featherdesk-server --features fake-github` (release), writes a temp TOML in the log folder (`listen = "127.0.0.1:47100"`), starts server → client → reads the code from the client's stdout line `code: 123 456 789 · K7QX` (client prints it at debug level for scripts) → controller `--code`. Checks, each printed `PASS`/`FAIL`:
  1. Before Allow, the controller log has no `remote screen` line after 3 s.
  2. The request dialog (`#32770`, title `featherdesk request`) exists; its text contains `@fake-helper`; click **Allow** with `BM_CLICK` → controller log `remote screen` within 5 s.
  3. Second run: click **Deny** → controller exits, log `They said no`.
  4. Third run: controller with a wrong secret → no request dialog appears within 5 s; controller log `Wrong code`; client shows a new code (different id).
- [ ] **Step 2: Run** it — Expected: 4 × PASS. Then run `scripts/e2e-input.ps1` (now through the server) — Expected: `hi` typed, Shift released ≤ 1 s.
- [ ] **Step 3: Memory** — `scripts/measure-mem.ps1` on server idle (with one registered client), client idle (code shown), controller idle (start window): compare with ≤ 15 / ≤ 10 / ≤ 15 MB; record in `docs/dev/session-test.md` with exe sizes.
- [ ] **Step 4: Docs** — README: new demo (start server with `docs/dev/server.example.toml`, register a GitHub OAuth app with Device Flow enabled and put its client id in the TOML, start client and controller with `--server`/`--server-fingerprint`), status "Plan 3 of 7", limitation "one PC or one LAN until Plan 4". `docs/dev/session-test.md` lists the manual checks: real GitHub login with the owner's OAuth app; Allow/Deny/Report by hand; banner Stop; Restart as administrator gives a new code.
- [ ] **Step 5: Commit** `test: session end-to-end through a local server`.
