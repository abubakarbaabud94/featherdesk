# Plan 4 — NAT traversal + UDP relay Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A controller and a client on two different networks (each behind its own
router/NAT) get a session: directly by UDP hole punching when possible, otherwise
through the server's UDP relay. The session itself stays end-to-end encrypted either way.

**Architecture:** Each app uses **one UDP socket** (`net::Peer`) for both its signal
link to the server and its session. The address the server sees for the signal link
is then the same NAT mapping the session will use. On Allow the server sends both
sides the other's candidate addresses (local ones it was told plus the one it saw) and
a relay ticket. The client sends small "punch" datagrams to the controller's
candidates and binds itself to the relay at once. The controller races QUIC connects
to every client candidate for 3 s; if none answers, it binds to the relay and connects
through it. The relay is a plain UDP port on the server that forwards opaque datagrams
between the two addresses that bound with that session's tokens. The QUIC session,
certificate pinning and PAKE-derived `Auth` are unchanged, so the relay sees only
ciphertext.

**Tech Stack:** Rust 2024; quinn 0.11 (`Endpoint::new` over a std `UdpSocket`, plus a
`try_clone` of it for raw sends); tokio `UdpSocket` for the relay; `ring` randomness
for tokens. No new crates.

**Spec:** `docs/superpowers/specs/2026-12-07-featherdesk-design.md` (§6.1 steps 5–6,
§6.4, §7 last line, §9). Roadmap row 4: `docs/superpowers/plans/2026-12-07-roadmap.md`.

## Global Constraints

- "On Allow: server exchanges candidate addresses; both sides attempt UDP hole punching. If no direct path in ~3 s, both connect via the server's UDP relay." (TCP 443 relay is Plan 5.)
- "Controller and client run a **QUIC** connection end-to-end over whichever path (the relay forwards opaque UDP datagrams)."
- "End-to-end encrypted: the server (even when relaying) cannot see the screen or input." Anti-goal: "A server that can read screen content or inject input".
- "Direct peer-to-peer connection first; relay through the server only as fallback."
- "Every session requires an explicit **Allow** click on the client." Nothing in this plan may give the controller a client address before Allow.
- "Server logs metadata only (who, when, duration, direct/relay, bytes) — never content."
- "Config: one TOML file … Secrets (if any) from environment variables, never committed."
- Targets (Release, Task Manager Memory): client idle ≤ 10 MB, controller idle ≤ 15 MB, server idle ≤ 15 MB; client exe ≤ 5 MB.
- Nothing pushed or published without the owner's explicit permission. Commits end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

## Decisions this plan makes (owner: please check)

1. **One socket per app** for the server link and the session (spec §11 leaves
   hole-punching details to the builder). Without it the port the server sees is not
   the port the session uses, and punching cannot work.
2. **Relay = one extra UDP port** on the server (`relay_listen` in the TOML; no relay
   if absent). Apps reach it at *the server's IP they already use* + the port the
   ticket names, so no public-IP setting is needed. A side **binds** by sending a
   24-byte packet (8-byte magic + 16-byte token) from its session socket. After that,
   the relay forwards every datagram from one bound address to the other, unchanged.
   QUIC packets are not wrapped, so the apps need no custom socket.
3. **The client binds to the relay right after Allow; the controller binds only after
   3 s without a direct path.** So relay bytes flow only when the relay is used.
4. **IPv4 only** in Plan 4: IPv6 candidates are dropped. IPv6 can come later.
5. **Relay limits (minutes per day) are Plan 6** ("Abuse safeguards … limits"). Plan 4
   writes one metadata log line per session: who, client ID, duration, direct or
   relay, and relay bytes. No database table yet.
6. **`--force-relay`** on the controller skips direct attempts. It is for tests and
   for the two-network check.
7. **Testing across two real networks needs a server both can reach.** That means
   the owner's laptop with a forwarded UDP port, or a VPS. It is a manual check
   (`docs/dev/nat-test.md`). On one PC, the scripts cover the relay path with
   `--force-relay`.

## Review Focus

