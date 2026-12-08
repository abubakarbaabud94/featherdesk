# featherdesk

A featherweight, open-source, attended remote desktop for Windows, written in Rust.
The person being helped runs one small exe and clicks **Allow**; the helper sees and
controls their screen. No install, no background service, end-to-end encrypted.

**Status: work in progress.** Plan 4 of 7: a small server matches the helper to the
person being helped by a session code; the helper signs in with GitHub, the other side
sees who is asking and clicks **Allow**, **Deny** or **Report**. Screen, mouse and
keyboard then go over an encrypted QUIC link: directly when the two PCs can reach each
other (UDP hole punching through home routers), otherwise through the server's UDP
relay, which only passes encrypted packets on. Design: `docs/superpowers/specs/`.

## Try it (Windows 10/11)

1. Register a GitHub OAuth app (GitHub → Settings → Developer settings → OAuth Apps),
   tick **Enable Device Flow**, and copy its client id. No client secret is needed.
2. Start the server:

   ```powershell
   cargo build --release
   copy docs\dev\server.example.toml featherdesk-server.toml
   # put your client id into featherdesk-server.toml, then:
   target\release\featherdesk-server.exe --config featherdesk-server.toml
   ```

   It prints its `fingerprint:`; the apps pin it. For two PCs on different networks,
   set `listen` and `relay_listen` to an address both can reach.
3. On the PC to be helped: `target\release\featherdesk-client.exe --server 127.0.0.1:47100 --server-fingerprint <64 hex>`.
   Its window shows a code like `123 456 789 · K7QX`.
4. On the helper's PC: `target\release\featherdesk.exe --server 127.0.0.1:47100 --server-fingerprint <64 hex>`.
   The first time, it shows a GitHub code to enter at github.com/login/device. Then type
   the code from step 3 and press **Connect**; the other side clicks **Allow**.

The server never sees the last four characters of the code: they are checked between
the two apps (SPAKE2), so the server cannot connect anyone to anyone. The helper's login
is kept in `%APPDATA%\featherdesk\login.bin`, encrypted for the Windows user;
`featherdesk.exe --logout` removes it.

For the PC being helped: during a session the small window says "@login is viewing your
screen", with **Stop** and **Report**.

## Limitations

- **Two networks need a server both can reach** (a VPS, or a PC with UDP ports 47100
  and 47101 forwarded; see `docs/dev/nat-test.md`). Networks that block UDP entirely
  are not supported until Plan 5 (relay over TCP port 443). IPv4 only for now.
- **Administrator windows:** Windows does not let a normal program type into or click
  elevated windows (Task Manager, installers). The controller's title then says
  "input blocked". The client user can press **Restart as administrator** and approve
  the UAC prompt; the elevated copy shows a new code, which the helper enters again.
- **UAC prompts and Ctrl+Alt+Del** run on the secure desktop. They cannot be seen or
  controlled; the client user answers them.
- **Win key and Alt+Tab** act on the helper's own PC unless "Send Win key and Alt+Tab"
  is ticked in the controller's window menu (click the icon at the top left). With it
  off, a lone Alt press still reaches the other PC and may highlight an app's menu bar;
  press Esc there.

Licensed under either of MIT or Apache-2.0, at your option.
