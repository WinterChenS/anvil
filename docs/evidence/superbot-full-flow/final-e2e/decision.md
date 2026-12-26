# Final E2E: merged Super Bot redesigned UI real desktop acceptance

Date: 2026-12-26 (UTC+8)
Worktree: `/Volumes/work/anvil-wt/pi-superbot-integration` (branch `integration/pi-superbot-candidate`)
Integration HEAD at build: `b732816` (`[SYSTEM-NOTIFY] Merge foreground-gated notifications and Super Bot hooks`)
Temp gate-open worktree: `/Volumes/work/anvil-wt/anvil-final-e2e` (detached, 2-line gate patch only, NOT committed; removed after run)
Evidence dir: `docs/evidence/superbot-full-flow/final-e2e/`
Raw ignored local logs: `.tmp/final-e2e/` (not committed)

This record is cumulative and committed after each scenario; sections are marked with the commit that recorded them.

## 1. Setup (recorded with scenario A/B)

- Temp gate-open patch `temp-build.diff` (2 lines, `crates/anvil-session/src/native_subagents.rs`): `native_execution_enabled()` `false -> true`; `preflight_native_policy` `executionEnabled` check matches `native_execution_enabled()`. Production source in integration remains `false` / default `legacy`.
- Build: `cd /Volumes/work/anvil-wt/anvil-final-e2e && CARGO_TARGET_DIR=/Volumes/work/anvil-target-final-e2e RUSTUP_AUTO_INSTALL=0 cargo build --locked --offline -p anvil` exit 0 (`Finished dev profile in 27.14s`). Binary SHA-256 `8ae39453…8c57`; frontend `dist/index.html` SHA-256 `7caa3f61…48b4` (built from current integration source, copy into temp worktree).
- Temp `.app` wrapper under ignored `.tmp/final-e2e/AnvilFinalE2E.app` (`Contents/MacOS/anvil`, minimal `Info.plist` display name `AnvilFinalE2E`, identifier `app.anvil.desktop.finale2e`, `Resources/libonnxruntime.dylib` copy). Real `/Applications/Anvil.app` untouched.
- Isolated root `.tmp/final-e2e/run1/{data,home,tmp,webview,workspace}` launched via `env -i` with `HOME/TMPDIR/ANVIL_DATA_DIR/ANVIL_WEBVIEW_DATA_DIR/ANVIL_FRONTEND_DIST=<temp-worktree>/frontend/dist/ANVIL_BUNDLED_PI_DIR=<staged bundle-final>/ANVIL_INITIAL_URL=/superbot`.
- Real local endpoint `http://127.0.0.1:3425/v1` verified HTTP 200 before run; isolated `models.json` provider `magpie` / model `auto/deepseek-v4.1-flash` / literal local dummy key (never committed); `settings.json` defaultProvider `magpie`, defaultModel `auto/deepseek-v4.1-flash`, defaultThinkingLevel `medium`; `pi-subagents/runtime-mode.json` `{"schema":1,"mode":"native"}`.
- Isolated catalog seed: first launch discovered bare `pi|auto/deepseek-v4.1-flash`; then inserted isolated custom row `pi|magpie/auto/deepseek-v4.1-flash` (enabled/is_default=1, thinking levels off/minimal/low/medium/high, 1048576/384000) and kept the bare row enabled as `find_model(agent.model_id)` requires it for `create_schedule`; product catalog logic unchanged.
- Local synthetic fixture server (Python stdlib, `127.0.0.1:18475`, no external network): `/start`, `/done`, `/login`, `/slow?n=0..10` (10-step slow flow, final result code `FINAL-E2E-SLOW-DONE-5521`). Metadata-only logging (path/status, no bodies). Synthetic text only, no real credentials/accounts.
- `anvil.log` startup assertion: `pi-subagents: startup assertions passed ... executionEnabled=true, agents=[browser-operator, reviewer, scout, worker]` (temp gate-open build only).

## 2. Scenario matrix

| Scenario | Result | Observed evidence |
|---|---|---|
| A. U1 busy emoji + dot cycle (real UI) | **PASS** | see §3 |
| B. U2 persistent pointer + tabs intact/cleanup (real UI) | **PASS** | see §4 |
| C. Schedule card inline expand/edit on real `/superbot` | pending | recorded in later commit |
| D. V1 notification focus gate + Super Bot hook (desktop best effort) | pending | recorded in later commit |
| E. Cleanup + final regression | pending | recorded in later commit |

## 3. Scenario A — U1 busy emoji + dot cycle (real UI)

Method: enabled Super Bot on `/superbot`; sent synthetic prompt asking for a real browser task on `http://127.0.0.1:18475/slow?n=0` (real main Bot echoed the task; `task-3` kind `browser` created; real `browser-operator` child ran). While `task-3` was running (status `运行中`, step 33 in screenshot, page at `/slow?n=10`), sent a second non-blocking synthetic user prompt ("请用一句话告诉我当前进度。"). The busy placeholder (`superbot-thinking-placeholder`) rendered after the latest user message while the live browser task existed.

- Window screenshots ~538 ms apart:
  - `screenshots/01-busy-browser-dot.png` (+ crop `01-busy-crop-dot.png`): globe emoji `🌐` + one dot `.`
  - `screenshots/02-busy-browser-dotdot.png` (+ crop `02-busy-crop-dotdot.png`): globe emoji `🌐` + two dots `..`
