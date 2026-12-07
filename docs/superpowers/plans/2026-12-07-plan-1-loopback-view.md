# Plan 1 — Loopback Screen View Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `featherdesk-client.exe` captures the primary monitor, encodes H.264 on the GPU, and streams it over end-to-end-encrypted QUIC to `featherdesk.exe`, which decodes and shows it in a plain Win32 window — on one machine, no server yet.

**Architecture:** Cargo workspace. `proto` = wire messages + framing. `net` = QUIC sessions with pinned self-signed certificates (the PAKE of plan 3 will supply the pin later). `platform` = traits for capture/encode/decode with Windows implementations (DXGI Desktop Duplication, Media Foundation H.264, D3D11 rendering), so later ports only add implementations. `client` and `controller` are thin binaries wiring these together.

**Tech Stack:** Rust 1.100.1, edition 2024, x86_64-pc-windows-msvc. `windows` crate (COM: D3D11, DXGI, Media Foundation), `quinn` + `rustls` + `rcgen` + `sha2`, `tokio` (current_thread runtime only), `serde` + `postcard`, `thiserror`, `anyhow` (binaries only), `log` + `env_logger` (default-features = false). Add crates with `cargo add` at their latest versions.

**Spec:** `docs/superpowers/specs/2026-12-07-featherdesk-design.md`

## Global Constraints

- No GUI framework: no Flutter, Electron, webview, Qt, egui, tao/winit. Plain Win32 only.
- No `clap`; parse CLI args by hand (keep binaries small).
- tokio: `current_thread` runtime only (a multi-thread runtime spawns a thread per core and costs RAM).
- Client: no admin rights, no registry writes, no autostart, no files except optional logs in `%TEMP%`.
- Memory targets (Task Manager "Memory" = private working set, release build): client ≤ 40 MB and controller ≤ 60 MB during a 1080p session.
- Exe size target: client ≤ 5 MB (release).
- Video: H.264 Annex-B, no B-frames, low-latency mode, encode size ≤ 1920×1080 (aspect kept, even dimensions, never upscaled), ≤ 30 fps, initial bitrate 4 Mbps.
- Encryption: every connection is QUIC/TLS 1.3 with the client's certificate pinned by SHA-256 fingerprint; no "skip verification" mode, not even for debugging.
- ALPN `featherdesk/1`; `PROTOCOL_VERSION = 1`.
- Release profile: `opt-level = 3`, `lto = true`, `codegen-units = 1`, `panic = "abort"`, `strip = true`.
- Repo: no credentials, tokens, or user data committed. Licenses MIT OR Apache-2.0.
- Workspace crate dir names: `crates/proto`, `crates/net`, `crates/platform`, `crates/client`, `crates/controller` (`crates/server` arrives in plan 3). `net` and `platform` are additions to the spec's four crates: they keep the transport and the Windows code behind interfaces, as the spec asks.

## Review Focus

1. **Screen changes mid-session** (resolution change, rotation, lock screen/UAC prompt, RDP switch → `DXGI_ERROR_ACCESS_LOST`): client recreates duplication, sends a new `VideoConfig`, next frame is a keyframe; nothing crashes. → test in Task 6.
2. **Odd or huge monitors** (1366×768, 1920×1200, 3840×2160 at 150 % scaling): encode size fits ≤ 1920×1080, even dims, aspect kept, DPI-aware true pixels. → tests in Task 3.
3. **No hardware H.264 encoder** (VMs, old GPUs, Remote Desktop sessions): falls back to the Microsoft software MFT and still streams. → test in Task 4.
4. **Slow or stalled link:** frames queue only up to 2; extra frames are dropped and the next one is a keyframe; memory stays flat. → tests in Tasks 6 and 7.
5. **Peer vanishes** (process killed, cable pulled): other side notices within ~10 s, prints why, exits with non-zero code, no hang. → test in Task 2.

---

### Task 1: Workspace + `proto` messages and framing

