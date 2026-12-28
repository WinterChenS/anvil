# WINDOW-CLOSE-SAFE — keep window close responsive with bounded main-thread waits and a recoverable exit prompt

- Date: 2026-12-28
- Worktree: `/Volumes/work/anvil-wt/window-close-safe` (branch `fix/window-close-safe`)
- Base commit: `b56c01c` (`[BROWSER-NATIVE-OCCLUSION] Park native browser view under modals and overlays`)
- Task ID: `WINDOW-CLOSE-SAFE`

## User report

After the app had been open for several hours, clicking the main window's X
button did not close the window. The close button looked dead; only killing the
process recovered it.

## Scope and reproduction honesty

No multi-hour run and no real GUI / `agent-desktop` / microphone / recording
reproduction was performed in this pass, by explicit red-line instruction (no
app launches, no meeting recording/audio/mic capture, no real app data or
processes). This is a code-level investigation and unit/integration test fix,
not an observed real-desktop repro. The report is consistent with several
latent defects proven in the code below; the exact trigger sequence of the
user's incident is not claimed as confirmed.

## Root-cause / risk analysis

The window close event (`CloseRequested`) is delivered and handled on the main
thread. Anything that blocks the main thread or wedges the event loop before
this handler runs makes the X button indistinguishable from a dead button. The
following paths were found in the code and are reachable after long-running
use, when browser tabs, overlays, recordings, notifications, workers and
channels have accumulated and lock contention is more likely:

1. **Browser tab lock ↔ main-thread getter deadlock** — `src-tauri/src/browser.rs`.
   `target_url_title` and `target_post_state` held the `tabs` mutex while calling
   `webview.url()`, a Tauri window getter that synchronously waits on the main
   thread. The main thread's `browser_page_reply` / `tab_by_label` takes the same
   `tabs` mutex. Once a worker held `tabs` waiting on the main thread while the
   main thread waited on `tabs`, both wedged; no further window event could be
   processed. The old helpers also ran `webview.url()` while the tabs lock was
   held in related paths.
2. **Unbounded Tauri window getters on background threads** — a getter
   (`is_visible`, `is_minimized`, `is_focused`, `url`, `bounds`,
   `inner_position`, `scale_factor`, `set_bounds`) sends a message to the main
   thread and waits with no timeout. Calls existed on browser placement/read
   workers (`browser.rs`), the notification path
   (`notifications.rs::main_window_allows_notification`), the meeting overlay
   poller (`src-tauri/src/meetings/overlay.rs`), and Super Bot
   browser host/command paths (`superbot/browser/host.rs`,
   `superbot/host.rs`). A busy, blocked or already-exiting main loop leaves
   those threads stuck forever; if the main thread is waiting on a lock one of
   them holds, or the getter is part of a shutdown path, the window cannot
   close.
3. **Close handler taking `MeetingService.inner`** — `src-tauri/src/desktop.rs`
   called `MeetingService::active_recording()`, which locked `inner` (the mutex
   used by capture start, pause/resume, seal and database operations). A long
   operation holding that lock blocked the main thread inside the close handler.
   `prefs.rs` poisoning is also relevant: a poisoned lock from any earlier panic
   turned `snapshot()` into `Preferences::default()`, whose `closeToBackground`
   is `true` — the X button silently hid the window instead of closing, and
   setters permanently returned a poisoned error.
4. **Lost exit prompt / permanent `prevent_close`** — for a recording, the close
   handler called `api.prevent_close()` and emitted a single
   `anvil://meeting-exit-requested` event. A hidden/minimised/reloading webview
   or a failed listener registration could lose that event; the page never
   answered, so the window stayed open forever and every later X click was
   swallowed by `prevent_close()`.
5. **Unbounded shutdown joins** — `superbot/mod.rs` and `superbot/host.rs` joined
   worker/scheduler/executor/browser/subagent threads with no timeout,
   `channels/runtime.rs` joined the supervisor thread with no timeout, and
   `workers.rs` called `child.wait()` after `kill()` with no bound. One stuck
   thread held the main-thread exit handler.

