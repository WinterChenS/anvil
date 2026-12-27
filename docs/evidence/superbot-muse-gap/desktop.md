# MUSE-GAP Task 9B — isolated real desktop acceptance (agent-desktop)

Date: 2026-12-27 (UTC+8)
Worktree: `/Volumes/work/anvil-wt/pi-superbot-integration` (branch `integration/pi-superbot-candidate`)
HEAD at build/run: `2e6e797` (`[MUSE-GAP-ACCEPT] Record real-model and full-regression acceptance evidence`)
Scope: real macOS desktop acceptance of MUSE-GAP Tasks 1–4 UI and real Tauri host commands via `agent-desktop`: context bar/compaction, Goals sidebar, Memory sidebar inline edit/delete/promote, and the opt-in `proactiveAutoReply` toggle. One real-model call (manual context compaction) used the local endpoint `http://127.0.0.1:3425/v1` (`magpie` / `auto/deepseek-v4.1-flash`). Everything else was isolated synthetic fixture data and real host commands with no model call. No production source, gate, default or service was changed; no genuine product bug was found, so no fix/test commit was made.
Evidence tag: `[MUSE-GAP-ACCEPT-DESKTOP]`

This document is cumulative for Task 9B. Raw AX snapshots, logs, state/DB files and local scripts stayed under ignored `.tmp/muse-gap-desktop/` and were removed at cleanup; only this document and window-only synthetic screenshots under `docs/evidence/superbot-muse-gap/desktop-screens/` are committed.

## 0 · Result summary

| Check | Result | Short evidence |
|---|---|---|
| 1. Clean `/superbot` launch | **PASS** | Disabled default page, topbar/sidebar/composer visible, route marker, context bar `约 0 tokens` / window unknown / `已压缩 0 条消息 · 共 0 次`, compact button present disabled; no raw i18n keys, no superbot console/read error; `01-clean-launch-disabled.png` |
| 2. Context compaction (real desktop + real local model) | **PASS** | Seeded 8 synthetic messages (10,656 chars); context `约 5328 tokens` / real window `1048576` / compact enabled; clicked `压缩上下文`; bundled Pi child `71619` (comm `pi`) held `127.0.0.1:3425` socket in 12 samples; done ~7–8 s; marker `上下文已手动压缩 · 覆盖 4 条消息`, context `约 2830 tokens` / `已压缩 4 条消息 · 共 1 次`, original 8 messages retained in AX + state; `06-restart-restored.png`, `10c-after-compact-resized.png`, `23-restart-context-persisted.png` |
| 3. Goals sidebar | **PASS** | Seeded active goal with 3 steps; tab showed title/description/status `进行中`/progress `0/3 步 · 0%`/steps `待办`/actions; step toggle → `1/3 步 · 33%` persisted; pause → `已暂停`; resume → `进行中`; complete → `已完成`; delete → `还没有长期目标。` + state `goals: []`; persisted after restart; no route navigation/raw keys; `11`–`15` PNGs |
| 4. Memory sidebar | **PASS** | Seeded one user (`mem-user-seed`) and one session (`session-memory:superbot`) row; tab showed switches `注入记忆：开`/`记录会话：开`, counts `长期 1 · 会话 1 · 启用 1`; inline edit saved via `memory_update` (DB updated, char count `17/500 字`); delete removed user row (`长期 0 · 会话 1 · 启用 0`); promote session → `长期 1 · 会话 0 · 启用 1` + DB session row replaced by user fact row; empty edit disabled `保存` with no write/claim; persisted after restart; `16`–`21` PNGs |
| 5. `proactiveAutoReply` toggle + persistence | **PASS** | Clean settings: both `主动跟进` and `内容主动回复` disabled; after enabling superbot, `主动跟进` enabled, `内容主动回复` still disabled until proactive on; enable → both checked, state `proactiveAutoReply:true`; restart same data → both checked restored; off → state `proactiveAutoReply:false`, then proactive off → reply toggle disabled; persisted after final restart; `03`, `05`, `07`, `08` PNGs |
| 6. Optional quick regression | **PASS** | System light theme (`resolved=light`) throughout; resized window 1180×820 → 1180×980 (delivered_verified; app log `layout-probe ... overflow=false`); Goals/Memory/Context/settings controls remained usable; existing sidebar tabs and `预定任务` tab loaded real host data (`已启用 0 项`); left nav `工作台`/`对话`/`会议`/`超级 Bot` intact. No full suites re-run here. |
| Real user app/data and cleanup | **PASS** | `/Applications/Anvil.app`, `~/.anvil`, `~/.pi`, real credentials untouched; own PIDs `71049`, `71445`, `73542` terminated and verified gone; temp app/run/raw dirs removed; no related process remains. |

