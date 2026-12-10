<p align="center"><img src="assets/logo-256.png" width="128" height="128" alt="featherdesk logo: a white feather on a blue-to-teal tile"></p>

# featherdesk

**English** · [Bahasa Indonesia](README.id.md)

[![CI](https://github.com/abubakarbaabud94/featherdesk/actions/workflows/ci.yml/badge.svg)](https://github.com/abubakarbaabud94/featherdesk/actions/workflows/ci.yml)

A featherweight, open-source, attended remote desktop for Windows, written in Rust.
The person being helped runs one small exe and clicks **Allow**; the helper sees and
controls their screen. No install, no background service, end-to-end encrypted.

**Status: v0.2.0.** Now on [iroh](https://github.com/n0-computer/iroh): no public IP
or open port needed anywhere. Windows 10 and 11 only.

How light it is, measured on one PC (Task Manager's "Memory"):

| | Waiting | During a 1080p session |
|---|---|---|
| `featherdesk-client.exe`, the person being helped | 3.0 MB | 87 MB |
| `featherdesk.exe`, the helper | 3.3 MB | 77 MB |
| `featherdesk-server` | 2.6 MB | not involved |

The client exe is about 4.7 MB. Most of the session memory is the graphics card's
video encoder and decoder, which exist only while a session runs.

## Getting featherdesk

featherdesk needs a server, and there is no public one: whoever offers help runs their
own (`docs/self-host.md`). The server needs **no public IP and no open port**: a PC at
home behind a router or CGNAT is enough, as long as it stays on. It prints its **ID**
at start, and the apps reach it by that ID. So the release zip on GitHub has no server
built in. Two ways to use it:

- **Hand out copies built for your server** (recommended). On a PC with Rust, run
  `.\scripts\release.ps1 -Server <server id>`. Those copies find your server on a
  double-click, as described below.
- **Use the release exes from a terminal**, naming the server each time:
  ```powershell
  .\featherdesk-client.exe --server <server id>
  .\featherdesk.exe --server <server id>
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
the server cannot connect anyone to anyone. The client's session address is sent only
after **Allow**, and the controller checks it against what the client committed to
during that check, so the server cannot swap in another PC either.

Every connection is [iroh](https://github.com/n0-computer/iroh) (encrypted QUIC,
addressed by public key). Screen, mouse and keyboard go between the two PCs:
- directly, when iroh can open a path between them (hole punching through home
  routers, including most CGNATs);
- otherwise through a relay, which only passes encrypted packets on. By default these
  are n0's public relays, which n0 describes as suitable for development and testing
  and which are rate-limited. For more than occasional use, run your own relay
  (`docs/self-host.md`, "Relays"). On networks that block UDP, relays work over HTTPS.

The helper's window title says "(through a relay)" when the session is relayed.
Video adapts its bitrate to the connection.

Design: `docs/superpowers/specs/`.

## Your own server

Anyone can run a server: one binary and one config file, on Windows or Linux, with
no public IP and no open port. `docs/self-host.md` covers the GitHub OAuth app, the
server ID, your own relays, and building the apps for your server with
`scripts\release.ps1`. Upgrading from v0.1 means new apps: v0.1 apps cannot connect
to a v0.2 server.

## Safeguards

A server can be public, so it guards against abuse without seeing any content:
- GitHub accounts younger than 30 days cannot sign in.
- Each account has a daily limit of requests.
- Sign-ins are limited per app and in total per hour.
- The server logs one line per request (who, when, how it ended, how long; never
  screens, input or IP addresses) and keeps it for 90 days.

The client's **Report** button reaches the person running the server, who can block an
account from the command line: `featherdesk-server --config <file> block <user>`. See
`docs/dev/admin.md`.

## Limitations

- **One monitor at a time.** The helper picks which one in the window menu. Only
  monitors driven by the main graphics card are listed; on some laptops with two
  graphics cards, an external monitor on the second card cannot be viewed yet.
- **The server must stay on.** It can be at home, but if it is off, nobody can connect.
- **Default relays.** n0's public relays are rate-limited and meant for development and
  testing; a relayed session may be slow or refused when they are busy.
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

These builds have no server built in. Start them with `--server <server id>`, or set
`FEATHERDESK_SERVER` (and optionally `FEATHERDESK_RELAYS`) when building, as
`scripts\release.ps1` does.

Tests: `cargo test --workspace --features featherdesk-server/fake-github,featherdesk-net/insecure-relay`
(all offline, on loopback). The
end-to-end scripts in `scripts\` run everything on one PC (`docs/dev/session-test.md`).
GitHub Actions builds and tests every push and pull request.

Licensed under either of MIT or Apache-2.0, at your option. The logo (`assets/logo.svg`)
is original artwork under the same licenses.
