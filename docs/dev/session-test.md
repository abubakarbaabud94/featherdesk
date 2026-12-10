# Session test (server, session code, Allow; on iroh since Plan 8)

## Automated, on one PC

```powershell
.\scripts\e2e-session.ps1   # 8 checks, PASS/FAIL each
.\scripts\e2e-input.ps1     # "hi" typed and Shift released, now through the server
.\scripts\e2e-relay.ps1     # Plan 8: a session through a local iroh relay (4 checks)
.\scripts\e2e-admin.ps1     # Plan 6: the log, reports and blocks via the admin CLI (4 checks)
.\scripts\mem-check.ps1     # Plan 7: every process against the memory targets (5 rows)
.\scripts\release.ps1 -Server <server id>   # dist\ zip
```

`mem-check.ps1` measures, 15 s each with `measure-mem.ps1`: the server, the client and
the controller idle (code shown, start window signed in), then the client and the
controller during a session. It prints PASS/FAIL against the design's targets.

`e2e-admin.ps1` checks:

1. after an allowed session, `sessions fake-helper` lists an `allowed` row;
2. after a request the client answers with **Report**, `reports` lists
   `@fake-helper (id …): 1 report(s)`;
3. after `block fake-helper`, a controller with no saved login is refused ("blocked on
   this server" in its log) and the client shows no request within 5 s;
4. after `unblock fake-helper`, a controller signs in again.

`e2e-relay.ps1` starts a local relay (`cargo run -p featherdesk-net --example
dev-relay`, plain HTTP on loopback), sets the server and both apps to use it
(`relays = [...]`, `--relay <url>`) and runs the controller with `--force-relay`, so
the session can only go through the relay. It checks:

1. the controller logs `connected (relay)`;
2. the session runs (`remote screen`);
3. after the window closes, the controller logs `session ended: <n> s, relay`;
4. the client shows a new code afterwards.

The other scripts run offline with `--no-relay` (no relays, no address lookup) and go
direct on loopback (`connected (direct)`). NAT traversal between two real networks is
checked by hand (below, "Friend test").

Both build `featherdesk-server` with `--features fake-github` into `target\fake-github`
(so it never replaces a real release build) and run it on loopback with no relays
(`bind = "127.0.0.1:0"`, `relays = []`, `address_lookup = false`); the apps get
`--server <id>@127.0.0.1:<port>` from its startup output. With that
feature every controller is logged in at once as `@fake-helper`; never run such a build
in public. The controller runs with `APPDATA` pointing into the log folder, so the fake
login never touches your own.

`e2e-session.ps1` checks:

1. no session before Allow (3 s after the request appears);
2. the request dialog names `@fake-helper`;
3. Allow starts the session (`remote screen` in the controller log);
4. Deny is reported to the controller ("They said no.");
5. no session after Deny;
6. a wrong secret part shows no dialog on the client;
7. the controller says "Wrong code";
8. the client shows a new code (new ID).

The client writes its code to the log only at debug level (`RUST_LOG=featherdesk_client=debug`);
the scripts read it from there.

## Memory and size

Private working set (Task Manager's "Memory"), idle, measured with
`scripts\measure-mem.ps1 -Name <process> -Seconds 15` on 2026-12-08 (release build,
Windows 11, one PC):

| Process | State | Measured | Limit |
|---|---|---|---|
| `featherdesk-server` | one client registered, one controller signed in | 1.2 MB | 15 MB |
| `featherdesk-client` | code shown | 2.3 MB | 10 MB |
| `featherdesk` | start window, signed in | 2.3 MB | 15 MB |

Plan 4, 2026-12-08, same PC and method (server with the relay bound; the session is
1728×1080 through the relay with `--force-relay`, 15 s):

| Process | State | Measured | Limit |
|---|---|---|---|
| `featherdesk-server` | idle, relay bound | 1.3 MB | 15 MB |
| `featherdesk-server` | relaying a session (49 MB in 97 s) | 1.3–1.4 MB | — |
| `featherdesk-client` | code shown | 2.3 MB | 10 MB |
| `featherdesk-client` | in a relayed session | 85.8 MB | 90 MB |
| `featherdesk` | start window, signed in | 2.4 MB | 15 MB |
| `featherdesk` | in a relayed session | 71.4 MB | 80 MB |

Plan 5, 2026-12-09, same PC and method (server with `tcp_fallback = true`; both apps
with `--force-tcp`, so the session is 1728×1080 through the TCP relay, 15 s):

| Process | State | Measured | Limit |
|---|---|---|---|
| `featherdesk-server` | idle, relay and TCP bound | 1.3 MB | 15 MB |
| `featherdesk-server` | relaying a TCP session (17.9 MB in 36 s) | 1.6–1.8 MB | — |
| `featherdesk-client` | code shown, over TCP | 2.2 MB | 10 MB |
| `featherdesk-client` | in a TCP-relayed session | 85.1 MB | 90 MB |
| `featherdesk` | in a TCP-relayed session | 73.9 MB | 80 MB |

Plan 6, 2026-12-09, same PC and method (server with `tcp_fallback = true` and the default
`[limits]`; the session is `e2e-tcp.ps1`):

| Process | State | Measured | Limit |
|---|---|---|---|
| `featherdesk-server` | idle, relay and TCP bound | 1.1 MB | 15 MB |
| `featherdesk-server` | relaying a TCP session | 1.5–1.6 MB | — |

Plan 7, 2026-12-09, same PC (one 1920×1200 monitor, captured at 1728×1080), measured by
`scripts\mem-check.ps1` with release builds that have no console window:

| Process | State | Measured | Target |
|---|---|---|---|
| `featherdesk-server` | idle, one client and one controller | 1.3 MB | 15 MB |
| `featherdesk-client` | code shown | 2.2 MB | 10 MB |
| `featherdesk` | start window, signed in | 2.3 MB | 15 MB |
| `featherdesk-client` | in a session | 86.0 MB | 90 MB |
| `featherdesk` | in a session | 69.4 MB | 80 MB |

Plan 7 exe sizes (`scripts\release.ps1`, server built in): `featherdesk-client.exe`
2,620 KB (target ≤ 5 MB), `featherdesk.exe` 2,383 KB, `featherdesk-server.exe` 5,306 KB.

Plan 5 exe sizes: `featherdesk-client.exe` 2,478 KB, `featherdesk.exe` 2,281 KB,
`featherdesk-server.exe` 5,222 KB (real GitHub; 4,092 KB built with `fake-github`).

Plan 4 exe sizes: `featherdesk-client.exe` 2,382 KB, `featherdesk.exe` 2,188 KB,
`featherdesk-server.exe` (fake-github) 3,993 KB.

Plan 3 release exe sizes: `featherdesk-server.exe` 5,069 KB (real GitHub; 3,933 KB built with
`fake-github`), `featherdesk-client.exe` 2,359 KB, `featherdesk.exe` 2,166 KB.

## By hand

These need a person (and for the first one, the owner's GitHub OAuth app):

1. **Real GitHub login.** Register an OAuth app with Device Flow enabled, put its client
   id in `featherdesk-server.toml`, start the server built without `fake-github`. Start
   the controller: it shows a GitHub code and **Open github.com/login/device**. Enter the
   code there; the window says "Signed in as @you". Close and start it again: no new
   login. `featherdesk.exe --logout`, start again: the device code comes back.
2. **Allow / Deny / Report by hand.** On the client, read the request: avatar, `@login
   (Name)`, account age, "Don't allow people you don't know." **Deny** is the default
   button (Enter denies); closing the dialog or Esc also denies. **Report** closes it,
   the controller hears "They said no.", and the server's `reports` table gains a row.
3. **Banner.** During a session the client window says "@login is viewing your screen".
   **Stop** ends the session on both sides and the client exits; **Report** ends it, the
   client shows a new code, and the report is stored.
4. **Wrong code.** Type the right ID with a wrong last four characters: the client shows
   no dialog, its code changes, the controller says "Wrong code — check it with them."
5. **Restart as administrator.** While waiting, press it and approve UAC: the elevated
   copy shows a new code. During a session: the controller says "They restarted as
   administrator — ask for the new code." and closes.
6. **Server gone.** Stop the server while the client waits: "Can't reach the server,
   retrying…"; start it again: a new code within about 8 s.
7. **Monitor picker** (needs two monitors). During a session, open the controller's
   window menu (the icon at the top left): it lists "Monitor 1: …×… (main)" and
   "Monitor 2: …", with a check on the one shown. Pick Monitor 2: within 2 s the view
   shows it, the window keeps its aspect ratio, a click lands on monitor 2 and the check
   moves. Pick Monitor 1 to come back. With one monitor the menu lists none. *Not yet
   done: the development PC has one monitor.*
8. **Double-click.** Double-click a `featherdesk-client.exe` built without a server
   (`cargo build --release`): no console window, and a message box says the copy has no
   server set. One from `scripts\release.ps1` shows a code straight away.
9. **Indonesian.** Start the client with `FEATHERDESK_LANG=id`: the code window, the
   request dialog and the session banner are in Indonesian, with no text cut off.
10. **Friend test (two homes).** Both PCs in different homes, both behind NAT (CGNAT
    is fine), the server on a third machine or on one of the two, all with the default
    relays (n0's). Build the apps with `release.ps1 -Server <id>` and hand the client
    to the other person. Check: the client shows a code by double-click; the request,
    Allow, the screen and input work; the controller's title says "(through a relay)"
    only when the path is a relay. Write down which path it took (`connected (direct)`
    or `connected (relay)` in the controller's log, and `session ended: <n> s, <path>`)
    and the date, here.