Gate/default state unchanged: `native_execution_enabled()` remains `false`, default runtime mode `legacy`, Super Bot `enabled=false` / `proactive=false` / `proactiveAutoReply=false` by default. No gate patch was needed or applied for these features.

## 1 · Setup, isolation and build

- Host: macOS 15.4.1 (24E263) arm64, unlocked GUI session. `sw_vers` / `uname -m` recorded; display 1920×1080 scale 1.0.
- `agent-desktop` tool 2.5 (driver 1.0.2): `status` → accessibility `granted`, screen_recording `granted`, automation `unknown`; all interactions below used headless semantics except explicitly noted `--headed` typing/key events.
- Build from current worktree HEAD `2e6e797`:
  - `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo build --locked --offline -p anvil` → exit 0, `Finished dev profile [unoptimized + debuginfo] target(s) in 4.05s` (16 pre-existing warnings only).
  - `npm --prefix frontend run build` → exit 0, `tsc -b && vite build`, built in 187ms (pre-existing chunk-size warning only).
- Artifact hashes (SHA-256):
  - Debug binary `/Volumes/work/anvil-target-integration/debug/anvil`: `1cebe09418d9fede5c5df4afc73746a8a48b7911dcdf44bf9fb43355caaa35d2` (101,170,072 bytes; copied byte-identical into the temp wrapper).
  - Temp wrapper `.tmp/muse-gap-desktop/AnvilMuseGap.app/Contents/MacOS/anvil`: same SHA-256; `Info.plist` SHA-256 `3e5eb06c6f35b018e745d7ed3c2a8abf12b565898e9076568ea3dfc5333e264c` (bundle id `local.anvil.musegap.accept`, display name `AnvilMuseGap`, executable `anvil`, empty `Contents/Resources`).
  - Frontend `frontend/dist/index.html`: `d9f189ccbb7afd45922957be314bc9e0e75587b52f9c94c8c1e1f4dacf7bcbaf`; `frontend/dist/assets/main-jYHj7FjA.js`: `ed3bea34a27b33059950637f539a3b71ec0694bdee3dd14bf34ebe552e43b07d`.
  - Staged bundled Pi `/Volumes/work/anvil-wt/pi-subagents-20261225/.tmp/pi-subagent-02/bundle-final/manifest.json`: `18d6c32a9b8c6d9c3b1073ea5976094889679b090ac66d775798955629707219`; startup log reported `pi: bundled 1.11.0 (node 24.16.0)`.
- Isolated run root: ignored `.tmp/muse-gap-desktop/run-a/{data,home,tmp,webview,workspace}`; temp app under ignored `.tmp/muse-gap-desktop/AnvilMuseGap.app`; logs under ignored `.tmp/muse-gap-desktop/logs/`. No `/Applications/Anvil.app`, `~/.anvil`, `~/.pi` or real config was read or written by this run.
- Launch env (repeatable `launch.sh`, `env -i`):
  ```text
  HOME=<run>/home TMPDIR=<run>/tmp PATH=/usr/bin:/bin:/usr/sbin:/sbin \
  ANVIL_DATA_DIR=<run>/data ANVIL_WEBVIEW_DATA_DIR=<run>/webview \
  ANVIL_FRONTEND_DIST=/Volumes/work/anvil-wt/pi-superbot-integration/frontend/dist \
  ANVIL_BUNDLED_PI_DIR=/Volumes/work/anvil-wt/pi-subagents-20261225/.tmp/pi-subagent-02/bundle-final \
  ANVIL_INITIAL_URL=/superbot \
  .tmp/muse-gap-desktop/AnvilMuseGap.app/Contents/MacOS/anvil
  ```
  Startup logs confirmed `starting: anvil 0.1.0 on macos aarch64`, `window-options: initialURL=/superbot`, isolated data/webview paths, `pi: agent_dir=<run>/data`, `theme: mode=system resolved=light bg=oklch(99% .002 240)`. No `runtime-mode.json` was written (default `legacy`); native gate unchanged.
