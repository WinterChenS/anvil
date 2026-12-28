# FINAL-FIXES-E2E — isolated real desktop + real model acceptance after credential display, occlusion, timeline, Anvi rename and window-close fixes

Date: 2026-12-28 (UTC+8)
Worktree: `/Volumes/work/anvil-wt/pi-superbot-integration`
Branch: `integration/pi-superbot-candidate`
Base HEAD at start: `463953f` (`[WINDOW-CLOSE] Keep window close responsive with bounded main-thread waits and recoverable exit prompt`)
Fix commit: `8b562a8` (`[WINDOW-CLOSE] Hide and reopen the main window via its window handle when browser tabs exist`)
Evidence dir: `docs/evidence/superbot-full-flow/final-fixes-e2e/`
Raw ignored local logs/data: `.tmp/final-fixes-e2e/` (not committed; contains the raw local AX snapshots taken while typing the modal and the raw unredacted screenshots)

## 0. Result in one table

| Check | Result | Evidence |
|---|---|---|
| Build from HEAD + rebuilt frontend dist; temp `.app` wrapper | **PASS** | §1 |
| Flow A: `Anvi` naming (sidebar nav, page heading/aria, settings section) | **PASS** | §2.1, `01-anvi.png` |
| Flow A: user bubble / snapshot display text preserved; `state.json` `text` original + `modelText` marker; snapshot has no `modelText` | **PASS** | §2.2 |
| Flow A: model dispatch → browser auto-login via saved credential (no card/handoff) → `/logs` → task completed → real-model reply with title + code | **PASS** | §2.3, `02-flow-a-complete.png` |
| Flow A: encrypted catalog row `superbot-login:<origin>`, no plaintext in catalog bytes, no raw values in logs | **PASS** | §2.4, §4 |
| Flow A: close (native X) with `closeToBackground=false` → window closes, process exits ≤ 5 s | **PASS** (0.109 s) | §5 |
| Flow B: wrong inline credential → auto-login fails → handoff + credential card + real-model handoff reply | **PASS** | §3.1 |
| Flow B: kept browser pane + credential modal → native child view parked to zero bounds, whole empty modal visible/clickable | **PASS** | §3.2, `03-flow-b-modal-parked.png` |
| Flow B: card save (correct credential + save checked) → saved, view restores, host event wakes model → real ack → re-dispatch → auto-login with new credential → `/logs` → completion reply; one user message, no second credential request | **PASS** | §3.3 |
| Flow B: timeline order user → handoff → ack → completion, non-decreasing `at`, completion timestamp is real finish time; frontend renders ack before completion | **PASS** | §3.4, `04-flow-b-order.png` |
| Flow B: close (native X) with default `closeToBackground=true` hides the window ≤ 2 s with the process resident | **FAIL on 463953f → fixed in `8b562a8` → PASS after re-run** | §3.5, §5 |
| Plaintext/encryption scan booleans (Flow A + Flow B) | **PASS** | §4 |
| Cleanup of own processes/temp; clean tree | **PASS** | §6 |

Flow A and Flow B were both re-run on the fixed binary (`0df5e7a2…`, commit `8b562a8`) in fresh isolated data dirs (`flow-a2`, `flow-b2`). All four committed screenshots come from that fixed build.

## 1. Environment, isolation and build

