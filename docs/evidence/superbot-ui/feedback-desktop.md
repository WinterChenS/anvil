# Super Bot feedback isolated real desktop acceptance (agent-desktop)

Date: 2026-12-27 (UTC+8)
Worktree: `/Volumes/work/anvil-wt/pi-superbot-integration` (branch
`integration/pi-superbot-candidate`), HEAD `0ca33484ddaed97ef6bcf9e182f80f541310d69d`
(`[SUPERBOT-FEEDBACK-ACCEPT] Record final regression and real-model acceptance`).
Platform: macOS 15.4.1 arm64, Rust 1.95.0, Node v22.19.0.
Task ID: `SUPERBOT-FEEDBACK-DESKTOP`.

Scope: focused isolated real-desktop acceptance with `agent-desktop` for the latest
user feedback (default-enabled Superbot, hidden sidebar and resizable panes,
compact/debug task cards, native default browser task with real local model and
handoff main-Bot auto-reply, best-effort attachments UI). No source, dependency,
config, or backend code was changed. No genuine product bug was fixed in this
pass. No real `/Applications/Anvil.app`, `~/.anvil`, `~/.pi`, real account,
credential or user data was touched. All raw snapshots, isolated DBs, logs and the
temp `.app` lived under ignored `.tmp/feedback-desktop/` and were removed after
the run; only the sanitized metadata/summary and window-only synthetic screenshots
below are committed.

## 1. Result summary

| Check | Result | Evidence |
|---|---|---|
| 1. Fresh default enabled + chrome cleanup + hidden sidebar + resizable sidebar/browser pane | **PASS** (resize verified by focusable separator keyboard arrows; physical coordinate drag did not reach WKWebView) | `feedback-desktop/01-default-hidden.png`, `02-resized-sidebar.png`, metadata §fresh_default/§layout |
| 2. Settings relocation (`/settings` 超级 Bot) + task debug default off/on/off + compact card attachments | **PASS** (real tasks had 0-step plan array, so no plan list existed to render; detail/step/tab/steer all debug-only) | `03-settings-superbot.png`, `06-browser-running-compact.png`, `07-task-completed-compact.png`, `08-task-debug-completed.png`, `09-task-debug-running.png`, `10-task-handoff-debug.png`, `12-task-handoff-compact.png`, `13-credential-handoff-compact.png` |
| 3. Native browser default + main-Bot completion and handoff auto-reply with real local model + synthetic fixture | **PASS** (one clear terminal-steer rejection notice appeared in the completion wake turn; see §5) | `04/05-busy-dots-*.png`, `06-browser-running-compact.png`, `07-task-completed-compact.png`, `10-task-handoff-debug.png`, `12-task-handoff-compact.png`, `13-credential-handoff-compact.png`, metadata §policy/§bindings/§results |
| 4. Attachments UI (`+` drawer, native picker, chip/alias/send) | **PARTIAL** — drawer and controls render; native multi-select sheet opened with expected title; agent-desktop physical key injection did not reach the native sheet, so no synthetic file could be selected; paste/drag real-desktop gestures not performed | `14-attachments-drawer.png`, metadata §observations |
| 5. Optional quick regression (light/dark, sidebar tabs, compact credential card, no raw i18n keys) | **PASS** | `15-dark-theme-compact.png`, `ax-summary.json` (87 raw snapshots scanned for raw i18n keys: none) |

## 2. Setup and build

