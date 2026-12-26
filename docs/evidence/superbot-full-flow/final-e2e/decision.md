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
| C. Schedule card inline expand/edit on real `/superbot` | **PASS** | see §5 |
| C-fix. Real-desktop bug found (toggle notice duplicated `已`) | **FIXED** | source commit `d4319d6` + tests; re-verified live after dist rebuild/restart (`§5.6`, `§7`) |
| D. V1 notification focus gate + Super Bot hook (desktop best effort) | **PARTIAL** | see §6: focused suppression PASS; background gate PARTIAL (host log + unfocused state observed; OS Notification Center entry not observable); test button PASS (UI notice + host log)
| E. Cleanup + final regression | **PASS** | full frontend 140 files / 1303 tests, Rust workspace 1293 passed / 0 failed / 47 ignored, runtime check exit 0, tsc/build exit 0; temp worktree/target/.app/processes removed/clean (`§7.1`, `§9`) |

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

## 5. Scenario C — Schedule card inline expand/edit on real `/superbot`

Method (no fallback seed): real main Bot emitted a real `create_schedule` action through the real deepseek endpoint; the host prepared the approval card; the approval was clicked in the local UI; the real host executed `create_schedule` and persisted the schedule; the inline editor then used real `schedule_overview` / `schedule_save` / `schedule_toggle` calls. Synthetic prompt only (explicit name/cron/timeZone/prompt; no quotes), no real user data.

### 5.1 Real create_schedule + approval

- Assistant message `msg-15` requested `create_schedule`; host created approval `ap-17` title `确认动作：create_schedule` (preview: readonly schedule, Bot `Default Agent`, UTC offset 0) and task `task-16` (`action`, awaiting approval) with the confirmation card rendered inside the assistant bubble (`screenshots/08-schedule-approval-card.png`: 批准执行 / 拒绝, expiry/remaining).
- Clicked `批准执行` at 22:56:22 local; `approvalHistory` recorded `ap-17` `approved` (decidedAt `1798296982392`), live approvals empty; `task-16` became `completed` (`已完成`) and attached a real `schedule` attachment: `scheduleId sch-1798296982394-20255-0`, name `早间站会提醒`, cron `0 9 * * 1-5`, detail `Asia/Shanghai`, nextRunAt `2026-12-28T09:00:00Z` (`screenshots/09-schedule-after-approve.png`, sidebar `已启用 1 项` + item).
- Isolated `sessions.sqlite` `schedules` row: `id sch-1798296982394-20255-0`, `enabled 1`, `permission readonly`, `agent_id default` / `Default Agent`, `runtime_id pi` / `model auto/deepseek-v4.1-flash`, `time_zone Asia/Shanghai`, `utc_offset_minutes 0`, `next_run_at 2026-12-28T09:00:00Z`, `created_at 2026-12-26T14:56:22Z`.

### 5.2 Inline expand (no route navigation)

- Clicked the card button `查看预定任务` in the task bubble. Route marker stayed `SUPERBOT timeline · /superbot` before and after; no `/schedules` route, no hardcoded navigation; sidebar remained visible. Panel expanded inline (`loading` -> `ready` from real `schedule_overview`).
- Fields reflected the real host row: 任务名称 `早间站会提醒`, 计划（cron） `0 9 * * 1-5`, 时区 `Asia/Shanghai`, 执行指令 `汇总今日站会待办并给出简短提醒。`, 启用状态 checked/启用中; facts Bot `Default Agent · default`, 模型 `pi/auto/deepseek-v4.1-flash`, 权限 `只读`, 输出位置 `—`, 下次运行 `12/28 17:00`, 上次运行 `—`, 上次状态 `—`, 任务 ID `sch-1798296982394-20255-0` (`screenshots/10-schedule-inline-expanded-edited.png`).
- No raw i18n keys in any AX snapshot (`superbot.attachment.schedule` / `schedules.*` literal keys absent; `ax-summary.json` token counts only).

### 5.3 Edit + real schedule_save + sidebar refresh