**Files:**
- Create: `Cargo.toml` (workspace + release profile), `.gitignore`, `LICENSE-MIT`, `LICENSE-APACHE`, `README.md` (one paragraph + "work in progress")
- Create: `crates/proto/Cargo.toml` (package `featherdesk-proto`), `crates/proto/src/lib.rs`
- Test: `crates/proto/tests/framing.rs`

**Interfaces:**
- Produces:
  ```rust
  pub const PROTOCOL_VERSION: u16 = 1;
  pub const MAX_MESSAGE_LEN: usize = 8 * 1024 * 1024;
  #[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
  pub enum Message { Hello { version: u16 }, VideoConfig { width: u32, height: u32 }, RequestKeyframe, Bye { reason: String } }
  #[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
  pub struct VideoFrame { pub seq: u64, pub ts_us: u64, pub keyframe: bool, pub data: Vec<u8> }
  #[derive(thiserror::Error, Debug, PartialEq)]
  pub enum ProtoError { #[error("incomplete")] Incomplete, #[error("message too large: {0}")] TooLarge(usize), #[error("malformed: {0}")] Malformed(String) }
  pub fn encode_message(m: &Message) -> Vec<u8>;                       // u32 LE length prefix + postcard body
  pub fn decode_message(buf: &[u8]) -> Result<(Message, usize), ProtoError>; // usize = bytes consumed
  pub fn encode_frame(f: &VideoFrame) -> Vec<u8>;                      // postcard, no prefix (one frame = one QUIC stream)
  pub fn decode_frame(buf: &[u8]) -> Result<VideoFrame, ProtoError>;
  ```

- [ ] **Step 1: Create the workspace.** `Cargo.toml` with `members = ["crates/*"]`, `resolver = "3"`, the release profile from Global Constraints. `.gitignore`: `target/`, `*.db`, `*.sqlite`, `.env*`, `*.log`, `config.local.toml`. License files with standard texts, copyright "2026 abubakarbaabud94".
- [ ] **Step 2: Write failing tests** in `crates/proto/tests/framing.rs`:
  - `message_roundtrip`: every `Message` variant → `encode_message` → `decode_message` returns the same value and `consumed == encoded.len()`.
  - `two_messages_in_one_buffer`: concat two encodings; first decode consumes exactly the first.
  - `partial_buffer_is_incomplete`: `decode_message(&enc[..enc.len()-1]) == Err(Incomplete)`; also for `&enc[..3]`.
  - `oversize_rejected`: a buffer whose prefix says `MAX_MESSAGE_LEN + 1` → `Err(TooLarge(MAX_MESSAGE_LEN + 1))` without reading the body.
  - `garbage_is_malformed`: prefix 4 + bytes `[0xFF; 4]` → `Err(Malformed(_))`.
  - `frame_roundtrip`: `VideoFrame { seq: 7, ts_us: 123_456, keyframe: true, data: vec![0,0,0,1,0x67] }` survives `encode_frame`/`decode_frame`.
- [ ] **Step 3: Run** `cargo test -p featherdesk-proto` → FAIL (unresolved items).
- [ ] **Step 4: Implement** the interface above in `crates/proto/src/lib.rs`.
- [ ] **Step 5: Run** `cargo test -p featherdesk-proto` → all PASS.
- [ ] **Step 6: Commit** `feat(proto): wire messages and framing`.

### Task 2: `net` — QUIC sessions with pinned certificates

**Files:**
- Create: `crates/net/Cargo.toml` (package `featherdesk-net`), `crates/net/src/lib.rs`, `crates/net/src/identity.rs`, `crates/net/src/session.rs`, `crates/net/src/verify.rs`
- Test: `crates/net/tests/loopback.rs`

