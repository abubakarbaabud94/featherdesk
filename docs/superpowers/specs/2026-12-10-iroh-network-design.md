# featherdesk on iroh: a public server without a public IP

Status: draft, 2026-12-10 (privacy and login limits settled with the owner the same day). Extends `2026-12-07-featherdesk-design.md`; where the two
disagree about networking, this document wins.

## 1. Intent and why

The owner wants a featherdesk server that **anyone can use**, as the original design says,
but without paying for a VPS with a public IP. Their home internet is behind CGNAT
(traceroute 2026-12-09: `192.168.18.1` → `10.108.0.1`), so port forwarding cannot work, and
the current server needs a public `host:port` that both apps can reach.

[iroh](https://github.com/n0-computer/iroh) (Rust, MIT OR Apache-2.0, 1.x API) gives every
machine an ID (an Ed25519 public key) instead of an address. It hole-punches direct QUIC
connections and falls back to relays when that fails. Relays run over TLS on TCP, so they also
work where UDP is blocked, and they see only ciphertext. With iroh, the featherdesk server can
sit behind CGNAT on an ordinary machine, and both apps find it by its ID.

Success: the friend in another home double-clicks one small exe, reads out the code, clicks
**Allow**, and the owner sees their screen, with the server running on a machine at the owner's
home, no VPS and no port forwarding.

## 2. Goals

- The server, both apps and every session work with **no public IP anywhere**, through CGNAT on
  both sides.
- The server is addressed and pinned by one value: its iroh ID. It replaces today's
  `host:port` plus certificate fingerprint, both in `--server` and in the built-in server of a
  release build.
- Sessions go direct when hole punching works, through a relay otherwise, and through the
  relay's TLS-over-TCP when UDP is blocked. This replaces featherdesk's own punching, UDP relay
  and TCP 443 tunnel.
- Everything the server does today besides moving packets stays: GitHub login, session codes,
  the PAKE, Allow/Deny/Report, blocking, account-age and daily limits, the admin CLI.
- End-to-end encryption stays: the server and any relay cannot see the screen or input, and
  the server cannot put itself between the two apps (§6.3).
- Default relays are n0's free public relays. An operator can name their own iroh relays
  instead (§6.5).
- The lightness targets stay (§5).

## 3. Non-goals

- Choosing which machine hosts the public server. The server keeps building for Windows and
  Linux; where it runs is the operator's choice and changes nothing in the apps.
- Running our own iroh relay. Possible later with a VPS; this plan only makes it configurable.
- Talking to v0.1 apps or servers. This is a protocol break (v0.2).
- Keeping the old `host:port` mode alongside iroh (approach B, §4).
- n0's paid relay plans.

## 4. Approaches

| | Approach | Trade-off | Decision |
|---|---|---|---|
| **A** | iroh replaces the whole network layer: apps reach the server by its iroh ID, sessions run over iroh | Removes about 1,200 lines (punching, UDP relay, TCP tunnel); protocol break; relies on n0's relays unless an operator sets their own | **Chosen** (owner, 2026-12-10). v0.1 has no public server and no real users yet, so a clean break costs least now |
| B | iroh as a second mode next to `host:port` | Nothing breaks for VPS operators; two network paths to build and test forever, both in every exe | Rejected: no VPS operators exist yet |
| — | iroh only for sessions, server stays on a VPS | Doesn't remove the need for a public IP | Dropped |
| — | iroh only for reaching the server, sessions keep our relay | Our relay needs a public IP | Dropped |
| — | Tailscale (tsnet) embedded | 15–25 MB Go helper; a join key inside a public exe | Dropped earlier (2026-12-09) |

## 5. Constraints

- Resource targets from the main design, unchanged: client exe ≤ 5 MB; idle memory client
  ≤ 10 MB, controller ≤ 15 MB, server ≤ 15 MB (Task Manager "Memory", release build). These
  are the riskiest part of this change: iroh adds DNS lookup, relay client, path discovery and
  its own QUIC stack (`noq`). **The first task measures them** (§8), before any code is removed.
- iroh 1.x (1.6.0 on 2026-12-10), MSRV 1.91 (toolchain here: 1.100.1).
- Crypto stays on ring: iroh's default `tls-ring` feature. No aws-lc-rs (no C/CMake build chain).
  Turn off iroh features featherdesk does not need (for example `metrics`); which ones is the
  builder's call, guided by the size measurement.
- Tests and CI must not need the internet: automated tests use endpoints with relays disabled
  and direct loopback addresses (§9).
- Plain Win32 UI, no new GUI dependency; UI text changes only where §6.6 says so.
- No credentials, keys or databases in the repo. The server's secret key file is git-ignored,
  like the `.pem` today.
- n0's public relays are documented as "suitable for development and testing", rate-limited, with
  no uptime guarantee (docs.iroh.computer/concepts/relays, read 2026-12-10). The README and
  `self-host.md` say so, and say how to set your own relays.

## 6. Design

### 6.1 One endpoint per process

Each process (client, controller, server) runs one long-lived iroh `Endpoint`, built with
n0's preset (default relays and address lookup), for its link to the server. The controller
also uses it for sessions.

The client is the exception, to keep the friend's IP hidden (§6.3): besides its server-link
endpoint, it makes a **fresh session endpoint for every code** (a new random key each time the
code changes, as today's per-code certificate). The session endpoint:

- does not publish itself to address lookup;
- uses the same relays as the server-link endpoint;
- is dropped when its code is replaced or its session ends.

The client's server-link endpoint accepts nothing, and its ID is never sent to anyone but the
server.

ALPNs keep their meaning: `featherdesk-signal/2` for the app ↔ server link,
`featherdesk/2` for sessions. The client's session endpoint accepts only sessions; the server
accepts only signal links; the controller accepts nothing.

### 6.2 Reaching the server

- The server has a persistent iroh secret key in a file (`secret_key_file`, created on first
  start like the identity `.pem` today, which it replaces). On start it prints its ID.
- Apps connect to the server's ID alone; iroh's address lookup finds its relay and addresses.
  Pinning is built in: iroh's TLS proves the remote holds the key for that ID.
- `--server <id>` takes the ID (iroh's usual text form). The release build's built-in server
  becomes one value, `FEATHERDESK_SERVER=<id>`; `FEATHERDESK_SERVER_FINGERPRINT`,
  `--fingerprint` and `release.ps1 -Fingerprint` go away. `builtin::pick_pair` becomes a
  single pick; `valid_address` becomes "parses as an iroh ID".
- Reconnect, back-off and the "can't reach the server" states in both apps keep their current
  behaviour and text.

### 6.3 Sessions and the PAKE

The session flow in §6.1 of the main design stays, with these changes:

- **The friend's IP stays hidden until Allow** (owner, 2026-12-10). Today a wrong code or a
  Deny never reveals where the client is; that must stay true. So the client's session ID and
  address leave the client only after Allow, and the session endpoint is unreachable by
  lookup (§6.1).
- The SPAKE2 confirmation binds the **controller's iroh ID** and the **client's session ID**
  instead of the two certificate fingerprints, so a server that swaps either fails the PAKE.
  Before Allow, the client sends only a commitment to its session ID (for example a hash keyed
  by the PAKE key; exact form is the builder's call), not the ID itself. After Allow it sends
  the ID and address, and the controller checks them against the commitment.
- The controller's ID and address go to the client with the request (the controller has no
  privacy need here; it is the one dialing).
- Where signals carried candidate addresses (`addrs: Vec<SocketAddr>`) and relay tickets,
  they carry an iroh address (ID, relay URL, direct addresses), so a session does not depend
  on address lookup. The client's goes out only in the message that follows Allow. `Punch`
  and `RelayTicket` go away.
- After Allow, the controller connects to the client's ID on `featherdesk/2`. The client
  accepts a session connection only if its remote ID is the controller ID that the PAKE
  confirmed for this request, and only while that request is allowed; anything else is closed
  without a dialog. The session secret check (`accept_authorized`) stays.
- Path order, as iroh decides: direct UDP when hole punching works, else relay over UDP, else
  relay over TLS/TCP. featherdesk no longer chooses or times paths itself.
- Video backpressure stays: at most `MAX_FRAMES_IN_FLIGHT` (2) frame streams in flight, idle
  timeout 10 s, keep-alive 3 s, set through iroh's transport config. Exact setting names are
  the builder's call.
- The controller's title or status shows "direct" or "relay" for the current path, as the
  TCP/UDP relay states do today (exact text is the builder's call).

### 6.4 What is removed

The server's UDP relay (`relay.rs`), TCP front and tunnels (`tcp.rs`), the apps' punching and
tunnel code (`peer.rs` punching, `tunnel.rs`), raw datagram helpers in `proto`, and the config
keys `listen`, `relay_listen`, `tcp_fallback`, `tunnels_per_ip`, `max_tunnels`. Tests for them
go too. The e2e scripts for relay and TCP (`e2e-relay.ps1`, `e2e-tcp.ps1`) are replaced by one
that forces the relay path (§9).

### 6.5 Relays

- Default: n0's public relays (iroh's default relay mode).
- Server config: optional `relays = ["https://…", …]`. When set, the server uses only those.
- Apps: an optional build-time `FEATHERDESK_RELAYS` (comma-separated URLs), passed by
  `release.ps1 -Relays`. When set, the apps use only those. Unset means n0's relays.
- No relay authentication in this plan.

### 6.6 Abuse limits and logs

The server no longer carries session traffic, so it can no longer count relay minutes or bytes.

- `relay_minutes_per_day` is removed. n0's relays rate-limit their own traffic.
- `requests_per_day`, `min_account_age_days`, blocking and Report stay as they are.
- `logins_per_ip_per_hour` cannot work: the server sees an app's IP only on a direct path,
  and iroh IDs are free to make. It becomes two limits on starting a GitHub login:
  `logins_per_id_per_hour` (default 5) and `logins_per_hour` (default 300, whole server).
  Resuming a saved login is not counted. One script making new IDs can still use up the
  server-wide limit; that is accepted for now and written in `self-host.md`.
  *(Designer's call; see §10.)*
- Reports no longer need an IP: the `reports.reporter_ip` column becomes optional (the
  reporter's iroh ID is stored instead).
- The server log keeps who, when and Allow/Deny/Report. It loses path and bytes; the
  controller logs its own path and duration locally. *(Designer's call.)*

### 6.7 Docs and release

- README (both languages) and `self-host.md`: no public IP or ports needed; the server prints
  its ID; build apps with `release.ps1 -Server <id>`; n0 relays are for modest use, how to set
  your own.
- `docs/dev/server.example.toml` updated to the new keys.
- Version 0.2.0. The GitHub release is a separate step that needs the owner's go-ahead.

## 7. Anti-goals

- A server or relay that can read screen content or inject input.
- A path to a session without Allow, or without the PAKE.
- The friend having to install anything, sign up, or configure a network.
- Getting heavy: if iroh breaks the size or memory targets and trimming features cannot fix it,
  stop and decide with the owner (§8). Do not raise the targets silently.

## 8. Order of work

1. **Measure first.** A small spike: client and controller built with iroh (endpoint up,
   connected to a relay, idle; the client with both its endpoints). Record exe sizes and idle memory with `measure-mem.ps1`.
   - Within targets: go on.
   - Over: try trimming iroh features; if still over, stop and bring the numbers to the owner.
2. Server on iroh: signal link, key file, printed ID, new config keys and limits.
3. Apps on iroh: reaching the server by ID, built-in server as one value.
4. Sessions on iroh: PAKE bound to iroh IDs, address exchange, accept rule, transport settings,
   path shown in the controller.
5. Remove the old relay, punching and tunnel code; update scripts, docs, release script, CI.

The builder may split or merge these in the plan.

## 9. Testing

- Unit and integration tests run offline: endpoints with relays disabled, connecting by direct
  loopback addresses. Hidden test-only flags in the exes (like today's `--force-relay`) may
  switch relays off or point them at a local relay.
- A test pins the privacy rule: before Allow (wrong code, Deny, cancelled request) nothing the
  client sends contains its session ID or any of its addresses.
- The relay path is tested offline too, with a relay running locally if iroh's crates provide a
  test relay; if they don't, a manual check is documented instead. Builder's call.
- e2e scripts (`e2e-session`, `e2e-input`, `e2e-admin`) keep passing on one machine; a new
  `e2e-relay` forces sessions through a local relay if one is available.
- CI keeps running everything that needs no GPU, desktop or internet.
- By hand: the friend test. Server on the owner's PC, client on a PC in another home, both
  behind NAT, through n0's relays. Write down direct or relay, and how it felt.
- Memory and size: `mem-check.ps1` rows for idle and session, before and after.

## 10. Calls made by the designer (check these)

- `logins_per_ip_per_hour` → `logins_per_id_per_hour` (5) plus `logins_per_hour` (300,
  whole server).
- Reports store the reporter's iroh ID; the IP column becomes optional.
- Server log drops path and bytes.
- Relay list for apps is fixed at build time, not a runtime setting.
- The size and memory spike comes first and can stop the plan.

## 11. Left to the builder

- Module layout inside `featherdesk-net`, and whether it keeps wrapper types over iroh's.
- Exact iroh features, transport setting names and how address lookup is configured beyond
  the n0 preset.
- How the iroh address is encoded inside signals (iroh's own serialization or ours).
- The text form of the ID shown to operators, as long as `--server` accepts what the server
  prints.
- Whether a local test relay is used, and how.