Why hours of uptime matters: long-running sessions accumulate tabs, secondary
windows, recordings, worker processes and channel threads, so the chance that
any single lock is held by another thread at the moment of a close, or that one
webview event is dropped/lost, grows over time. Once the main thread is wedged
on any of the above, no close event is ever processed.

## Fix summary

- **New bounded main-thread primitive** — `src-tauri/src/main_thread.rs`:
  `run_on_main` with a timeout and safe `None` fallback, pure
  `dispatch_bounded`, `join_bounded` and `join_all_bounded` (detach at the
  deadline rather than blocking). Covers the main-thread hop and shutdown joins.
- **Browser deadlock and getters** — `src-tauri/src/browser.rs`:
  `with_tab` / `with_target_tab` clone the tab under the tabs lock and release
  it *before* any window getter; `url_title_for_tab`, `page_url`, timeout
  logging, placement read-back, trusted-input focus/scaling/origin read and
  drift checks now go through bounded main-thread dispatch and fall back to
  cached tab state or a safe error.
- **Close handler lock-free** — `src-tauri/src/meetings/service.rs` publishes a
  `recording_summary` `(id, state)` on start, pause/resume and stop (and clears
  it on stop); `active_recording()` reads the lock-free `recording_active` flag
  plus that summary, never `inner`. A poisoned service lock answers `None` so
  the close preference acts instead of leaving a dead prompt.
- **Recoverable exit prompt** — `src-tauri/src/state.rs` adds
  `ExitPromptState` / `ExitPromptView` with token-based open, acknowledge
  (stale token cannot acknowledge a newer prompt), `unacknowledged`, view and
  clear; registered in `desktop.rs`. `meeting_exit_prompt` command
  (`meetings/commands.rs`, `lib.rs`, `desktop.rs`, capability
  `allow-meeting-exit-prompt`, `permissions/anvil.toml`, `host_contract.rs`)
  lets the page read and acknowledge the open prompt. The close handler records
  the prompt with the emitted event's token and schedules a bounded 4-second
  fallback that applies the user's `closeToBackground` preference if the page
  never acknowledged it. `meeting_exit_choice` clears the prompt on `continue`
  and on both success and failure of `stop` so a failed seal cannot leave the
  close button dead. `meetings/overlay.rs` overlay polling and
  `notifications.rs` / Super Bot window-state reads now use bounded dispatch.
- **Frontend recoverability** — `frontend/src/meetings/client.ts` exposes
  `meetingExitPrompt(ack?)` and optional `token` on `MeetingExitRequest`;
  `MeetingExitDialog.tsx` retries failed listener registration with bounded
  backoff, polls the host prompt every second when no dialog is open, acks the
  prompt token, and suppresses duplicate events for an already-continued token.
- **Poisoned preference recovery** — `src-tauri/src/prefs.rs`: `snapshot()` and
  all setters recover the poisoned guard instead of defaulting to
  `Preferences::default()` / returning an error, preserving the user's
  `closeToBackground` and `notifyOnCompletion` choices.
- **Bounded shutdown** — `superbot/mod.rs`, `superbot/host.rs`,
  `channels/runtime.rs` use bounded joins; `workers.rs` kills and reaps with a
  500 ms `try_wait` bound.

## Tests and validation

New/updated tests:

- `src-tauri/src/main_thread.rs` (7 tests): inline/other-thread dispatch,
  never-run and rejected dispatch are bounded, finished join, stuck thread
  detaches at deadline, `join_all_bounded` counts only still-running threads.
- `src-tauri/src/browser.rs` (`target_reads_release_the_tabs_lock_before_reading_window_state`):
  `with_tab` / `with_target_tab` run closures with the tabs lock free, lost
  binding returns an error and post-state reads without recursion.
- `src-tauri/src/meetings/service.rs` (3 tests): `active_recording` does not
  wait behind a held `inner` lock, poisoned lock falls back to `None`, published
  summary stays honest across pause/resume/stop paths.
- `src-tauri/src/state.rs` (2 tests): token ack/clear behavior and poisoned
  prompt lock does not wedge close.
- `src-tauri/src/prefs.rs` (2 tests): poisoned store preserves
  `closeToBackground` / `notifyOnCompletion` and later writes keep working.