**Interfaces:**
- Consumes: `featherdesk_proto::{Message, VideoFrame, encode_*, decode_*, PROTOCOL_VERSION}`.
- Produces:
  ```rust
  pub struct Identity { /* cert DER + key DER */ }
  impl Identity { pub fn generate() -> Identity; pub fn fingerprint(&self) -> Fingerprint; }
  #[derive(Clone, Copy, PartialEq, Eq, Debug)]
  pub struct Fingerprint(pub [u8; 32]);          // SHA-256 of the end-entity cert DER
  // Display: 64 lowercase hex chars. FromStr: accepts that format, else error.
  #[derive(thiserror::Error, Debug)]
  pub enum NetError { #[error("certificate fingerprint mismatch")] FingerprintMismatch, #[error("protocol version mismatch: ours {ours}, theirs {theirs}")] VersionMismatch { ours: u16, theirs: u16 }, #[error("peer closed: {0}")] Closed(String), #[error("timed out")] Timeout, #[error(transparent)] Proto(#[from] featherdesk_proto::ProtoError), #[error("{0}")] Other(String) }
  pub struct Listener; impl Listener { pub fn bind(addr: SocketAddr, id: &Identity) -> Result<Listener, NetError>; pub fn local_addr(&self) -> SocketAddr; pub async fn accept(&self) -> Result<Session, NetError>; }
  pub async fn connect(addr: SocketAddr, expected: Fingerprint) -> Result<Session, NetError>;
  pub struct Session; impl Session {
      pub async fn send(&self, m: &Message) -> Result<(), NetError>;        // on the one control bi-stream
      pub async fn recv(&self) -> Result<Option<Message>, NetError>;        // None = peer closed cleanly
      pub async fn send_frame(&self, f: &VideoFrame) -> Result<(), NetError>; // new uni stream per frame, finished after write
      pub async fn recv_frame(&self) -> Result<Option<VideoFrame>, NetError>;
      pub fn close(&self, reason: &str);
  }
  ```
- Values: ALPN `featherdesk/1`; idle timeout 10 s; keep-alive 3 s. `accept`/`connect` both exchange `Hello { version: PROTOCOL_VERSION }` as the first control message before returning, and fail with `VersionMismatch` otherwise. The controller-side verifier compares the SHA-256 of the presented end-entity cert with `expected` and rejects everything else (no CA, no hostname check).

- [ ] **Step 1: Write failing tests** in `crates/net/tests/loopback.rs` (tokio `current_thread` test runtime, bind `127.0.0.1:0`):
  - `fingerprint_text_roundtrip`: `Fingerprint::from_str(&fp.to_string()) == Ok(fp)`; `"xyz".parse::<Fingerprint>()` is `Err`.
  - `connect_with_right_fingerprint`: send `Message::VideoConfig{width:1920,height:1080}` controller→client, receive it equal; and client→controller `RequestKeyframe`.
  - `wrong_fingerprint_rejected`: connecting with another identity's fingerprint → `Err(FingerprintMismatch)` (or the connection error that wraps it, asserted via `matches!`).
  - `frames_arrive`: send 50 frames of 10 KB with increasing `seq`; receiver gets 50 frames with identical contents (order may differ; sort by seq to compare).
  - `peer_vanishes_detected`: after connect, drop the client's `Listener`+`Session` without `close`; controller `recv()` returns `Err(_)` or `Ok(None)` within 12 s (wrap in `tokio::time::timeout(15 s)` and assert it did not time out).
- [ ] **Step 2: Run** `cargo test -p featherdesk-net` → FAIL.
- [ ] **Step 3: Implement** `identity.rs` (rcgen self-signed cert, SAN `featherdesk`), `verify.rs` (custom `rustls::client::danger::ServerCertVerifier` that pins the fingerprint; signature checks delegated to the default provider), `session.rs` + `lib.rs` (quinn endpoints with the values above).
- [ ] **Step 4: Run** `cargo test -p featherdesk-net` → all PASS.
- [ ] **Step 5: Commit** `feat(net): QUIC sessions with pinned certificates`.