- Endpoint precheck: `curl -s -o /tmp/muse9b-models.json -w '%{http_code}\n' http://127.0.0.1:3425/v1/models` → exit 0, `200`; model id `auto/deepseek-v4.1-flash` present. No real credential used.
- Isolated model config:
  - `<run>/data/models.json` (SHA-256 `4518593924427604f8973200aa370d0ffb9e46f87976ace76439cc6577110112`): one provider `magpie`, baseUrl `http://127.0.0.1:3425/v1`, api `openai-completions`, apiKey = literal local dummy string (not logged/committed), one model `auto/deepseek-v4.1-flash` (`reasoning:true`, `input:["text"]`, `contextWindow:1048576`, `maxTokens:384000`, zero costs).
  - `<run>/data/settings.json` (SHA-256 `3baac4ad1a8ff9b70ad00c59e58b7f101ebf809b3865efa22d44c0b1a2f1f565`): `defaultProvider:"magpie"`, `defaultModel:"auto/deepseek-v4.1-flash"`, `defaultThinkingLevel:"medium"`, `skills:["<run>/data/skill"]`.
- Seeding method (disclosed; synthetic only):
  - Run A (clean data): launched with defaults; app created isolated `catalog.sqlite`, `sessions.sqlite`, `superbot/state.json`; then TERM, script `seed_run_a.py` (exit 0) merged synthetic fixture into `<run>/data/superbot/state.json` and inserted two synthetic rows into `<run>/data/sessions.sqlite` `memories` (isolated schema created by the app), and relaunched same data.
  - Seeded `state.json`: config retained from UI toggle test; `messages` = `msg-1`..`msg-8` alternating `user`/`assistant`, each 1332 chars, total 10,656 chars (>10,000 / >4 messages), timestamps 8..1 min before seeding; `goals` = one `goal-9` (`合成目标：完成面板验收清单`, description `合成测试目标，用来验证目标侧栏的标题、描述、进度、步骤和控制按钮。`, status `active`, 3 `pending` steps `核对合成清单条目` / `复查合成检查结果` / `汇总合成验收说明`, createdAt/updatedAt ms timestamps); `seq:20`; `contextSummary:null`; `compactions:[]`. All text is synthetic fixture data (no real names/secrets/accounts).
  - Seeded memory rows (isolated DB): `mem-user-seed` (scope `user`, session_id `''`, agent_id `superbot`, kind `preference`, text `合成偏好：回答请使用简短要点。`, source `manual`, pinned 0, enabled 1); `session-memory:superbot` (scope `session`, session_id `superbot`, agent_id `superbot`, kind `conclusion`, text `合成会话结论：已完成合成面板巡检。`, source `session`, pinned 0, enabled 1); `memory_settings` table left empty → defaults `inject=true`, `recordSessions=true`, matching UI `开`/`开`.

## 2 · Check 1 — clean `/superbot` launch (PASS)

- Run A first launch: app PID `71049`, window `w-50981` (`Anvil`, 1180×820, focused); app log: `window created; running`, `layout-probe: viewport=1180x820 scrollWidth=1180 clientWidth=1180 overflow=false`, `i18n-title: title=超级 Bot · Anvil`.
- Observed UI (full AX snapshot, complete=true): route marker `SUPERBOT timeline · /superbot`; heading `超级 Bot` + status `未启用`; disabled banner `超级 Bot 未启用` and copy `默认不运行。启用后才会启动本机 Pi、调度任务和写入记录；停用会立即停止自动工作并保留已有记录。`; topbar buttons `设置`, `隐藏侧栏`, `启用超级 Bot`; composer textfield `给超级 Bot 的消息` with hint `启用后才能发送。` and `发送` disabled; sidebar tablist tabs `目标`/`预定任务`/`批准记录`/`人设`/`记忆` (default `预定任务`), panel `已启用 0 项` / `还没有启用的预定任务。`; left nav `工作台`/`对话`/`会议`/`超级 Bot`/`工具与自动化` and history panel `还没有历史会话`.
- Context bar (empty/default): `约 0 tokens`, `上下文窗口未知 · 约 10000 字符触发自动压缩`, `已压缩 0 条消息 · 共 0 次`; button `压缩上下文` present with AX state `disabled`. After catalog discovery (later screenshots `05`/`06`/`07`) the real window value appeared as `上下文窗口 1048576`; both accepted forms were therefore observed.
- No raw i18n keys in AX text (regex scan count 0); no superbot read error / host-unavailable alert; app log has no superbot error/console error. The only `error:` line at startup is the known optional meetings runtime notice (`meetings: no voice-activity runtime (libonnxruntime.dylib) ... live transcript will report itself unavailable`) because the temp wrapper has an empty `Resources`; unrelated to `/superbot` and pre-existing.
- Screenshot: `desktop-screens/01-clean-launch-disabled.png` (window-only synthetic UI, light theme).

