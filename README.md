# featherdesk

A featherweight, open-source, attended remote desktop for Windows, written in Rust.
The person being helped runs one small exe and clicks **Allow**; the helper sees and
controls their screen. No install, no background service, end-to-end encrypted.

**Status: work in progress.** Plan 2 of 7: screen view plus mouse and keyboard control over
an encrypted QUIC link on one machine. No server and no Allow dialog yet. Design:
`docs/superpowers/specs/`.

## Try the loopback demo (Windows 10/11)

```powershell
cargo build --release
target\release\featherdesk-client.exe
# it prints a ready "connect with:" line; run that in a second terminal:
target\release\featherdesk.exe --connect 127.0.0.1:47000 --fingerprint <64 hex> --secret <32 hex>
```

The client shows a small window with **Restart as administrator** and **Stop**.
In the controller window, the mouse and keyboard act on the client's screen. On one
machine this mirrors your own desktop, so clicks land on your own windows.

## Limitations

- **Administrator windows:** Windows does not let a normal program type into or click
  elevated windows (Task Manager, installers). The controller's title then says
  "input blocked". The client user can press **Restart as administrator** and approve
  the UAC prompt; the controller then connects again with the new fingerprint and
  secret, which the elevated client prints in its own console window.
- **UAC prompts and Ctrl+Alt+Del** run on the secure desktop. They cannot be seen or
  controlled; the client user answers them.
- **Win key and Alt+Tab** act on the helper's own PC unless "Send Win key and Alt+Tab"
  is ticked in the controller's window menu (click the icon at the top left). With it
  off, a lone Alt press still reaches the other PC and may highlight an app's menu bar;
  press Esc there.
- **No Allow dialog yet** (comes with the server). The controller must send the one-time
  secret the client prints. With `--listen` on a non-loopback address, anyone who can
  reach the port and has that secret can view and control the PC; the client prints a
  warning.

Licensed under either of MIT or Apache-2.0, at your option.