- Isolation (both flows, fresh data dir per flow): `.tmp/final-fixes-e2e/flows/<flow>/run/{data,home,tmp,webview,workspace}` with `env -i HOME TMPDIR PATH ANVIL_DATA_DIR ANVIL_WEBVIEW_DATA_DIR ANVIL_FRONTEND_DIST ANVIL_BUNDLED_PI_DIR=/Volumes/work/anvil-wt/pi-subagents-20261225/.tmp/pi-subagent-02/bundle-final ANVIL_INITIAL_URL=/superbot`.
- Temp `.app` wrapper `.tmp/final-fixes-e2e/AnvilFinalFixesE2E.app` (display name `AnvilFinalFixesE2E`, bundle id `app.anvil.desktop.finalfixese2e`, built binary + copied `libonnxruntime.dylib`); `/Applications/Anvil.app`, `~/.anvil`, `~/.pi`, PATH Pi and PID 96292 untouched. Only one of our GUI app instances ran at a time.
- Real local model endpoint: `GET http://127.0.0.1:3425/v1/models` → HTTP 200 before the run; isolated `models.json` provider `magpie`, model `auto/deepseek-v4.1-flash`, literal local dummy key (never committed). Native `browser-operator` sessions record `model_change magpie auto/deepseek-v4.1-flash`; the app log asserts `pi-subagents: startup assertions passed … executionEnabled=true`.
- Synthetic fixture: local Python stdlib loopback server (`fixture_server.py`, ephemeral port per flow): `/login` form with `username` text field + `password` field, page-side JS memory check of the synthetic values, success → `/logs` (`<h1>Synthetic Log Hub</h1>`, `结果代码：ILOG-7421`), failure → `登录失败` page that keeps the password field. Server logs only method/path/outcome counters. No external site, real account or real credential. No meetings/audio/microphone/recording path touched.
- Builds (worktree):
  - `npm --prefix frontend run build` (`tsc -b && vite build`) exit 0; `frontend/dist/index.html` SHA-256 `94a36794…6e93`.
  - `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo build --locked --offline -p anvil` exit 0. Binary `0df5e7a29274a15f4904bc30ffd625026c90a0b9e43ff59b0234bcc95f360ab4` (before the window fix: `3e745b8c…f2efc`).
- Flow A isolated preferences `preferences.json` pre-set `closeToBackground: false` (verified in the Settings switch `关闭窗口时驻留后台` value `0`); Flow B had no `preferences.json` (default `true`).

## 2. Flow A — inline credential + display preservation + close quit (run `flow-a2`, window `w-57999`, fixture port 57784)

Sent one message (136 chars) in the screenshot-like format: `打开http://127.0.0.1:57784/login?next=/logs 账号：<synthetic-account> 密码：<synthetic-password> 登录后进入日志页，告诉我日志页标题和页面上的结果代码。` (synthetic values never written into this evidence).

### 2.1 Anvi naming — PASS

- AX: webarea title `Anvi · Anvil`; sidebar link `Anvi` (`nav-superbot`); page heading `Anvi`; welcome heading `和 Anvi 聊聊`; composer label `给 Anvi 的消息`. No `超级 Bot` visible in nav/page text. Screenshot `01-anvi.png` (taken before sending; empty page).
- Settings (`/settings`, visited from the Tools menu on the fixed build): nav button `Anvi`, section heading `Anvi`, switch `启用 Anvi` `checked`, switch `关闭窗口时驻留后台` value `0`.
- Host log `i18n-title: title=Anvi · Anvil`. No meeting/recording UI used.

### 2.2 User display vs model context — PASS

- Host `state.json`: `msg-1` (`user`) `text` length 136 **equals the typed message** (synthetic account + password kept for display; no `[凭证已通过安全存储提供]` marker); `modelText` length 103 contains the marker and **0** occurrences of the synthetic account/password.
- Trusted-UI AX user bubble: length 136, 0 marker, same text as typed (no `modelText` rendered). `modelText` never left the host: `message_snapshot_values` exposes only `id/role/text/at/attachments`; focused Rust tests `superbot::credential_tests` (14 passed) assert snapshot messages have no `modelText`.
- Full data-dir scan (1757 files): synthetic account/password found only in `superbot/state.json` (the requested visible text); `data/logs/anvil.log`, fixture log and app stdout: 0 hits. `models.json` / `pi-subagents/agent/models.json` contain only the local dummy key (ignored config).

### 2.3 Auto-login browser task + real-model reply — PASS

