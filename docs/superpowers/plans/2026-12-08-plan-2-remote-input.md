# Plan 2 — Remote input + "Restart as administrator" Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The controller drives the client's mouse and keyboard over the Plan 1 loopback session, and the client user can restart the client elevated so admin windows can be controlled too.

**Architecture:** The controller turns its own window messages into `InputEvent`s (mouse position normalized to the remote picture, keys as scan codes) and sends them on the existing control stream. The client injects them with `SendInput` into the captured monitor, remembers what is held down, and releases it all when the session ends or the controller asks. A small client status window gets a **Restart as administrator** button that relaunches the client through UAC (`ShellExecuteExW` verb `runas`).

**Tech Stack:** Rust 2024, `windows` 0.101 (Win32 `SendInput`, low-level keyboard hook, `ShellExecuteExW`, token elevation), quinn session from Plan 1, postcard protocol.

**Spec:** `docs/superpowers/specs/2026-12-07-featherdesk-design.md` (§6.2 input injection and admin windows, §6.3 controller input and Win/Alt+Tab toggle). Roadmap: `docs/superpowers/plans/2026-12-07-roadmap.md` row 2.

## Global Constraints

- Windows 10/11 only in this plan; `main` = Windows.
- Client: "one portable exe, no install, no admin rights, no Windows service." Elevation only when the client user clicks the button and approves UAC.
- "Input injection: `SendInput` for mouse and keyboard, coordinates normalized to the captured monitor."
- "Without it, elevated windows are view-only (documented)." Ctrl+Alt+Del: "impossible without a service (documented)."
- "Win key / Alt+Tab passthrough via a toggle."
- "No files written except an optional log in `%TEMP%`. No registry, no autostart."
- Memory targets (revised): client ≤ 90 MB, controller ≤ 80 MB during a session. Exe size client ≤ 5 MB.
- Default listen address stays `127.0.0.1:47000`; Allow dialog and PAKE come in Plan 3, so a non-loopback `--listen` must print a warning that anyone with the fingerprint can control this PC.
- No push to GitHub without the owner's explicit permission. Commits end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

## Review Focus

1. **Controller vanishes (crash, network loss, window closed) while Ctrl/Shift/Alt or a mouse button is held** → the client releases every key and button it pressed; nothing stays stuck on the helped person's PC. Test: `injector_releases_everything_it_pressed` (Task 2) and `session_end_releases_input` (Task 3).
2. **Controller window loses focus (local Alt+Tab, click elsewhere) while keys are held** → controller sends `ReleaseAll`. Test: `focus_loss_sends_release_all` (Task 4).
3. **Pointer over the letterbox bars, or before the first frame arrived** → nothing is sent, nothing panics. Test: `to_normalized_outside_picture_is_none` and `to_normalized_without_frame_is_none` (Task 4).
4. **Monitor not at (0,0) (secondary monitor left of primary, negative coordinates) or resolution changed mid-session** → clicks land where the controller pointed. Test: `maps_to_monitor_left_of_primary` (Task 2) and the client re-reads the rect on `Reset` (Task 3).
5. **An elevated window is in front (UIPI blocks injection)** → the controller is told "input blocked by an administrator window" instead of failing silently. Test: `block_notice_rate_limited` (Task 3) and manual check in Task 6.

---

### Task 1: Protocol messages for input

**Files:**
- Modify: `crates/proto/src/lib.rs`
- Test: `crates/proto/tests/framing.rs`

**Interfaces:**
- Produces (all `Serialize, Deserialize, Debug, Clone, Copy, PartialEq` except `Message`):
  - `pub enum MouseButton { Left, Right, Middle, X1, X2 }`
  - `pub enum InputEvent { MouseMove { x: u16, y: u16 }, MouseButton { button: MouseButton, down: bool }, Wheel { delta: i16, horizontal: bool }, Key { scan: u16, extended: bool, down: bool }, ReleaseAll }` — `x`,`y` are 0..=65535 across the remote picture (0 = left/top edge, 65535 = right/bottom edge); `delta` in Windows wheel units (120 per notch); `scan` is the hardware scan code.
  - New `Message` variants appended after `Bye`: `Input(InputEvent)` (controller → client), `InputBlocked` (client → controller), `RestartingElevated` (client → controller).
  - `PROTOCOL_VERSION = 2`.

