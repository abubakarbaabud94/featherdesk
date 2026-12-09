# Plan 5 — TCP/TLS 443 relay Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** featherdesk works when UDP is blocked on either side. The app reaches the
server, and the session runs, over one TCP/TLS port (443 in production). The session
stays end-to-end encrypted and the server still sees only ciphertext.

**Architecture:** Plan 5 does not add a second session protocol. It **carries the
same QUIC datagrams through a TLS-over-TCP tunnel**:
- quinn accepts a custom socket (`AsyncUdpSocket`). `net::TunnelSocket` is a "UDP
  socket" whose datagrams travel as length-prefixed frames inside a TLS 1.3
  connection to the server. A `Peer` built on it runs the unchanged signal link and
  QUIC session: same certificate pinning, same PAKE-derived `Auth`.
- The server's new TCP front (same port number as the UDP signal listener) reads a
  first frame that names the tunnel's purpose:
  - `Signal`: the server pipes the datagrams to its own QUIC signal endpoint
    through a local UDP socket.
  - `Relay { token }`: the tunnel becomes one end of a relay allocation.
- Relay allocation ends can be UDP or TCP, so the two apps may differ: one on UDP,
  the other on TCP.
- Each app tries UDP first (3 s) and falls back to TCP.
- The controller's order is direct UDP → UDP relay → TCP relay.

When a TCP send queue is full, the tunnel drops datagrams as UDP would. QUIC
congestion control then slows down, and the client's new rate control lowers the
encoder bitrate. Video therefore lags by a few frames, not seconds.

**Tech Stack:** Rust 2024; quinn 0.11 `Endpoint::new_with_abstract_socket`;
`tokio-rustls` 0.26 (ring provider, already in the cargo cache) for the outer TLS;
tokio `TcpListener`/`TcpStream`. One new crate (`tokio-rustls`, small; rustls is
already linked).

**Spec:** `docs/superpowers/specs/2026-12-07-featherdesk-design.md` (§2 goals, §6.1
step 5–6, §6.2 encode line, §6.4, §7 last line, §8, §9). Roadmap row 5:
`docs/superpowers/plans/2026-12-07-roadmap.md` ("Works when UDP is blocked").

## Global Constraints

- "Works on networks that block UDP: a **TCP/TLS relay on port 443** is part of v1".
- "If UDP is blocked or unusable on either side, both connect via the server's **TCP/TLS relay on port 443**. Order: direct UDP → UDP relay → TCP 443 relay."
- "the relay still sees only ciphertext"; "End-to-end encrypted: the server (even when relaying) cannot see the screen or input."
- "Video over TCP must avoid head-of-line lag: sender drops stale frames when the send buffer backs up and lowers bitrate."
- "a TCP/TLS listener on port 443 for the TCP relay (and signalling when UDP is blocked)."
- "Every session requires an explicit **Allow** click on the client." No address or relay end of a client may reach a controller before Allow (Plan 4 rule unchanged).
- "Server logs metadata only (who, when, duration, direct/relay, bytes) — never content."
- Targets (Release, Task Manager Memory): client idle ≤ 10 MB / session ≤ 90 MB, controller idle ≤ 15 MB / session ≤ 80 MB, server idle ≤ 15 MB; client exe ≤ 5 MB.
- Nothing pushed or published without the owner's explicit permission. Commits end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

## Decisions this plan makes (owner: please check)

1. **QUIC through a TCP tunnel, not a second TLS/Noise session layer.** The spec
   leaves the details to the builder ("Details are the builder's call"). It sketches
   a transport trait with TLS inside the byte pipe. Tunnelling the QUIC datagrams
   gives the same guarantees (end-to-end, PAKE-bound, relay sees ciphertext) with one
   session implementation instead of two. Head-of-line lag is handled by dropping
   datagrams when the TCP queue is full (see Architecture).