### Task 3: `platform` traits, D3D device and DXGI capture

**Files:**
- Create: `crates/platform/Cargo.toml` (package `featherdesk-platform`; `windows` dependency only under `[target.'cfg(windows)'.dependencies]`), `crates/platform/src/lib.rs`, `crates/platform/src/geometry.rs`, `crates/platform/src/windows/mod.rs`, `crates/platform/src/windows/device.rs`, `crates/platform/src/windows/capture.rs`
- Test: `crates/platform/tests/geometry.rs`, `crates/platform/tests/win_capture.rs`

**Interfaces:**
- Produces (in `lib.rs`, platform-neutral):
  ```rust
  #[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct Size { pub width: u32, pub height: u32 }
  pub const MAX_ENCODE_SIZE: Size = Size { width: 1920, height: 1080 };
  pub fn encode_size(native: Size, max: Size) -> Size;  // fit inside max, keep aspect, round each side DOWN to even, never upscale
  #[derive(thiserror::Error, Debug)] pub enum PlatformError { #[error("display access lost")] AccessLost, #[error("no H.264 encoder available")] NoEncoder, #[error("no H.264 decoder available")] NoDecoder, #[error("{0}")] Os(String) }
  pub enum CaptureEvent<F> { Frame(F), Timeout, Reset(Size) }   // Reset carries the NEW encode size
  pub trait Capturer { type Frame; fn size(&self) -> Size; /* current encode size */ fn next(&mut self, timeout_ms: u32) -> Result<CaptureEvent<Self::Frame>, PlatformError>; }
  pub struct EncodedFrame { pub data: Vec<u8>, pub keyframe: bool, pub ts_us: u64 }
  pub trait Encoder { type Input; fn encode(&mut self, input: &Self::Input, ts_us: u64, force_keyframe: bool) -> Result<Option<EncodedFrame>, PlatformError>; fn reconfigure(&mut self, size: Size) -> Result<(), PlatformError>; }
  pub trait Decoder { type Output; fn decode(&mut self, annexb: &[u8], ts_us: u64) -> Result<Option<Self::Output>, PlatformError>; }
  ```
- Produces (in `windows`, `#[cfg(windows)]`):
  ```rust
  pub struct D3DDevice;  impl D3DDevice { pub fn new() -> Result<D3DDevice, PlatformError>; }  // D3D11 hardware, BGRA + VIDEO_SUPPORT, multithread-protected; Clone (COM refcount)
  pub struct GpuFrame { pub texture: ID3D11Texture2D /* NV12, at encode size */, pub size: Size }
  pub struct DxgiCapturer; impl DxgiCapturer { pub fn new(device: &D3DDevice, monitor: u32) -> Result<DxgiCapturer, PlatformError>; }
  impl Capturer for DxgiCapturer { type Frame = GpuFrame; /* ... */ }
  pub fn set_dpi_aware();  // SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2); call first thing in both binaries
  ```
- Behaviour: Desktop Duplication on `monitor` (0 = primary); BGRA → NV12 + scale to `encode_size` with `ID3D11VideoProcessor` on the GPU; `DXGI_ERROR_WAIT_TIMEOUT` → `Timeout`; `DXGI_ERROR_ACCESS_LOST` → recreate duplication internally and return `Reset(new_size)` (return `Err(AccessLost)` only if recreation keeps failing for 5 s); cursor is not composited in plan 1.

- [ ] **Step 1: Write failing tests** `crates/platform/tests/geometry.rs`:
  - `fits_1080p_unchanged`: `encode_size(1920×1080, MAX) == 1920×1080`.
  - `small_unchanged_but_even`: `1366×768 → 1366×768`; `1365×767 → 1364×766`.
  - `tall_aspect`: `1920×1200 → 1728×1080`.
  - `uhd_downscaled`: `3840×2160 → 1920×1080`; `2560×1600 → 1728×1080`.
  - `portrait`: `1080×1920 → 606×1080` (aspect kept, even).