## 3 · Check 2 — context compaction with real desktop + real local model (PASS)

Method: fresh app launch after run A (same isolated data, PID `71445`, window `w-50992`). `agent-desktop focus-window` first returned the window at 123×137 (known agent-desktop enumeration quirk) and after focus reported 1180×820/1179×820 focused; all following interactions used the focused window. No fixture/mock model provider exists in the isolated config.

- Pre-compaction UI (full snapshot `06-restarted`, complete=true): `约 5328 tokens`, `上下文窗口 1048576`, `已压缩 0 条消息 · 共 0 次`; button `压缩上下文` enabled (AX states `[]`); seeded goal/active messages present; screenshot `desktop-screens/06-restart-restored.png` (also reused for check 5 restore). State pre-click: messages 8, `contextSummary` null, `compactions` 0.
- Action: `agent-desktop click '@s1eth87s2o8yga:e1'` (button `压缩上下文`) → `ok:true`, `steps[0].outcome=succeeded`, `delivered_verified`, mechanism `semantic_api`.
- Real model call proof (metadata only; no prompt/completion/thinking recorded):
  - `monitor_compact.sh` log: `start 04:22:47 app_pid=71445`; `t=1 child_pid=71619 cmd=pi`; `compaction_done t=14 sock_samples_3425=12`; `end 04:22:55 children=[ 71619]`. Sampling used `pgrep -P` and `lsof -a -p <child> -iTCP -n -P | grep 127.0.0.1:3425`; the bundled Pi child held the local endpoint socket in 12 samples and exited with the app. Duration ~7–8 s. No fixture/mock provider; no other model call was made by this run.
- Post-compaction UI (after window resize to 1180×980, see check 6): context bar `约 2830 tokens`, `上下文窗口 1048576`, `已压缩 4 条消息 · 共 1 次`; `压缩上下文` button disabled afterwards (only 4 uncompacted = `keepRecentMessages` 4, expected); compaction marker static text `上下文已手动压缩 · 覆盖 4 条消息` with clock `12:22` (local UTC+8) and `data-testid=superbot-compaction-marker` node in raw full AX; all 8 original synthetic message markers (`合成测试消息 1/8` … `8/8`) present in the full AX snapshot. Screenshot `desktop-screens/10c-after-compact-resized.png`.
- State evidence (`<run>/data/superbot/state.json`, redacted):
  - `contextSummary`: `text` present, 331 chars (text redacted, not recorded), `throughMessageId:"msg-4"`, `coveredMessages:4`, `trigger:"manual"`, `updatedAt:1798345365865` (`2026-12-27T04:22:45.865Z`).
  - `compactions`: one entry `{id:"cmp-21", trigger:"manual", throughMessageId:"msg-4", coveredMessages:4, beforeChars:5328, afterChars:331, at:1798345365865}`.
  - `messages`: still 8 entries `msg-1`..`msg-8`, each 1332 chars unchanged (roles user/assistant alternating); original order retained.
  - `goals`: `[goal-9 active, 3 steps]` still intact at this point; `seq:21`; `tasks:0`, `pending:0`.
  - Log check: compaction summary text is not present in `anvil.log`; no synthetic message text is present in `anvil.log`.
- After final restart (same data): context bar and marker persisted (`约 2830 tokens`, window `1048576`, `已压缩 4 条消息 · 共 1 次`, marker `上下文已手动压缩 · 覆盖 4 条消息`); screenshot `desktop-screens/23-restart-context-persisted.png`.
- Note: `superbot-compaction-marker` is a testid element; RTK/AX exposes its visible text as static text (no DOM attribute in AX). The marker was verified by exact static-text `find` and full snapshot, not by assuming a testid literal.

## 4 · Check 3 — Goals sidebar (PASS)

Seeded active goal (see §1). Opened tab via `agent-desktop` click on radiobutton `目标` (AX dom id `sb-side-tab-goals`; click `delivered_verified`).