- Rust build: `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo build --locked --offline -p anvil` → exit 0 (`Finished dev profile`), binary SHA-256 `ed37170ace6abc7865d57089dcb8ad5f7576629420b214ea6a13dbcd27379e6a`.
- Frontend build: `npm --prefix frontend run build` (`tsc -b && vite build`) → exit 0; `frontend/dist/index.html` SHA-256 `734dc37a7dd823b5302d539b096a12f4ab760d70b2ac96376f01471fa9eb1374`.
- No gate patch, no theme/source edits: built directly from HEAD `0ca33484`. Temp `.app` wrapper `AnvilFeedbackDesktop.app` (display name `AnvilFeedbackDesktop`, id `app.anvil.desktop.feedbackdesktop`, bundled `libonnxruntime.dylib` copied into Resources).
- Isolated launch via `env -i HOME=<temp>/run1/home TMPDIR=<temp>/run1/tmp PATH=/usr/bin:/bin:/usr/sbin:/sbin ANVIL_DATA_DIR=<temp>/run1/data ANVIL_WEBVIEW_DATA_DIR=<temp>/run1/webview ANVIL_FRONTEND_DIST=<repo>/frontend/dist ANVIL_BUNDLED_PI_DIR=<staged bundle-final> ANVIL_INITIAL_URL=/superbot`. Staged bundle: Pi 1.11.0, pi-subagents 0.91.0, node 24.16.0 (shared `/Volumes/work/anvil-wt/pi-subagents-20261225/.tmp/pi-subagent-02/bundle-final`).
- Fresh data dir, **no `runtime-mode.json` created by hand**: startup log `pi-subagents: runtime mode=native ...`, startup assertions passed `executionEnabled=true, agents=["browser-operator", "reviewer", "scout", "worker"]`, policy version `2026-12-27.8`; `policy.json` observed `executionEnabled:true`, `blockedBy:[]`, `mode:"native"`, `lifecycleEnabled:true`, `autoResume:false`; `runtime-mode.json` absent on disk.
- Real local model endpoint `http://127.0.0.1:3425/v1` returned HTTP 200 before the run; isolated `models.json` provider `magpie` / model `auto/deepseek-v4.1-flash` with a local dummy key (never committed); `settings.json` defaultProvider `magpie`, defaultModel `auto/deepseek-v4.1-flash`, defaultThinkingLevel `medium`. Catalog: after first launch discovery wrote the bare `pi|auto/deepseek-v4.1-flash` row; an isolated provider-qualified custom row `pi|magpie/auto/deepseek-v4.1-flash` (enabled/is_default=1, thinking levels off/minimal/low/medium/high, 1048576/384000) was inserted, the bare row kept, and the app restarted on the same fresh data (no `runtime-mode.json`). No fixture/mock model provider or model override was used for model calls.
- Local synthetic fixture (Python stdlib, `127.0.0.1:18490`, no external network, metadata-only logging path/status; bodies/page text never logged): `/start` (non-sensitive note field -> `/done` with result code `FEEDBACK-DESKTOP-DONE-7319` and title `Anvil Feedback Desktop Done`), `/slow?n=0..6` (6-step next-link flow), `/login` (synthetic email/password form page that must not receive real credentials). Route counts: `GET /start 200` ×2 (one shell pre-check before launch + one browser navigation), `GET /done 200` ×1, `GET /slow 200` ×3, `GET /login 200` ×1.
- Desktop driver: `agent-desktop` semantic AX clicks/type and keyboard `press` on the verified isolated window (`w-51895`, 1180×820, viewport probe 1180×820); window screenshots only.

## 3. Check 1 — fresh default, chrome cleanup, hidden sidebar, resizable panes

- **Fresh default-enabled**: before the first mutation `data/superbot/` did not exist; the `/superbot` page rendered the empty welcome (`和超级 Bot 聊聊`, starter chips) with no `未启用` banner and no `超级 Bot 未启用` / `启用并开始对话` CTA. After the first send, `superbot/state.json` was written with `config: {enabled: true, proactive: false, proactiveAutoReply: false, idleMinutes: 60}`.
- **Chrome cleanup**: AX snapshots of `/superbot` had no topbar brand/title block, no `设置` popover trigger, no `停用超级 Bot` / `启用超级 Bot`, no context/token bar or `压缩上下文`, no composer placeholder/shortcut hint, and no `superbot-busy` pill when idle. Only live topbar controls exist (`显示侧栏`/`隐藏侧栏`; busy/stop-all appear only while live).
- **Sidebar hidden by default**: default AX/snapshot showed button `显示侧栏`, no `隐藏侧栏`, and none of the sidebar tab roles (`目标`/`预定任务`/`批准记录`/`人设`/`记忆`). `01-default-hidden.png` shows the single-column chat layout. Clicking `显示侧栏` switched the label to `隐藏侧栏` (state `expanded`) and rendered the sidebar with tabs; default tab `预定任务` showed `已启用 0 项` / `还没有启用的预定任务。` (`02-resized-sidebar.png`).
- **Sidebar resizer**: physical coordinate `drag`/`mouse-click`/`click --headed` from `agent-desktop` were reported delivered but never reached the WKWebView (cursor hover/click produced no DOM effect); keyboard path worked. Focused the active sidebar tab (`预定任务`), `shift+tab` moved focus to the preceding `role=separator` resizer (blue focus line visible), then four `left` presses widened the pane: localStorage `anvil.superbot.railWidth` became `496`, rendered border moved from content x 780 (400 px) to content x 684 (496 px; image x 740). After leaving `/superbot` via `对话` and re-entering via `超级 Bot`, the sidebar was again hidden by default (fresh `显示侧栏`); opening it restored width 496 px matching the persisted value.
- **Browser-pane resizer in browser mode**: while the browser pane was open (tab kept open after handoff), focused `收起面板`, `shift+tab` to the shared resizer, two `left` presses: localStorage `anvil.superbot.railWidth` `496 -> 544`; rendered pane border moved to 520 px (the 1180 px viewport hits the responsive `min(var(--sb-rail-w), 44vw)` rule: 1180×0.44≈519.2 px). Screenshot `11-browser-pane-resized.png`. The shared separator works in both sidebar and browser modes.