- [ ] **Step 2: Write failing test** `crates/platform/tests/win_capture.rs` (`#![cfg(windows)]`, needs an interactive desktop): `captures_primary`: after `set_dpi_aware()`, `DxgiCapturer::new(&D3DDevice::new()?, 0)`; within 20 calls of `next(500)` at least one `Frame(f)` with `f.size == encode_size(native, MAX)`, where `native` = `GetSystemMetrics(SM_CXSCREEN/SM_CYSCREEN)` read after DPI awareness is set.
- [ ] **Step 3: Run** `cargo test -p featherdesk-platform` → FAIL.
- [ ] **Step 4: Implement** `geometry.rs` (`encode_size`), `device.rs`, `capture.rs`.
- [ ] **Step 5: Run** `cargo test -p featherdesk-platform` → all PASS.
- [ ] **Step 6: Commit** `feat(platform): traits, D3D device, DXGI capture`.

### Task 4: Media Foundation H.264 encoder (hardware first, software fallback)

**Files:**
- Create: `crates/platform/src/windows/encoder.rs`, `crates/platform/src/windows/mf.rs` (MFStartup/MFShutdown guard, shared helpers)
- Test: `crates/platform/tests/win_encoder.rs`

**Interfaces:**
- Consumes: `D3DDevice`, `GpuFrame`, `Size`, `Encoder`, `EncodedFrame`.
- Produces:
  ```rust
  pub enum EncoderKind { Hardware, Software }
  pub struct MfEncoder; impl MfEncoder {
      pub fn new(device: &D3DDevice, size: Size, bitrate_bps: u32, allow_hardware: bool) -> Result<MfEncoder, PlatformError>;
      pub fn kind(&self) -> EncoderKind;
  }
  impl Encoder for MfEncoder { type Input = GpuFrame; /* ... */ }
  pub fn solid_nv12(device: &D3DDevice, size: Size, y: u8, u: u8, v: u8) -> Result<GpuFrame, PlatformError>; // test helper, also used by Task 5 tests
  ```
- Behaviour: enumerate `MFT_CATEGORY_VIDEO_ENCODER` H.264 with `MFT_ENUM_FLAG_HARDWARE | SORTANDFILTER` when `allow_hardware`, else the software MFT; hardware MFTs are async (drive with `IMFMediaEventGenerator` events) and get the D3D device via `IMFDXGIDeviceManager`; software path copies NV12 to system memory. Settings: `CODECAPI_AVLowLatencyMode = true`, `CODECAPI_AVEncMPVDefaultBPictureCount = 0`, rate control CBR at `bitrate_bps`, GOP 60 frames, frame rate 30/1. `force_keyframe` → `CODECAPI_AVEncVideoForceKeyFrame`. Output is Annex-B; `keyframe` = output contains an IDR NAL (type 5).

- [ ] **Step 1: Write failing tests** `crates/platform/tests/win_encoder.rs` (`#![cfg(windows)]`), each feeding up to 10 `solid_nv12(… 1280×720, 128,128,128)` frames until output appears:
  - `first_output_is_idr_with_sps_pps` (for both `allow_hardware = true` and `false`): first `EncodedFrame` has `keyframe == true`, starts with `00 00 00 01` or `00 00 01`, and contains NAL types 7, 8 and 5.
  - `software_fallback_works`: `MfEncoder::new(.., false)` → `kind() == Software` and produces output.
  - `force_keyframe_gives_idr`: after 5 normal frames, `encode(.., force_keyframe = true)` yields (within 3 outputs) a frame with `keyframe == true`.
  - `reconfigure_changes_size`: `reconfigure(640×360)` then encode a 640×360 frame → output's SPS decodes to 640×360 (parse `pic_width_in_mbs`/`pic_height_in_map_units` with a tiny exp-Golomb helper in the test, accounting for cropping).