1. Direct is impossible (symmetric NAT, firewall) → the controller switches to the relay after 3 s and is connected within about 8 s in total, telling the user "Connecting through the server…". *(Task 6 `falls_back_to_relay_when_direct_fails`)*
2. The relay must not become an open reflector or amplifier: datagrams from an address that never bound are dropped, nothing is sent back, and a bind with an unknown token binds nothing. *(Task 3 `unbound_source_is_dropped`, `unknown_token_binds_nothing`)*
3. Several client candidates answer (LAN address and 127.0.0.1 on one PC) → exactly one session, and the client is not held up by the connection the controller dropped. *(Task 2 `silent_connection_does_not_block_authorized_one`, Task 6 `direct_race_picks_reachable_address`)*
4. A relay allocation is freed when the session ends, when the client vanishes, or when it is never used. There is no leak on a long-running server. *(Task 4 `session_over_releases_relay`, `client_gone_after_allow_releases_relay`; Task 3 `idle_allocation_expires`)*
5. On Windows, a UDP send to a closed port makes the next `recv_from` fail with ConnectionReset. Neither the relay loop nor the apps' sockets may stop on that, and a peer whose NAT mapping changed can bind again. *(Task 3 `relay_survives_send_to_closed_port`, `rebind_moves_side`)*

---

### Task 1: Relay ticket, candidate fields, wire constants (`proto`)

**Files:**
- Create: `crates/proto/src/relay.rs`
- Modify: `crates/proto/src/signal.rs`, `crates/proto/src/lib.rs` (module + exports)
- Test: `crates/proto/tests/framing.rs`, unit tests in `relay.rs`

**Interfaces:**
- Produces:
  - `pub struct RelayTicket { pub port: u16, pub token: [u8; 16] }` (Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq).
  - `Signal` changes (`SIGNAL_VERSION = 2`):
    - `Connect { id: u32, pake: Vec<u8>, addrs: Vec<SocketAddr> }`: the controller's local candidates.
    - `Allowed { addrs: Vec<SocketAddr>, relay: Option<RelayTicket> }`.
    - New, server → client: `Punch { req: u64, addrs: Vec<SocketAddr>, relay: Option<RelayTicket> }`, sent right after the client's `Answer { allow: true }`.
  - In `relay.rs`:
    - `pub const PUNCH: [u8; 8] = [0x00, b'f', b'd', b'p', b'u', b'n', b'c', b'h'];`
    - `pub const BIND_MAGIC: [u8; 8] = [0x00, b'f', b'd', b'r', b'e', b'l', b'a', b'y'];`
    - `pub const BIND_LEN: usize = 24;`
    - `pub fn bind_packet(token: &[u8; 16]) -> [u8; BIND_LEN]`
    - `pub fn parse_bind(d: &[u8]) -> Option<[u8; 16]>`, which matches only an exact 24-byte packet starting with `BIND_MAGIC`.

  The first byte, 0x00, has the QUIC fixed bit clear, so quinn drops these packets.

- [ ] **Step 1: Write the failing tests.**
  - In `relay.rs`:
    - `bind_packet_roundtrips`: `parse_bind(&bind_packet(&t)) == Some(t)`.
    - `parse_bind_rejects_other_datagrams`: rejects `PUNCH`, a 23-byte prefix, a 25-byte packet, and a packet with the first byte changed.
  - In `framing.rs`:
    - Extend `signal_roundtrip` with `Connect` (with addrs), `Allowed` (with and without a ticket) and `Punch`.
    - Add `signal_version_is_2`.
- [ ] **Step 2: Run** `cargo test -p featherdesk-proto`. Expected: compile errors (`RelayTicket`, `Punch`, `bind_packet` not found).
- [ ] **Step 3: Implement.** The changed variants break the server, controller and client crates. Make them compile in this task with the smallest stand-ins, then replace them in Tasks 4–6:
  - `addrs: vec![]` in `Connect`;
  - `relay: None` in `Allowed`;
  - client ignores `Punch`.
- [ ] **Step 4: Run** `cargo test --workspace`. Expected: all pass.
- [ ] **Step 5: Commit** `feat(proto): relay tickets, punch message, candidate addresses`.

### Task 2: One socket for signal link and sessions (`net::Peer`)

