# SUPERBOT-E2E — full user-flow isolated real desktop acceptance (agent-desktop)

Date: 2026-12-27 (UTC+8)
Worktree: `/Volumes/work/anvil-wt/pi-superbot-integration` (branch
`integration/pi-superbot-candidate`), base `0c8ce04`
(`[SUPERBOT-UI-MENUS] Hide task cards by default, add reply menus/download and
agent-style composer stop`), plus the minimal fix commit
`d3fe584` (`[SUPERBOT-E2E] Accept host-selected browser model in native
lifecycle projection`).
Platform: macOS 15.4.1 arm64, Rust 1.95.0, Node v22.19.0 (host); bundled Pi
1.11.0 / pi-subagents 0.91.0 / Node 24.16.0 (staged `bundle-final`).
Task ID: `SUPERBOT-E2E`.

Scope: rigorous isolated real desktop user-flow acceptance with
`agent-desktop` and the real local model (`http://127.0.0.1:3425/v1`,
`auto/deepseek-v4.1-flash`) on a synthetic local fixture. No real
`/Applications/Anvil.app`, `~/.anvil`, `~/.pi`, real Downloads, real
credentials/accounts or user data were touched. All temp app/run/raw artifacts
lived under ignored `.tmp/superbot-e2e/` and were removed after the run; only
the sanitized metadata/AX summary and window-only synthetic screenshots in
`full-flow-e2e/` are committed. No DMG was rebuilt; no push/merge/tag.

## 1. Result summary

| Item | Result | Evidence |
|---|---|---|
| Genuine bug: browser model reuse failed in native lifecycle projection without a provider-qualified catalog row | **FIXED** in `d3fe584` with focused test | §3; `metadata.json` `bug_reproduced_before_fix` |
| 1. Fresh default enabled, chrome cleanup, sidebar hidden, composer `+`/single action, Settings 超级 Bot task-debug default off | **PASS** | `01-default-hidden.png`, `02-settings-superbot.png`, `metadata.json` `checks.1_*` |
| 2. Browser default model reuse without `defaultModel` config + task card hidden + busy placeholder/composer stop/send switch + automatic model-generated completion reply | **PASS** (after `d3fe584`) | `03-busy-stop-mode.png`, `03-c-draft-send-mode.png`, `04-browser-running-no-card.png`, `05-task-completed-auto-reply.png`, `metadata.json` `checks.2_*` |
| 3. Approval card → approve → real-model ack → live delegated-session steer → automatic completion report → debug card on/off | **PASS** (see completion-report observation) | `06-approval-card.png`, `07-after-approve-sent-steer.png`, `08-delegated-completed.png`, `09-debug-on-task-cards.png`, `10-debug-off-hidden.png`, `metadata.json` `checks.3_*` |
| 4. Message menus, reactions, reply/copy, download to isolated Downloads, rich attachments visible while task headers hidden | **PARTIAL** — right-click and selected-text copy could not be driven through `agent-desktop` on WKWebView | `11`–`16`, `18`–`20`; `metadata.json` `checks.4_*` |
| 5. Quick regression (sidebar tabs, theme, no raw i18n keys, sanitized AX summary, supporting real-model tests) | **PASS** | `17-sidebar-open.png`, `22-light-theme.png`, `ax-summary.json`, `metadata.json` `checks.5_*` |

## 2. Setup and isolated environment