- [ ] **Step 2: Run** `cargo test -p featherdesk-platform --test win_encoder` → FAIL.
- [ ] **Step 3: Implement** `mf.rs` and `encoder.rs`.
- [ ] **Step 4: Run** the tests → all PASS (on this laptop the hardware case must report `Hardware`; log it).
- [ ] **Step 5: Commit** `feat(platform): Media Foundation H.264 encoder`.

### Task 5: Media Foundation H.264 decoder

**Files:**
- Create: `crates/platform/src/windows/decoder.rs`
- Test: `crates/platform/tests/win_decoder.rs`

**Interfaces:**
- Consumes: `D3DDevice`, `GpuFrame`, `Decoder`, `MfEncoder`, `solid_nv12`.
- Produces: `pub struct MfDecoder; impl MfDecoder { pub fn new(device: &D3DDevice) -> Result<MfDecoder, PlatformError>; }` `impl Decoder for MfDecoder { type Output = GpuFrame; }` plus `pub fn read_nv12_luma_mean(device: &D3DDevice, frame: &GpuFrame) -> Result<f64, PlatformError>` (test helper via staging texture).
- Behaviour: DXVA-accelerated H.264 decoder MFT bound to the device manager, low-latency attribute on; handles `MF_E_TRANSFORM_STREAM_CHANGE` (new size) by renegotiating output type; output `GpuFrame.size` = the coded picture's display size (crop applied).

- [ ] **Step 1: Write failing tests:**
  - `roundtrip_gray`: encode 10 frames of `solid_nv12(1280×720, 128,128,128)`, decode all outputs; at least one decoded frame, `size == 1280×720`, `read_nv12_luma_mean` within 128 ± 10.
  - `size_change_midstream`: decode 1280×720 stream, then a fresh IDR at 640×360 (encoder `reconfigure`) → a decoded frame with `size == 640×360`, no error.
- [ ] **Step 2: Run** `cargo test -p featherdesk-platform --test win_decoder` → FAIL.
- [ ] **Step 3: Implement** `decoder.rs`.
- [ ] **Step 4: Run** → PASS.
- [ ] **Step 5: Commit** `feat(platform): Media Foundation H.264 decoder`.

### Task 6: Client binary — capture → encode → send

**Files:**
- Create: `crates/client/Cargo.toml` (package `featherdesk-client`, bin `featherdesk-client`), `crates/client/src/main.rs`, `crates/client/src/pipeline.rs`
- Test: `crates/client/src/pipeline.rs` (`#[cfg(test)] mod tests` with fakes)

**Interfaces:**
- Consumes: `Capturer`, `Encoder`, `CaptureEvent`, `EncodedFrame`, `Size`, `DxgiCapturer`, `MfEncoder`, `D3DDevice`, `set_dpi_aware`, `net::{Identity, Listener, Session}`, `proto::{Message, VideoFrame}`.
- Produces:
  ```rust
  pub enum PipelineOut { Config(Size), Frame(VideoFrame) }
  pub struct Pipeline<C: Capturer, E: Encoder<Input = C::Frame>> { /* capturer, encoder, next_seq, keyframe_pending */ }
  impl<C, E> Pipeline<C, E> {
      pub fn new(capturer: C, encoder: E) -> Self;          // keyframe_pending = true, first step() emits Config(capturer.size()) first
      pub fn request_keyframe(&mut self);
      pub fn step(&mut self, timeout_ms: u32, ts_us: u64) -> Result<Option<PipelineOut>, PlatformError>;
  }
  ```