**Files:**
- Create: `crates/net/src/peer.rs`
- Modify: `crates/net/src/lib.rs` (`client_connect` takes an endpoint; `transport()` sets `initial_rtt(100 ms)`; exports), `crates/net/src/signal.rs` (`connect_signal` via `Peer`), `crates/net/src/session.rs` (`shutdown`)
- Test: `crates/net/tests/peer.rs`

**Interfaces:**
- Consumes: `PUNCH`, `bind_packet` (Task 1).
- Produces (`pub use peer::Peer`):
  ```rust
  #[derive(Clone)]
  pub struct Peer { /* quinn::Endpoint + Arc<std::net::UdpSocket> (try_clone of the same socket) */ }
  impl Peer {
      pub fn bind(addr: SocketAddr) -> Result<Peer, NetError>;          // IPv4; no session acceptance yet
      pub fn local_addr(&self) -> SocketAddr;
      /// Accept sessions (ALPN featherdesk/1) presenting `id`; replaces any earlier identity.
      pub fn accept_sessions(&self, id: &Identity) -> Result<(), NetError>;
      pub async fn signal(&self, server: SocketAddr, fp: Fingerprint) -> Result<SignalLink, NetError>;
      pub async fn connect(&self, addr: SocketAddr, fp: Fingerprint) -> Result<Session, NetError>;
      /// Like `Listener::accept_authorized`, but checks connections concurrently.
      pub async fn accept_authorized(&self, secret: &Secret) -> Result<Session, NetError>;
      pub fn punch(&self, to: &[SocketAddr]);                            // one PUNCH to each; errors ignored
      pub fn relay_bind(&self, relay: SocketAddr, token: &[u8; 16]);     // one bind packet; errors ignored
  }
  ```
- `Listener`, `connect` and `connect_signal` keep their signatures and become thin wrappers over a `Peer`, so the Plan 1–3 tests stand.
- `SignalLink` and `Session` keep a clone of the endpoint they came from.

- [ ] **Step 1: Write the failing tests** in `tests/peer.rs`:
  - `signal_and_session_share_one_port`: a `SignalListener` on 127.0.0.1. A client `Peer` opens `signal()` and calls `accept_sessions()`. The server side's `remote_addr().port() == peer.local_addr().port()`. A controller `Peer::connect` to `127.0.0.1:<that port>` gets a `Session`, and the signal link still exchanges a `Signal::Register` afterwards.
  - `punch_reaches_raw_socket`: `peer.punch(&[raw.local_addr()])`. The std `UdpSocket` `raw` receives exactly `PUNCH`, and its source port is `peer.local_addr().port()`.
  - `relay_bind_sends_bind_packet`: the same check for `relay_bind`, using `parse_bind`.
  - `silent_connection_does_not_block_authorized_one`: controller A connects and never authenticates. Controller B connects 100 ms later and authenticates. `accept_authorized` returns B's session in under 1 s, well before A's 5 s `AUTH_WAIT`.
  - `new_identity_is_used_for_next_session`: `accept_sessions(id1)`, then `accept_sessions(id2)`. Connecting pinned to id1 fails with `FingerprintMismatch`; pinned to id2 succeeds.
  - `shutdown_with_signal_link_open_is_quick`: with a signal link open on the same `Peer`, `session.shutdown()` returns in under 500 ms, and the other side's `recv()` returns `Ok(None)`.
- [ ] **Step 2: Run** `cargo test -p featherdesk-net --test peer`. Expected: compile errors (`Peer` not found).
- [ ] **Step 3: Implement.**
  - `Peer::bind` uses `quinn::Endpoint::new(EndpointConfig::default(), None, socket, Arc::new(quinn::TokioRuntime))` on a std socket, and keeps `socket.try_clone()` for raw sends.
  - `connect` and `signal` use `endpoint.connect_with(cfg, addr, "featherdesk")` with a per-call pinned client config.
  - `accept_authorized` checks each incoming connection in its own task (handshake + `Auth` within `AUTH_WAIT`). The first one to authorize wins; the rest are closed.
  - `Session::shutdown` waits for its own connection's close, not `endpoint.wait_idle()`, because the signal link keeps the endpoint busy.
- [ ] **Step 4: Run** `cargo test -p featherdesk-net`. Expected: all pass (old and new).
- [ ] **Step 5: Commit** `feat(net): one UDP socket per app for signal link and sessions`.

