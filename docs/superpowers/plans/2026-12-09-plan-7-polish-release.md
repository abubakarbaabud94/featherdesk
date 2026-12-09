# Plan 7 — Polish and release Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make featherdesk ready to hand to a non-technical friend. This covers:
- the client speaks English or Indonesian;
- the helper can pick which monitor to view;
- the release exes open with no console window and already know their server;
- a release script and a memory-check script;
- a README for users and a self-host guide.

**Architecture:**
- **Strings:** the client gets a static string table (`text.rs`) chosen from the Windows display language.
- **Monitor picker:** a new protocol message pair (`Monitors` / `SelectMonitor`, protocol version 4) lets the controller's window menu switch the client's capture between DXGI outputs.
- **Built-in server:** `featherdesk-net` gains a `builtin` module that bakes a server address and fingerprint into the exes at build time (`option_env!`). Command-line flags still override it.
- **Scripts:** `scripts/release.ps1` builds and packages to `dist\`, and `scripts/mem-check.ps1` measures every process against the spec's targets.

**Tech Stack:** Rust 2024, windows-rs (Win32 only), DXGI, PowerShell scripts.

**Spec:** `docs/superpowers/specs/2026-12-07-featherdesk-design.md` (roadmap: `docs/superpowers/plans/2026-12-07-roadmap.md`, row 7: "EN/ID strings, monitor picker, README, self-host guide, release build, memory check vs targets").

## Global Constraints

- "Getting heavy: no Flutter, Electron, webview, Qt, or GUI framework. Plain Win32 only."
- Client UI: "English and Indonesian, chosen from the Windows display language (builder's call on how; keep it to a static string table)."
- "Multi-monitor beyond 'pick which monitor to view' (one at a time)" is a non-goal. Exactly one monitor is shown at a time.
- Client: "one portable exe, no install, no admin rights, no Windows service". "No files written except an optional log in `%TEMP%`. No registry, no autostart."
- "Server URL configurable; default = the owner's public server (URL TBD at deploy time)."
- **Resource targets** (Task Manager "Memory", release build):

  | Process | Idle | 1080p session |
  |---|---|---|
  | client | ≤ 10 MB | ≤ 90 MB |
  | controller | ≤ 15 MB | ≤ 80 MB |
  | server | ≤ 15 MB | — |

  Exe size: client ≤ 5 MB.
- "Open source, English README/docs, dual license MIT OR Apache-2.0."
- "Unsigned exes will trigger SmartScreen and possibly antivirus false positives … README explains it."
- Never push, publish or upload anything; `release.ps1` only writes local files under `dist\`.
- Logs stay in English in every language: the e2e scripts read them.
- Line endings: keep each file's existing ending (LF or CRLF).

## Decisions

1. **Only the client is translated.** The spec asks for EN/ID on the client (§6.2), the side the non-technical person sees. The controller is the helper's tool and stays English. A later plan can reuse the same table pattern for it.
2. **Language choice:**
   - First, `FEATHERDESK_LANG` (`en` or `id`, any case) overrides everything, for tests and for people who want the other language.
   - Otherwise, `GetUserDefaultUILanguage()` with primary language `0x21` (Indonesian) selects Indonesian.
   - Everything else gets English.
3. **The monitor picker lives in the controller's window menu**, the menu that already holds "Send Win key and Alt+Tab":
   - It lists at most 8 monitors (`Monitor 1: 1920×1080 (main)`), with a radio check on the one shown.
   - With one monitor there are no entries.
   - The client sends the list when the session starts and again every time capture is reopened.
4. **Built-in server:**
   - `FEATHERDESK_SERVER` (host:port) and `FEATHERDESK_SERVER_FINGERPRINT` (64 hex), set when building, become the default. `--server` / `--server-fingerprint` override them.
   - Host names resolve to their first IPv4 address: v1 is IPv4-only, and `localhost` resolves to `::1` first on Windows.
5. **No console window in release builds:**
   - `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]` on the client and the controller.
   - A start-up error is shown in a message box, and also written to stderr.
   - When stderr is not already a valid handle, the app attaches to the parent's console (`AttachConsole(ATTACH_PARENT_PROCESS)`), so `--help` and errors still print in a terminal. When the scripts redirect stderr, the redirect is kept.
6. **No icon, no version resource, no code signing** in v1 (spec §8: signing is a later decision). The README explains SmartScreen.
7. **The release script bakes the server in and builds into `target\dist`,** so it never replaces the build the e2e scripts use.

## Review Focus

- **Monitor list goes stale:** a monitor is unplugged between the list and the choice, or the index is out of range. The client keeps showing the current monitor and does not crash. Test: Task 2 `select_out_of_range_is_ignored`.
- **Host name resolves to IPv6 first** (`localhost:47100` on Windows). The apps must use the IPv4 address. Test: Task 4 `resolve_v4_skips_ipv6`.
- **Release exe double-clicked with no built-in server and no arguments.** The person sees a message saying what is missing; the exe must not vanish silently. Test: Task 4 `pick_prefers_argument_then_builtin`, plus the by-hand check in Task 4 Step 5.
- **Indonesian text in fixed-width controls.** Longer words must not be cut off on the client's buttons and request dialog. Check: Task 1 Step 5, screenshots with `FEATHERDESK_LANG=id`.
- **Switching to a monitor of another resolution.** The controller's view must resize, and input must land on the new monitor. Check: Task 3 Step 5, by hand on a PC with two monitors, or with the secondary-monitor simulation described there.

---

### Task 1: Client strings in English and Indonesian (`client`)

**Files:**
- Create: `crates/client/src/text.rs`
- Modify: `crates/client/src/ui.rs`, `crates/client/src/request.rs`, `crates/client/src/main.rs`, `crates/client/src/notice.rs`, `crates/client/Cargo.toml` (windows feature `Win32_Globalization` if missing)

**Interfaces:**
- Produces:
  - `pub enum Lang { En, Id }`
  - `pub fn lang_from(ui_lang: u16, env: Option<&str>) -> Lang`
  - `pub fn lang() -> Lang`: cached in a `OnceLock`; reads `FEATHERDESK_LANG` and `GetUserDefaultUILanguage()`.
  - `pub enum T`, one variant per fixed text, with `pub const ALL: &[T]`.
  - `pub fn tr(lang: Lang, t: T) -> &'static str`: one exhaustive `match`, so a missing translation does not compile.
  - The formatted texts are `pub fn age_text(lang, days: u32) -> String`, `waiting_for(lang, login: &str) -> String`, `viewing(lang, login: &str) -> String` and `session_error(lang, err: &str) -> String`.
  - `request::age_text` moves here.