- [ ] **Step 1: Write failing tests** `input_messages_roundtrip` (every `InputEvent` variant inside `Message::Input`, plus `InputBlocked` and `RestartingElevated`, survive `encode_message`/`decode_message`) and `protocol_version_is_2` (`assert_eq!(PROTOCOL_VERSION, 2)`).
- [ ] **Step 2: Run** `cargo test -p featherdesk-proto` → FAIL (types missing).
- [ ] **Step 3: Implement** the types and variants above.
- [ ] **Step 4: Run** `cargo test -p featherdesk-proto` → all pass; `cargo test -p featherdesk-net` still passes (version handshake uses the constant).
- [ ] **Step 5: Commit** `feat(proto): input events and elevation notices`.

### Task 2: Input injection on Windows

**Files:**
- Modify: `crates/platform/src/geometry.rs` (add `Rect`, `to_virtual_desk`), `crates/platform/src/lib.rs` (re-export), `crates/platform/Cargo.toml` (depend on `featherdesk-proto`; add `windows` features `Win32_UI_Input_KeyboardAndMouse`, `Win32_Security`)
- Create: `crates/platform/src/windows/input.rs`, `crates/platform/src/pressed.rs`
- Modify: `crates/platform/src/windows/capture.rs` (`desktop_rect`), `crates/platform/src/windows/mod.rs`
- Test: `crates/platform/tests/geometry.rs`, unit tests in `pressed.rs`, `crates/platform/tests/win_input.rs`

**Interfaces:**
- Consumes: `featherdesk_proto::{InputEvent, MouseButton}` (Task 1).
- Produces:
  - `pub struct Rect { pub left: i32, pub top: i32, pub right: i32, pub bottom: i32 }` (Copy, Debug, PartialEq).
  - `pub fn to_virtual_desk(x: u16, y: u16, monitor: Rect, desk: Rect) -> (i32, i32)` — maps a normalized point on `monitor` to `SendInput` absolute coordinates (0..=65535 across `desk`, the virtual screen). Monitor pixel = `left + x * (width-1) / 65535`; then `(px - desk.left) * 65535 / (desk.width-1)`, same for y. Integer math in `i64`, no float.
  - `pub struct Pressed` with `fn new() -> Pressed`, `fn record(&mut self, ev: &InputEvent)`, `fn release_events(&mut self) -> Vec<InputEvent>` (key-ups and button-ups for everything still down, in reverse press order; empties the set).
  - `DxgiCapturer::desktop_rect(&self) -> Option<Rect>` — `DXGI_OUTPUT_DESC.DesktopCoordinates` of the duplicated output; `None` while the desktop is unavailable.
  - `pub struct Injector` with `fn new() -> Injector`, `fn set_monitor(&mut self, r: Rect)`, `fn inject(&mut self, ev: &InputEvent) -> Injected`, `fn release_all(&mut self)`; `impl Drop` calls `release_all`.
  - `pub enum Injected { Done, Blocked, Ignored }` — `Blocked` when `SendInput` injects fewer events than given (UIPI or secure desktop); `Ignored` for a mouse event before `set_monitor`.

- [ ] **Step 1: Write failing tests** in `tests/geometry.rs`:
  - `maps_monitor_corners`: monitor `0,0,1920,1080`, desk same → `(0,0)`→`(0,0)`, `(65535,65535)`→`(65535,65535)`.
  - `maps_to_monitor_left_of_primary`: monitor `-1280,0,0,1024`, desk `-1280,0,1920,1080` → `(0,0)` → `(0,0)`; `(65535,0)` → x equals `(1279 * 65535) / 3199`.
  - `maps_second_monitor_centre`: monitor `1920,0,3840,1080`, desk `0,0,3840,1080`, `(32768,32768)` → x within ±20 of `49151`.
