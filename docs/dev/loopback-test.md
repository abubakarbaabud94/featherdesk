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
| Exe size: client (target ≤ 5 MB) | ✅ 2.0 MB (2,040,320 bytes) |
| Exe size: controller | ✅ 2.0 MB (2,013,696 bytes) |
| Encoder kind | Hardware (Intel, Media Foundation) |
| Picture within 3 s, lag < 0.5 s | ✅ live desktop shown; 1920×1200 screen encoded at 1728×1080 |
| Change display resolution mid-session | ⏸ not run (would change the owner's settings); capturer reset path covered by a mid-session ACCESS_LOST that recovered ("desktop available again") |
| Win+L and unlock mid-session | ⏸ not run (would lock the owner's screen); same retry path as above |
| Resize / minimize / restore / maximize controller | ✅ session stays up, no warnings, clean close afterwards |
| Clean close (controller window closed) | ✅ both exit within ~0.3 s; client logs "controller disconnected" |
| Kill client → "Connection lost" ≤ ~10 s | ✅ dialog after 10.1 s; controller exits after it is closed |
| `FEATHERDESK_NO_HW=1` still streams | ✅ software encoder streams |
| Memory client, 60 s session (≤ 40 MB) | ❌ **missed**: private working set min 83.7 / avg 103.0 / max 107.8 MB (hardware); ~123 MB (software). Stable, no leak. |
| Memory controller, 60 s session (≤ 60 MB) | ✅ avg 48.1 / max 56.0 MB (hardware); ~73 MB with the client on software |

## Client memory: where it goes

Most of the client's memory is the Intel graphics/media driver, not featherdesk
code. Largest modules mapped into the client (image size):

| Module | Size |
|---|---|
| igc-default64.dll (shader compiler) | 81 MB |
| media_bin_64.dll (media kernels) | 59 MB |
| igd10umt64xe.dll (D3D11 driver) | 34 MB |
| igddxvacommon64.dll (video processing) | 24 MB |
| libmfx64-gen.dll (oneVPL encoder) | 20 MB |

The 40 MB target was set before measuring what a D3D11 + Media Foundation
pipeline costs on this driver. It is recorded as missed, not tuned silently;
options (CPU colour conversion, dropping VIDEO_SUPPORT, revising the target)
are a follow-up.

Colour check: regression tests in `vp.rs` (white and alpha through capture and
display conversion) and `win_decoder::roundtrip_white` pass, so the picture
colours are correct end to end.
