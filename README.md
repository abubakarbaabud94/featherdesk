# featherdesk

A featherweight, open-source, attended remote desktop for Windows, written in Rust.
The person being helped runs one small exe and clicks **Allow**; the helper sees and
controls their screen. No install, no background service, end-to-end encrypted.

**Status: work in progress.** Plan 1 of 7: screen view over an encrypted QUIC link on one
machine. No server, no remote input yet. Design: `docs/superpowers/specs/`.

## Try the loopback demo (Windows 10/11)

```powershell
cargo build --release
targeteleaseeatherdesk-client.exe
# copy the printed fingerprint, then in a second terminal:
targeteleaseeatherdesk.exe --connect 127.0.0.1:47000 --fingerprint <64 hex>
```

Licensed under either of MIT or Apache-2.0, at your option.