- Model dispatched native browser task `task-3` (`browser`, `completed`, 0 attachments, no credential request; `pending` empty, no `credential` keys in `state.json`). Browser-operator tool calls: `browser` ×4 + `structured_output` only — no `fill`/`click`/`press`; the host filled and submitted the saved credential.
- Fixture counters: `outcomes {ok: 1, invalid: 0}`, `pages {login: 2, logs: 1}` (`/login` ×1 is the setup curl probe + ×1 browser; `POST /outcome` ok ×1; `GET /logs` ×1). No credential card, no handoff, no repeated credential request.
- Host log page sequence: `dedicated-blank.html` → `http://127.0.0.1:57784/logs` → (tab closed after completion).
- Real-model completion reply (`msg-4`, 52 chars): `已登录并进入日志页：页面标题为「Synthetic Log Hub」，结果代码为「ILOG-7421」。` (generated by the real model; varies per run).
- Timestamps: `msg-1` at `1798433377903`, `msg-2` (dispatch ack) at `1798433377903`, `msg-4` (completion) at `1798433412485` (+34 582 ms) — non-decreasing.
- Screenshot `02-flow-a-complete.png`: full window, completed flow; the synthetic account and password values in the user bubble are covered by opaque rectangles (composited over the raw window capture; raw kept only in ignored `.tmp`).

### 2.4 Encrypted catalog — PASS

- One catalog row `superbot-login:http://127.0.0.1:57784`, ciphertext length 221, prefix hex `D94D70093F84E3CC` (ciphertext only).
- Plaintext marker hits in `catalog.sqlite` / `-wal` / `-shm` bytes: **0** (`sqlite` 139 264 B, `-shm` 32 768 B, `-wal` 0 B).

## 3. Flow B — wrong credential → handoff → card save auto-continue → occlusion/timeline → default close (run `flow-b2`, window `w-58014`, fixture port 57996)

Sent one message (135 chars) in the same format with a **wrong** synthetic password for the same account and `/login?next=/logs`.

### 3.1 Handoff + credential card — PASS

- `task-3` `browser` `handoff` (`页面仍显示密码输入框，登录未确认成功，需要用户接管`) with attachment `credential_request` `cred-task-3`, fields `username` + password, `resolvedAt: null`.
- Real-model messages: `msg-2` (dispatch, 49) and `msg-4` (handoff explanation, 123, tells the user the credential card auto-continues). User bubble still the original typed text (no marker; see §3.4).
- Fixture: first browser login with the wrong credential → `POST /outcome` (invalid); `outcomes invalid: 1`, stays on the `登录失败` page with the password field; kept tab `Local Synthetic Login Failed` visible in the pane.
- Credential modal opened via the card `添加` button: empty (`用户名`/`密码` values empty, `保存到安全凭证存储` checked).

### 3.2 Occlusion / native pane parking — PASS

- Kept handoff pane before the modal: `browser: settled asked 788,153 392x667; view reports 788,153 392x667`.
- On modal open (04:53:00): `browser: settled asked -20000,-20000 1x1; view reports -20000,-20000 1x1` — the native child view is parked to zero/off-screen bounds; the AX snapshot no longer exposes the page fields as on-screen and the whole empty modal is visible and interactive in `03-flow-b-modal-parked.png` (the pane area behind the dialog is blank; only the DOM tab strip/URL bar remain).
- No values are in that screenshot: it was taken before typing, and the timeline is scrolled so the user bubble is not visible.

### 3.3 Save → auto-continue → completion — PASS