- Edited all four fields in the inline panel via real keyboard input: name `站会提醒-已编辑`, cron `30 8 * * 1-5`, timezone `Asia/Tokyo`, prompt `汇总今日站会待办并提醒跟进。`. Composer draft `草稿保持可用` was typed while the panel was open and remained enabled/present.
- Clicked `保存修改` at 22:59:47 local -> real `schedule_save`. Inline notice `已保存「站会提醒-已编辑」`; card heading/summary updated to `规则 30 8 * * 1-5 · 下次运行 12/28 08:30 · Asia/Tokyo`, cron hint `下次运行：12/28 08:30`; panel fields updated; sidebar 预定任务 refreshed: `已启用 1 项`, item `站会提醒-已编辑` / `30 8 * * 1-5` / `下次 12月28日 08:30` (`screenshots/11-schedule-inline-saved.png`).
- Isolated `schedules` row after save: `name 站会提醒-已编辑`, `cron 30 8 * * 1-5`, `time_zone Asia/Tokyo`, `utc_offset_minutes 480`, `prompt 汇总今日站会待办并提醒跟进。`, `next_run_at 2026-12-28T00:30:00Z`, `updated_at 2026-12-26T14:59:47Z`, `created_at` unchanged. Observed behavior (existing schedules contract, not changed): inline save writes the current system UTC offset into `utcOffsetMinutes` (0 -> 480) and recomputes next run; `timeZone` is the stored display label. Composer draft still `草稿保持可用`.

### 5.4 Toggle via real schedule_toggle (and real-desktop bug found)

- Clicked the enabled switch: real `schedule_toggle enabled=false`; checkbox became unchecked/已暂停; sidebar refreshed to `已启用 0 项` + `还没有启用的预定任务。`; DB `enabled 0`, `next_run_at ''`.
- **Bug observed in the real UI**: the inline notice read `站会提醒-已编辑 已已暂停` (AX token count; screenshot `12-schedule-toggle-paused-before-fix.png`) because `schedules.notice.toggleLive` zh template `{name} 已{state}` already had `已` and the state value is `已暂停`. This was pre-existing observation O6 in `docs/evidence/live-ui-report.md`; this run fixed it in source commit `d4319d6` (see §7) and re-verified live (below).
- Fix re-verification: rebuilt frontend dist (index SHA `f1c11728…`), copied to temp worktree, restarted the same isolated app (same data; temp binary unchanged; `ANVIL_FRONTEND_DIST` override). Reopened the schedule panel from the persisted task: real row restored (edited values, 已暂停). Toggled on -> notice `站会提醒-已编辑 启用中`, sidebar `已启用 1 项` (`screenshots/14-schedule-toggle-enabled-after-fix.png`); toggled off -> notice `站会提醒-已编辑 已暂停`, sidebar `已启用 0 项` + empty copy (`screenshots/13-schedule-toggle-paused-after-fix.png`); DB `enabled 0`, `next_run_at ''` (`updated_at 2026-12-26T15:05:08Z`).

### 5.5 Cancel discards + composer draft stays enabled

- With the panel open, typed composer draft `草稿保持可用-2` and changed the name field to unsaved `不应保存的名称`. Clicked `取消`: panel collapsed back to the `查看预定任务` button, no save notice, no `schedule_save`; reopened panel shows saved name `站会提醒-已编辑`; DB unchanged (`站会提醒-已编辑` / `30 8 * * 1-5` / `Asia/Tokyo` / 480 / enabled 0); sidebar unchanged (`已启用 0 项` listing paused item); composer draft preserved and enabled (`screenshots/15-schedule-cancel-collapsed.png`, `16-schedule-reopened-saved.png`); draft cleared afterwards.

### 5.6 Restart restore (supporting check)

- After TERM + relaunch with the same isolated data (`screenshots/19-schedule-restart-restored.png`), timeline/task/approval/sidebar restored; expanding the persisted schedule attachment reloaded the real edited row from `schedule_overview`.