- [ ] **Step 2: Write failing tests** in `pressed.rs`: `injector_releases_everything_it_pressed` — record Key 0x1D down (Ctrl), Key 0x2A down (Shift), MouseButton Left down, Key 0x2A up → `release_events()` == `[MouseButton Left up, Key 0x1D up]`, and a second call returns `[]`. `release_all_event_is_not_recorded` — recording `ReleaseAll` leaves the set unchanged.
- [ ] **Step 3: Run** `cargo test -p featherdesk-platform --test geometry --lib` → FAIL.
- [ ] **Step 4: Implement** `Rect`, `to_virtual_desk`, `Pressed`, `desktop_rect`.
- [ ] **Step 5: Run** the same command → PASS.
- [ ] **Step 6: Write** `tests/win_input.rs::moves_cursor` (`#[ignore]`: moves the real cursor; run explicitly in Task 6): `Injector::new`, `set_monitor` to `desktop_rect()` of monitor 0, inject `MouseMove{x:32768,y:32768}`, then `GetCursorPos` is within 2 px of the monitor centre; restore the cursor afterwards.
- [ ] **Step 7: Implement** `Injector` in `windows/input.rs`: mouse = `MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK` using `to_virtual_desk` with the virtual screen from `GetSystemMetrics(SM_XVIRTUALSCREEN…)` read per event; buttons → `LEFTDOWN/UP`…, X1/X2 via `XDOWN/XUP` + `mouseData`; wheel → `MOUSEEVENTF_WHEEL`/`HWHEEL`; keys → `KEYEVENTF_SCANCODE` (+`KEYEVENTF_EXTENDEDKEY`, +`KEYEVENTF_KEYUP`). Every injected event goes through `Pressed::record`; `ReleaseAll` injects `release_events()`.
- [ ] **Step 8: Run** `cargo test -p featherdesk-platform -- --include-ignored moves_cursor` → PASS.
- [ ] **Step 9: Commit** `feat(platform): SendInput injector with held-key tracking`.

### Task 3: Client applies input

**Files:**
- Modify: `crates/client/src/main.rs`
- Create: `crates/client/src/notice.rs`, `crates/client/src/input.rs`

**Interfaces:**
- Consumes: `Injector`, `Injected`, `Rect`, `DxgiCapturer::desktop_rect` (Task 2); `Message::{Input, InputBlocked}` (Task 1).
- Produces: `pub struct BlockNotice` with `fn new(every: Duration) -> BlockNotice` and `fn should_send(&mut self, now: Instant) -> bool` (true at most once per `every`, 1 s in the app).
- Behaviour: the capture thread writes `desktop_rect()` into an `Arc<Mutex<Option<Rect>>>` after creation and after every `CaptureEvent::Reset`; `stream()` reads it before each mouse event and calls `set_monitor` when it changed. On `Message::Input(ev)` → `inject`; on `Injected::Blocked` and `should_send` → send `Message::InputBlocked`. When `stream()` returns for any reason, the injector is dropped (releases all) before `session.shutdown`. A `--listen` address that is not loopback prints: `warning: anyone who has the fingerprint can view and control this PC`.

- [ ] **Step 1: Write failing tests** in `notice.rs`: `block_notice_rate_limited` (first call true; second at +500 ms false; at +1001 ms true).
- [ ] **Step 2: Write a failing test** `session_end_releases_input` in `crates/client/src/input.rs`. Introduce `trait InputSink { fn inject(&mut self, ev: &InputEvent) -> Injected; fn set_monitor(&mut self, r: Rect); fn release_all(&mut self); }` (implemented for `Injector`), `fn apply(sink: &mut impl InputSink, ev: &InputEvent, monitor: Option<Rect>, notice: &mut BlockNotice, now: Instant) -> Option<Message>` (the reply to send, i.e. `InputBlocked`) and `fn finish(sink: &mut impl InputSink)`; `stream()` calls `apply` per input message and `finish` on every exit path. Test with a fake sink: `apply` a Key down, then `finish` → the fake recorded exactly one `release_all`. Second test `blocked_input_replies_once`: fake returns `Blocked` twice within 1 s → first `apply` returns `Some(InputBlocked)`, second `None`.
- [ ] **Step 3: Run** `cargo test -p featherdesk-client` → FAIL.
- [ ] **Step 4: Implement** as described above.
- [ ] **Step 5: Run** `cargo test -p featherdesk-client` → PASS.
- [ ] **Step 6: Commit** `feat(client): inject controller input, report blocked input`.

### Task 4: Controller sends input