The fixed texts (`T` variant → English → Indonesian). Indonesian copy is exact:

| `T` | English | Indonesian |
|---|---|---|
| `Connecting` | Connecting to the server… | Menghubungkan ke server… |
| `TellCode` | Tell this code to the person helping you. | Berikan kode ini kepada orang yang membantu Anda. |
| `RestartAdmin` | Restart as administrator | Jalankan sebagai admin |
| `Restarting` | Restarting as administrator… | Memulai ulang sebagai administrator… |
| `Report` | Report | Laporkan |
| `Stop` | Stop | Hentikan |
| `Retrying` | Can't reach the server, retrying… | Tidak dapat menghubungi server, mencoba lagi… |
| `WantsControl` | wants to see and control this computer. | ingin melihat dan mengendalikan komputer ini. |
| `DontAllow` | Don't allow people you don't know. | Jangan izinkan orang yang tidak Anda kenal. |
| `Allow` | Allow | Izinkan |
| `Deny` | Deny | Tolak |
| `NoServer` | This copy of featherdesk has no server set. Ask the person who gave it to you for the right copy. | Salinan featherdesk ini belum memiliki server. Mintalah salinan yang benar kepada orang yang memberikannya. |

The formatted texts:

| Function | English | Indonesian |
|---|---|---|
| `waiting_for` | Waiting for @{login} to connect… | Menunggu @{login} tersambung… |
| `viewing` | @{login} is viewing your screen | @{login} sedang melihat layar Anda |
| `session_error` | The session ended with an error:\n{err} | Sesi berakhir karena kesalahan:\n{err} |
| `age_text`, days < 30 | new account (3 days old) | akun baru (berumur 3 hari) |
| `age_text`, days < 365 | account 5 months old | akun berumur 5 bulan |
| `age_text`, otherwise | account 3 years old | akun berumur 3 tahun |