### Task 3: UDP relay (`server::relay`)

**Files:**
- Create: `crates/server/src/relay.rs`
- Modify: `crates/server/src/lib.rs`, `crates/server/src/config.rs` (`pub relay_listen: Option<SocketAddr>`, `#[serde(default)]`), `docs/dev/server.example.toml` (`relay_listen = "127.0.0.1:47101"` with a comment)
- Test: unit tests in `relay.rs`; `config_parses_example` gains the relay line

**Interfaces:**
- Consumes: `parse_bind` (Task 1).
- Produces:
  ```rust
  pub const RELAY_IDLE: Duration = Duration::from_secs(30);
  #[derive(Clone)] pub struct Relay { /* Arc<inner>, forwarding task spawned by bind */ }
  pub struct Allocation { pub id: u64, pub client: [u8; 16], pub controller: [u8; 16] }
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
  pub struct Usage { pub bytes: u64, pub relayed: bool }   // relayed: both sides bound and ≥ 1 datagram forwarded
  impl Relay {
      pub async fn bind(addr: SocketAddr) -> anyhow::Result<Relay>;                 // idle = RELAY_IDLE
      pub async fn bind_with_idle(addr: SocketAddr, idle: Duration) -> anyhow::Result<Relay>;
      pub fn local_addr(&self) -> SocketAddr;
      pub fn allocate(&self) -> Allocation;                                         // two fresh random tokens
      pub fn release(&self, id: u64) -> Usage;                                      // Usage::default() if unknown
      pub fn usage(&self, id: u64) -> Option<Usage>;
  }
  ```
- Forwarding rules:
  - A valid bind packet sets that side's address. A later bind with the same token from another address moves it (NAT rebinding).
  - Any other datagram from a bound address goes to the other side's address, if bound.
  - Everything else is dropped silently.
  - The relay never answers a datagram.
  - An allocation with no datagram for `idle` (counted from allocation) is removed by a sweep every `idle / 3`.
  - `recv_from`/`send_to` errors are logged at debug, and the loop goes on.

- [ ] **Step 1: Write the failing tests.** Two std `UdpSocket`s `a` and `b` on 127.0.0.1 stand in for the peers, with a 300 ms read timeout.
  - `relay_forwards_between_bound_peers`: both bind, then `a` sends "hi" and `b` receives "hi". `b` replies "yo" and `a` gets it. `usage(id) == Some(Usage { bytes: 4, relayed: true })`.
  - `unbound_source_is_dropped`: only `a` binds. A third socket `c` sends to the relay: nothing reaches `a`, and `c` receives nothing (read times out). `a` sending before `b` binds reaches no one.
  - `unknown_token_binds_nothing`: binding with a random token, then sending, forwards nothing.
  - `rebind_moves_side`: `a` binds and `a2` binds with `a`'s token. `b` sends, and `a2` receives it while `a` does not.
  - `released_allocation_stops_forwarding`: `release(id)` returns the counted usage; after it, datagrams are no longer forwarded.
  - `idle_allocation_expires`: `bind_with_idle(.., 200 ms)`. After 600 ms with no traffic, `usage(id) == None`.
  - `relay_survives_send_to_closed_port`: `b` binds and its socket is dropped. `a` sends three times, so Windows answers with ICMP port unreachable. A fresh pair then binds to a new allocation and forwards normally.
- [ ] **Step 2: Run** `cargo test -p featherdesk-server relay`. Expected: compile errors (`Relay` not found).
- [ ] **Step 3: Implement** `relay.rs`.
  - One tokio `UdpSocket` and one forwarding task.
  - State in `Mutex<HashMap<u64, Alloc>>` plus `HashMap<SocketAddr, (u64, Side)>` for the lookup by source address.
  - Tokens come from `ring::rand::SystemRandom`.
- [ ] **Step 4: Run** `cargo test -p featherdesk-server`. Expected: all pass.
- [ ] **Step 5: Commit** `feat(server): UDP relay for when a direct path fails`.

### Task 4: Candidates, tickets and session log in the rendezvous

