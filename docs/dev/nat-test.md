# NAT test (Plans 4 and 5: hole punching, UDP relay, TCP fallback)

On one PC, `scripts\e2e-relay.ps1` checks the relay path (`--force-relay`) and
`scripts\e2e-tcp.ps1` the TCP relay (`--force-tcp`). Whether hole punching works
between two real home routers, and the fallback on a network that really blocks UDP,
can only be checked by hand.

## Setup

- **A server both PCs can reach.** Either:
  - a VPS with UDP 47100 and 47101 and TCP 47100 open, or
  - your own PC, with the router forwarding UDP 47100 and 47101 and TCP 47100 to it.

  In `featherdesk-server.toml` set `listen = "0.0.0.0:47100"`,
  `relay_listen = "0.0.0.0:47101"` and `tcp_fallback = true`. The apps use the
  server's public IP:
  `--server <public-ip>:47100`.
- **Client PC** on network A, for example home Wi-Fi.
- **Controller PC** on network B, for example a phone hotspot. A phone hotspot is
  often behind carrier NAT, which makes it a good test.
- Run both apps with `$env:RUST_LOG = "info"` and redirect stderr to a file, so the
  log shows which path was taken.

## Checks

1. **Default.** Connect normally. The controller's log says one of:
   - `connected directly to <ip:port>`: hole punching worked;
   - `connected through the relay`: it switched after 3 s and the window said
     "Connecting through the server…".

   The picture and input work either way.
2. **Forced relay.** Run `featherdesk.exe … --force-relay` and connect. The session
   works, and when it ends the server log has
   `session @<login> → <id>: <n> s, relay, <x> MB`.
3. **Two minutes through the relay.** Keep check 2 running for 2 minutes and move
   windows around on the client. The picture keeps up, with no freezes over a second.
4. **Server down after Allow.** In a session (either path), stop the server. A direct
   session goes on; a relayed one ends, and both apps say so instead of hanging.

## UDP blocked (Plan 5)

Block UDP for the client with a Windows Firewall outbound rule, in an administrator
PowerShell on the client PC:

```powershell
New-NetFirewallRule -DisplayName "featherdesk UDP block (test)" -Direction Outbound -Protocol UDP -Program "C:\path\to\featherdesk-client.exe" -Action Block
```

5. **Client without UDP.** Start the client. After about 3 s its log says
   `server not reachable over UDP, trying TCP`, and it shows a code as usual. Connect
   from the controller: the controller's window says "Connecting through the server
   (TCP)…" and its log says `connected through the TCP relay`. When the session ends,
   the server log has `session @<login> → <id>: <n> s, tcp relay, <x> MB`.
6. **Two minutes over TCP.** Keep check 5 running for 2 minutes and move windows
   around. The picture may get softer (the client logs `bitrate <n> kbps` as it steps
   down) but does not fall further and further behind.

Known gap: the client falls back to TCP only when its *signal* link cannot use
UDP. If its network passes UDP to the signal port but blocks the relay's UDP port,
the client stays on UDP and a session that needs the relay fails ("cannot reach the
other computer, even through the server"). Put the relay on a port such networks
allow, or block UDP for the client entirely, as above.

Remove the rule afterwards:

```powershell
Remove-NetFirewallRule -DisplayName "featherdesk UDP block (test)"
```

## Record

For each check, note:
- date;
- both networks (ISP, Wi-Fi or hotspot);
- the path the controller log names;
- the time from Allow to the picture;
- anything that did not work.

Add the results below.

| Date | Client network | Controller network | Path | Allow → picture | Notes |
|---|---|---|---|---|---|
