# Plan 1 — loopback test record

Run on the owner's laptop (Windows 11, Intel Core Ultra 5 125H, Arc iGPU, 16 GB).

## How to run

```powershell
cargo build --release
target\release\featherdesk-client.exe            # prints "fingerprint: <64 hex>"
target\release\featherdesk.exe --connect 127.0.0.1:47000 --fingerprint <64 hex>
```

## Results

| Check | Result |
|---|---|
| Exe size: client (target ≤ 5 MB) | 2.0 MB (2,022,400 bytes) |
| Exe size: controller | 2.0 MB (2,012,160 bytes) |
| Encoder kind | Hardware (Intel, Media Foundation) — from `win_encoder` test |
| Picture within 3 s, lag < 0.5 s | _pending: needs an unlocked desktop_ |
| Change display resolution mid-session | _pending_ |
| Win+L and unlock mid-session | _pending_ |
| Resize / minimize / restore controller | _pending_ |
| Kill client → "Connection lost" ≤ ~10 s | _pending_ (covered by `net` test `peer_vanishes_detected`) |
| `FEATHERDESK_NO_HW=1` still streams | _pending_ (software encoder covered by `win_encoder` tests) |
| Memory client, 60 s session (≤ 40 MB) | _pending_ |
| Memory controller, 60 s session (≤ 60 MB) | _pending_ |