- CLI: `featherdesk-client --listen <ip:port>` (default `127.0.0.1:47000`). Prints `fingerprint: <64 hex>` and `listening on <addr>` to stdout, accepts one controller, streams until the controller disconnects or Ctrl+C, then exits 0. Exit code 1 with a one-line reason on any fatal error (including peer vanished).
- Threads: one capture/encode `std::thread` running `Pipeline` at ≤ 30 fps (sleep to 33 ms cadence); it sends `PipelineOut` into a `tokio::sync::mpsc::channel(2)` with `try_send`. If the channel is full, the frame is dropped and `request_keyframe()` is called. `Config` messages must never be dropped (use `blocking_send` for them). Network on a `current_thread` tokio runtime on the main thread: `Config` → `session.send(VideoConfig)`, `Frame` → `session.send_frame`, incoming `RequestKeyframe` → forwarded to the capture thread (atomic flag).

- [ ] **Step 1: Write failing tests** in `pipeline.rs` with `FakeCapturer` (scripted `CaptureEvent<u32>` queue) and `FakeEncoder` (records `force_keyframe` and `reconfigure` calls; returns `EncodedFrame{ keyframe: force_keyframe, .. }`):
  - `first_outputs_config_then_keyframe`: first `step` → `Config(size)`; next frame → `Frame` with `keyframe == true`, `seq == 0`.
  - `seq_increments`: three frames → seq 0, 1, 2.
  - `reset_reconfigures_and_forces_keyframe`: after the initial `Config` and first keyframe, script `Frame, Reset(1280×720), Frame` → outputs `Frame{keyframe: false}`, `Config(1280×720)`, `Frame{keyframe: true}`; encoder saw `reconfigure(1280×720)`.
  - `timeout_yields_none`: `Timeout` → `Ok(None)`.
  - `request_keyframe_applies_once`: after `request_keyframe()`, the next frame is forced, the one after is not.
- [ ] **Step 2: Run** `cargo test -p featherdesk-client` → FAIL.
- [ ] **Step 3: Implement** `pipeline.rs`, then `main.rs` (wiring, CLI, threads, drop-on-full rule above).
- [ ] **Step 4: Run** `cargo test -p featherdesk-client` → PASS; `cargo build -p featherdesk-client --release` succeeds.
- [ ] **Step 5: Commit** `feat(client): capture-encode-send pipeline`.

### Task 7: Controller binary — receive → decode → show

**Files:**
- Create: `crates/controller/Cargo.toml` (package `featherdesk-controller`, bin `featherdesk`), `crates/controller/src/main.rs`, `crates/controller/src/gate.rs`, `crates/controller/src/window.rs`, `crates/platform/src/windows/render.rs`
- Test: `crates/controller/src/gate.rs` (`#[cfg(test)] mod tests`)

**Interfaces:**
- Consumes: `net::{connect, Fingerprint, Session}`, `proto::{Message, VideoFrame}`, `MfDecoder`, `D3DDevice`, `GpuFrame`, `set_dpi_aware`.
- Produces:
  ```rust
  // gate.rs
  #[derive(Debug, PartialEq)] pub enum GateDecision { Decode, Drop, DropAndRequestKeyframe }
  pub struct FrameGate; impl FrameGate { pub fn new() -> FrameGate; pub fn accept(&mut self, f: &VideoFrame) -> GateDecision; }
  // platform::windows::render
  pub struct Renderer; impl Renderer {
      pub fn new(device: &D3DDevice, hwnd: HWND) -> Result<Renderer, PlatformError>;   // flip-model swapchain, BGRA
      pub fn resize(&mut self, width: u32, height: u32) -> Result<(), PlatformError>;   // 0×0 (minimized) is a no-op
      pub fn present(&mut self, frame: &GpuFrame) -> Result<(), PlatformError>;        // NV12 → BGRA via video processor, letterboxed, aspect kept
  }
  ```