- Visible text in the placeholder is exactly emoji + dots; no tool/action/thinking process words or names are visible in the screenshots. The existing sr-only label stays `正在处理…` per frontend tests.
- Emoji is the browser-operation emoji `🌐` because the selected live task is the running browser task; no bounce/floating (static inline pill in screenshots; source CSS/test assertion in `docs/evidence/superbot-ui/busy-emoji.md`: `.sb-thinking-emoji`/`.sb-thinking-dots` have no animation/transform).
- When the real assistant reply arrived (reply to the status question at 22:43:05 local; notification suppressed log line at `14:43:05` UTC), the placeholder hid: `screenshots/03-busy-hidden-reply.png` (22:43:06) shows the assistant bubble and no placeholder while the browser task is still running. Later reply to the completed task also appended normally.
- Task final state: `task-3` `completed`, step 34, tabId `t1`, attachments 0; binding run `c96c0070…` `completed`; result `complete`/`success:true`/outcome `done`; one `host_wake` delivery ledger. (Only statuses/ids recorded; message texts not committed.)

## 4. Scenario B — U2 persistent pointer + browser tabs intact/cleanup (real UI)

- During the same slow browser task, the synthetic action arrow overlay (`#__anvil_arrow`, injected page runtime, `pointer-events:none`) was visible on the fixture page after host clicks/fills:
  - last observed navigation `/slow?n=10` at `14:42:57` UTC (local 22:42:57); the task kept running until `14:43:10` (`browser: settled no webview`).
  - arrow visible in `01-busy-browser-dot.png` (3.4 s after nav), `03-busy-hidden-reply.png` (9.1 s), `04-pointer-persistent-11s.png` (11.1 s). Default auto-hide is 3.2 s, so the arrow persisting > 4 s (observed 11.1 s) while the task remained active proves persistent pointer mode.
  - Page clicks kept advancing `/slow?n=0` → `n=10` while the arrow was displayed (fixture log 11 sequential `GET /slow 200`, real child completed all 10 steps), confirming the overlay does not block page interaction.
- Tab strip stayed intact while running: AX snapshot has `chat-browser-tabs` (`role=tablist`), current tab `Anvil Final E2E Slow 10` with `关闭标签页 …`, `新建标签页` `+` button, URL field `http://127.0.0.1:18475/slow?n=10`; screenshots show the same tab strip/close/new-tab chrome in the right pane.
- After task completion: owned tab closed, browser pane showed empty state (`没有可在本机预览的页面`), no arrow/page remained (right-pane frames at 22:43:12 local). `task-3` completed/`c96c0070…` completed/host_wake delivery/result outcome `done`.
- UI handoff check: a fresh `/slow?n=8` task ran and reached `/slow?n=9` with arrow visible (`task-13` step 5, tab `t3`, screenshot `05-handoff-running-arrow.png`); clicked `交还给我` at 22:49:19 local. Result: `task-13` status `handoff` (detail `已交由用户接管`), binding run `9986f7be…` `cancelled`, result `stopped`/`success:false`, owned tab `Anvil Final E2E Slow 9` kept open, page normal with no lingering arrow or screenshot (`06-after-handoff-tab-normal.png`). Then closed the kept-open tab via its close button and collapsed the pane (`收起面板`); sidebar tabs returned (`07-after-close-clean.png`).
- Repeated lifecycle: a prior fresh `/slow?n=8` task `task-9` completed (step 6, tab `t2`, binding `ddc435ca…` completed, outcome `done`).
- Cleanup/absence checks: `pi-subagents/agent/agents` empty (no `browser-operator.md`), `extensions` only pre-existing `subagent` (no `superbot-browser`), no child runner processes from the staged bundle after handoff, fixture server metadata log contains only `GET /slow 200` lines. (`superbot/browser/dedicated-blank.html` is the host-owned blank document, unchanged.)
- Ordinary `/chat` browser GUI verification: NOT_RUN in this run (no real model/UI scenario for ordinary chat; code/tests unchanged and covered by existing frontend/Rust tests).

## 5. Commands / exit codes (cumulative)

| Command | Exit | Result |
|---|---|---|
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-final-e2e RUSTUP_AUTO_INSTALL=0 cargo build --locked --offline -p anvil` | 0 | Finished dev 27.14s; binary SHA recorded above |
| `curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:3425/v1/models` | 0 | HTTP 200 real local endpoint |
| `curl http://127.0.0.1:18475/start` | 0 | fixture HTTP 200 |
| desktop interactions via `agent-desktop` (`snapshot --compact`, `click`, `type --headed`, `screenshot --window-id`, `focus-window`, `resize-window`) | — | scenario A/B checks as above |

## 6. Limitations

- macOS arm64 isolated temp gate-open build only; production gate remains `false`/default `legacy`; Windows/Linux/macOS x64 not tested in this final run.
- Catalog seed uses isolated DB provider-qualified row (known B4/PI-09 pattern); product catalog logic unchanged.
- UI handoff task remains in `等待接管` status as in B4; kept-open tab was closed via the tab close button (no resume).
- Ordinary `/chat` browser GUI verification NOT_RUN (no source changes to that path in this run; automated tests cover tab strip).
- Screenshots are window-only images of the isolated synthetic fixture and local Super Bot UI (synthetic prompts/model replies only). Raw AX snapshots, raw logs, isolated DBs, temp `.app`/worktrees remain ignored locally and are not committed.