**Files:**
- Modify: `crates/server/src/rendezvous.rs`, `crates/server/src/main.rs` (bind `Relay` when `relay_listen` is set; print `relay on <addr>`)
- Test: tests in `rendezvous.rs`

**Interfaces:**
- Consumes: `Signal::{Connect, Allowed, Punch}`, `RelayTicket` (Task 1); `Relay`, `Allocation`, `Usage` (Task 3).
- Produces:
  - `pub async fn serve_on(listener: SignalListener, gh: Arc<dyn GitHub>, store: Arc<Mutex<Store>>, relay: Option<Relay>)`. Existing callers pass `None`.
  - `pub fn session_summary(login: &str, client: u32, secs: u64, usage: Usage) -> String`. Examples:
    - `"session @a → 123456789: 75 s, direct"`
    - `"session @a → 123456789: 75 s, relay, 2.4 MB"` (MB = bytes / 1e6, one decimal)

Behaviour:
- `Connect.addrs` are filtered to IPv4. The server appends the controller link's `remote_addr()` (if not already present) and keeps the list in `ReqEntry`.
- On `Answer { allow: true, addrs }`:
  - The client's list (IPv4) gets the client link's full `remote_addr()` appended. This is the observed port, which replaces Plan 3's "observed IP + listener port".
  - The server calls `relay.allocate()` if there is a relay.
  - It sends `Allowed { addrs: client list, relay: Some(RelayTicket { port, token: controller }) }` to the controller.
  - It sends `Punch { req, addrs: controller list, relay: Some(RelayTicket { port, token: client }) }` to the client.
- Every path that removes a request also does two things:
  - it calls `relay.release(id)` if allocated;
  - for allowed requests, it logs `session_summary` at info, with the duration measured since Allow.

  Those paths are `drop_request`, `SessionOver`, `forget_client`, `Report` and controller loss.

- [ ] **Step 1: Write the failing tests** in `rendezvous.rs`, with the existing in-process harness and a `Relay` on 127.0.0.1:0:
  - `allow_exchanges_candidates_both_ways`: the controller connects with `addrs: [10.1.2.3:4000]` and the client answers with `[192.168.1.5:5000]`.
    - The controller's `Allowed.addrs` contains `192.168.1.5:5000` and the client link's observed address.
    - The client's `Punch.addrs` contains `10.1.2.3:4000` and the controller link's observed address.
    - Both tickets carry the relay's port, with two different tokens.
  - `allow_without_relay_offers_none`: with `relay: None`, both tickets are `None`.
  - `ipv6_candidates_are_dropped`: `[::1]:4000` in `Connect.addrs` does not reach `Punch.addrs`.
  - `session_over_releases_relay`: after `SessionOver`, `relay.usage(id) == None`. (The test reads the allocation id via a `#[cfg(test)]` accessor on `Registry`.)
  - `client_gone_after_allow_releases_relay`: dropping the client link after Allow frees the allocation.
  - `summary_names_path_and_bytes`: checks both example strings above.