## 6. Scenario D — V1 notification focus gate + Super Bot hook (desktop best effort)

Read `docs/evidence/system-notify/notification.md` + `src-tauri/src/notifications.rs` first. Isolated app preference `notifyOnCompletion` default `true` (settings switch `对话完成时通知` checked, value 1); settings copy renders the background-only text (`仅当 Anvil 不在前台（其他应用聚焦、窗口最小化或隐藏）才发送系统通知；手动停止不发送。`).

### 6.1 Focused window suppresses automatic Super Bot notifications — PASS (host log + UI)

- Host log (`<data>/logs/anvil.log`) recorded 7 bounded suppression lines `notifications: suppressed while the main window is focused and visible` at UTC `14:40:49`, `14:43:05`, `14:43:17`, `14:47:18`, `14:48:02`, `14:49:03`, `14:54:40`.
- Each line followed a real Super Bot assistant reply in this run (browser dispatch, status answer, browser result replies, schedule approval request) while the main window was visible, focused and not minimized. The log line carries no prompt/reply text.
- No OS notification was observed from these focused replies (the inline UI rendered the replies normally).

### 6.2 Unfocused / background — PARTIAL (gate decision observed; OS entry not observable)

- Attempt 1: sent a synthetic prompt at 23:12:47 local and immediately minimized our own window (`agent-desktop minimize --window-id …`; the command reported TIMEOUT after `window_minimize` semantic_api succeeded/unverified; afterwards our window was `is_focused=false` and `restore` verified `window_minimized_state`). Reply `msg-19` arrived while backgrounded; no new suppression log line after `14:54:40` (expected UTC `~15:12:5x`), and no `notifications: macOS delivery failed` / `cannot reach the main thread` log line.
- Attempt 2: sent a synthetic prompt at 23:14:07 local and immediately focused another app's window (`访达 w-42609` at 23:14:08; `agent-desktop list-windows --app AnvilFinalE2E` reported `is_focused:false` for our window). Reply `msg-21` arrived while unfocused; no new suppression log line (expected UTC `~15:14:1x`).
- `agent-desktop list-notifications --headed` with `--text 测试通知`, `--text "Super Bot"` and `--app AnvilFinalE2E` returned `ok:true, count:0` for every filter; the OS Notification Center UI entry for our isolated app could not be observed (macOS `NSUserNotificationCenter` delivery is best-effort and not confirmable through this tool; the Notification Center DB was not accessed). Result: gate allowed the automatic delivery path in both background states; OS banner/center visibility remains unverified → PARTIAL.

### 6.3 Manual test notification button — PASS (UI notice + host log; OS entry not observable)

- Navigated to `/settings` via the Tools menu (`设置`); marker `R0-12 settings · /settings`; notification card shows the background-only copy.
- Clicked `发送测试通知` while the window was focused and `notifyOnCompletion` was on at 23:11:37 local: UI notice `测试通知已发送。` and host log `notifications: test notification sent` at `15:11:37` UTC (manual test bypasses preference and foreground gate as designed). Screenshot `17-notification-settings-test.png`; window-only. OS list count 0 (same limitation as 6.2).

## 7. Commands / exit codes (cumulative)

| Command | Exit | Result |
|---|---|---|
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-final-e2e RUSTUP_AUTO_INSTALL=0 cargo build --locked --offline -p anvil` | 0 | Finished dev 27.14s; binary SHA recorded above |
| `curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:3425/v1/models` | 0 | HTTP 200 real local endpoint |
| `curl http://127.0.0.1:18475/start` | 0 | fixture HTTP 200 |
| desktop interactions via `agent-desktop` (`snapshot --compact`, `click`, `type --headed`, `screenshot --window-id`, `focus-window`, `resize-window`) | — | scenarios A/B/C checks as above |
| `cd frontend && ./node_modules/.bin/vitest run src/pages/superbot/__tests__/scheduleInline.test.tsx src/i18n/__tests__/catalogue.test.ts src/pages/schedules/__tests__ --maxWorkers=2` (after fix) | 0 | 7 files / 95 tests passed (strengthened toggle notice assertions) |
| `cd frontend && ./node_modules/.bin/tsc -b` (after fix) | 0 | clean |
| `cd frontend && ./node_modules/.bin/vite build` (after fix) | 0 | built; dist index SHA `f1c11728…`; copied into temp worktree |