- `src-tauri/src/desktop.rs` (`an_unacknowledged_exit_prompt_falls_back_to_the_close_preference`):
  fallback matches close preference and ignores recording.
- `frontend/src/pages/meetings/__tests__/meetingExit.test.tsx` (3 new tests, 11
  total): recovers lost event from host prompt state with token ack, retries
  failed listener registration, and does not reopen a dismissed prompt on a
  duplicate event.
- `src-tauri/tests/host_contract.rs`: capability/command allowlist includes
  `allow-meeting-exit-prompt`.

Validation commands (macOS arm64, Rust 1.95.0):

| Command | Result |
|---|---|
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline --workspace` | exit 0 — 1429 passed, 0 failed, 52 ignored (anvil lib 766 passed / 24 ignored, host_contract 32 passed, session_contract 24 passed, etc.) |
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo check --locked --offline -p anvil --tests` | exit 0 — no new warnings in changed files |
| `npm --prefix frontend test -- --run` | exit 0 — 147 files / 1398 tests passed |
| `npm --prefix frontend test -- --run src/pages/meetings/__tests__/meetingExit.test.tsx` | exit 0 — 1 file / 11 tests passed |
| `npm --prefix frontend run build` | exit 0 — `tsc -b && vite build` succeeded |
| `git diff --check` | exit 0 — clean |

## Limitations

- Verified on macOS arm64 only, in isolated temp paths; no real desktop GUI,
  WebView, tray, microphone or recording session was exercised.
- The original multi-hour incident was not reproduced end-to-end; the fix
  removes proven latent deadlocks/unbounded waits/lost-prompt paths but cannot
  claim to have reproduced the user's identical trigger.
- Old saved preferences/state from prior versions are untouched; poisoned-lock
  recovery applies in-process.
- `cargo check` still reports pre-existing warnings elsewhere in the repository
  (unrelated files/functions not touched by this change).

## Follow-up

- A real-desktop acceptance run (separate, isolated) should exercise: close
  while idle after a long session with a browser tab open; close while a
  recording runs with the window hidden and with a deliberately lost/unregistered
  exit event; close after toggling `closeToBackground` off; repeated open/close
  of the native browser pane to confirm no tab-lock stall.
- If the user can still reproduce the dead X, capture a thread backtrace/sample
  of the stuck process (main thread stack) before killing it to identify any
  remaining synchronous main-thread wait not covered here.

## Addendum (2026-12-28): remaining main-window lookups

The E2E run in `docs/evidence/desktop/superbot-full-flow/final-fixes-e2e/`
found that `get_webview_window("main")` also answers `None` once the main window
owns a child webview (any kept browser-pane tab); `tray.rs` (`8b562a8`) was
switched to `get_window("main")` for hide/show. This pass switched the remaining
`src-tauri/src` call sites to handle forms that survive child browser webviews:

- `tray::main_window` is now `pub(crate)` and reused by `workspace.rs` (macOS/Linux
  folder/file dialog parent), `meetings/commands.rs` (`meeting_export_audio`
  save-dialog parent), and `meetings/overlay.rs` (`focus_main`
  unminimize/show/focus and the overlay poller's `main_in_front` `is_focused`
  read, still through the bounded `main_thread::run_on_main` hop).
- `desktop.rs` macOS fullscreen title-bar inset refresh reads `is_fullscreen`
  from the plain window handle and runs the `eval` on `get_webview("main")`,
  which keeps its own label next to browser child webviews.
- `src-tauri/tests/host_contract.rs` adds
  `main_window_lookups_survive_child_browser_webviews`: it walks `src-tauri/src`
  and fails if any non-comment line calls `get_webview_window("main")`, and
  pins the shared helper's signature.

Validation (macOS arm64, Rust 1.95.0, no GUI/app launch):
`cargo check --locked --offline -p anvil --tests` exit 0;
`cargo test --locked --offline --workspace` exit 0 (1438 passed, 0 failed,
52 ignored; `host_contract` 34 passed); focused lib filters `tray`, `workspace`,
`desktop`, `meetings` all passed; `git diff --check` clean. Real-desktop
re-verification with a browser tab open is still pending.