- Initial active goal UI: tab panel `目标`; title `合成目标：完成面板验收清单`; description `合成测试目标，用来验证目标侧栏的标题、描述、进度、步骤和控制按钮。`; status badge `进行中`; progress text `0/3 步 · 0%` + progressbar `aria-label="目标进度"`; steps as switches `核对合成清单条目 待办`, `复查合成检查结果 待办`, `汇总合成验收说明 待办` (ARIA pressed false); action buttons `暂停`, `完成`, `删除`; route marker still `SUPERBOT timeline · /superbot`, raw i18n key matches 0. Screenshot `desktop-screens/11-goals-active.png`.
- Step toggle: clicked switch `核对合成清单条目 待办` → UI switch label `核对合成清单条目 已完成`, states `["checked"]`, value `1`; progress `1/3 步 · 33%`; state goal steps `["completed","pending","pending"]`, `updatedAt` changed; persisted immediately. Screenshot `desktop-screens/12-goals-step1-done.png`.
- Pause: clicked button `暂停` → state goal `status:"paused"`; UI static text `已暂停`, button changed to `继续`; screenshot `desktop-screens/13-goals-paused.png`.
- Resume: clicked button `继续` → state goal `status:"active"`; UI static text `进行中`, button `暂停` present again (verified via `find`; no separate screenshot).
- Complete: clicked button `完成` → state goal `status:"completed"`; UI static text `已完成`; terminal goal hides `暂停`/`继续`/`完成`, leaves only `删除`; step switches now `disabled` (first remains checked `已完成`); screenshot `desktop-screens/14-goals-completed.png`.
- Delete: clicked button `删除` → state goal `goals: []`; UI `还没有长期目标。`; messages still 8 / compactions 1 unchanged; raw keys 0 and route marker present; screenshot `desktop-screens/15-goals-deleted.png`. After final restart the `目标` tab again showed `还没有长期目标。` (deletion persisted).
- No route navigation occurred; every state update came from real host `superbot_command` snapshots (`goal_update` / `goal_delete`); synthetic fixture seeded the goal only.

## 5 · Check 4 — Memory sidebar (PASS)

Seeded isolated DB rows described in §1 (direct fixture insert into app-created isolated `sessions.sqlite` after run A; disclosed method). All subsequent mutations went through the real UI → host `memory_overview` / `memory_update` / `memory_delete` / `memory_save` commands.

- Initial seed view (clicked radiobutton `记忆`, AX dom id `sb-side-tab-memory`): switches `注入记忆：开`, `记录会话：开`; counts `长期 1 · 会话 1 · 启用 1`; user row meta `偏好` + `长期`, text `合成偏好：回答请使用简短要点。`, buttons `编辑` / `删除`; session row meta `结论` + `会话`, text `合成会话结论：已完成合成面板巡检。`, buttons `转长期` / `编辑` / `删除`; footer `管理记忆`. Raw i18n keys 0. Screenshot `desktop-screens/16-memory-seeded.png`.
- Inline edit + save: clicked first `编辑` (user row) → edit UI textfield `记忆内容` value original user text, combobox `类型` value `偏好`, buttons `取消`/`保存`; screenshot `desktop-screens/17-memory-editing.png`. Changed textarea to `合成偏好：回答请使用三点简短说明。` (`set-value` verified; UI char count `17/500 字`). Clicked `保存` → UI row text updated, counts unchanged `长期 1 · 会话 1 · 启用 1`; DB row `mem-user-seed` text updated to new value, kind `preference`, `source:"manual"`, enabled 1, `updated_at:"2026-12-27T04:32:21Z"`. Screenshot `desktop-screens/18-memory-edited.png`.
- Delete user row: clicked first `删除` (user row) → UI counts `长期 0 · 会话 1 · 启用 0`, user row gone, session row remains; DB `mem-user-seed` deleted, only `session-memory:superbot` remains; screenshot `desktop-screens/19-memory-user-deleted.png`.
- Promote session row: clicked `转长期` → UI counts `长期 1 · 会话 0 · 启用 1`, row meta `事实` + `长期` with text `合成会话结论：已完成合成面板巡检。`, session row gone; DB: old `session-memory:superbot` deleted, new row `mem-1798345981011-0` created (scope `user`, session_id `''`, kind `fact`, text `合成会话结论：已完成合成面板巡检。` 17 chars, source `manual`, enabled 1). Screenshot `desktop-screens/20-memory-promoted.png`.
- Failure guard (practical): clicked `编辑` on promoted row, selected-all + Backspace to empty (`get --property value` → `""`), UI showed `0/500 字` and `保存` button states `["disabled"]`; no save click was possible and DB row stayed unchanged; clicked `取消` and row restored. Screenshot `desktop-screens/21-memory-empty-save-disabled.png`. (Direct `set-value ""`/spaces was rejected by agent-desktop itself with `ACTION_FAILED` postcondition mismatch; the physical select-all/Backspace path was used to reach the real empty state.)
- Final restart persistence: Memory tab showed `长期 1 · 会话 0 · 启用 1` and the promoted row text; DB contains only `mem-1798345981011-0` (user/fact/manual/enabled). No session row or seed row remains.
- Only synthetic memory text used; no real names/secrets/accounts.