### 7.1 Final regression after fix (timed-out child work completed from artifacts)

| Command | Exit | Result |
|---|---:|---|
| `cd frontend && ./node_modules/.bin/tsc -b` | 0 | clean |
| `cd frontend && ./node_modules/.bin/vite build` | 0 | built |
| `cd frontend && ./node_modules/.bin/vitest run --maxWorkers=4` | 0 | **140 files / 1303 tests passed**, 0 failed, 121.71s |
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline --workspace` | 0 | **28 suites: 1293 passed / 0 failed / 47 ignored** |
| `node scripts/browser-runtime-check.mjs` | 0 | ok |
| fix focused `vitest run src/pages/superbot/__tests__/scheduleInline.test.tsx src/i18n/__tests__/catalogue.test.ts src/pages/schedules/__tests__ --maxWorkers=2` | 0 | 7 files / 95 tests passed (toggle notice assertions strengthened) |

Logs under ignored `.tmp/final-e2e/logs/{fix,regression}/` (not committed).

## 8. Limitations

- macOS arm64 isolated temp gate-open build only; production gate remains `false`/default `legacy`; Windows/Linux/macOS x64 not tested in this final run.
- Catalog seed uses isolated DB provider-qualified row (known B4/PI-09 pattern); product catalog logic unchanged.
- UI handoff task remains in `等待接管` status as in B4; kept-open tab was closed via the tab close button (no resume).
- Ordinary `/chat` browser GUI verification NOT_RUN (no source changes to that path in this run; automated tests cover tab strip).
- C: `timeZone` in the schedules contract is a stored display label; inline save writes the current system UTC offset to `utcOffsetMinutes` and recomputes next run (observed 0 -> 480 when saved from Asia/Shanghai system against Asia/Tokyo label). Existing schedules behavior, unchanged.
- C: task attachment snapshot keeps the creation-time summary until the inline panel loads the real row (expanded panel and sidebar always show the real host row); persisted refresh covered by restart check.
- C: no fake/seed method was needed — `create_schedule` was executed by the real model and host approval.
- D: OS-level notification banner/Notification Center entry could not be captured (`agent-desktop list-notifications --headed` returned count 0 with ok true; Notification Center DB intentionally untouched). Focused suppression and the manual test button are proven by host log + UI; the background gate decision is proven by the absence of the suppression line together with verified unfocused/minimized window state, but OS delivery itself is not claimed as observed.
- D: preference-off path and proactive-follow-up tick were not exercised in the GUI; both are covered by Rust tests (`notifications::`, `superbot::tests::`).
- Screenshots are window-only images of the isolated synthetic fixture and local Super Bot UI (synthetic prompts/model replies only). Raw AX snapshots, raw logs, isolated DBs, temp `.app`/worktrees remain ignored locally and are not committed.

## 9. Cleanup confirmation

- Temp gate-open worktree `/Volumes/work/anvil-wt/anvil-final-e2e` removed (not present in `git worktree list`); dedicated target `/Volumes/work/anvil-target-final-e2e` removed; temp app `.tmp/final-e2e/AnvilFinalE2E.app` removed; own App PID `25841` and fixture server PID `20142` are not alive (pid files left only as ignored metadata); `ps` scan shows no `AnvilFinalE2E` / `anvil-final-e2e` / fixture / staged-bundle child runner; no UI windows left.
- Integration worktree clean at `927976e` plus this evidence completion commit; no push/merge main/tag; real `/Applications/Anvil.app`, `~/.anvil`, `~/.pi`, real accounts/credentials/bridge/connectors/notifications untouched.
