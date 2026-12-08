# Session test (Plan 3: server, session code, Allow)

## Automated, on one PC

```powershell
.\scripts\e2e-session.ps1   # 8 checks, PASS/FAIL each
.\scripts\e2e-input.ps1     # "hi" typed and Shift released, now through the server
```

Both build `featherdesk-server` with `--features fake-github` into `target\fake-github`
(so it never replaces a real release build) and run it on `127.0.0.1:47100`. With that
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

Release exe sizes: `featherdesk-server.exe` 5,069 KB (real GitHub; 3,933 KB built with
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