**Files:**
- Create: `crates/controller/src/input.rs` (pure mapping), `crates/controller/src/hook.rs` (low-level keyboard hook)
- Modify: `crates/controller/src/window.rs`, `crates/controller/src/main.rs`, `crates/controller/Cargo.toml` (`windows` feature `Win32_UI_Input_KeyboardAndMouse`)

**Interfaces:**
- Consumes: `InputEvent`, `MouseButton`, `Message::{Input, InputBlocked, RestartingElevated}` (Task 1); `letterbox(frame: Size, target: Size) -> RECT` (Plan 1).
- Produces:
  - `pub fn to_normalized(px: i32, py: i32, client: Size, frame: Option<Size>) -> Option<(u16, u16)>` — `None` without a frame or outside the letterbox rect; inside, `0..=65535` across the picture.
  - `pub fn key_event(lparam: isize, down: bool) -> InputEvent` — scan = bits 16–23, extended = bit 24.
  - `pub fn hook_forwards(vk: u32, alt_down: bool, ctrl_down: bool) -> bool` — true for `VK_LWIN`, `VK_RWIN`, `VK_TAB`/`VK_ESCAPE` with Alt, `VK_ESCAPE` with Ctrl.
  - `window::Event::Input(InputEvent)` and `window::Event::FocusLost` added; `Command::Input(InputEvent)` on the UI→network channel.
- Behaviour:
  - `WM_MOUSEMOVE`, `WM_{L,R,M,X}BUTTON{DOWN,UP}`, `WM_MOUSEWHEEL`, `WM_MOUSEHWHEEL` → `Event::Input`. Button down calls `SetCapture`; all up → `ReleaseCapture`; moves outside the picture while captured are clamped to the edge instead of dropped.
  - `WM_KEYDOWN/UP`, `WM_SYSKEYDOWN/UP` → `Event::Input(key_event(..))` and return 0 (no local menu activation by Alt or F10).
  - `WM_KILLFOCUS` → `Event::FocusLost` → `Command::Input(ReleaseAll)`.
  - System menu item **"Send Win key and Alt+Tab"** (checkable, default off). When on and the window is foreground, a `WH_KEYBOARD_LL` hook forwards the keys `hook_forwards` selects (scan/extended from `KBDLLHOOKSTRUCT`) and swallows them locally.
  - On `Message::InputBlocked` the title becomes `featherdesk — <addr> — input blocked: an administrator window is in front`; a 3 s `WM_TIMER` restores it.
  - On `Message::RestartingElevated` the network thread ends with reason `RESTARTING` and the UI shows an info box "The other side is restarting as administrator. Connect again with its new fingerprint." and exits 0.

- [ ] **Step 1: Write failing tests** in `input.rs`:
  - `to_normalized_maps_corners`: client 1280×720, frame 1280×720 → `(0,0)`→`Some((0,0))`, `(1279,719)`→`Some((65535,65535))`.
  - `to_normalized_outside_picture_is_none`: client 1280×1000, frame 1280×720 (bars top and bottom) → `(640, 10)` is `None`, `(640, 500)` is `Some`.
  - `to_normalized_without_frame_is_none`: frame `None` → `None`.
  - `key_event_reads_scan_and_extended`: lparam with scan 0x4B, extended bit set, down → `Key{scan:0x4B, extended:true, down:true}`.
  - `hook_forwards_only_special_keys`: LWIN → true; TAB with alt → true; TAB without alt → false; `'A'` → false; ESCAPE with ctrl → true.
  - `focus_loss_sends_release_all`: `Ui::on_focus_lost()` puts `Command::Input(InputEvent::ReleaseAll)` on the command channel.
- [ ] **Step 2: Run** `cargo test -p featherdesk-controller` → FAIL.
- [ ] **Step 3: Implement** as described above.
- [ ] **Step 4: Run** `cargo test -p featherdesk-controller` → PASS.
- [ ] **Step 5: Commit** `feat(controller): send mouse and keyboard, Win/Alt+Tab toggle`.

### Task 5: Client status window and "Restart as administrator"

**Files:**
- Create: `crates/client/src/elevate.rs`, `crates/client/src/ui.rs`
- Modify: `crates/client/src/main.rs`, `crates/client/Cargo.toml` (`windows` 0.101 features `Win32_Foundation`, `Win32_Security`, `Win32_System_Threading`, `Win32_UI_Shell`, `Win32_UI_WindowsAndMessaging`, `Win32_Graphics_Gdi`, `Win32_System_LibraryLoader`), `crates/net/src/lib.rs` only if needed for bind retry