## 4. Check 2 — Settings relocation and compact/debug task cards

- `/settings` nav rendered `系统设置` with section buttons `通用/模型管理/运行时/会议/超级 Bot/观测/记忆/安全与权限`. Selecting `超级 Bot` showed `启用超级 Bot` checked (host default enabled), `主动跟进` off, `内容主动回复` off/disabled, `空闲分钟数（1–1440）` value 60 with `保存`, and new `显示任务调试信息` switch **off by default** (`03-settings-superbot.png`). No raw i18n keys.
- Toggling `显示任务调试信息` wrote localStorage `anvil.superbot.taskDebug = '1'`; toggling it off wrote `'0'`; before any interaction the key was absent and the switch value was 0. No host command was sent by the switch.
- **Compact default task cards**:
  - Live `/start` browser task (`task-3`, running): compact card showed only icon/title `填表并读取完成页结果`, badges `浏览器` / `运行中`, and `交还给我` / `停止任务` buttons; no raw detail, step, tab id, plan toggle or steer input (`06-browser-running-compact.png`, raw AX snapshot `snap-busy-check`).
  - Completed `task-3`: compact card showed only title + `浏览器` / `已完成` badges (`07-task-completed-compact.png`); AX compact checks had no step/tab/plan/steer/actions.
  - `task-14` forced login handoff: compact card showed title `打开登录页并尝试完成登录`, `浏览器` / `等待接管` badges, and the `credential_request` attachment card (`安全存储`, `登录 127.0.0.1:18490`, `添加`) — attachments stay visible while raw details stay hidden (`13-credential-handoff-compact.png`, also visible in dark theme `15-dark-theme-compact.png`).
- **Debug ON**:
  - Completed `task-3`: debug card rendered the `任务` heading, full detail paragraph (rendered from `task.detail`), `当前步骤 7` and `标签 t1` (`08-task-debug-completed.png`). `task.plan` was `[]` so no plan list/toggle existed for these real tasks.
  - Live running `/slow` task (`task-10`, step 1, tab `t2`): debug card rendered the detail line, `当前步骤 1`, `标签 t2`, the `只给这个任务补充要求` steer input + disabled `补充` button, and live `交还给我` / `停止任务` buttons, alongside the open browser pane page `/slow?n=0` (`09-task-debug-running.png`).
  - Debug card after user handoff (`task-10` handoff): detail `已交由用户接管`, `当前步骤 8`, `标签 t2` (`10-task-handoff-debug.png`).
- **Debug OFF restores compact**: after toggling off, `task-3` showed no detail/step/tab/plan; `task-10` handoff showed only title + `浏览器` / `等待接管` (`12-task-handoff-compact.png`).

## 5. Check 3 — native browser default + main-Bot interaction (real model + local fixture)

