<p align="center"><img src="assets/logo-256.png" width="128" height="128" alt="featherdesk logo: a white feather on a blue-to-teal tile"></p>

# featherdesk

**English** · [Bahasa Indonesia](README.id.md)

[![CI](https://github.com/abubakarbaabud94/featherdesk/actions/workflows/ci.yml/badge.svg)](https://github.com/abubakarbaabud94/featherdesk/actions/workflows/ci.yml)

A featherweight, open-source, attended remote desktop for Windows, written in Rust.
The person being helped runs one small exe and clicks **Allow**; the helper sees and
controls their screen. No install, no background service, end-to-end encrypted.

**Status: v0.1.0.** All seven planned parts are done. Windows 10 and 11 only.

How light it is, measured on one PC (Task Manager's "Memory"):

| | Waiting | During a 1080p session |
|---|---|---|
| `featherdesk-client.exe`, the person being helped | 2.2 MB | 86 MB |
| `featherdesk.exe`, the helper | 2.3 MB | 69 MB |
| `featherdesk-server` | 1.3 MB | under 2 MB |

The client exe is about 2.6 MB. Most of the session memory is the graphics card's
video encoder and decoder, which exist only while a session runs.

## Getting featherdesk

featherdesk needs a server that both PCs can reach, and there is no public one: whoever
offers help runs their own (`docs/self-host.md`, one binary on a small VPS). So the
release zip on GitHub has no server built in. Two ways to use it:

- **Hand out copies built for your server** (recommended). On a PC with Rust, run
  `.\scripts\release.ps1 -Server <host:port> -Fingerprint <64 hex>`. Those copies find
  your server on a double-click, as described below.
- **Use the release exes from a terminal**, naming the server each time:
  ```powershell
  .\featherdesk-client.exe --server <host:port> --server-fingerprint <64 hex>
  .\featherdesk.exe --server <host:port> --server-fingerprint <64 hex>
  ```

Started with no server, an exe says so in a message box and exits.

## For the person being helped

1. Run `featherdesk-client.exe`. Nothing is installed.
2. It shows a code like `123 456 789 · K7QX`. Read it to the person helping you,
   for example on the phone.
3. A window asks whether to let them in. It shows their GitHub name and picture and
   how old their account is. **Only click Allow for someone you know.** **Deny**
   says no; **Report** says no and tells the server's owner.
4. While they are connected, the small window says "@name is viewing your screen".
   **Stop** ends it at once; closing the window does too.

Each session needs a new **Allow**. Nobody can connect while the window is closed.

The window speaks English or Indonesian, following the Windows display language.
To choose, set `FEATHERDESK_LANG=en` or `FEATHERDESK_LANG=id`.

## For the helper

1. Run `featherdesk.exe`. The first time, it shows a code to enter at
   github.com/login/device: sign in there with your GitHub account. You stay signed in,
   encrypted for your Windows user, until you run `featherdesk.exe --logout`.
2. Type the code you were given and press **Connect**. When they click **Allow**, their
   screen appears; your mouse and keyboard control it while the window is in front.
3. The window menu (click the icon at the top left) has:
   - **Send Win key and Alt+Tab**, to send those keys to their PC instead of yours;
   - the list of their monitors, when they have more than one: pick the one to view.

## "Windows protected your PC"

The exes are not code-signed yet, so Windows SmartScreen may stop them the first time.
Click **More info**, then **Run anyway**. Some antivirus programs also flag remote-desktop
tools in general.

To check that your copy is the one released, compare its checksum with the checksums
published with the release, not with the copy inside the zip. In PowerShell:
`Get-FileHash featherdesk-client.exe`.

## How it works

The apps meet through a small server by the session code. The server never sees the
last four characters of the code: they are checked between the two apps (SPAKE2), so
the server cannot connect anyone to anyone. Screen, mouse and keyboard then go over an
encrypted QUIC link between the two PCs:
- directly, when the two PCs can reach each other (UDP hole punching through home
  routers);
- otherwise through the server's relay, which only passes encrypted packets on;
- on networks that block UDP, inside a TLS connection to the server's TCP port 443.

Video adapts its bitrate to the connection.

Design: `docs/superpowers/specs/`.

## Your own server

Anyone can run a server: one binary and one config file. `docs/self-host.md` covers
the VPS, the GitHub OAuth app, systemd, and building the apps for your server with
`scripts\release.ps1`.

## Safeguards

A server can be public, so it guards against abuse without seeing any content:
- GitHub accounts younger than 30 days cannot sign in.
- Each account has a daily limit of requests and of relayed minutes.
- Sign-ins and TCP tunnels are limited per IP address.
- The server logs one line per request (who, when, how it ended, how long, which path;
  never screens or input) and keeps it for 90 days.

The client's **Report** button reaches the person running the server, who can block an
account from the command line: `featherdesk-server --config <file> block <user>`. See
`docs/dev/admin.md`.

## Limitations

- **One monitor at a time.** The helper picks which one in the window menu. Only
  monitors driven by the main graphics card are listed; on some laptops with two
  graphics cards, an external monitor on the second card cannot be viewed yet.
- **IPv4 only.** Two different networks need a server both can reach.
- **The relay's UDP port.** A network that lets UDP reach the server but blocks the
  relay's UDP port is not detected yet: the session fails when no direct path works.
  On networks that block UDP entirely, everything goes over TCP 443. That works, with
  more delay.
- **Administrator windows.** Windows does not let a normal program type into or click
  elevated windows (Task Manager, installers); the helper's title then says "input
  blocked". The person being helped can press **Restart as administrator** and approve
  the prompt. The elevated copy shows a new code, which the helper enters again.
- **UAC prompts and Ctrl+Alt+Del** run on the secure desktop. They cannot be seen or
  controlled; the person being helped answers them.
- **Win key and Alt+Tab** act on the helper's own PC unless "Send Win key and Alt+Tab"
  is ticked. With it off, a lone Alt press still reaches the other PC and may highlight
  an app's menu bar; press Esc there.
- No file transfer, sound, clipboard or unattended access: featherdesk does one thing.

## Building from source

```powershell
cargo build --release
```

These builds have no server built in. Start them with
`--server <host:port> --server-fingerprint <64 hex>`, or set `FEATHERDESK_SERVER` and
`FEATHERDESK_SERVER_FINGERPRINT` when building, as `scripts\release.ps1` does. Both go
together: give both or neither.

Tests: `cargo test --workspace --features featherdesk-server/fake-github`. The
end-to-end scripts in `scripts\` run everything on one PC (`docs/dev/session-test.md`).
GitHub Actions builds and tests every push and pull request.

Licensed under either of MIT or Apache-2.0, at your option. The logo (`assets/logo.svg`)
is original artwork under the same licenses.