**Interfaces:**
- Consumes: `Message::RestartingElevated` (Task 1).
- Produces:
  - `pub fn is_elevated() -> bool` (token `TokenElevation`).
  - `pub fn quote_args(args: &[String]) -> String` — joins with spaces, quoting per `CommandLineToArgvW` rules (quotes when empty or containing space/tab/quote; backslashes before a quote doubled).
  - `pub fn relaunch_elevated(args: &[String]) -> Result<bool>` — `ShellExecuteExW` verb `runas` on `std::env::current_exe()`; `Ok(false)` when the user cancels UAC (`ERROR_CANCELLED`).
  - UI: main thread runs a small window (about 360×140, not resizable, always on top): line 1 status (`Waiting for the controller…` / `Sharing this screen`), buttons **Restart as administrator** (hidden when `is_elevated()`; when elevated the title gets ` (administrator)`) and **Stop**. The tokio session moves to a network thread; UI→network commands `Stop`, `RestartElevated`; network→UI `WM_APP` posts for status changes and the end.
  - Restart flow: `relaunch_elevated` → on `Ok(true)` send `Message::RestartingElevated`, `session.shutdown("restarting as administrator")`, exit 0. The child binds the same address, retrying `Listener::bind` every 300 ms for up to 3 s while the port is still held. On `Ok(false)` nothing changes.
  - Closing the window or **Stop** ends the session like Ctrl+C today.

- [ ] **Step 1: Write failing tests** in `elevate.rs`: `quote_args_plain` (`["--listen","127.0.0.1:47000"]` → `--listen 127.0.0.1:47000`), `quote_args_spaces_and_quotes` (`["a b", "say \"hi\"", ""]` → `"a b" "say \"hi\"" ""`), `quote_args_trailing_backslash` (`["C:\\dir with space\\"]` → `"C:\\dir with space\\\\"`), `is_elevated_matches_whoami` (compares with `whoami /groups` containing `S-1-16-12288`).
- [ ] **Step 2: Run** `cargo test -p featherdesk-client` → FAIL.
- [ ] **Step 3: Implement** `elevate.rs`, `ui.rs`, the thread split and restart flow.
- [ ] **Step 4: Run** `cargo test -p featherdesk-client` → PASS; `cargo build --release` → client exe ≤ 5 MB.
- [ ] **Step 5: Commit** `feat(client): status window with restart as administrator`.

### Task 6: End-to-end check and docs

**Files:**
- Create: `docs/dev/input-test.md`
- Modify: `README.md` (how to control; limitations: Ctrl+Alt+Del, UAC secure desktop, elevated windows need the restart button; LAN warning)

- [ ] **Step 1: Run** `cargo test --workspace` and `cargo test -p featherdesk-platform -- --include-ignored moves_cursor` → all pass.
- [ ] **Step 2: Scripted loopback check:** start Notepad on the left half of the screen, client + controller (controller on the right half); post `WM_LBUTTONDOWN/UP` to the controller at the point where Notepad's text area appears in the picture, then `WM_KEYDOWN/UP` for `h`,`i` → Notepad's text equals `hi` (read with `WM_GETTEXT` on its edit control). Close Notepad without saving.
- [ ] **Step 3: Scripted:** while holding Shift (posted `WM_KEYDOWN` only) close the controller → `GetAsyncKeyState(VK_SHIFT)` on the client side is up within 1 s.
- [ ] **Step 4: Manual, owner present:** Win key toggle on → Win opens the (local-mirror) Start menu via the client, not locally; toggle off → local. Restart as administrator → owner approves UAC → new client window shows `(administrator)`; controller showed the restart message; reconnect with the new fingerprint and type into an elevated window (e.g. Task Manager search). Without restart, typing into an elevated window makes the controller title show "input blocked".
- [ ] **Step 5: Memory:** 60 s session with mouse moving: client ≤ 90 MB, controller ≤ 80 MB (`scripts/measure-mem.ps1`).
- [ ] **Step 6: Record** results in `docs/dev/input-test.md`; update README. Commit `test: input end-to-end check`.