Environment proof: `policy.json` `executionEnabled:true`, `blockedBy:[]`, `mode:"native"`, `policyVersion:"2026-12-27.8"`; no `runtime-mode.json`; startup log `pi-subagents: runtime mode=native` and startup assertions `executionEnabled=true`; no legacy planner artifacts (`data/superbot/browser/` contained only the host-owned `dedicated-blank.html`); bindings were `mode:"async"`, `ownerSession:"superbot:browser"`, `agents:["browser-operator"]`, `label:"browser:task"`, `requested:{model:"magpie/auto/deepseek-v4.1-flash",thinking:"medium",timeoutMs:600000}`. True real model calls (not mocked).

### 5.1 `task-3` — `/start` completion via native operator

- Prompt (synthetic, quote-free) asked the real main Bot to open `http://127.0.0.1:18490/start`, fill note `feedback-note-01`, click continue and read the page title and result code. Main Bot dispatched `task-3` (`kind:browser`, title `填表并读取完成页结果`) and native `browser-operator` ran the dedicated tab `t1` (`browser: page file://.../dedicated-blank.html` → `page http://127.0.0.1:18490/start` → `page .../done` via host log; fixture log `GET /start 200`, `GET /done 200`).
- While running (step 7), the browser pane showed the live `/start` page and the task card stayed compact. Sent a second non-blocking synthetic status question; the busy placeholder pill rendered after that user message: globe emoji + three animated dots. Two window screenshots taken ~500 ms apart (`04-busy-dots-a.png`, `05-busy-dots-b.png`) differ **only** in the three dot groups (whole-window pixel diff bbox `(345,423)-(371,429)`, 108 changed pixels in 3×6-pixel dot columns; emoji region diff 0; all other window pixels identical).
- Terminal: `task-3` `completed`, step 7, tab `t1`, no attachments; binding `019e2895-0e77-455a-893f-342c53fe7ebe` `completed`/`requiresUserAction:false`/`deliveryChannel:"host_wake"`, one delivery ledger entry (`host_wake`, claimed), async result `agent:"browser-operator"`, `mode:"single"`, `state:"complete"`, `success:true`, `exitCode:0`, `durationMs:53223`, `totalTokens 7502`, summary chars 320; operator transcript tool counts `browser:28`, `structured_output:8`.
- Main Bot received completion and replied: assistant message `msg-7` (110 chars) after the wake reported the page title `Anvil Feedback Desktop Done` and result code `FEEDBACK-DESKTOP-DONE-7319` with no intervening user message (`07-task-completed-compact.png`). **Observed behavior**: in the same wake turn the model attempted one steer on the already-completed task, producing one clear single-prefix system notice (`msg-6`, 59 chars: a `superbot:` rejection saying task `task-3` had ended (`completed`), could not be steered, and asking the Bot to explain the current result), then replied correctly. This is the intended terminal-steer rejection with single prefix, not a loop (only one system notice; task completed; no duplicate bubbles; no hang). Browser pane stayed open with no tab (`没有可在本机预览的页面`) and `收起面板`.

### 5.2 `task-10` — user `交还给我` handoff

- Prompt asked to open `http://127.0.0.1:18490/slow?n=0`, keep clicking next until the last step and read the result code. With debug temporarily ON (to inspect the live debug card + steer input), `task-10` ran `/slow` (`step 8`, tab `t2`; fixture `GET /slow 200` ×3 for `n=0,1,2`). Clicked `交还给我` at unix `1798360951.149747` while the card was debug (compact-card running state was already verified on `task-3`).
- Immediate state: `task-10` `handoff` (step 8, detail 7 chars `已交由用户接管`, tab `t2` retained), binding `cf298dc0-3bf5-404e-91ea-673c949b44ae` `state:"cancelled"`, `stateReason:"stopped by trusted UI user action (upstream stop inbox); no retry"`, `requiresUserAction:true`, `deliveryChannel:null`; result `state:"stopped"`, `success:false`, `exitCode:1`, `durationMs:39692`. Kept tab `Anvil Feedback Desktop Slow 2` stayed open; state `等待接管`; no result queue duplicate.
- **Main Bot auto-reply**: assistant message `msg-11` (100 chars) appeared after the handoff with **no intervening user message** and **no system error notice**, concisely explaining the takeover and next step (continue clicking 下一步 in the open page, then tell the Bot to read the result code). No error loop.
- Toggling debug off restored compact handoff card (`12-task-handoff-compact.png`); the kept tab was later closed via its tab close button and the pane via `收起面板` (no error).

