# Plan 2 — remote input test record

Run on the owner's laptop (Windows 11, Intel Core Ultra 5 125H, Arc iGPU, 16 GB),
loopback (client and controller on the same PC), release build, 2026-12-08.

## Automated

| Check | Result |
|---|---|
| `cargo test --workspace -- --include-ignored` (incl. `win_input::moves_cursor`) | ✅ 84 passed |
| `scripts/e2e-input.ps1`: click a text box through the controller, type `hi` | ✅ text box contains `hi` (3 of 4 final runs; the failed run lost the foreground before the click) |
| Same script: Shift held through the controller, controller closed → Shift up on the client side | ✅ released within 1 s (2–144 ms over runs) |
| Memory, 60 s session with the mouse moving the whole time | ✅ client avg 84.3 / max 84.6 MB (≤ 90); controller avg 67.3 / max 67.3 MB (≤ 80) |
| Controller without the client's one-time secret is closed (`controller_without_secret_is_refused`); e2e passes `--secret` | ✅ |
| Exe sizes | ✅ client 2.07 MB, controller 2.03 MB |

Loopback notes (not issues on two PCs):

- The controller grabs the mouse while a button is down (so drags can leave the
  window). On one PC the injected click arrives while it still holds the mouse and
  comes back to it; the script posts press and release together to avoid that.
- Input the client injects is tagged; the controller ignores tagged input, so it is
  not sent around in a loop when both run on one desktop.

## Manual (owner present)

| Check | Result |
|---|---|
| "Send Win key and Alt+Tab" on → Win opens Start through the client; off → local | _pending_ |
| Restart as administrator → UAC approved → client title shows "(administrator)", controller shows the restart message | _pending_ |
| After reconnecting: typing into an elevated window (e.g. Task Manager) works | _pending_ |
| Without restart: typing into an elevated window → controller title says "input blocked" | _pending_ |
