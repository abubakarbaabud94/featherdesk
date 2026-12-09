# NAT test (Plan 4: hole punching and UDP relay)

On one PC, `scripts\e2e-relay.ps1` checks the relay path (`--force-relay`). Whether hole
punching works between two real home routers can only be checked by hand, on two
networks.

## Setup

- **A server both PCs can reach.** Either:
  - a VPS with UDP 47100 and 47101 open, or
  - your own PC, with the router forwarding UDP 47100 and 47101 to it.

  In `featherdesk-server.toml` set `listen = "0.0.0.0:47100"` and
  `relay_listen = "0.0.0.0:47101"`. The apps use the server's public IP:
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