- [ ] **Step 2: Run** `cargo test -p featherdesk-server rendezvous`. Expected: FAIL. Before Step 3 the stand-ins from Task 1 send `relay: None` and no `Punch`.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test --workspace`. Expected: all pass.
- [ ] **Step 5: Commit** `feat(server): exchange candidates and relay tickets on Allow`.

### Task 5: Client: one Peer per server link, punching and relay binding

**Files:**
- Create: `crates/client/src/reach.rs`
- Modify: `crates/client/src/main.rs` (`serve`, `session`, `accept`)
- Test: unit tests in `reach.rs`; the existing `stream_tests` keep passing

**Interfaces:**
- Consumes: `Peer` (Task 2); `Signal::Punch`, `RelayTicket` (Task 1).
- Produces:
  - `pub fn candidates(local_ip: Option<IpAddr>, port: u16) -> Vec<SocketAddr>`: `[local_ip:port]` (if IPv4) plus `127.0.0.1:port`, with no duplicates.
  - `pub async fn reach_out(peer: Peer, to: Vec<SocketAddr>, relay: Option<(SocketAddr, [u8; 16])>)`. It runs until aborted:
    - `peer.punch(&to)` every `PUNCH_EVERY = 100 ms` for the first `PUNCH_FOR = 10 s`;
    - `peer.relay_bind(..)` every `BIND_EVERY = 500 ms` the whole time.

Behaviour:
- `serve` creates `Peer::bind(0.0.0.0:0)` for each connection attempt and uses `peer.signal(..)`.
- `session` calls `peer.accept_sessions(st.identity())`. It sends `Answer` with `candidates(link.local_ip(), peer.local_addr().port())`. It then waits in `accept`, which also reads the link: on `Punch { req == a.req }` it spawns `reach_out(peer, addrs, relay.map(|t| (SocketAddr::new(link.remote_addr().ip(), t.port), t.token)))`.
- The task is aborted when `accept` returns, whether with a session or not.
- A lost link during `accept` does not end the wait.
- `Listener` is no longer used by the client.

- [ ] **Step 1: Write the failing tests** in `reach.rs`:
  - `candidates_include_lan_and_loopback`:
    - `(Some(192.168.1.5), 7000)` → `[192.168.1.5:7000, 127.0.0.1:7000]`;
    - `(Some(127.0.0.1), 7000)` → `[127.0.0.1:7000]`;
    - `(None, 7000)` → `[127.0.0.1:7000]`;
    - an IPv6 local IP is skipped.
  - `reach_out_punches_and_binds`: two std sockets act as the "controller" and the "relay". Run `reach_out` for 650 ms, then abort it. The controller socket got ≥ 5 `PUNCH` datagrams, and the relay socket got ≥ 2 bind packets carrying the token. After the abort, nothing more arrives within 300 ms.
- [ ] **Step 2: Run** `cargo test -p featherdesk-client reach`. Expected: compile errors (`reach` module missing).
- [ ] **Step 3: Implement** `reach.rs` and the `main.rs` changes.
- [ ] **Step 4: Run** `cargo test -p featherdesk-client`. Expected: all pass.
- [ ] **Step 5: Commit** `feat(client): punch towards the controller and bind to the relay on Allow`.

### Task 6: Controller: race direct candidates, then the relay

**Files:**
- Modify: `crates/controller/src/connect.rs` (`Outcome::Allowed` gains `relay`; `dial` is replaced by `establish`), `crates/controller/src/login.rs` (`ensure` takes `&Peer`), `crates/controller/src/main.rs` (one `Peer` per run; `--force-relay`; status text)
- Test: tests in `connect.rs`

**Interfaces:**
- Consumes: `Peer` (Task 2); `Relay` (Task 3, in tests); `RelayTicket` (Task 1).
- Produces:
  ```rust
  pub const DIRECT_WAIT: Duration = Duration::from_secs(3);
  pub const RELAY_WAIT: Duration = Duration::from_secs(5);
  pub enum Path { Direct(SocketAddr), Relay }
  pub async fn establish(
      peer: &Peer, server_ip: IpAddr, addrs: &[SocketAddr], relay: Option<RelayTicket>,
      client_fp: Fingerprint, auth: &Secret, force_relay: bool, status: &dyn Fn(&str),
  ) -> Result<(Session, Path)>;
  pub async fn ensure(peer: &Peer, server: SocketAddr, fp: Fingerprint, tokens: &TokenFile, ui: &impl LoginUi)
      -> Result<(SignalLink, Profile)>;   // login.rs; same behaviour as Plan 3
  ```
- `connect::run` sends `Connect { addrs: link.local_ip() → [ip:peer port] if IPv4 }`. `Outcome::Allowed { addrs, relay, client_fp, auth }`.

`establish` works in two phases:
1. **Direct.** Unless `force_relay`, it calls `peer.punch(addrs)` once. It then connects to every address **at once**; the first `Session` that authenticates wins and the others are dropped. The whole phase is capped at `DIRECT_WAIT`.
2. **Relay.** It calls `status("Connecting through the server…")`. Relay address: `SocketAddr::new(server_ip, ticket.port)`. It sends `relay_bind` every 200 ms while connecting to the relay address, all within `RELAY_WAIT`.

Errors:
- No ticket after phase 1 fails → `"cannot reach the other computer, and the server offers no relay"`.
- The relay phase fails → `"cannot reach the other computer, even through the server"`.

Log lines: `connected directly to <addr>` / `connected through the relay`.

- [ ] **Step 1: Write the failing tests** in `connect.rs`:
  - `direct_race_picks_reachable_address`: a client `Peer` accepts sessions. The addrs are `[127.0.0.1:9 (nothing), 192.0.2.1:9 (TEST-NET, never answers), 127.0.0.1:<client port>]`. `establish` returns `Path::Direct(127.0.0.1:<client port>)` in under 1.5 s. Sequential 2 s tries would take over 4 s.
  - `falls_back_to_relay_when_direct_fails`:
    - Setup: `Relay` on 127.0.0.1:0 with `allocate()`. The client `Peer` calls `relay_bind(relay, client token)` and runs `accept_authorized(auth)`.
    - The controller's `establish` gets `addrs: [192.0.2.1:9]` and the ticket `{port, controller token}`.
    - Result: `Path::Relay` in under `DIRECT_WAIT + 2 s`. A `Message::VideoConfig { width: 1, height: 1 }` sent by the controller reaches the client. `relay.usage(id).unwrap().relayed`. The status callback saw "Connecting through the server…".
  - `force_relay_skips_direct`: the same setup with a reachable direct address and `force_relay = true` → `Path::Relay` in under 2 s.
  - `no_relay_and_no_direct_is_an_error`: dead addrs and no ticket → error text contains "offers no relay", after about `DIRECT_WAIT`.
  - Existing `connect_maps_outcomes` is updated for the new fields.
- [ ] **Step 2: Run** `cargo test -p featherdesk-controller connect`. Expected: compile errors (`establish` not found).
- [ ] **Step 3: Implement.**
  - `main.rs` creates the `Peer` on the network thread and uses it for `ensure` and `establish`. It passes `--force-relay` through, and shows "Connecting…" on Allow and the relay text through `StartUpdate::Status`.
  - `--help` lists `--force-relay`.
- [ ] **Step 4: Run** `cargo test --workspace`. Expected: all pass.
- [ ] **Step 5: Commit** `feat(controller): direct race, then relay fallback`.

### Task 7: Relay end to end on one PC, docs, memory

**Files:**
- Create: `scripts/e2e-relay.ps1`, `docs/dev/nat-test.md`
- Modify: `scripts/fd-common.ps1` (`Start-FdServer` writes `relay_listen = "127.0.0.1:47101"`; `Start-FdController` takes extra args), `README.md` (Plan 4 status; drop "one PC or one LAN" limit), `docs/dev/session-test.md` (point to the new checks)
- Test: the script itself

- [ ] **Step 1: Write `scripts/e2e-relay.ps1`.** It follows the style of `e2e-session.ps1` and runs server + client + `featherdesk.exe --force-relay`, then clicks Allow. It reports PASS/FAIL for each check:
  1. the controller log has `connected through the relay`;
  2. the controller log has `remote screen`;
  3. after the controller closes, the server log has `session @fake-helper → <id>: … relay, <x> MB`, and x > 0;
  4. the client shows a new code.
- [ ] **Step 2: Run** `.\scripts\e2e-relay.ps1`, then `.\scripts\e2e-session.ps1`, then `.\scripts\e2e-input.ps1`. Expected: all checks PASS; the session script now goes direct over the shared socket.
- [ ] **Step 3: Measure memory** with `scripts\measure-mem.ps1` for these cases:
  - server idle with the relay bound;
  - server during a relayed session;
  - client and controller idle.

  All must be within the targets. Add a "Plan 4" row block to the table in `docs/dev/session-test.md`.
- [ ] **Step 4: Write `docs/dev/nat-test.md`**, the two-network check by hand:
  - **Setup:** the server must be reachable from both networks (laptop with forwarded UDP 47100 + 47101, or a VPS). The client is on home Wi-Fi; the controller is on a phone hotspot.
  - **Checks:**
    - (a) default: the controller log says `connected directly` or `connected through the relay`, and the session works;
    - (b) `--force-relay`: the session works, and the server log shows relay bytes;
    - (c) a session through the relay for 2 minutes stays smooth.
  - **Results:** what to record, including which path was taken.

  Update the README.
- [ ] **Step 5: Commit** `test: relay end to end on one PC; NAT test guide`.