`age_text` keeps the English singular forms ("1 day", "1 month", "1 year"). Indonesian has no plural forms.

- [ ] **Step 1: Write the failing tests** in `text.rs`:
  ```rust
  #[test] fn lang_from_windows_language() {
      assert_eq!(lang_from(0x0421, None), Lang::Id);   // id-ID
      assert_eq!(lang_from(0x0409, None), Lang::En);   // en-US
      assert_eq!(lang_from(0x0407, None), Lang::En);   // de-DE: not translated
  }
  #[test] fn env_overrides_windows_language() {
      assert_eq!(lang_from(0x0409, Some("id")), Lang::Id);
      assert_eq!(lang_from(0x0421, Some("EN")), Lang::En);
      assert_eq!(lang_from(0x0421, Some("fr")), Lang::Id); // unknown value: ignored
  }
  #[test] fn every_text_has_both_languages() {
      for &t in T::ALL { assert!(!tr(Lang::En, t).is_empty() && !tr(Lang::Id, t).is_empty(), "{t:?}"); }
      assert_eq!(T::ALL.len(), 12);
  }
  #[test] fn age_text_both_languages() {
      assert_eq!(age_text(Lang::En, 1), "new account (1 day old)");
      assert_eq!(age_text(Lang::En, 150), "account 5 months old");
      assert_eq!(age_text(Lang::Id, 3), "akun baru (berumur 3 hari)");
      assert_eq!(age_text(Lang::Id, 400), "akun berumur 1 tahun");
  }
  #[test] fn formatted_texts() {
      assert_eq!(viewing(Lang::Id, "octo"), "@octo sedang melihat layar Anda");
      assert_eq!(waiting_for(Lang::En, "octo"), "Waiting for @octo to connect…");
  }
  ```
  Move the existing `age_text_buckets` test's English cases to `age_text(Lang::En, …)`.
- [ ] **Step 2: Run** `cargo test -p featherdesk-client text` — Expected: FAIL (no `text` module).
- [ ] **Step 3: Implement `text.rs`** and replace every user-facing literal in `ui.rs`, `request.rs`, `main.rs` and `notice.rs` with `tr(lang(), …)` or the formatted functions. These stay as they are:
  - window titles ("featherdesk", "featherdesk (administrator)", "featherdesk request"), because the e2e scripts find windows by title or class;
  - every `log::` line and every error's own text.
- [ ] **Step 4: Run** `cargo test -p featherdesk-client` — Expected: PASS.
- [ ] **Step 5: Check the layout by hand:**
  1. Start the client twice against the e2e server (`scripts\fd-common.ps1` `Start-FdServer`), once with `FEATHERDESK_LANG=id` and once with `FEATHERDESK_LANG=en`.
  2. Screenshot the code window both times.
  3. Screenshot the request dialog with `id` (send a request with `Start-FdController`).

  Expected: no text is cut off. If any is, widen that control and save the screenshots in the scratchpad. Then rerun `scripts\e2e-session.ps1`. Expected: 8 PASS.
- [ ] **Step 6: Commit** `feat(client): English and Indonesian texts`.

### Task 2: Monitor list and switching on the client (`proto`, `platform`, `client`)

**Files:**
- Modify: `crates/proto/src/lib.rs`, `crates/proto/tests/framing.rs`, `crates/platform/src/windows/capture.rs` (or a new `crates/platform/src/windows/monitors.rs`, exported like `DxgiCapturer`), `crates/client/src/main.rs`

**Interfaces:**
- Produces, in `proto`:
  - `pub struct MonitorInfo { pub width: u32, pub height: u32, pub primary: bool }` (Serialize, Deserialize, Debug, Clone, PartialEq)
  - `Message::Monitors { list: Vec<MonitorInfo>, current: u8 }` (client → controller)
  - `Message::SelectMonitor { index: u8 }` (controller → client)
  - `PROTOCOL_VERSION = 4`