### 5.3 `task-14` — forced login/credential handoff (core user complaint)

- With debug OFF, synthetic quote-free prompt asked to open `http://127.0.0.1:18490/login` and complete login. Real main Bot dispatched `task-14` (`打开登录页并尝试完成登录`), native `browser-operator` opened `/login` (`GET /login 200`); host observed the password input and stopped the child immediately (`state` from running at step 1 to `handoff`; `task-14` step 1, detail 18 chars, tab `t3`).
- Attachment: `kind:"credential_request"`, `requestId:"cred-task-14"`, `site:"http://127.0.0.1:18490"`, `displaySite:"127.0.0.1:18490"`, `resolvedAt:null`; field keys `[[email,email,false],[password,password,true]]` — no values present. Credential card visible in the compact task card (`安全存储` / `登录 127.0.0.1:18490` / `添加`), no raw debug detail/step/tab/steer (`13-credential-handoff-compact.png`).
- Binding `c164abc4-35d5-460d-9788-27445b313341` `state:"cancelled"`, `requiresUserAction:true`, `deliveryChannel:null`; child runner pid 61969 not alive after run; kept tabs `t2` (Slow 2) and `t3` (`Local Synthetic Login`) stayed open with the login page.
- **Main Bot auto-reply**: `msg-13` dispatch reply (71 chars) said it will inspect the login form and will not guess credentials; after forced handoff, `msg-15` (110 chars) appeared with no user message and no system error notice, concisely explaining the password field requires credentials, the user should use the credential card or take over the page, and tell the Bot after login. No error loop; composer remained enabled.
- Observation: the forced-handoff child's own isolated `status.json`/active-run marker still read `running` with `process-terminal.state:"pending"` although the binding is `cancelled` and no child process remained (stale child-side artifact after abrupt host cancellation; binding/UI/main Bot behavior correct).

## 6. Check 4 — attachments UI (best effort)

- Clicking composer `+` (`combobox 添加文件或文件夹`) opened the dropdown menu `添加上下文` with `本机上下文`, `选择文件 支持多选` and `选择目录 添加整个文件夹` menu items; rendered above the composer with no AX alert/status errors and no host-log errors (`14-attachments-drawer.png`).
- Clicking `选择文件 支持多选` opened a native macOS open-panel sheet (`agent-desktop list-surfaces`: sheet `open`), whose AX text carried the expected picker title `选择文件（可多选，按住 ⌘ 或 Shift 连续选择）` with Cancel/Open buttons — proving the real native multi-select picker is wired. However, `agent-desktop` physical key injection (`cmd+shift+g`, `--app` and `--window-id` variants) did not reach the native sheet, so a synthetic file could not be selected. The sheet was closed with its semantic `Cancel` button (drawer closed; no file attached; no real file opened). No screenshot of the native panel was captured because it displayed the real user's Documents folder.
- Not performed on real desktop: selecting a synthetic file into a chip + alias token, sending with alias into a real model turn, pasted-image save, drag/drop gesture. These remain covered by the Task 2A/2B DOM/Vitest suites and the ignored real-model attachment test (`real_attachments_file_and_image_reach_model_end_to_end`) recorded in `feedback-acceptance.md`; this desktop portion is honestly **PARTIAL** (drawer/controls render + native picker opens; end-to-end selection/paste/drop not verified here).
- No AX alert/error nodes or host-log error lines were observed during drawer open/cancel.

## 7. Optional quick regression

- **Light/dark theme**: switched `/settings` 通用 → 主题 `深色`; returned to `/superbot` (sidebar hidden by default); dark theme rendered clearly with compact cards and the visible credential card (`15-dark-theme-compact.png`). Theme was not switched back because the isolated temp profile was deleted afterwards.
- **Sidebar tabs**: opened sidebar via toggle; switched `批准记录`, `人设`, `记忆` and `目标` (with default `预定任务`): each became `checked/selected`, no alert/status error nodes.
- **Compact credential card**: visible in light/dark screenshots above.
- **Raw i18n keys**: scanned `name`/`description`/`value` of 87 raw AX snapshots with an i18n-key pattern (`superbot.*`, `settings.*`, `chat.*`, `schedules.*`, `common.*`…) → zero matches.
- **AX token summary**: `feedback-desktop/ax-summary.json` contains only allowlisted UI token counts and node counts derived from raw ignored snapshots (no raw text, prompts, replies or completions).