- Typed the synthetic account + **correct** synthetic password into the modal via `agent-desktop type --headed` (values never printed or screenshotted), save checkbox stayed checked (`states: ['checked']`), clicked `输入` (`agent-desktop click`, accessibility action).
- Attachment became `resolvedAt: 1798433688309`, `savedAt: 1798433688309`, `savedFields` contains both fields (`username` and the password key); card showed `已保存`.
- View restored: 04:54:48 `browser: settled asked 788,153 392x667; view reports 788,153 392x667`.
- Host event woke the real model: `msg-6` (ack, 76 chars, `at 1798433688309` = save instant) announces it will re-dispatch the original goal — generated by the model, not hardcoded.
- New browser task `task-7` (`browser`, `completed`) auto-used the newly saved credential: fixture `POST /outcome` ok ×1, `GET /logs` ×1 (`outcomes {ok: 1, invalid: 1}`, `pages {login: 3, logs: 1}` — 1 curl probe + 1 wrong attempt + 1 auto-login). `passwordField`/saved-credential hint in task detail; browser-operator tool calls contain no credential values.
- Real-model completion reply `msg-8` (132 chars, `at 1798433726926`, +38 617 ms after the ack; +176 118 ms after handoff) reporting `/logs`, result code `ILOG-7421` and the log lines. (Observation: in this run the model quoted the title as `Log Hub` because the host secret-pattern redactor had turned `passwordField=false; title="Synthetic Log Hub"` into `passwordField=*** Log Hub"` in the browser tool text — unrelated to this task's fixes; result code and page facts are real. In the pre-fix run the same model quoted `Synthetic Log Hub`.)
- Exactly **one** user message in the thread; no second credential request (`task-3` attachment resolved once, only two tasks). No user second message was sent by the harness.

### 3.4 Timeline order — PASS

Host `state.json` array order and timestamps (non-decreasing):

| # | id | role | `at` (Unix ms) | length |
|---|---|---|---:|---:|
| 1 | `msg-1` | user | `1798433533173` | 135 |
| 2 | `msg-2` | assistant (dispatch ack) | `1798433533173` | 49 |
| 3 | `msg-4` | assistant (handoff) | `1798433550998` | 123 |
| 4 | `msg-6` | assistant (save ack) | `1798433688309` | 76 |
| 5 | `msg-8` | assistant (completion) | `1798433726926` | 132 |

- `at` non-decreasing; the completion timestamp is the real finish time (+38.6 s after the ack; it is not the stale send time `1798433533173`).
- Frontend DOM/AX order (snapshot after completion): index 16 user bubble → 19 dispatch → 25 handoff → 28 ack → 31 completion. The ack renders before the completion.
- User bubble: length 135 = typed original, no marker; `modelText` (host only) has the marker and 0 synthetic values.
- `04-flow-b-order.png`: window capture showing the saved card, handoff, ack (`凭证已保存…`) and completion (`已完成读取…`) bubbles in that order; the user bubble is scrolled out of view and the fixture form fields are empty placeholders (no values in the image).

### 3.5 Default close behaviour (`closeToBackground=true`) — FAIL on base, FIXED and PASS after `8b562a8`

Two phases, same scenario (completed Flow B with the kept handoff browser tab still open in the right pane):

1. **Base build `463953f` (binary `3e745b8c…`) — FAIL (reproduced twice).** Clicking the native Close button logged, in order:
   `error: tray: the main window is unavailable to hide` → `window-options: close -> hidden to background` → `error: window-options: close -> hide to background did not confirm; retrying once` → `error: tray: the main window is unavailable to hide` → `error: window-options: close -> hide to background retry failed`.
   The window `w-57983` stayed `visible: true`, focused, and the process alive. This is the user-visible "X does nothing" bug: hide-to-background could not find the main window whenever a browser tab existed.
2. **Root cause.** Tauri 2.12.5 `Manager::get_webview_window("main")` → `manager.get_webview("main")` → only returns when `Window::is_webview_window()`, which is `self.webviews().iter().all(|w| w.label() == self.label())`. Every browser-pane tab is a child webview of the main window (`browser.rs` `window.add_child(WebviewBuilder::new(tab.label, …))`), so after any tab was added `get_webview_window("main")` returned `None`. The same lookup sat in `tray.rs` `hide_main_window`, `show_main_window`, the tray menu visibility check and the Win32 helpers.
3. **Fix (`8b562a8`, separate commit).** `tray.rs` resolves the main window through one `main_window(app) = app.get_window("main")` helper (`tauri::Window`, valid while the window exists regardless of child webviews) at all six lookup sites. Regression guard test in `src-tauri/tests/host_contract.rs`: `tray_window_controls_use_the_window_handle_not_the_webview_window`.
4. **Re-run on the fixed binary (`0df5e7a2…`) — PASS.** Flow B re-run (`flow-b2`) then native Close click (same method): log `window-options: close -> hidden to background` (no error lines), emitted in the same second as the click (0.0 s); `agent-desktop list-windows --app AnvilFinalFixesE2E` returned no window; `snapshot --window-id` → `ACTION_NOT_SUPPORTED` (no accessible main window); PID alive. Verified the app was not dead: `open -b app.anvil.desktop.finalfixese2e` (Dock reopen) brought the same window `w-58014` back visible/focused (1180×820), pane re-settled (`browser: settled asked 788,153 392x667`); a second Close hid it again cleanly. Only then was own PID terminated for cleanup.

## 4. Plaintext / encryption scan (booleans only, no values)

| Check | Flow A (`flow-a2`) | Flow B (`flow-b2`) |
|---|---|---|
| Data files scanned | 1757 | 1780 |
| Synthetic account/password in `data/logs/anvil.log` | 0 | 0 |
| Raw values in fixture log / app stdout | 0 | 0 |
| Raw values in data dir | only `superbot/state.json` (requested visible chat text) | only `superbot/state.json` (requested visible text: account + wrong password) |
| `modelText` raw values | 0 | 0 |
| Catalog credential rows | 1 `superbot-login:http://127.0.0.1:57784` (len 221) | 1 `superbot-login:http://127.0.0.1:57996` (len 213) |
| Plaintext in `catalog.sqlite`/`-wal`/`-shm` bytes | 0 | 0 |
| Committed evidence text/screenshots contain raw synthetic values | no (02 redacted with opaque rectangles; 01/03/04 contain no credential text) | no |
| Local dummy model key in committed evidence | no (only in ignored isolated `models.json`) | no |

Raw AX snapshots (taken while typing the modal) and the unredacted screenshots exist only under ignored `.tmp/final-fixes-e2e/` and are not committed.

## 5. Window-close test method and timing

Method: `agent-desktop snapshot --window-id <w>` → find the native window button `role=button, name="Close"` (macOS red traffic light) → `agent-desktop click <ref>` (accessibility press action, no synthetic key / no force-kill). Timing measured around the click call by polling `kill -0 <own pid>` and `list-windows --app AnvilFinalFixesE2E`.

| Run | Preference | Result | Timing |
|---|---|---|---|
| Flow A (`flow-a2`, fixed build) after task completed, pane idle | `closeToBackground=false` | log `window-options: close -> exiting`; PID gone; `list-windows` → `APP_NOT_FOUND` | PID gone **0.109 s** after click (≤5 s) |
| Flow B (`flow-b2`, fixed build) with kept handoff tab open | default `true` | log `window-options: close -> hidden to background` (no errors); `list-windows` empty; `snapshot` `ACTION_NOT_SUPPORTED`; PID alive; `open -b` reopened the window; second close hid again | hidden log same second (0.0 s); window gone from `list-windows` on the next poll (≤2 s) |
| Flow B base build `463953f` (for the record) | default `true` | FAIL: window stayed visible, process alive, `tray: the main window is unavailable to hide` ×2 | n/a |

## 6. Commands and exit codes

| Command | Exit | Result |
|---|---:|---|
| `npm --prefix frontend run build` | 0 | `tsc -b && vite build`; dist index SHA `94a36794…` |
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo build --locked --offline -p anvil` (pre-fix) | 0 | binary SHA `3e745b8c…` |
| same build after fix commit | 0 | binary SHA `0df5e7a2…` |
| `cargo check --locked --offline -p anvil --tests` | 0 | no new warnings in changed files (pre-existing warnings only) |
| `cargo test --locked --offline -p anvil --test host_contract tray_window_controls_use_the_window_handle_not_the_webview_window` | 0 | 1 passed (fails before the tray fix) |
| `cargo test --locked --offline -p anvil --test host_contract` | 0 | 33 passed; 0 failed |
| `cargo test --locked --offline -p anvil --lib superbot::credential_tests` | 0 | 14 passed; 0 failed (snapshot has no `modelText`, display/model separation) |
| `cargo test --locked --offline -p anvil --lib tray` | 0 | 2 passed |
| `cargo test --locked --offline -p anvil --lib desktop::` | 0 | 5 passed |
| `curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:3425/v1/models` | 0 | 200 |
| `git diff --check` | 0 | clean (before each commit) |

Desktop automation: `agent-desktop` (`snapshot --compact`, `click`, `type --headed`, `screenshot --window-id`, `list-windows --app`, `focus-window`, `open -b`), driven by ignored `.tmp/final-fixes-e2e/ui.py` helpers. Screenshot hashes: `01-anvi.png` `47cececf…`, `02-flow-a-complete.png` `84d9bddb…`, `03-flow-b-modal-parked.png` `45203b47…`, `04-flow-b-order.png` `0404ad3a…`.

## 7. Limitations and residual risks

- macOS arm64 only (isolated temp `.app`, temp data dirs). Windows 10 22H2 / Linux / other architectures were not run here; the tray fix is platform-neutral, but the Win32-only `tray.rs` code paths were not executed on this host (compile-checked only on macOS for the shared code; the `cfg(windows)` block was reviewed by hand).
- The original multi-hour reproduction was not attempted; the close checks were run right after a completed conversation (Flow B with a kept browser tab open, Flow A without any tab).
- No meeting/recording/exit-prompt path was exercised (red line: no meetings/microphone/audio/recording).
- Synthetic fixture only: no external site, real account or real credential; all model calls hit the local magpie endpoint (real model, model replies vary — observed in Flow B's title paraphrase, see §3.3).
- Other `get_webview_window("main")` call sites outside `tray.rs` remain and have the same root-cause behaviour while a browser tab exists: `desktop.rs` fullscreen title-bar inset refresh, `workspace.rs`/`meetings/commands.rs` dialog parent, `meetings/mod.rs` overlay focus/`main_in_front` poll. They were left out of this minimal fix and should be switched to `get_window("main")` (or `get_webview("main")` where `eval` is needed) in a follow-up.
- Flow A's `closeToBackground=false` preference was pre-written into the isolated `preferences.json` and confirmed by the Settings switch value and by the close behaviour; it was not toggled through the UI in the same run.
- `state.json` intentionally stores the user's original typed text (including the synthetic values) for the visible bubble; this is the requested display-preservation behaviour and remains inside the ignored isolated data dir.
- Flow B run `flow-b2` fixture `/login` count includes one setup `curl` probe; the real browser made exactly one wrong and one successful login.
- Observation (out of scope of this task, not a failure of the listed checks): the host secret-pattern redactor can mangle browser tool text that looks like `key=value` (seen as `passwordField=*** Log Hub"` in the Flow B task detail), which made the model quote the title as `Log Hub`; result code `ILOG-7421` was reported correctly.

## 8. Cleanup

- Own isolated app PIDs (`45507`, `48042`, `52975`, `53709` — including the short-lived flow A settings re-check instance, which exited through its own close button) and fixture PIDs (`45457`, `48008`, `52961`, `53695`) were all terminated and verified gone; `pgrep -fl "final-fixes-e2e|AnvilFinalFixesE2E"` returned no process; `agent-desktop list-windows --app AnvilFinalFixesE2E` → `APP_NOT_FOUND`; no UI windows or child runners left.
- Real `/Applications/Anvil.app` (PID 96292), `~/.anvil`, `~/.pi`, PATH Pi, real accounts/credentials/bridge/connectors untouched.
- Raw `.tmp/final-fixes-e2e/` stays ignored locally (not committed); committed files: `decision.md`, `metadata.json`, `screenshots/01..04*.png`, and the separate fix commit `8b562a8` (`src-tauri/src/tray.rs`, `src-tauri/tests/host_contract.rs`). No merge/push/tag.