- Produces, in `platform`: `pub fn list_monitors(dev: &D3DDevice) -> Result<Vec<MonitorDesc>, PlatformError>`.
  - It enumerates the outputs of the adapter that `DxgiCapturer::new(dev, i)` uses, in the same order, so index `i` matches.
  - `MonitorDesc { pub width: u32, pub height: u32, pub primary: bool }`. A monitor is primary when its `DesktopCoordinates` start at (0, 0).
- Client:
  - The capture thread owns the current index.
  - `stream()` gets a `tokio::sync::watch::Receiver<(Vec<MonitorInfo>, u8)>` and sends `Message::Monitors` each time it changes, and once at start.
  - It also gets a `want_monitor: &AtomicU32`, where `u32::MAX` means no change.
  - `pub const MAX_MONITORS: usize = 8`: lists are cut to 8.

- [ ] **Step 1: Write the failing tests:**
  - **proto** (`framing.rs`): add `Message::Monitors { list: vec![MonitorInfo { width: 1920, height: 1080, primary: true }, MonitorInfo { width: 1280, height: 1024, primary: false }], current: 1 }` and `Message::SelectMonitor { index: 1 }` to the round-trip list. Rename `protocol_version_is_3` to `protocol_version_is_4`, asserting `4`.
  - **platform:** `list_monitors_finds_the_primary`. The list is non-empty, exactly one entry has `primary`, and entry 0's size equals `DxgiCapturer::new(&dev, 0)?.size()`.
  - **client** (`stream_tests`, using the existing loopback harness):
    - `monitor_list_sent_at_start`: the watch holds two monitors with current 0. The controller side receives `Message::Monitors` with that list before any video frame.
    - `select_monitor_reaches_capture`: the controller sends `SelectMonitor { index: 1 }` while the watch lists two monitors. `want_monitor` becomes 1.
    - `select_out_of_range_is_ignored`: `SelectMonitor { index: 5 }` with two monitors. `want_monitor` stays `u32::MAX`, and the session goes on (a later `RequestKeyframe` still sets `want_key`).
- [ ] **Step 2: Run** `cargo test -p featherdesk-proto`, `cargo test -p featherdesk-platform list_monitors` and `cargo test -p featherdesk-client stream` — Expected: FAIL.
- [ ] **Step 3: Implement.** In `capture_loop`:
  - After the device is created, publish `list_monitors` (mapped to `MonitorInfo`, cut to `MAX_MONITORS`) with current 0.
  - At each tick, read `want_monitor.swap(u32::MAX)`. If it differs from the current index:
    1. Drop the running pipeline first: two hardware encoders at once cost about 45 MB more.
    2. Open `DxgiCapturer::new(&device, want)` and a new `MfEncoder` for its size, and build a new `Pipeline`. The new pipeline's first `Config` sends `VideoConfig` and updates the input monitor rectangle, as it does today.
    3. If the new monitor cannot be opened, log `could not open monitor {n}: {e}`, reopen the previous index and keep it.
    4. Republish the list, re-enumerated, with the index now shown.
  - `stream()` sends `Monitors` on watch changes. It answers `SelectMonitor` by setting `want_monitor` only when `index < list.len()`; otherwise it logs at debug level.
- [ ] **Step 4: Run** the three commands from Step 2 — Expected: PASS. Then run `scripts\e2e-session.ps1` — Expected: 8 PASS.
- [ ] **Step 5: Commit** `feat: client lists monitors and switches capture on request`.

### Task 3: Monitor picker in the controller (`controller`)

**Files:**
- Modify: `crates/controller/src/window.rs`, `crates/controller/src/main.rs`