- Rust build: `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo build --locked --offline -p anvil` → exit 0 (`Finished dev profile`); binary SHA-256 `9adc6e3c5aad2b4e223d7c95cffb8d4896497971b4e54dd5036b07b8a178e2fe` (source `0c8ce04` + `d3fe584`).
- Frontend build: `npm --prefix frontend run build` → exit 0; `frontend/dist/index.html` SHA-256 `7355b2b15307ee4e135142a81568057d8d81b81d9249939997e8929896841858`.
- Temp `.app` wrapper `AnvilSuperbotE2E.app` (`CFBundleDisplayName` `AnvilSuperbotE2E`, id `app.anvil.desktop.superbote2e`, `vendor/onnxruntime/lib/libonnxruntime.dylib` in `Resources`). No gate patch; native default from source.
- Isolated launch: `env -i HOME=<run>/home TMPDIR=<run>/tmp PATH=/usr/bin:/bin:/usr/sbin:/sbin ANVIL_DATA_DIR=<run>/data ANVIL_WEBVIEW_DATA_DIR=<run>/webview ANVIL_FRONTEND_DIST=<repo>/frontend/dist ANVIL_BUNDLED_PI_DIR=<staged bundle-final> ANVIL_INITIAL_URL=/superbot`. One isolated GUI app at a time; real `/Applications/Anvil.app` (pid 69037) was never targeted.
- **User model configuration under test**: isolated `models.json` provider `magpie` (local endpoint `http://127.0.0.1:3425/v1`, dummy local key) declaring `auto/deepseek-v4.1-flash` first and `auto/gpt-6.1-sol` second; isolated `settings.json` `{"defaultProvider":"magpie"}` only — **no `defaultModel` and no `defaultThinkingLevel`**. After startup `settings.json` still has no `defaultModel`/`defaultThinkingLevel` (only `skills` registered by the app).
- **No manual catalog seed**: discovery wrote bare rows only: `pi|auto/deepseek-v4.1-flash` (`enabled=1, is_default=1, origin=discovered`) and `pi|auto/gpt-6.1-sol` (`enabled=1, is_default=0, origin=discovered`). Default Agent bound to `pi|auto/deepseek-v4.1-flash`. Product catalog logic unchanged.
- **Pi effective default check**: standalone bundled Pi turn with a copy of the same isolated `settings.json`/`models.json` resolved `provider=magpie`, `model=auto/deepseek-v4.1-flash`, `stopReason=stop`, `thinkingLevel=medium` (Pi's default; no text committed). The browser binding requested `magpie/auto/deepseek-v4.1-flash` — same model as the main Bot's effective default (browser thinking defaults to `off` when `defaultThinkingLevel` is absent; main Bot Pi default is `medium`).
- Policy/runtime: `policy.json` `executionEnabled:true`, `blockedBy:[]`, `policyVersion:"2026-12-27.8"`, `mode:"native"`, `lifecycleEnabled:true`, `autoResume:false`, extension SHA `a7858abc…379b1`; `runtime-mode.json` absent; startup log `pi-subagents: startup assertions passed … executionEnabled=true, agents=[browser-operator, reviewer, scout, worker]`.
- Local synthetic fixture (Python stdlib, `127.0.0.1:18494`, metadata-only logging): `/start` (non-sensitive note field → `/done` with title `Anvil Superbot E2E Done` and result code `SUPERBOT-E2E-DONE-7419`), `/slow?n=0..8`, `/login`. Route counts: `listening 127.0.0.1:18494` ×1, `GET /start 200` ×2 (one shell pre-check before launch at 20:00:46 local, one browser navigation at 20:22:24 local), `GET /done 200` ×1 (20:22:52 local).
- Desktop driver: `agent-desktop` semantic AX clicks, `type --headed` into focused composer, keyboard `press --headed` for clearing drafts, `screenshot --window-id` (window-only).

## 3. Genuine bug found and fixed (`d3fe584`)

**Symptom (before fix, clean run1 without debug):** with the exact user scenario
(`defaultProvider` only, no `defaultModel`, no provider-qualified catalog row)
the real main Bot dispatched the browser task `task-3`, but the task failed at
step 0 with `browser-operator 启动失败：generic subagent binding was refused:
receipt did not identify an agent role`. No browser navigation happened.

**Root cause (confirmed with temporary instrumentation in run2, removed before
commit):** the native lifecycle projector (`NativeSessionBridge`) re-validated
the subagent request model against `session.native_model_catalog()`. That
function splits each catalog `model_id` at the first `/`: the discovered bare Pi
row `auto/deepseek-v4.1-flash` became `provider=auto, id=deepseek-v4.1-flash`,
so the projector's query `magpie/auto/deepseek-v4.1-flash` was rejected with
`browser-operator: model request "magpie/auto/deepseek-v4.1-flash" is
unavailable in the host model catalog`. Because the start projection was
rejected, no pending launch existed and the end receipt fell through to the
misleading `receipt did not identify an agent role` error. `5cb83d8` had already
taught browser preflight/dispatch validation to accept the host-selected Pi
model, but the lifecycle projection still required an exact catalog row (prior
evidence only passed because it seeded a provider-qualified custom row).

**Fix:** `projection_catalog(scope, request, catalog)` adds the exact
host-selected `provider/model` identity to the projection catalog **for browser
scope only** when it is not already present (keeping any existing seeded row and
its thinking levels). Generic dispatch keeps the strict enabled-catalog
requirement. Focused test
`superbot::subagent::browser_model_projection_tests::browser_projection_accepts_host_selected_model_without_enabled_catalog_row`
asserts the bare discovered catalog rejects before augmentation, browser scope
records the request after augmentation, generic scope stays unchanged, and a
seeded provider-qualified row is preserved.

**After fix (clean run3, fresh isolated data, same no-`defaultModel`/no-seed
configuration):** `task-3` ran natively with `browser-operator`, binding run
`0a24c24c-aa1e-46eb-ad49-3c12ceb6a8d8` (`ownerSession:"superbot:browser"`,
`mode:"async"`, `operation:"single"`, `agents:["browser-operator"]`,
`requested:{model:"magpie/auto/deepseek-v4.1-flash",thinking:"off",timeoutMs:600000}`,
`label:"browser:task"`, `state:"completed"`, `deliveryChannel:"host_wake"`,
one delivery ledger entry), completed at step 11 / tab `t1`, and the main Bot
posted the automatic result reply.

## 4. Check details

### 4.1 Check 1 — fresh default, chrome, layout, Settings (`PASS`)

- Before any mutation `data/superbot/` did not exist; after the first send
  `superbot/state.json` had `config:{enabled:true, proactive:false,
  proactiveAutoReply:false, idleMinutes:60}`. No `未启用` banner and no
  `启用并开始对话` CTA in the default AX snapshot.
- No topbar title/settings/disable/busy-pill/stop-all: `设置` 0, `停止全部任务`
  0, `超级 Bot 正在工作` 0 in the default snapshot. Only live topbar control is
  `显示侧栏`.
- Superbot sidebar hidden by default: `显示侧栏` present, `隐藏侧栏` 0, and none
  of `预定任务/批准记录/人设/记忆/目标` present (`01-default-hidden.png`).
- Composer shows `+` (`添加文件或文件夹`) and a single action button (`发送`
  initially; see check 2 for send/stop switching).
- Settings (`/settings` → 超级 Bot): `启用超级 Bot` on, `主动跟进` off,
  `内容主动回复` off/disabled, idle 60, and `显示任务调试信息` **off by default**
  with the default-off hint text (`02-settings-superbot.png`). The send/stop
  labels are on the single composer action button (verified in check 2), not in
  the settings panel.

### 4.2 Check 2 — browser default model reuse, hidden task card, composer stop, proactive completion (`PASS`)

- Prompt (synthetic, quote-free) asked the real main Bot to open
  `http://127.0.0.1:18494/start`, fill note `e2e-note-01`, click continue and
  report the page title and result code. Main Bot dispatched `task-3`; the
  native `browser-operator` opened the fixture (`GET /start 200` →
  `GET /done 200`) and finished `task-3` (`completed`, step 11, tab `t1`,
  detail 248 chars containing the real title/result code, 0 attachments). No
  `没有设置默认模型` / `无法启动` error anywhere.
- Binding model matches the main Bot's effective model
  (`magpie/auto/deepseek-v4.1-flash`, see §2 Pi default check); binding details
  in `metadata.json`.
- Busy state (while the real-model turn was running): three-dot placeholder
  pill (`正在处理…` present; `03-busy-stop-mode.png`) and composer empty →
  single action button switched to stop mode (AX name `停止`, pause/stop icon
  in the screenshot). Typing `draft-e2e` switched it back to send mode (AX name
  `发送`, `03-c-draft-send-mode.png`); clearing the draft returned it to stop
  mode (`停止`).
- While `task-3` was running: **no task card rendered** — no task header/title
  card, no `运行中`, `当前步骤`, `标签 t1`, `停止任务`, `交还给我` or steer
  input in AX; the only occurrences of the task title were inside the main
  Bot's own assistant sentence. Browser pane was open with the fixture page
  (`04-browser-running-no-card.png`).
- After completion the main Bot **automatically** posted a real-model result
  reply (`msg-4`, 158 chars) with no user message in between (monitor: task
  completed 20:23:21 local, reply appeared 20:23:27 local;
  `05-task-completed-auto-reply.png`). No system error chip, no duplicate
  reply.

### 4.3 Check 3 — approval → ack → live steer → completion report → debug toggle (`PASS`)

- Synthetic prompt asked the real main Bot to delegate a 20-item Chinese
  checklist to `Default Agent`. Main Bot requested `delegate_to_bot`; host
  created approval `ap-8` / `task-7` (`awaiting_approval`); approval card showed
  `确认动作：delegate_to_bot`, preview, remaining time, and `批准执行`/`拒绝`
  (`06-approval-card.png`).
- Clicked `批准执行` at `1798374318067`; `approvalHistory` recorded `ap-8`
  `approved`; `task-7` ran with `sessionId=pi-1798374318074-0`, detail
  `委派会话运行中`. Without any user input the real model generated the ack
  `msg-10` (56 chars) that the delegated task is executing
  (`07-after-approve-sent-steer.png`).
- While live, a user message (`msg-9`, 45 chars) asked to append 5 review points
  to the running delegated task. The main Bot generated `msg-11` (55 chars)
  confirming the supplement; the delegated session ledger
  (`sessions.sqlite`, session `pi-1798374318074-0`, `agent_id=default`,
  `model=auto/deepseek-v4.1-flash`, `thinking=medium`, final `status=idle`)
  recorded **`user_steer` ×1 at seq 634**, plus `turn_completed` ×1 and
  `message_completed` ×3. No `不是浏览器任务` / `superbot:` blocked error chip.
- `task-7` completed (`detail` 121 chars, real checklist result truncated with
  `…`). The main Bot **automatically** posted the real-model completion report
  `msg-12` (99 chars) with the real result and next step; no raw system error
  chip and no duplicate spam. The model then requested `read_session`; host ran
  `task-13` (action `read_session`, completed, detail 269 chars anchored to
  `msg-12`, containing the session's 3 messages including the steered user
  message). Observation: because synchronous readonly actions do not wake the
  model, no second full-text report followed `msg-12`; the read result is in
  the debug-only task card. Recorded, not changed.
- Task cards stay hidden while debug is off; toggling Settings `显示任务调试信息`
  on (`value=1`) rendered full debug cards (`动作 delegate_to_bot`,
  `动作 read_session`, titles/status `已完成`, detail text, and for `task-3`
  `当前步骤 11` / `标签 t1`; `09-debug-on-task-cards.png`), with no steer input
  because the tasks had already completed. Toggling debug off (`value=0`)
  removed the task cards again (`10-debug-off-hidden.png`; the resolved
  approval card remains as history with disabled checked `批准执行` and disabled
  `拒绝`).

### 4.4 Check 4 — menus, reply, copy, reactions, download (`PARTIAL`)

- **Assistant `...` menu**: opens role `menu` `消息操作` with timestamp
  `今天 20:25`, reaction row (`快捷回应`: 👍 ❤️ 😂 😮 😢 🙏 + `更多回应`), `回复`,
  `复制`; **no** `分享`/`分享页面` (`11-assistant-menu.png`). `+` expands the
  six extra reactions (👀 🎉 🔥 💯 🤔 🙌, `12-assistant-menu-extras.png`).
- **Reaction**: clicking 👍 added the `移除回应 👍` pill
  (`13-reaction-added.png`); it persisted after route re-entry (工作台 → 超级
  Bot) and after the app restart on the same isolated data.
- **Copy**: bot reply `复制` showed notice `已复制`; the system clipboard (read
  with `osascript`, because `agent-desktop clipboard-get` is blocked by its
  helper path policy) exactly matched `msg-11` text. User message `复制` showed
  `已复制` and clipboard matched `msg-101`. Raw clipboard text was not
  committed.
- **User `...` menu**: `回复`, `复制` only; no reaction row, no `分享`, no
  download without a file (`14-user-menu.png`). `复制选中文字` is absent when
  nothing is selected (expected); real-desktop text selection is BLOCKED (see
  limitations).
- **Reply**: clicking `回复` showed the preview (`回复 你`, dismissible
  `取消回复`) above the composer (`15-reply-preview.png`); typing and sending
  produced `msg-14` (60 chars) starting with `> 回复 你：…`, containing the typed
  content and a blank separator, and the preview cleared after send
  (`16-reply-sent.png`).
- **Download (seeded synthetic completed task)**: stopped the app, seeded
  `msg-20` + `task-30` anchored to it with three attachments (`file`
  `e2e-report.txt` pointing at isolated `<run>/workspace/e2e-report.txt`,
  `credential_request` `cred-task-30` with no values, `schedule` `sch-e2e-001`
  `验收提醒`), and relaunched on the same isolated data. With debug off the
  file card, credential card (`登录 127.0.0.1:18494` + `登录`), and schedule card
  (`验收提醒`, `0 9 * * 1-5`) were visible while the normal task header
  (`生成验收报告与相关卡片`) and `当前步骤 1` were absent
  (`18-seeded-attachments-hidden-task-card.png`).
  - Attachment-card `下载` showed `已保存到 …/run3/home/Downloads/e2e-report.txt`;
    the file exists (59 bytes, SHA-256 `07bf3fd2…fd5f7`, equal to source)
    (`19-download-notice.png`).
  - Message menu on `msg-20` had `下载 e2e-report.txt` + reaction row + `回复` +
    `复制` and no `分享` (`20-message-menu-download.png`); clicking it saved
    `…/run3/home/Downloads/e2e-report (1).txt` (59 bytes, same SHA-256) —
    unique non-overwrite naming.
  - `path_download` resolves `HOME/Downloads`; the app HOME was the isolated run
    directory, so all saved paths were under `<run>/home/Downloads`; real
    Downloads was not touched.
- **Right-click**: BLOCKED through this desktop driver — physical
  `mouse-click --button right --headed` at the bubble reported
  `delivered_unverified` without opening the menu (physical left click on the
  sidebar toggle likewise did not reach WKWebView); semantic `right-click` on
  an enabled approval switch returned `ACTION_FAILED` (`all chain steps
  exhausted`, suggesting physical mouse-click). The right-click path is covered
  by `messageMenus.test.tsx`.

### 4.5 Check 5 — optional quick regression (`PASS`)

- Sidebar: `显示侧栏` opened the quick panel with tabs `预定任务/批准记录/人设/记忆/目标`;
  default `预定任务` showed `已启用 0 项` / `还没有启用的预定任务。`
  (`17-sidebar-open.png`). Clicking `批准记录`, `人设`, `记忆`, `目标` each made
  the tab a checked+selected radiobutton with a matching tabpanel; no alerts.
- Theme: switched `跟随系统` (dark) → `浅色` (`22-light-theme.png`) → back to
  `跟随系统` (`checked`, value 1). No raw i18n keys.
- Raw i18n scan over 115 raw AX snapshots (pattern
  `^(superbot|settings|chat|schedules|common|nav|shell|agents|models|runtimes|mcp|skills)\.[A-Za-z0-9_.]+$`):
  **0 hits**. `ax-summary.json` holds allowlisted UI token counts/node counts
  for 23 key snapshots only (no raw text).
- Supporting real-model ignored tests:
  `cargo test --locked --offline -p anvil --lib superbot::real_model_tests:: -- --ignored --nocapture --test-threads=1`
  → exit 0, **9 passed; 0 failed; 0 ignored** (76.39s; provider `magpie`,
  model `auto/deepseek-v4.1-flash`, `stop=stop`; sanitized summary only).
- Focused Rust tests after fix: projection test 1 passed;
  `cargo test --locked --offline -p anvil --lib superbot::` → **303 passed;
  0 failed; 17 ignored** (5.78s).

## 5. Commands and exit codes

| Command | Exit / result |
|---|---:|
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo build --locked --offline -p anvil` | 0 (`Finished dev profile`); binary SHA recorded §2 |
| `npm --prefix frontend run build` | 0 (`tsc -b && vite build`); `dist/index.html` SHA recorded §2 |
| `curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:3425/v1/models` | 0 → HTTP 200 before and after run |
| `python3 .tmp/superbot-e2e/fixture_server.py 18494 …` + `curl /start` | started; pre-check 200; browser navigations `/start` 200, `/done` 200 |
| `bash .tmp/superbot-e2e/launch_app.sh run3` (fresh isolated `env -i` temp app) | started pid 12525 (relaunched once on same data after state seed) |
| `agent-desktop snapshot/click/type --headed/press --headed/mouse-click/right-click/screenshot/find` | scenarios §4 (raw ignored) |
| `osascript -e 'the clipboard as text'` | 0; compared in memory to `msg-11` / `msg-101` (raw deleted, not committed) |
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline -p anvil --lib superbot::subagent::browser_model_projection_tests` | 0; 1 passed |
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline -p anvil --lib superbot::` | 0; 303 passed; 0 failed; 17 ignored |
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline -p anvil --lib superbot::real_model_tests:: -- --ignored --nocapture --test-threads=1` | 0; 9 passed; 0 failed; 76.39s |
| `git diff --check` | 0 |
| Cleanup: kill own app/fixture PIDs; remove own WebKit/Caches dirs, `.tmp/superbot-e2e` | both PIDs gone; no own processes/windows; fixture port closed |

## 6. Limitations and observations

- macOS 15.4.1 arm64 only; Windows/Linux/macOS x64 were not tested; native gate
  stays platform-scoped.
- Real model occasionally returned non-JSON on wake turns: the pre-fix run1
  completion wake and the run3 `create_schedule` rejection wake each produced
  one host system notice (`模型输出无效`, 50 chars); the host rejected it safely
  with no loop or duplicate. The approval approve ack, steer and delegated
  completion wakes all produced valid JSON and the expected model replies.
  Recorded, not changed.
- Right-click menu and selected-text copy could not be exercised through
  `agent-desktop` on macOS WKWebView (physical pointer events do not reach the
  web view; semantic right-click on an enabled approval switch returned
  `ACTION_FAILED`). Both are covered by `messageMenus.test.tsx`. Check 4 is
  therefore PARTIAL.
- Delegated completion report (`msg-12`) asked to read the full session;
  synchronous `read_session` (`task-13`) completed and its result lives only in
  the debug task card (hidden by default), with no automatic second model
  report. Observed as a model/host interaction limitation, not changed here.
- Live delegated-session steer input inside the debug task card was not
  observed because the session completed before debug was toggled on; completed
  debug cards (title/status/detail/step/tab) and debug-off hidden state were
  verified.
- The file/credential/schedule attachment cards use a synthetic isolated state
  seed (`msg-20` + `task-30`) to exercise UI and `path_download` without real
  credentials/accounts; the browser completion, approval, delegated steer and
  automatic replies were real-model/live.
- `agent-desktop clipboard-get` was unavailable (`helper path crosses a
  directory writable by an untrusted principal: /Volumes/work`); clipboard
  content was verified with `osascript` and never committed.
- No external network except the local model endpoint and local fixture; no
  real accounts, credentials, connectors, bridge or channels.

## 7. Cleanup confirmation

- Own temp app PID `12525` and fixture PID `8410` were terminated; `ps` scan
  shows no `AnvilSuperbotE2E` / `superbot-e2e` / `bundle-final` child processes;
  `agent-desktop list-windows --app AnvilSuperbotE2E` → `APP_NOT_FOUND`;
  `127.0.0.1:18494` closed; own
  `~/Library/WebKit/app.anvil.desktop.superbote2e` and
  `~/Library/Caches/app.anvil.desktop.superbote2e` removed; ignored
  `.tmp/superbot-e2e/` (temp `.app`, isolated HOME/Downloads/data/webview,
  seeded state, raw snapshots/logs) removed.
- Real `/Applications/Anvil.app` (pid 69037) observed alive and untouched; real
  `~/.anvil`, `~/.pi`, real Downloads, credentials and accounts were never
  opened or modified. No DMG rebuild; no push/merge/tag.
