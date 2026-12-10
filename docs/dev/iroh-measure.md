# iroh: size and memory against the targets (Plan 8, Task 1)

Measured 2026-12-10 on the owner's laptop (Windows 11), release builds, Task Manager
"Memory" (private working set, `scripts/mem-check.ps1`).

Targets: client exe ≤ 5,120 KB; idle client ≤ 10 MB, controller ≤ 15 MB, server ≤ 15 MB;
in a 1080p session client ≤ 90 MB, controller ≤ 80 MB.

## Baseline (v0.1, quinn, no iroh)

| | Size | Idle | Session |
|---|---|---|---|
| client | 2,677 KB | 2.5 MB | 85.8 MB |
| controller | 2,435 KB | 2.5 MB | 75.2 MB |
| server | 5,306 KB | 1.4 MB | — |

## Spike: iroh added next to quinn

`iroh = { version = "1.6", default-features = false, features = ["tls-ring"] }` (no
`metrics`, no `portmapper`). Each app starts n0-preset endpoints at launch and keeps them:
the client two (server link, plus a session endpoint without address lookup, the worst case),
the controller one. All came online through n0's relay (`aps1-1.relay.n0.iroh.link`,
Singapore) within 10 s.

| Build | client exe | controller exe |
|---|---|---|
| `opt-level = 3` (today's profile) | 7,631 KB | 7,502 KB |
| `opt-level = "s"` (everything) | 5,440 KB | 5,360 KB |
| `opt-level = "z"` (everything) | 4,995 KB | 4,920 KB |
| `opt-level = "z"` for dependencies only, 3 for featherdesk's crates | 5,550 KB | 5,427 KB |

Memory (spike, `opt-level = 3`, 30 s per row):

| | Idle | Session |
|---|---|---|
| client (two endpoints) | 5.3 MB | 90.1 MB (over by 0.1) |
| controller (one endpoint) | 4.1 MB | 76.3 MB |
| server (no iroh yet) | 1.4 MB | — |

The session rows carry iroh's endpoints *on top of* the quinn session; after Plan 8 the
session runs over iroh instead, the client runs one endpoint while idle and its session
endpoint only during a session.

## Decision

**Go**, with the whole release profile at `opt-level = "z"` (Plan 8 sets it in
`Cargo.toml` together with the iroh dependency). Shrinking only the dependencies is not enough
(5,550 KB): with LTO, featherdesk's own code at level 3 pulls inlined dependency code back in.

- Size: 4,995 KB at `"z"` with quinn, rustls-on-quinn and rcgen still linked; Plan 8 removes
  those, so the final client should land below that. Task 7 measures the real number.
- Idle memory is well inside the targets (client 5.3 MB with two endpoints).
- The client's session row is the tight one (90.1 MB in the spike, with extra endpoints on top
  of quinn). `"z"` may also cost CPU in the session. Task 7's mem-check and a look at the video
  decide; if the session row is over, Plan 8 stops there and the numbers go to the owner.
- iroh features: `default-features = false, features = ["tls-ring"]` (no `metrics`, no
  `portmapper`). Without `portmapper` iroh does not ask the router for a port (UPnP/NAT-PMP);
  hole punching and relays still work.

## After (Plan 8, Task 7, 2026-12-10)

Same PC and method. Sizes from `scripts\release.ps1 -Server <test id>` (n0's relays):

| | Size |
|---|---|
| `featherdesk-client.exe` | 4,717 KB (target ≤ 5,120 KB) |
| `featherdesk.exe` | 4,676 KB |
| `featherdesk-server.exe` | 5,792 KB |

Memory (`scripts\mem-check.ps1`, offline on loopback, session direct, 1728×1080):

| | Measured | Target |
|---|---|---|
| server idle | 2.6 MB | 15 MB |
| client idle (code shown) | 3.0 MB | 10 MB |
| controller idle (start window) | 3.3 MB | 15 MB |
| client in a session | 87.4 MB | 90 MB |
| controller in a session | 76.5 MB | 80 MB |

With relays on (`mem-check.ps1 -Relay`: a local dev relay that the server and both apps
use, so every endpoint holds a relay connection as shipped; the session itself still goes
direct on loopback):

| | Measured | Target |
|---|---|---|
| server idle | 2.8 MB | 15 MB |
| client idle (code shown) | 3.6 MB | 10 MB |
| controller idle (start window) | 3.7 MB | 15 MB |
| client in a session | 86.8 MB | 90 MB |
| controller in a session | 71.1 MB | 80 MB |

Every row is within its target, so Plan 8 ships. The client session row is still the tight
one (2.6 MB of headroom); most of it is the GPU encoder, as before iroh.