**Interfaces:**
- Consumes: Task 2's `Message::Monitors`, `Message::SelectMonitor` and `MonitorInfo`.
- Produces:
  - `pub const IDM_MONITOR_BASE: u32 = 0x0100`. Item `i` has id `IDM_MONITOR_BASE + 0x10 * i`, a multiple of 16, as `WM_SYSCOMMAND` needs.
  - `pub fn monitor_items(list: &[MonitorInfo], current: u8) -> Vec<(u32, String, bool)>`: (id, label, checked). Empty when `list.len() < 2`.
  - `pub fn monitor_of(cmd: u32) -> Option<u8>`.
  - `Event::SelectMonitor(u8)` and `Command::SelectMonitor(u8)`.
  - The network task stores the latest list in a static `Mutex` (like the start window's `QUEUE`) and posts `WM_MONITORS`. The window thread then rebuilds the menu entries below a separator, after "Send Win key and Alt+Tab".

- [ ] **Step 1: Write the failing tests** in `window.rs`:
  ```rust
  #[test] fn one_monitor_has_no_items() {
      assert!(monitor_items(&[MonitorInfo { width: 1920, height: 1080, primary: true }], 0).is_empty());
  }
  #[test] fn items_are_labelled_and_checked() {
      let list = [MonitorInfo { width: 1920, height: 1080, primary: true }, MonitorInfo { width: 1280, height: 1024, primary: false }];
      assert_eq!(monitor_items(&list, 1), vec![
          (0x0100, "Monitor 1: 1920×1080 (main)".to_string(), false),
          (0x0110, "Monitor 2: 1280×1024".to_string(), true),
      ]);
  }
  #[test] fn menu_ids_map_back() {
      assert_eq!(monitor_of(0x0110), Some(1));
      assert_eq!(monitor_of(0x0100 + 0x10 * 8), None);  // past MAX_MONITORS
      assert_eq!(monitor_of(0x0010), None);             // the passthrough item
  }
  ```
- [ ] **Step 2: Run** `cargo test -p featherdesk-controller window` — Expected: FAIL.
- [ ] **Step 3: Implement.** `network()` handles `Message::Monitors` by storing the list and posting `WM_MONITORS`, and `Command::SelectMonitor(i)` by sending `Message::SelectMonitor { index: i }`. `WM_SYSCOMMAND` with an id for which `monitor_of` returns `Some` dispatches `Event::SelectMonitor`. The check mark moves when the next `Monitors` arrives, not on click, so it always shows what the client is really capturing.
- [ ] **Step 4: Run** `cargo test -p featherdesk-controller` — Expected: PASS. Then run `scripts\e2e-session.ps1` and `scripts\e2e-input.ps1` — Expected: all PASS.
- [ ] **Step 5: Check by hand.** On a PC with two monitors:
  1. Start a session.
  2. Pick "Monitor 2" in the controller's window menu (click the icon at the top left). Expected: the view changes to monitor 2 within 2 s, the window keeps the new aspect ratio, a mouse click lands on monitor 2, and the check mark moves.
  3. Pick "Monitor 1". Expected: the view comes back.

  On a PC with one monitor: Windows "Display settings → Duplicate/Extend" with a second display, or a TV over HDMI. If no second display is available, record a `Ruling:` that the check is left to the owner, and list it under "By hand" in `docs/dev/session-test.md`.
- [ ] **Step 6: Commit** `feat(controller): pick which monitor to view`.

### Task 4: Built-in server, no console window (`net`, `client`, `controller`)

**Files:**
- Create: `crates/net/src/builtin.rs` (exported as `featherdesk_net::builtin`)
- Modify: `crates/client/src/main.rs`, `crates/controller/src/main.rs`, both crates' `Cargo.toml` (windows feature `Win32_System_Console` if missing)

**Interfaces:**
- Produces, in `featherdesk_net::builtin`:
  - `pub const SERVER: Option<&str> = option_env!("FEATHERDESK_SERVER");`
  - `pub const SERVER_FINGERPRINT: Option<&str> = option_env!("FEATHERDESK_SERVER_FINGERPRINT");`
  - `pub fn pick(arg: Option<String>, builtin: Option<&str>) -> Option<String>`: the argument if given, else the built-in value.
  - `pub fn resolve_v4(host_port: &str) -> std::io::Result<SocketAddr>`: the first IPv4 address. Error kind `NotFound` with the text `no IPv4 address for {host_port}`.
- Both apps:
  - `parse_args` uses `pick(.., SERVER)` and `pick(.., SERVER_FINGERPRINT)`.
  - When either is still missing, the client shows `tr(lang(), T::NoServer)` and the controller shows `This copy of featherdesk has no server set: start it with --server <host:port> --server-fingerprint <64 hex>.`
  - `--help` still lists both flags and says they default to the built-in server, when there is one.

- [ ] **Step 1: Write the failing tests** in `builtin.rs`:
  ```rust
  #[test] fn pick_prefers_argument_then_builtin() {
      assert_eq!(pick(Some("a:1".into()), Some("b:2")).as_deref(), Some("a:1"));
      assert_eq!(pick(None, Some("b:2")).as_deref(), Some("b:2"));
      assert_eq!(pick(None, None), None);
  }
  #[test] fn resolve_v4_skips_ipv6() {
      assert_eq!(resolve_v4("localhost:47100").unwrap(), "127.0.0.1:47100".parse().unwrap());
      assert_eq!(resolve_v4("127.0.0.1:9").unwrap().port(), 9);
      assert!(resolve_v4("[::1]:9").is_err());
  }
  ```
- [ ] **Step 2: Run** `cargo test -p featherdesk-net builtin` — Expected: FAIL.
- [ ] **Step 3: Implement.** In each app's `main.rs`:
  - Add `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]`.
  - In `main`, before the logger, check `GetStdHandle(STD_ERROR_HANDLE)`. If it is null or invalid, call `AttachConsole(ATTACH_PARENT_PROCESS)` and ignore a failure.
  - When `run()` fails, show the error in a message box (`MB_ICONWARNING`, title "featherdesk") as well as on stderr.
  - Replace the `to_socket_addrs().next()` resolution with `resolve_v4`.
  - The client's elevated relaunch passes the same arguments it was given, as today, so a built-in server stays built in.
- [ ] **Step 4: Run** `cargo test -p featherdesk-net`, `cargo test -p featherdesk-client` and `cargo test -p featherdesk-controller` — Expected: PASS. Then run every e2e script: `e2e-session` 8, `e2e-input`, `e2e-relay` 4, `e2e-tcp` 8, `e2e-admin` 4 — Expected: all PASS. They run release builds, now without a console window, with stderr redirected.
- [ ] **Step 5: Check by hand.** Double-click `target\release\featherdesk-client.exe` (built without `FEATHERDESK_SERVER`). Expected: no console window, and a message box with the `NoServer` text. Then in a terminal, `target\release\featherdesk-client.exe --help`. Expected: the usage prints.
- [ ] **Step 6: Commit** `feat: built-in server address, no console window in release builds`.

### Task 5: Release build and memory check (`scripts`)

**Files:**
- Create: `scripts/release.ps1`, `scripts/mem-check.ps1`
- Modify: `.gitignore` (add `dist/`)

**Interfaces:**
- Consumes: Task 4's `FEATHERDESK_SERVER` and `FEATHERDESK_SERVER_FINGERPRINT` build variables, and `scripts/fd-common.ps1` and `scripts/measure-mem.ps1`.

- [ ] **Step 1: Write `release.ps1 -Server <host:port> -Fingerprint <64 hex> [-Out dist]`.** It:
  1. Checks that the fingerprint is 64 hex digits and the server parses as host:port, exiting 2 otherwise.
  2. Sets both variables and runs `cargo build --release -p featherdesk-client -p featherdesk-controller -p featherdesk-server --target-dir target\dist`.
  3. Copies into `$Out\featherdesk-<version>\` (version from the workspace `Cargo.toml`): the three exes, `README.md`, `LICENSE-MIT`, `LICENSE-APACHE`, `docs\self-host.md` and `docs\dev\server.example.toml`.
  4. Writes `SHA256SUMS.txt` (`Get-FileHash`) and zips the folder to `featherdesk-<version>-windows-x64.zip`.
  5. Prints each exe's size and fails (exit 1) if `featherdesk-client.exe` is over 5 MB.

  It never uploads anything.
- [ ] **Step 2: Run** `scripts\release.ps1 -Server 127.0.0.1:47100 -Fingerprint <the e2e server's fingerprint>`. Expected:
  - the zip and sums exist and the client is ≤ 5 MB;
  - the packaged client, started with no arguments against `Start-FdServer`, shows a code;
  - the packaged controller, started with only `--code <that code>` and `APPDATA` in a temp folder (as `Start-FdController` does), reaches the request dialog.
- [ ] **Step 3: Write `mem-check.ps1`.** It follows `e2e-session.ps1`: server, client, controller, Allow. Using `measure-mem.ps1` for 15 s each, it measures:
  - the server idle (client registered, controller signed in);
  - the client idle (code shown);
  - the controller idle (start window, signed in);
  - the client and the controller during the session.

  It prints `PASS`/`FAIL` per row against the Global Constraints table and exits 1 on any FAIL.
- [ ] **Step 4: Run** `scripts\mem-check.ps1`. Expected: every row PASS. A FAIL is not fixed in this plan: record it as `Ruling:` with the measured value, and report it to the owner.
- [ ] **Step 5: Commit** `build: release script and memory check against the targets`.

### Task 6: Docs for users and self-hosters (`docs`)

**Files:**
- Create: `docs/self-host.md`
- Modify: `README.md` (CRLF), `docs/dev/session-test.md`

- [ ] **Step 1: `README.md`.** Rewrite it for users first:
  - **What it is:** keep the first paragraph.
  - **Status:** "v0.1.0, all 7 plans done; Windows 10/11 only".
  - **For the person being helped:** run `featherdesk-client.exe`, read the code to the helper, check the name and click **Allow**. The window says who is viewing, with **Stop** and **Report**.
  - **For the helper:** run `featherdesk.exe`, sign in with GitHub once, type the code. The window menu has "Send Win key and Alt+Tab" and the monitor list.
  - **Language:** the client follows the Windows display language (English or Indonesian); `FEATHERDESK_LANG=en|id` overrides it.
  - **SmartScreen:** "Windows protected your PC" → **More info** → **Run anyway**. Explain that the exes are unsigned, and that some antivirus flags remote-desktop tools. Point to `SHA256SUMS.txt`.
  - Keep **Safeguards** and **Limitations**. Add "one monitor at a time".
  - **Building from source / your own server:** link `docs/self-host.md`.
  - Remove the Plan-by-Plan status paragraph.
- [ ] **Step 2: `docs/self-host.md`:**
  1. What you need: a VPS with a public IPv4 address, UDP 443 (signal), UDP 47101 (relay) and TCP 443 (TCP fallback) open.
  2. A GitHub OAuth app with Device Flow (no secret).
  3. Build the server on Linux: `cargo build --release -p featherdesk-server`. Building needs Rust and a C compiler for the bundled SQLite (`build-essential` on Debian/Ubuntu).
  4. The config, from `docs/dev/server.example.toml`, with `listen = "0.0.0.0:443"`, `relay_listen`, `tcp_fallback = true` and `[limits]`.
  5. The first start prints the fingerprint; the identity file must be kept and backed up, since changing it breaks every copy of the apps.
  6. A systemd unit (`Restart=on-failure`, a dedicated user, `AmbientCapabilities=CAP_NET_BIND_SERVICE` for port 443).
  7. Building apps for your server: `scripts\release.ps1 -Server your.host:443 -Fingerprint <hex>`.
  8. Admin: link `docs/dev/admin.md`.
  9. Updating: stop, replace the binary, start; the database and identity stay.

  If the owner allows pulling the `rust` Docker image (asked at plan review), check the Linux build with `docker run --rm -v ${PWD}:/src -w /src rust:1 cargo build --release -p featherdesk-server` and note the result in the guide. Otherwise record a `Ruling:` that the Linux build is documented but not verified here.
- [ ] **Step 3: `session-test.md`.** Add `mem-check.ps1` and `release.ps1` to the automated list, and the Plan 7 memory table from Task 5 (measured values against the targets) with exe sizes. Under "By hand", add the monitor-picker check and the double-click check.
- [ ] **Step 4: Commit** `docs: README for users, self-host guide, Plan 7 measurements`.
