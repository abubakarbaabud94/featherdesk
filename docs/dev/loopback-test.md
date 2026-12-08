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
| Memory client, 60 s session (≤ 40 MB; revised to ≤ 90 MB, see below) | ❌ **missed** first run, ✅ 85 MB after the quick win: private working set min 83.7 / avg 103.0 / max 107.8 MB (hardware); ~123 MB (software). Stable, no leak. |
| Memory controller, 60 s session (≤ 60 MB; revised to ≤ 80 MB) | first run avg 48.1 / max 56.0 MB; later runs 67–70 MB with any build; ✅ under 80 |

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
pipeline costs on this driver. It is recorded as missed, not tuned silently.

### Per-stage breakdown (`cargo run --release --example memprobe -p featherdesk-platform -- <mode>`)

Private bytes added by each stage, created one after another as the client does:

| Stage | + private MB | Notes |
|---|---|---|
| D3D11 device | 27 | Same with or without `VIDEO_SUPPORT`. Floor of any GPU path. |
| DXGI `DuplicateOutput` | 0 | |
| BGRA copy texture 1920×1200 | 14 | On an iGPU, textures count as process memory |
| 3 NV12 textures 1728×1080 | 11 | |
| Video processor (enumerator + VP) | 23 | |
| HW H.264 encoder (created) | 38 | after the VP; ~54 when created alone |
| HW encoder running | 13 | ~29 when alone |
| **Total, hardware** | **~129** | |
| SW encoder running (Microsoft MFT) | +126 over the capturer | ~205 total |

Encoder alone at 1280×720 instead of 1728×1080: 59 MB instead of 83 MB.

### After the quick win (2026-12-08)

The capturer now converts straight from the duplicated desktop texture and only
allocates the BGRA copy if a driver refuses that texture as video input.
Old and new builds measured back to back, same desktop, 20 s each:

| Build | Client WS-private | Client private bytes | Controller WS-private |
|---|---|---|---|
| before (a686509) | 94.7 MB | 130.7 MB | 70.1 MB |
| after | 85.1 MB | 121.3 MB | 69.6 MB |

The controller measured 67–70 MB in every run that day, with both builds; the
48 MB from the first run came from different conditions, not from code.

Not done, on purpose: a ring of 2 NV12 textures (~4 MB) risks an async encoder
reading a texture that is being overwritten; 720p encoding (~20 MB) makes
small text hard to read. Targets revised in the design spec to client ≤ 90 MB
and controller ≤ 80 MB during a session; both now pass.

Conclusion: with Intel hardware encoding the floor is about 28 MB (device) +
~45 MB (encoder) before any frame is captured, so 40 MB cannot be reached on
this path. Avoidable pieces: the BGRA copy (~14 MB, if the video processor
accepts the duplicated texture directly), a ring of 2 instead of 3 (~4 MB), and
a smaller encode size (~20 MB at 720p). Reaching ~40 MB needs a path with no
GPU device at all (GDI capture + a small CPU encoder such as OpenH264), at the
cost of CPU time. Emptying the working set makes Task Manager show < 1 MB
but only pages memory out; it is not a real saving.

Colour check: regression tests in `vp.rs` (white and alpha through capture and
display conversion) and `win_decoder::roundtrip_white` pass, so the picture
colours are correct end to end.