- Gate rules: starts waiting for a keyframe. While waiting: keyframe → `Decode` (stop waiting); non-keyframe → `Drop` (request a keyframe at most once per 500 ms — the caller handles the timer, the gate returns `DropAndRequestKeyframe` only on the first drop after it starts waiting). Not waiting: `seq <= last_decoded` → `Drop` (stale); `seq == last + 1` → `Decode`; `seq > last + 1` and not keyframe → `DropAndRequestKeyframe` and start waiting; keyframe with any newer seq → `Decode`.
- CLI: `featherdesk --connect <ip:port> --fingerprint <64 hex>`. Window title `featherdesk — <ip:port>`, initial size 1280×720 client area, resizable. Close window → `session.close("bye")`, exit 0. Peer gone → message box "Connection lost: <reason>", exit 1.
- Threads: Win32 message loop, decoder and renderer on the main thread; network on a `current_thread` tokio runtime in a second `std::thread`, frames handed over through a `std::sync::mpsc::sync_channel(2)` (`try_send`; full → drop + request keyframe via a tokio channel back to the network thread). Wake the UI thread with `PostMessageW(WM_APP)` per frame.

- [ ] **Step 1: Write failing tests** in `gate.rs`:
  - `waits_for_first_keyframe`: frames seq 0 (P) → `DropAndRequestKeyframe`, seq 1 (P) → `Drop`, seq 2 (I) → `Decode`, seq 3 (P) → `Decode`.
  - `stale_dropped`: after decoding seq 5, seq 4 → `Drop`, seq 5 → `Drop`.
  - `gap_requests_keyframe`: decoded seq 5, then seq 7 (P) → `DropAndRequestKeyframe`, seq 8 (P) → `Drop`, seq 9 (I) → `Decode`.
  - `keyframe_after_gap_ok`: decoded 5, seq 9 (I) → `Decode`.
- [ ] **Step 2: Run** `cargo test -p featherdesk-controller` → FAIL.
- [ ] **Step 3: Implement** `gate.rs`, `render.rs`, `window.rs`, `main.rs`.
- [ ] **Step 4: Run** `cargo test -p featherdesk-controller` → PASS; `cargo build --release` for the whole workspace succeeds.
- [ ] **Step 5: Commit** `feat(controller): decode and display remote screen`.

### Task 8: End-to-end loopback check + memory measurement

**Files:**
- Create: `scripts/measure-mem.ps1`, `docs/dev/loopback-test.md`
- Modify: `README.md` (how to run the loopback demo)

**Interfaces:**
- Consumes: both release binaries.
- Produces: `scripts/measure-mem.ps1 -Name <process> [-Seconds 60]` → samples `\Process(<name>)\Working Set - Private` every second; prints `min/avg/max MB` and exits 1 if `max` exceeds `-LimitMB` when given.

- [ ] **Step 1: Write** `measure-mem.ps1`. Verify: `.\scripts\measure-mem.ps1 -Name explorer -Seconds 3` prints three numbers.
- [ ] **Step 2: Run the loopback demo** (release): terminal 1 `target\release\featherdesk-client.exe`; terminal 2 `target\release\featherdesk.exe --connect 127.0.0.1:47000 --fingerprint <printed>`. Expected: within 3 s the window shows the desktop; moving a window on the desktop is visible with < 0.5 s lag.
- [ ] **Step 3: Robustness checks** (manual, record results in `docs/dev/loopback-test.md`): change display resolution in Settings during a session → picture continues; Win+L and unlock → picture continues; resize/minimize/restore the controller window → no error; kill the client in Task Manager → controller shows "Connection lost" within ~10 s; run the client with env `FEATHERDESK_NO_HW=1` (add this switch in `main.rs`, it sets `allow_hardware = false`) → still streams.
- [ ] **Step 4: Measure** during a 60 s session while dragging windows: `.\scripts\measure-mem.ps1 -Name featherdesk-client -Seconds 60 -LimitMB 40` and `-Name featherdesk -LimitMB 60` → both exit 0. Record numbers, plus exe sizes (`client ≤ 5 MB`) and the encoder kind, in `docs/dev/loopback-test.md`. If a limit is missed, record it and open a follow-up note in that file; do not tune silently.
- [ ] **Step 5: Commit** `test: loopback end-to-end check and memory measurement`.