## 8. Commands and exit codes

| Command | Exit / result |
|---|---|
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo build --locked --offline -p anvil` | 0 (`Finished dev profile`); binary SHA recorded §2 |
| `npm --prefix frontend run build` | 0 (`tsc -b && vite build`); `dist/index.html` SHA recorded §2 |
| `curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:3425/v1/models` | 200 before run (local endpoint remained 200 after cleanup) |
| `bash .tmp/feedback-desktop/start_fixture.sh` (temp local fixture `127.0.0.1:18490`) | started pid 58276; `curl /start` pre-check 200 |
| `bash .tmp/feedback-desktop/launch_app.sh run1` (fresh `env -i` isolated temp app) | started pid 58290; first run discovery; terminated; catalog seed inserted; relaunch pid 59310 |
| `agent-desktop snapshot/click/type --headed/press --headed/focus/screenshot/list-windows/list-surfaces` | scenario interactions recorded in §3–§7 |
| Cleanup: `kill -TERM 59310 58276`; remove temp `.app`, `.tmp/feedback-desktop`, own `~/Library/{WebKit,Caches}/app.anvil.desktop.feedbackdesktop` | both PIDs exited; temp paths removed |
| Evidence checks: JSON metadata + AX summary generated/validated; i18n key scan over 87 raw snapshots | 0 raw-pattern matches |

## 9. Limitations and observations

- macOS arm64 only (verified platform); Windows 10 22H2 / win-x64 / linux / macos-x64 not tested; native gate stays fail-closed to legacy on unsupported platforms. Single isolated temp app/data dir; synthetic local fixture only; no external network, no real accounts/credentials/connectors.
- `agent-desktop` physical coordinate drag/mouse input did not reach the WKWebView (semantic AX clicks and keyboard `press` worked); resizer was therefore verified with the separator's keyboard arrow behavior (explicitly allowed by the brief), not a pointer drag. Physical key injection also did not reach the native open panel sheet.
- Real tasks' `task.plan` arrays were empty (`0` steps), so no plan list/toggle existed to render in debug cards; detail/step/tab/steer and all compact-vs-debug differences were observed on real tasks.
- Completion wake for `task-3` included one clear single-prefix terminal-steer rejection system notice from the real model before the correct completion reply; this is not a loop and not a product failure, recorded honestly in `metadata.json` observations.
- Forced login handoff left a stale child-side `status.json`/active-run marker under isolated `pi-subagents` (binding cancelled, no process alive); no user-visible effect observed.
- Attachments real-desktop selection/paste/drop is PARTIAL/BLOCKED as described in §6; rely on Task 2A/2B tests + prior real-model attachment acceptance.
- The native open-panel sheet showed real user folders; its AX output was used only in memory for cancel/verification and was not committed; no screenshot of it exists.

## 10. Cleanup confirmation

- Own temp app pid `59310` (and earlier first-launch pid `58290`) and fixture server pid `58276` terminated; observed child runner pids `60097`, `61230`, `61969` were not alive after run; `ps` scan shows no `AnvilFeedbackDesktop` / `feedback-desktop` / fixture / staged-bundle child runner processes.
- `agent-desktop list-windows --app AnvilFeedbackDesktop` → `APP_NOT_FOUND`; fixture port `127.0.0.1:18490` refused connections (closed); own `~/Library/WebKit/app.anvil.desktop.feedbackdesktop` and `~/Library/Caches/app.anvil.desktop.feedbackdesktop` removed; ignored `.tmp/feedback-desktop/` (temp `.app`, isolated data, raw snapshots, logs) removed; `/tmp/check_plus.py` removed.
- Real `/Applications/Anvil.app` (pid 83210, window `w-51148`) observed untouched; real `~/.anvil`, `~/.pi`, real accounts/credentials/connectors were never opened or modified. No DMG rebuild; no push/merge/tag.
