# featherdesk — design

Date: 2026-12-07
Status: draft, awaiting owner approval
Owner: abubakarbaabud94 (GitHub)

## 1. What it is and why

featherdesk is an open-source **attended remote desktop** for Windows, written in Rust.
A helper ("controller") sees and controls the screen of someone who asked for help
("client": a friend, a family computer in another city, a customer anywhere in the world).

Why build it when RustDesk exists: RustDesk 1.5.4 (portable) was measured on the owner's
laptop on 2026-12-07 at ~126 MB RAM (Task Manager, private working set), 155 MB private
bytes, 100 threads, 80 MB extracted on disk, idle with no session. Most of that weight
comes from its Flutter UI and a large feature set, not from Rust. The owner values very
light software (their previous Rust tray app runs at ~0.5 MB). featherdesk keeps only
the core: see the screen, move the mouse, type. Because the controller drives the
screen, it can run any command on the client (e.g. via CMD), which covers the owner's
original "run any command" requirement.

Success = a non-technical friend runs one small exe, clicks **Allow**, and the owner is
looking at and controlling their screen within seconds, with both apps staying far
lighter than RustDesk.

## 2. Goals

- Attended remote control on Windows 10/11: view screen + mouse + keyboard.
- Client side: one portable exe, no install, no admin rights, no Windows service.
- Every session requires an explicit **Allow** click on the client. No exceptions.
- Controller logs in with GitHub. Anyone with a GitHub account may use the public server.
- Direct peer-to-peer connection first; relay through the server only as fallback.
- Works on networks that block UDP: a **TCP/TLS relay on port 443** is part of v1
  (owner's decision, 2026-12-07).
- End-to-end encrypted: the server (even when relaying) cannot see the screen or input.
- Self-hostable server: one binary + one config file, documented.
- Open source, English README/docs, dual license MIT OR Apache-2.0.

### Resource targets (Task Manager "Memory" column, Release build)

| Process | Idle | During a 1080p session |
|---|---|---|
| client | ≤ 10 MB | ≤ 90 MB |
| controller | ≤ 15 MB | ≤ 80 MB |
| server (idle, few users) | ≤ 15 MB | — |

These are targets to measure against, not promises. Exe size target: client ≤ 5 MB.

Revised 2026-12-08 from 40 / 60 MB after measuring Plan 1: the D3D11 device
alone costs ~27 MB and the Intel hardware H.264 encoder ~45 MB, so the GPU
path cannot reach 40 MB (breakdown in `docs/dev/loopback-test.md`). Idle
targets stay: GPU objects exist only while a session runs. A CPU-only
low-memory mode (GDI capture + small software encoder) could reach ~40 MB at
the cost of CPU time; it is a possible later plan, not v1.

## 3. Non-goals (v1)

- Unattended access (no "Allow" click), Windows service, install-to-startup.
- macOS / Linux / Android / browser controller. These come later as ports developed on
  their own branches and merged into `main` when done; v1 code must keep platform code
  behind traits so ports only add implementations.
- File transfer, audio, chat, remote printing, session recording, address book.
- Multi-monitor beyond "pick which monitor to view" (one at a time).
- Clipboard sync (candidate for v1.1).
- Controlling the UAC secure desktop. When the client triggers "Run as administrator",
  the client user clicks the UAC prompt themselves. Documented limitation.

## 4. Anti-goals (failure even if it "works")

- Getting heavy: no Flutter, Electron, webview, Qt, or GUI framework. Plain Win32 only.
- Any path to a session without the client clicking Allow.
- A server that can read screen content or inject input.
- Being an easy tool for "tech support" scammers (see §7 safeguards).
- Credentials, tokens, or user data committed to the repository.

## 5. Approaches considered

| | Approach | Trade-off | Decision |
|---|---|---|---|
| **A** | Native Rust on both sides: DXGI capture → Media Foundation H.264 (hardware) → QUIC; Rust server | Lightest by far; most code to write ourselves | **Chosen** (owner, 2026-12-07) — lightness is the reason the project exists |
| B | Rust client + browser controller over WebRTC | Controller works anywhere (Mac, phone) with no install; browser is heavy, WebRTC crates are big | Rejected for v1; may be added later as an extra controller using the same server |
| C | Fork RustDesk and strip it | Huge codebase bound to Flutter; AGPL ties the project | Rejected |

## 6. Architecture

```
featherdesk/
├─ crates/
│  ├─ proto/       shared message types, framing, versioning, code format
│  ├─ client/      featherdesk-client.exe — person being helped
│  ├─ controller/  featherdesk.exe — helper (GitHub login, view/control)
│  └─ server/      featherdesk-server — auth, rendezvous, relay, limits
├─ docs/           design, self-hosting guide, protocol notes
├─ LICENSE-MIT, LICENSE-APACHE, README.md
```

One Cargo workspace. `client` and `controller` are separate exes so the client stays tiny
(the client has no decoder, no GitHub login code).

### 6.1 Session flow

1. Client starts → connects to server → gets a **session code** shown as `123 456 789`
   plus a 4-character secret, e.g. `123 456 789 · K7QX` (format is the builder's call;
   the secret part never leaves the client and controller — the server only sees the ID).
2. Client user tells the helper the full code (phone, WhatsApp).
3. Controller (already logged in with GitHub) enters the code. Controller and client
   first run the PAKE (keyed by the secret part) through the server. **Only if the PAKE
   succeeds** does the client show a request, with the controller's GitHub login,
   display name, avatar, and account age (relayed by the server). A wrong secret never
   pops a dialog on the client. After a failed attempt or an ended session the client
   rotates its code. *(Builder's-check answer; designer's call.)*
4. Client shows the request: avatar + `@login`, warning text, **Allow** / **Deny** /
   **Report**. Nothing happens until Allow.
5. On Allow: server exchanges candidate addresses; both sides attempt UDP hole punching.
   If no direct path in ~3 s, both connect via the server's UDP relay. If UDP is
   blocked or unusable on either side, both connect via the server's **TCP/TLS relay
   on port 443**. Order: direct UDP → UDP relay → TCP 443 relay.
   Over TCP, QUIC cannot be used as-is: the session layer sits behind a transport trait,
   and on the TCP path the peers run an end-to-end TLS 1.3 (or Noise) channel inside the
   relayed byte pipe, authenticated by the same PAKE key, so the relay still sees only
   ciphertext. Video over TCP must avoid head-of-line lag: sender drops stale frames when
   the send buffer backs up and lowers bitrate. Details are the builder's call.
6. Controller and client run a **QUIC** connection end-to-end over whichever path
   (the relay forwards opaque UDP datagrams). Peer authentication: the key from the
   step-3 PAKE (e.g. SPAKE2) binds both QUIC certificate fingerprints, so the server
   cannot man-in-the-middle the session.
   A browser controller (approach B) is not designed for: v1 is QUIC-only and a later
   browser controller may need a protocol break. *(Designer's call.)*
7. While a session is active, the client shows an always-on-top banner
   "`@login` is viewing your screen — [Stop]". Closing the client ends everything.

### 6.2 Client (Windows)

- Win32 window (windows-rs). Tiny UI: code, status, request dialog, session banner.
- Capture: DXGI Desktop Duplication (GPU texture, dirty rects). Windows Graphics
  Capture as fallback is the builder's call.
- Encode: Media Foundation H.264 hardware MFT (Intel QSV / NVENC / AMF via MF), with
  the Microsoft software H.264 MFT as fallback. Low-latency: no B-frames, short GOP or
  intra-refresh, bitrate adapted to measured bandwidth. Keep frames on the GPU
  (D3D11 texture → encoder) where possible.
- Input injection: `SendInput` for mouse and keyboard, coordinates normalized to the
  captured monitor.
- **Admin windows:** a non-elevated client cannot inject input into elevated windows
  (UIPI). v1 adds a **"Restart as administrator"** button on the client: the client user
  clicks it, approves UAC, and the client relaunches elevated, keeping or re-showing the
  session code. Without it, elevated windows are view-only (documented). uiAccess via a
  signed manifest is deferred with code signing. *(Owner delegated; designer's call.)*
- No files written except an optional log in `%TEMP%`. No registry, no autostart.
- UI language: English and Indonesian, chosen from the Windows display language
  (builder's call on how; keep it to a static string table).

### 6.3 Controller (Windows)

- Win32 window showing the remote screen; D3D11 swapchain rendering of frames decoded
  by Media Foundation H.264 decoder (DXVA hardware).
- Captures local mouse/keyboard while the window is focused and sends them.
  Special keys: send Ctrl+Alt+Del is impossible without a service (documented);
  Win key / Alt+Tab passthrough via a toggle.
- GitHub login: **OAuth Device Flow** (no client secret in the app, no localhost
  redirect). The controller sends the GitHub token to the featherdesk server once;
  the server returns its own session token. GitHub token is not stored; the
  featherdesk token is stored in the user's profile (Windows Credential Manager or
  DPAPI-protected file — builder's call).
- Server URL configurable; default = the owner's public server (URL TBD at deploy time).

### 6.4 Server

- Rust, tokio. HTTPS API (axum or similar) for login/session tokens/reports; a UDP
  socket (or QUIC) for rendezvous signalling and UDP relay, and a TCP/TLS listener on
  port 443 for the TCP relay (and signalling when UDP is blocked). The HTTPS API and
  the TCP relay may share port 443 (builder's call).
- Login: verifies a GitHub token via `GET https://api.github.com/user`, records
  GitHub numeric id, login, created_at, avatar URL. Issues its own token.
- Storage: SQLite (users, blocks, reports, daily usage). One file.
- Config: one TOML file (bind addresses, GitHub OAuth client id, limits, admin
  GitHub logins). Secrets (if any) from environment variables, never committed.
- Self-host guide in `docs/`. Docker image optional, later.
- Hosting the public instance: a VPS with UDP (from ~Rp 80k/month). Choice deferred
  until the apps work locally; during development the server runs on the owner's laptop.

## 7. Abuse safeguards (public server)

All limits configurable in the server TOML; defaults are the builder's call within these:

- Reject GitHub accounts younger than N days (default 30).
- Per-account limits on sessions per day and relay minutes per day (direct P2P sessions
  cost the server almost nothing and may be limited more loosely).
- Client request dialog always shows the controller's avatar, `@login`, account age,
  and "Don't allow people you don't know."
- **Report** button on the client (in the request dialog and the session banner) sends
  a report to the server; admins (configured GitHub logins) can block a GitHub id.
  Blocked ids cannot log in. Admin interface v1: a CLI subcommand on the server binary.
- Server logs metadata only (who, when, duration, direct/relay, bytes) — never content.

## 8. Security notes

- No path to control without Allow; Allow is per session, never remembered.
- End-to-end encryption between client and controller (QUIC + PAKE-bound identity).
- No credentials in repo; `.gitignore` covers configs, `.env`, databases, logs.
- Unsigned exes will trigger SmartScreen and possibly antivirus false positives (remote
  tools are often flagged). Code signing is a later decision; README explains it.

## 9. Testing

- `proto`: unit tests (framing, code format, version negotiation).
- `server`: integration tests with a fake GitHub API.
- End-to-end: client + controller + server all on one machine (loopback), then two
  machines (owner + a friend) for NAT traversal and relay.
- Resource check: script that records Task Manager-equivalent memory for each process
  idle and during a session, compared against §2 targets.

## 10. Repository and process

- Local: `C:\Users\abuba\Projects\featherdesk`. Remote: `github.com/abubakarbaabud94/featherdesk`
  (public). Nothing is pushed until the owner explicitly says so.
- `main` = Windows. Platform ports on their own branches, merged when done.

## 11. Left to the builder

Crate choices (windows-rs vs winapi, quinn, spake2 variant), exact wire format, code
format, bitrate/frame-rate control algorithm, hole-punching details, relay protocol,
logging, how UI strings are localized, CI setup, milestone order (suggested:
loopback screen view → input → server + GitHub login → NAT traversal → UDP relay →
TCP 443 relay →
safeguards → polish).