## 6 · Check 5 — proactive toggles + persistence (PASS)

- Initial clean (run A, disabled): clicked `设置` button (AX combobox name `设置`, `aria-haspopup="dialog"`) → dialog `运行设置`; switches `主动跟进` (dom id `sb-proactive-switch`, value `0`, states `disabled`) and `内容主动回复` (dom id `sb-proactive-reply-switch`, value `0`, states `disabled`); idle input value `60` disabled; hints observed exactly: `主动跟进` = `仅在启用后生效：空闲时针对未决事项提醒一次，夜间免打扰且每天最多一次。`; `内容主动回复` = `默认关闭。开启后空闲时最多每天一次根据最近上下文生成一条主动回复；只生成文本，不执行动作、不操作任务，也不向外部发送。` Screenshot `desktop-screens/03-settings-disabled.png`.
- Enable superbot: clicked `启用超级 Bot` → state config `{enabled:true, proactive:false, proactiveAutoReply:false, idleMinutes:60}`; UI `停用超级 Bot`; `主动跟进` switch now enabled (value 0), `内容主动回复` switch still `disabled` value 0 (confirms disabled until enabled + proactive).
- Toggle proactive on: clicked `主动跟进` → config `proactive:true`; `内容主动回复` switch became enabled (value 0). Toggle proactive reply on: clicked `内容主动回复` → both switches states `["checked"]` values `1`; state config `{enabled:true, proactive:true, proactiveAutoReply:true, idleMinutes:60}`; screenshot `desktop-screens/05-proactive-reply-on.png`.
- Restart same isolated data (run B/browser relaunch, PID `71445`): settings popover showed `主动跟进` checked value 1 and `内容主动回复` checked value 1; state config still `proactiveAutoReply:true`. Screenshot `desktop-screens/07-restart-settings-restored.png` (context bar also shows the 5328 pre-compaction tokens and enabled `压缩上下文`).
- Toggle off/persist false: clicked `内容主动回复` → switch value `0`, state config `proactiveAutoReply:false`; clicked `主动跟进` → switch value `0`, `内容主动回复` switch became `disabled` value 0, state config `{enabled:true, proactive:false, proactiveAutoReply:false, idleMinutes:60}`; screenshot `desktop-screens/08-proactive-off.png`.
- Final restart (PID `73542`): settings popover again showed `主动跟进` value `0` and `内容主动回复` value `0` + `disabled`; state config persisted false.
- Per brief, no real proactive scheduler/model call was waited for on desktop; that end-to-end path is covered by Task 9A (`docs/evidence/superbot-muse-gap/decision.md`). No external notification required or sent.

## 7 · Check 6 — optional quick regression (PASS)

- Light theme was the host effective theme for every run: app log `theme-options: mode=system systemDark=false resolved=light`, `theme: mode=system resolved=light bg=oklch(99% .002 240)`; all screenshots are light-theme window captures.
- Resize smoke: `agent-desktop resize-window --window-id w-50992 --width 1180 --height 980` → `ok:true`, `delivery: delivered_verified`, reported 1180×980; app log `layout-probe: viewport=1180x980 scrollWidth=1180 clientWidth=1180 overflow=false`. Controls remained usable across all screenshots at 980 height (also used to reveal the full compaction marker).
- Existing sidebar: tabs remained `目标`/`预定任务`/`批准记录`/`人设`/`记忆`; clicked `预定任务` → real host data rendered `已启用 0 项` / `还没有启用的预定任务。`; left nav links `工作台`, `对话`, `会议`, `超级 Bot`, `工具与自动化` all present. Screenshot `10c-after-compact-resized.png` shows the unchanged schedule sidebar while the compacted context bar/marker is visible; `11`–`15`, `16`–`21` show other tabs intact.
- No full regression suites were re-run in Task 9B (Task 9A already ran Rust workspace 1352 passed and frontend 142 files / 1351 tests, plus builds/runtime check).