2. **Outer TLS 1.3 on the TCP port**, with the server's existing certificate pinned
   by fingerprint and ALPN `featherdesk-tcp/1`. Firewalls that allow only TLS on 443
   let it through. The inner QUIC is the end-to-end encryption; the outer TLS only
   hides the framing.
3. **The TCP port is the same number as the UDP signal port.** Apps already know
   `host:port`, and over TCP they use the same pair. Production config:
   `listen = "0.0.0.0:443"` (UDP) plus `tcp_fallback = true` (TCP 443). This avoids
   a new app setting.
4. **Each app decides for itself:** UDP signal link within 3 s, else TCP. An app on
   TCP sends no candidates and uses a TCP relay end. The relay bridges a UDP end to a
   TCP end, so the other app needs no change.
5. **Adaptive bitrate on every path** (spec §6.2 "bitrate adapted to measured
   bandwidth"). The client counts frames it had to drop each second and steps the
   encoder bitrate between 1 and 4 Mbps.
6. **`--force-tcp`** on both apps skips the UDP attempt. It is for tests on one PC,
   where a firewall cannot block UDP for an unelevated script.
7. **Limits on TCP tunnels (count, bytes) are Plan 6.** This plan only times out a
   silent connection (5 s to open, 30 s idle).

## Review Focus

- A tunnel dropping mid-session (Wi-Fi drop, server restart): the session must end within the 10 s idle timeout, and the client shows a new code after reconnecting. No hang. Test: Task 2 `dropped_tunnel_ends_session`.
- Non-featherdesk traffic on port 443 (an HTTP GET, a scanner, TLS with another ALPN, a silent socket): closed within 5 s, and other tunnels keep working. Tests: Task 4 `garbage_on_tcp_port_is_closed`, `silent_tcp_connection_times_out`.
- One app on UDP and the other on TCP: the session works through the bridged relay. Tests: Task 3 `udp_and_tcp_ends_are_bridged`, Task 5 `udp_client_tcp_controller_session`.
- A slow TCP path: the sender never blocks on the tunnel, and bitrate drops. Tests: Task 2 `full_queue_drops_instead_of_blocking`, Task 7 rate tests.
- A wrong server fingerprint over TCP: refused, like over UDP. Test: Task 2 `tunnel_pins_server_fingerprint`.

---

### Task 1: Tunnel wire format (`proto`)

**Files:**
- Modify: `crates/proto/src/relay.rs`, `crates/proto/src/lib.rs` (exports)
- Test: `crates/proto/src/relay.rs` (unit tests)

**Interfaces:**
- Produces:
  - `pub enum TunnelOpen { Signal, Relay { token: [u8; 16] } }` (serde, postcard).
  - `pub fn tunnel_frame(payload: &[u8]) -> Vec<u8>`: a `u16` big-endian length, then the payload. Panics if the payload is longer than `u16::MAX`.
  - `pub fn split_frame(buf: &[u8]) -> Option<(&[u8], usize)>`: one whole frame's payload and the bytes it used; `None` if incomplete.
  - `pub const TUNNEL_IDLE_SECS: u64 = 30`.

- [ ] **Step 1: Write the failing tests** `frame_roundtrip` (frame of `b"abc"` is `[0,3,b'a',b'b',b'c']`; `split_frame` gives `(b"abc", 5)`), `split_frame_waits_for_whole_frame` (`[0,3,b'a']` → `None`, `[0]` → `None`), `two_frames_split_in_order`, `tunnel_open_roundtrip` (postcard encode/decode of both variants).
- [ ] **Step 2: Run** `cargo test -p featherdesk-proto relay` — Expected: FAIL (unresolved names).
- [ ] **Step 3: Implement** the items above in `relay.rs`; export them from `lib.rs`.
- [ ] **Step 4: Run** `cargo test -p featherdesk-proto` — Expected: PASS.
- [ ] **Step 5: Commit** `feat(proto): TCP tunnel frames and open message`.

### Task 2: `TunnelSocket` and tunnelled peers (`net`)

**Files:**
- Create: `crates/net/src/tunnel.rs`
- Modify: `crates/net/src/peer.rs`, `crates/net/src/signal.rs`, `crates/net/src/lib.rs`, `crates/net/Cargo.toml`
- Test: `crates/net/tests/tunnel.rs`, unit tests in `tunnel.rs`

**Interfaces:**
- Consumes: Task 1 `TunnelOpen`, `tunnel_frame`, `split_frame`.
- Produces:
  - `pub const TCP_ALPN: &[u8] = b"featherdesk-tcp/1"`.
  - `pub const UDP_WAIT: Duration = 3 s`, `pub const TUNNEL_WAIT: Duration = 5 s` (TCP connect + TLS + open frame).
  - `pub struct TunnelAcceptor`: `new(id: &Identity) -> Result<TunnelAcceptor, NetError>` and `async fn accept(&self, tcp: tokio::net::TcpStream) -> Result<(TunnelOpen, TunnelRead, TunnelWrite), NetError>`. `accept` runs the TLS handshake and reads the open frame within `TUNNEL_WAIT`.
  - `pub struct TunnelRead` with `async fn recv(&mut self) -> Result<Option<Vec<u8>>, NetError>` (`None` = clean EOF). `pub struct TunnelWrite` with `async fn send(&mut self, d: &[u8]) -> Result<(), NetError>`. Both own one half of the TLS stream (`tokio::io::split`).
  - `Peer::tunnel(server: SocketAddr, fp: Fingerprint, open: TunnelOpen) -> Result<Peer, NetError>` (async): a TCP connect to `server`, TLS with the pinned fingerprint and `TCP_ALPN`, the open frame, then an endpoint over a `TunnelSocket`.
  - `Peer::is_tunnel(&self) -> bool`. `punch` and `relay_bind` do nothing on a tunnel peer: `raw` becomes `Option<Arc<UdpSocket>>`.
  - `Peer::reach(server: SocketAddr, fp: Fingerprint, force_tcp: bool) -> Result<(Peer, SignalLink), NetError>` (async): a UDP `Peer::bind(0.0.0.0:0)` and `signal` within `UDP_WAIT`. On error or timeout it logs `"server not reachable over UDP, trying TCP"` and returns `Peer::tunnel(server, fp, Signal)` plus `signal`. With `force_tcp` it goes straight to TCP.
  - `SignalLink::is_tunnel(&self) -> bool`, set by `Peer::signal`.

`TunnelSocket` (private) implements `quinn::AsyncUdpSocket`:
- `try_send` copies the datagram into a bounded `mpsc` channel of `OUT_QUEUE = 64` datagrams. When the channel is **full or closed it drops the datagram and returns `Ok(())`**. It never returns `WouldBlock`, so the poller's `poll_writable` is always ready.
- `poll_recv` fills one buffer from the incoming channel. Its `RecvMeta` has `addr` = the `server` address it was opened to (so `SignalLink::remote_addr()` and `Session` see the server), `stride = len`, `ecn = None`, `dst_ip = None`.
- `local_addr()` is the TCP stream's local address.
- Two tokio tasks pump the frames: channel → `TunnelWrite`, and `TunnelRead` → incoming channel (bounded at 64, awaited). They end with the stream. After that, `poll_recv` stays pending, so QUIC ends the connection by its 10 s idle timeout.
- Make the socket's constructor generic over `AsyncRead + AsyncWrite + Send + Unpin + 'static`, so that unit tests can use `tokio::io::duplex`.

- [ ] **Step 1: Write the failing tests.**
  - Unit tests in `tunnel.rs`:
    - `full_queue_drops_instead_of_blocking`: a socket over `duplex(1024)` whose far end is never read. 1000 `try_send` calls of 1200 bytes all return `Ok` within 1 s.
    - `received_datagram_reports_server_address`.
  - Integration tests in `tests/tunnel.rs` (a test helper runs a `TcpListener` + `TunnelAcceptor` and pairs two accepted tunnels, copying frames both ways, i.e. a mini relay):
    - `tunnel_carries_datagrams_both_ways` (the acceptor sees `TunnelOpen::Relay { token }` with the sent token; a frame each way arrives intact).
    - `session_over_tunnels`: two `Peer::tunnel` peers paired by the helper. One calls `accept_sessions` + `accept_authorized`, the other `connect` + `authenticate`. `Message::RequestKeyframe` arrives, and a 200 KB `VideoFrame` arrives intact.
    - `tunnel_pins_server_fingerprint`: the wrong fingerprint gives `Err(NetError::FingerprintMismatch)`.
    - `dropped_tunnel_ends_session`: after a session is up, the helper drops both TCP streams. `recv()` on both sides returns `Err` or `Ok(None)` within 12 s.
    - `reach_with_force_tcp_uses_tunnel` and `reach_prefers_udp`: a `SignalListener` on UDP port P plus, on TCP port P, a helper that accepts a `Signal` tunnel and pipes it to P over a local UDP socket. `reach(.., false)` gives `!peer.is_tunnel()`; `reach(.., true)` gives `peer.is_tunnel() && link.is_tunnel()`. Both links complete Hello.
- [ ] **Step 2: Run** `cargo test -p featherdesk-net --test tunnel` — Expected: FAIL (unresolved `Peer::tunnel`, `TunnelAcceptor`).
- [ ] **Step 3: Implement** `tunnel.rs`, then the `Peer`/`SignalLink` changes. Add `tokio-rustls = { version = "0.26", default-features = false, features = ["ring"] }` and tokio feature `io-util`. The TLS server config uses the identity's certificate, TLS 1.3 only and `TCP_ALPN`. The client side reuses `verify::PinnedVerifier` and the existing mismatch flag, with server name `featherdesk`.
- [ ] **Step 4: Run** `cargo test -p featherdesk-net` — Expected: PASS (all earlier net tests too).
- [ ] **Step 5: Commit** `feat(net): QUIC through a TLS tunnel; UDP first, then TCP`.

### Task 3: Relay ends over TCP (`server::relay`)

**Files:**
- Modify: `crates/server/src/relay.rs`
- Test: unit tests in `relay.rs`

**Interfaces:**
- Produces:
  - `Relay::attach(&self, token: &[u8; 16]) -> Option<RelayEnd>`: makes this token's side a TCP end, replacing a UDP or older TCP end of that side. `None` for an unknown token.
  - `RelayEnd::forward(&self, d: &[u8])` (sync, never blocks). It sends `d` to the other side: by `try_send_to` on the UDP socket, or by `try_send` into the other TCP end's queue (`TCP_END_QUEUE = 64` datagrams). If the other side is full, unbound or gone, the datagram is dropped. It counts bytes and touches `last`, as UDP forwarding does.
  - `RelayEnd::recv(&mut self) -> Option<Vec<u8>>` (async): the next datagram for this end. `None` once the allocation is released or expired, or another tunnel took this side.
  - `Drop for RelayEnd`: unbinds its side, but only if it is still that end (compare a per-attach `conn` id).
  - `Usage` gains `pub tcp: bool`: some forwarded datagram used a TCP end.
- Internals: `Alloc.addrs` becomes `ends: [Option<End>; 2]` with `enum End { Udp(SocketAddr), Tcp { conn: u64, tx: mpsc::Sender<Vec<u8>> } }`. Only `End::Udp` entries go into `bound`. UDP datagrams from a bound address are routed to the other `End` of either kind.

- [ ] **Step 1: Write the failing tests.**
  - `udp_and_tcp_ends_are_bridged`: the client binds by UDP, the controller attaches. UDP `b"hi"` comes out of the end's `recv()`, `end.forward(b"yo")` reaches the UDP socket, and usage is `Usage { bytes: 4, relayed: true, tcp: true }`.
  - `two_tcp_ends_forward`.
  - `released_allocation_ends_tcp_end`: `recv()` gives `None` after `release`.
  - `dropped_end_unbinds_side`: datagrams from the other side go nowhere, and a new `attach` works.
  - `full_tcp_end_drops_not_blocks`: 500 forwards into an end nobody reads. Another allocation still forwards within 300 ms.
  - `attach_unknown_token_is_none`.
- [ ] **Step 2: Run** `cargo test -p featherdesk-server relay` — Expected: FAIL.
- [ ] **Step 3: Implement**; keep the 7 existing relay tests passing unchanged (only `Usage` literals gain `tcp: false`).
- [ ] **Step 4: Run** `cargo test -p featherdesk-server relay` — Expected: PASS.
- [ ] **Step 5: Commit** `feat(server): relay ends over TCP, bridged to UDP`.

### Task 4: TCP front: signal and relay tunnels (`server`)

**Files:**
- Create: `crates/server/src/tcp.rs`
- Modify: `crates/server/src/lib.rs`, `crates/server/src/config.rs`, `crates/server/src/main.rs`, `crates/server/src/rendezvous.rs`, `docs/dev/server.example.toml`
- Test: `crates/server/tests/tcp.rs`, `crates/server/tests/rendezvous.rs` (summary test), `config.rs` test

**Interfaces:**
- Consumes: Task 2 `TunnelAcceptor`, `TunnelRead/Write`, `Peer::tunnel`, `Peer::reach`; Task 3 `Relay::attach`, `RelayEnd`, `Usage::tcp`.
- Produces:
  - `#[derive(Clone, Default)] pub struct Tunnels`: shared map from proxy address (as the signal endpoint sees it) to the app's real TCP address. It provides `fn real(&self, seen: SocketAddr) -> Option<SocketAddr>`.
  - `pub struct TcpFront` with `async fn bind(addr: SocketAddr, id: &Identity, signal: SocketAddr, relay: Option<Relay>, tunnels: Tunnels) -> anyhow::Result<TcpFront>`, `fn local_addr(&self) -> SocketAddr`, and an accept loop spawned by `bind`. Each connection gets its own task:
    - It runs `acceptor.accept` (5 s limit; on failure log at debug and close).
    - `Signal`: a UDP socket bound to `(target_ip, 0)` and connected to the signal endpoint. `target_ip` is `signal.ip()`, or `127.0.0.1` when that is unspecified. The task records `proxy local addr → TCP peer addr` in `Tunnels` and pipes both ways. It ends on EOF/error, or after `TUNNEL_IDLE_SECS` without a datagram either way, and removes the `Tunnels` entry.
    - `Relay { token }`: `relay.attach(&token)`; with no relay or an unknown token, close. Then it pipes `TunnelRead → end.forward` and `end.recv() → TunnelWrite` until either ends.
  - `pub async fn serve_with(listener, gh, store, relay, tunnels: Tunnels)`. `serve_on(listener, gh, store, relay)` stays and calls it with `Tunnels::default()`.
  - Rendezvous: for a link whose `remote_addr()` is in `Tunnels`, the real address is used for `client_ip`. The observed address is **not** added as a candidate (`candidates(addrs, seen: Option<SocketAddr>)`).
  - `session_summary` with `usage.tcp` prints `"…: N s, tcp relay, X.X MB"`.
  - Config: `#[serde(default)] pub tcp_fallback: bool`; `main` binds `TcpFront` on `cfg.listen` (TCP) when it is true and prints `tcp on <addr>`. The example TOML gets `tcp_fallback = true` with a comment: same port number as `listen`, over TCP; use 443 in production.

- [ ] **Step 1: Write the failing tests** in `tests/tcp.rs`. Each test uses a server from `serve_with` and a `TcpFront` on the signal port number over TCP.
  - `signal_over_tcp_registers`: `Peer::tunnel(.., Signal)` + `signal` + `Register` gives a `Code`.
  - `reach_falls_back_to_tcp`: point `Peer::reach(addr, fp, false)` at a TCP front whose port has no UDP listener (`signal` = another UDP port). It returns a tunnel peer within `UDP_WAIT + 2 s`.
  - `tunnelled_app_sends_no_observed_candidate`: the client on TCP, the controller on UDP. Run the PAKE and Allow (reuse the rendezvous test helpers). The controller's `Allowed.addrs` is empty, and the client's `Punch.addrs` holds the controller's candidates.
  - `relay_tunnel_session_with_udp_side`: with a relay allocation, a UDP `Peer` binds the client token (`relay_bind`) and runs `accept_sessions` + `accept_authorized`. `Peer::tunnel(.., Relay { controller token })` runs `connect` + `authenticate`. A `Message` goes each way.
  - `garbage_on_tcp_port_is_closed`: write `b"GET / HTTP/1.1\r\n\r\n"`; the server closes within 5 s. A later `signal_over_tcp` connection still works.
  - `silent_tcp_connection_times_out`: a plain TCP connect that sends nothing is closed within `TUNNEL_WAIT + 1 s`.
  - `relay_tunnel_without_relay_is_closed`.
  - In `rendezvous.rs`, extend `summary_names_path_and_bytes` with the `tcp relay` line. In `config.rs`, the example parses `tcp_fallback == true` and a config without the key gives `false`.
- [ ] **Step 2: Run** `cargo test -p featherdesk-server --test tcp` — Expected: FAIL.
- [ ] **Step 3: Implement** `tcp.rs`, `serve_with`, the candidate/`client_ip` change, config and `main`.
- [ ] **Step 4: Run** `cargo test -p featherdesk-server` — Expected: PASS (all 21 rendezvous tests unchanged).
- [ ] **Step 5: Commit** `feat(server): TCP/TLS front for signal links and relay ends`.

### Task 5: Controller: UDP or TCP link, TCP relay as last path

**Files:**
- Modify: `crates/controller/src/connect.rs`, `crates/controller/src/login.rs`, `crates/controller/src/main.rs`
- Test: `crates/controller/src/connect.rs` tests

**Interfaces:**
- Consumes: Task 2 `Peer::reach`, `Peer::tunnel`, `Peer::is_tunnel`, `SignalLink::is_tunnel`; Task 4 `TcpFront`, `serve_with`.
- Produces:
  - `pub struct ServerAddr { pub addr: SocketAddr, pub fp: Fingerprint }`.
  - `establish(peer: &Peer, server: &ServerAddr, addrs, relay, client_fp, auth, force_relay, status) -> Result<(Session, Path)>`. It replaces the `server_ip` parameter; `Path` gains `TcpRelay`.
  - Order:
    1. If the peer is not a tunnel: direct race (unless `force_relay` or `addrs` is empty), then the UDP relay within `RELAY_WAIT`.
    2. Then, with a ticket: `status("Connecting through the server (TCP)…")`, `Peer::tunnel(server.addr, server.fp, Relay { token })`, then `connect(server.addr, client_fp)` + `authenticate` within `TCP_WAIT = 5 s`. On success log `"connected through the TCP relay"`.
    3. A tunnel peer goes straight to step 2.
    4. No ticket → the existing "offers no relay" error.
  - `own_candidates(link)` returns `[]` when `link.is_tunnel()`.
  - `login::ensure(peer, first: Option<SignalLink>, server, fp, tokens, ui)`. The resume attempt uses `first` when given, otherwise `peer.signal`.
  - `start_phase` gets its peer and first link from `Peer::reach(args.server, args.fingerprint, args.force_tcp)`. Later links (after logout) use `peer.signal`.
  - The controller takes `--force-tcp` (USAGE line: "carry everything over TCP, as when UDP is blocked").

- [ ] **Step 1: Write the failing tests** (in `connect.rs` tests):
  - `falls_back_to_tcp_relay_when_udp_relay_is_dead`: the ticket's port has no UDP relay, but the `TcpFront`'s relay does. The client binds its token by UDP to the real relay. The result is `Path::TcpRelay`.
  - `tunnel_peer_goes_straight_to_tcp_relay`: the controller peer from `Peer::tunnel(.., Signal)`, given direct `addrs` that would work. It returns `Path::TcpRelay` and makes no direct attempt (finishes in < `DIRECT_WAIT`).
  - `udp_client_tcp_controller_session`: the client uses a UDP peer bound to the relay, the controller a tunnel peer. A `Message` goes each way over the session.
  - `own_candidates_empty_on_tunnel`.
  - Update the existing `establish` calls to `&ServerAddr`.
- [ ] **Step 2: Run** `cargo test -p featherdesk-controller connect` — Expected: FAIL.
- [ ] **Step 3: Implement**; update `login.rs` tests for the new `ensure` signature.
- [ ] **Step 4: Run** `cargo test -p featherdesk-controller` — Expected: PASS.
- [ ] **Step 5: Commit** `feat(controller): TCP signal link and TCP relay as last path`.

### Task 6: Client: UDP or TCP link, TCP relay end after Allow

**Files:**
- Modify: `crates/client/src/main.rs`, `crates/client/src/reach.rs`, `crates/client/Cargo.toml` (dev-dependency `featherdesk-server` for one test)
- Test: `crates/client/src/reach.rs` tests

**Interfaces:**
- Consumes: Task 2 `Peer::reach`, `Peer::tunnel`, `SignalLink::is_tunnel`; Task 4 `TcpFront`.
- Produces:
  - Client `--force-tcp` flag, with the same USAGE wording as the controller.
  - `serve` gets `(peer, link)` from `Peer::reach(args.server, args.fingerprint, args.force_tcp)`. The `select!` with quit/Ctrl+C stays around it.
  - `session()` when `link.is_tunnel()`:
    - It sends `Answer { addrs: vec![] }` and does not call `accept_sessions` on the signal peer.
    - It then waits (same `select!` arms as `accept`, same `ACCEPT_TIMEOUT` overall) for `Punch` with a ticket and opens `reach::relay_tunnel(link, server_fp, ticket)`.
    - On that peer it calls `accept_sessions(identity)`, then the existing `accept(...)`, then `stop_sessions()`.
    - A `Punch` with no ticket ends as `End::NoShow` with the log `"no relay for a TCP-only client"`.
  - `pub async fn relay_tunnel(link: &SignalLink, server_fp: Fingerprint, ticket: RelayTicket) -> Result<Peer, NetError>` in `reach.rs`: `Peer::tunnel(link.remote_addr(), server_fp, TunnelOpen::Relay { token: ticket.token })`.

- [ ] **Step 1: Write the failing test** `relay_tunnel_accepts_controller_session` in `reach.rs`: a relay + `TcpFront`; the client peer from `relay_tunnel`; the controller connects over UDP through the relay. `accept_authorized` returns a session.
- [ ] **Step 2: Run** `cargo test -p featherdesk-client reach` — Expected: FAIL.
- [ ] **Step 3: Implement** `relay_tunnel`, the flag, `serve` and the tunnel branch of `session()`.
- [ ] **Step 4: Run** `cargo test -p featherdesk-client` — Expected: PASS.
- [ ] **Step 5: Commit** `feat(client): TCP signal link and TCP relay end`.

### Task 7: Bitrate follows dropped frames

**Files:**
- Create: `crates/client/src/rate.rs`
- Modify: `crates/platform/src/windows/encoder.rs`, `crates/client/src/pipeline.rs`, `crates/client/src/main.rs`
- Test: `crates/client/src/rate.rs`, `crates/platform/tests/win_encoder.rs`

**Interfaces:**
- Produces:
  - `MfEncoder::set_bitrate(&mut self, bps: u32) -> Result<(), PlatformError>`: `ICodecAPI::SetValue(CODECAPI_AVEncCommonMeanBitRate)`. It returns `Ok` without effect (and logs once) if the encoder has no `ICodecAPI`.
  - `Pipeline::encoder_mut(&mut self) -> &mut E`.
  - `pub struct RateControl` with `new(start: u32) -> RateControl` and `fn on_second(&mut self, sent: u32, dropped: u32) -> Option<u32>` (returns a new bitrate only when it changes).
  - Constants: `MAX_BPS = 4_000_000` (today's `BITRATE`), `MIN_BPS = 1_000_000`, cut ×0.7 when `dropped * 10 >= sent + dropped` (≥ 10 % dropped) and `dropped > 0`, raise ×1.1 after 5 clean seconds in a row, clamped to `[MIN_BPS, MAX_BPS]`.
  - `capture_loop` counts `sent`/`dropped` (`TrySendError::Full`) and calls `on_second` once per second. It applies a change with `set_bitrate` and logs `"bitrate {} kbps"` at info.

- [ ] **Step 1: Write the failing tests.**
  - In `rate.rs`:
    - `drops_cut_bitrate`: `on_second(20, 10)` from 4 M gives `Some(2_800_000)`.
    - `floor_holds`: repeated cuts stop at 1 M, then `None`.
    - `five_clean_seconds_raise`: four clean seconds give `None`, the fifth gives `Some(…×1.1)`.
    - `few_drops_keep_rate`: `(95, 5)` gives `None`.
    - `never_above_max`.
  - In `win_encoder.rs`: `set_bitrate_keeps_encoding` sets 1 Mbps mid-stream; the next 30 frames still encode and at least one comes out.
- [ ] **Step 2: Run** `cargo test -p featherdesk-client rate` and `cargo test -p featherdesk-platform --test win_encoder set_bitrate` — Expected: FAIL.
- [ ] **Step 3: Implement**; wire into `capture_loop`.
- [ ] **Step 4: Run** `cargo test -p featherdesk-client -p featherdesk-platform` — Expected: PASS.
- [ ] **Step 5: Commit** `feat(client): lower bitrate when frames are dropped`.

### Task 8: TCP end to end on one PC, docs, memory

**Files:**
- Create: `scripts/e2e-tcp.ps1`
- Modify: `scripts/fd-common.ps1` (`tcp_fallback = true` in the server TOML; `Start-FdClient … [string[]]$Extra`), `README.md`, `docs/dev/nat-test.md`, `docs/dev/session-test.md`

- [ ] **Step 1: Write `e2e-tcp.ps1`.** It follows `e2e-relay.ps1` (3 s wait before Allow) and runs two rounds.
  - Round A: both apps with `--force-tcp`. Checks:
    - `"connected through the TCP relay"` in ctl log;
    - `"remote screen"`;
    - server log `session @fake-helper .* tcp relay, [\d.]+ MB` with MB > 0;
    - a new client code.
  - Round B: only the controller with `--force-tcp`, i.e. the bridge. Same checks.
- [ ] **Step 2: Run** `powershell -File scripts/e2e-tcp.ps1` — Expected: 8 PASS lines, exit 0. Also rerun `e2e-session.ps1` and `e2e-relay.ps1` — Expected: all PASS.
- [ ] **Step 3: Docs.**
  - `README.md`: Plan 5 status and how TCP fallback works; production ports UDP 443 + TCP 443 + relay UDP port.
  - `nat-test.md`: a section "UDP blocked". A Windows Firewall outbound rule blocking UDP for `featherdesk-client.exe` (admin PowerShell, `New-NetFirewallRule -Direction Outbound -Protocol UDP -Program … -Action Block`, removed afterwards). Expected client log `server not reachable over UDP, trying TCP` and controller `connected through the TCP relay`.
  - `session-test.md`: the e2e-tcp checks and a Plan 5 memory table.
- [ ] **Step 4: Measure** idle and during a TCP-relayed session (Release, the same method as Plan 4's table). Expected: within the Global Constraints targets. Record the client exe size (≤ 5 MB).
- [ ] **Step 5: Commit** `test: TCP relay end to end on one PC; docs`.