## 8 · Sanitized AX summary (token counts only; raw AX not committed)

All snapshots in the table were `complete: true`; `text_chars` is the sum of `name`/`value` string lengths over the raw full AX tree, and `~tokens` is `chars/4` (a summary, not an exact tokenizer count). Raw AX JSON stayed in ignored `.tmp` and was removed at cleanup.

| Full snapshot | Bytes | Refs | Nodes | text_chars | ~tokens |
|---|---:|---:|---:|---:|---:|
| `01-launch.full` (clean disabled) | 11,801 | 26 | 82 | 749 | 187 |
| `03-settings.full` (disabled popover) | 15,465 | 32 | 103 | 1,062 | 265 |
| `06-restarted.full` (seeded pre-compaction) | 78,588 | 25 | 125 | 22,095 | 5,523 |
| `10-after-compact.full` (post-compaction) | 79,031 | 25 | 129 | 22,143 | 5,535 |
| `11-goals-tab.full` (goal active) | 80,668 | 30 | 142 | 22,262 | 5,565 |
| `12-goals-step1.full` (step toggled) | 80,726 | 30 | 142 | 22,266 | 5,566 |
| `15-goals-deleted.full` (goal deleted) | 78,730 | 24 | 127 | 22,113 | 5,528 |
| `16-memory-tab.full` (seeded memory) | 81,144 | 30 | 148 | 22,252 | 5,563 |
| `17b-memory-edit-value.full` (edit value set) | 81,835 | 32 | 152 | 22,293 | 5,573 |
| `18-memory-edited.full` (saved edit) | 81,156 | 30 | 148 | 22,256 | 5,564 |
| `19-memory-user-deleted.full` (user deleted) | 80,427 | 28 | 142 | 22,210 | 5,552 |
| `20-memory-promoted.full` (session promoted) | 80,294 | 27 | 141 | 22,207 | 5,551 |
| `21b-memory-empty-guard.full` (empty edit guard) | 80,686 | 29 | 144 | 22,191 | 5,547 |
| `23-restart-persisted.full` (final restart) | 79,005 | 25 | 129 | 22,143 | 5,535 |

Interactive-only compact snapshots used to resolve refs were also `complete: true`; they were 6.5–8.6 KB and 38–51 nodes (≤65 text tokens). Observed UI labels/values behind these snapshots are listed in §§2–7; no raw AX text, prompts, completions, thinking, credentials or state-summary text is committed.

## 9 · Commands / exit codes (cumulative)

| Command | Exit | Result |
|---|---:|---|
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo build --locked --offline -p anvil` | 0 | Finished dev in 4.05s; 16 pre-existing warnings; binary SHA-256 recorded in §1 |
| `npm --prefix frontend run build` | 0 | built in 187ms; chunk-size warning only; dist index/main JS SHA-256 recorded in §1 |
| `curl -s -o /tmp/muse9b-models.json -w '%{http_code}\n' http://127.0.0.1:3425/v1/models` | 0 | `200`; model `auto/deepseek-v4.1-flash` listed |
| `agent-desktop status` / `agent-desktop permissions` | 0 | tool 2.5; accessibility `granted`, screen_recording `granted`, automation `unknown` |
| `python3 seed_run_a.py` | 0 | seeded 8 messages (10,656 chars), `goal-9` with 3 steps, 2 memory rows, config retained |
| `.tmp/muse-gap-desktop/launch.sh run-a` (3 launches: PID 71049, 71445, 73542) | 0 | each launch produced `window created; running`; `w-50981`, `w-50992`, `w-51005` |
| `agent-desktop snapshot` / `find` / `click` / `set-value` / `type --headed` / `screenshot --window-id` / `focus-window` / `resize-window` | — | checks in §§2–7; window-only screenshots captured at `w-50981`/`w-50992`/`w-51005` |
| `monitor_compact.sh` (started before `click` of `压缩上下文`) | — | `t=14` completion, child `71619` (`pi`), 12 samples with `127.0.0.1:3425` socket; `compaction_done` line |
| `kill -TERM <own PID>` for PIDs 71049, 71445, 73542 | — | each verified gone by `ps -p`/`pgrep`; no related process left |
| `rm -rf .tmp/muse-gap-desktop` (after copying selected PNGs) | 0 | temp app/run/logs/raw AX removed; repo clean except committed evidence |

Tool/host observations (honest, not product defects; no fix made):
- macOS `WKWebView` scrolling through `agent-desktop --headed mouse-wheel` / `press pageup` did not move the timeline stream in this run; the compaction marker was appended at the tail without a follow-tail auto-scroll trigger (the page's follow-tail key covers messages/tasks/approvals/pending, not compactions). The marker was already rendered and present in the complete AX tree (partly clipped behind the sticky context bar at 820 height); resizing the window to 1180×980 revealed it fully (`10c-after-compact-resized.png`, `23-restart-context-persisted.png`). This is recorded as an observation/limitation, not a reported product bug; the acceptance checks (marker, counts, state) passed.
- `agent-desktop find --text` on the large timeline returned `TIMEOUT` with `locator_incomplete`; exact role/name `find` and full snapshots succeeded.
- Direct `set-value` to empty/whitespace and `clear` on the React textarea returned `ACTION_FAILED` postcondition mismatch; typing used `--headed type` (which appended to existing text) and replacement used verified `set-value`; clearing for the empty-save guard used click + `--headed press cmd+a` + Backspace. No product issue.
- App window was initially enumerated by `agent-desktop list-windows` at 123×137/unfocused after launch; `focus-window` returned the real 1180×820 focused window (same quirk recorded in prior evidence).
- Startup log always contained the meetings optional-runtime notice because the temp `.app` wrapper has empty `Resources` (`libonnxruntime.dylib` absent); it does not affect `/superbot` and no superbot error was logged.

## 10 · Limitations

- **macOS 15.4.1 arm64 only**; Windows 10 22H2 / Linux / macOS x64 not tested in Task 9B. Host was an isolated temp debug `.app` wrapper with frontend `dist` override and staged bundled Pi 1.11.0; production `/Applications/Anvil.app`, `~/.anvil`, `~/.pi` and real credentials were never touched.
- **Synthetic fixture only**: synthetic timeline messages, goal, and memory rows; screenshots show window-only synthetic fixture UI in light theme. Real-model compaction summary text is deliberately not committed or logged (only length/metadata); no UI model turn was sent, so no prompt/completion/thinking plaintext exists in committed evidence.
- **One real model call only**: manual compaction used the local `http://127.0.0.1:3425/v1` endpoint via the staged bundled Pi (`127.0.0.1:3425` socket observed). No fake/mock provider was used. Proactive scheduler/model execution, memory `save_memory` action approval, and real connectors/channels/notifications were not exercised on desktop (covered by Task 9A or out of scope).
- **Seeded fixtures**: goal, context messages and memory rows were seeded via isolated `superbot/state.json` and isolated `sessions.sqlite` after the app created the schema; all mutations afterwards used the real UI and real host commands. Memory `source` was seeded `manual`/`session` and the promoted row was created by host `memory_save` (`manual`).
- **No product bug fix**: no genuine UI defect was found, so only evidence is changed; no regression test was added. The compaction-marker visibility observation above is outside the acceptance fix scope.
- **No source/gate/default change**: native gate stays `false`, default runtime mode `legacy`, Super Bot defaults remain `enabled=false`, `proactive=false`, `proactiveAutoReply=false`; no platform or CI gate thresholds changed.

## 11 · Cleanup and PID verification

- Own app PIDs: run A `71049` (TERM; `ps -p` gone before relaunch), run B `71445` (TERM; gone before final restart), final `73542` (TERM; gone). During compaction, child PID `71619` (`pi`) ended with its parent and is not present.
- Final scan `ps -ax -o pid,ppid,command | grep -E "AnvilMuseGap|muse-gap-desktop|bundle-final|AnvilDeskAccept" | grep -v grep` → empty; `pgrep -f "AnvilMuseGap.app"` → empty; `agent-desktop list-windows --app AnvilMuseGap` after termination → `APP_NOT_FOUND`.
- Temp `.tmp/muse-gap-desktop/` (temp `.app` wrapper, run dirs, logs, raw AX JSON, pid files) removed after copying the selected window-only screenshots into `docs/evidence/superbot-muse-gap/desktop-screens/`; working tree contains only the evidence document and screenshots (no `.tmp` committed, no staged files). No push/merge/tag was performed. Real `/Applications/Anvil.app`, `~/.anvil`, `~/.pi`, credentials and accounts remain untouched.
