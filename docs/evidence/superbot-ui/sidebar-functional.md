# Super Bot functional right sidebar + persisted approvals + motion evidence (2026-12-26)

Worktree: `/Volumes/work/anvil-wt/superbot-isolated`, branch `feature/superbot-isolated`,
base `8384379` (`[SUPERBOT-UI] Redesign Super Bot as chat-first Muse-style page`).

Code commits (no merge/push/tag):

| Commit | Subject | Scope |
|---|---|---|
| `386c81b` | `[SUPERBOT-CORE] Persist approval decision history with anchors and expiry audit` | Rust core/store, new history tests, IPC contract doc |
| `e9c526a` | `[SUPERBOT-UI] Add functional right sidebar tabs and persisted approval selection` | Frontend client/page/new `SuperbotSidebar`, CSS, i18n, new sidebar tests |
| `53d2e82` | `[SUPERBOT-UI] Add single-emoji thinking placeholder and subtle motion` | Frontend placeholder, CSS motion, new thinking tests, i18n |

No dependencies, `Cargo.lock`, ACL/permissions or capabilities were added or widened. The only IPC
surface used is the existing `superbot_snapshot` / `superbot_command` plus already allowed
`schedule_overview`, `memory_overview`, `pi_runtime_status`, `catalog_snapshot` and
`anvil://schedules-changed` subscriptions. Existing test assertions were not deleted or weakened.

## Host-persisted approval decision history

- `store::Persisted` gains `approvalHistory` (`#[serde(default)]`, bounded `MAX_APPROVAL_HISTORY = 100`,
  oldest trimmed on load/save and before every write). Each record stores `id` (approval id, de-dupe
  key), `taskId`, optional `anchorMessageId`, `title`, host-redacted bounded `preview`, `decision`
  (`approved` / `rejected` / `expired`) and `decidedAt` (Unix ms). No prepared payload, token,
  precondition or request body is stored; `actions::redact_text` masks the preview before writing.
- `decide` records `approved`, `rejected`, or `expired`; expiry at/after host `expiresAt` and a
  stopped-task invalidation both record `expired` with no execution and no side effect. Replaying an
  id after a decision or after prune expiry returns an error and never appends a second row.
- Snapshot/expiry prune (`expire_approvals`) removes due approvals, stops their `awaiting_approval`
  task with `审批已过期`, records one `expired` row and persists only when an approval actually
  expired. `snapshot.approvalHistory` is newest-first; pending `approvals` remain memory-only and
  never replay after restart.
- Anchor is the last assistant message at approval creation (the reply being presented), so the UI
  can restore the resolved decision card inside that bubble. Older rows without an anchor remain
  visible in the 批准记录 tab and degrade gracefully without inventing a bubble.
- `docs/superpowers/specs/2026-12-25-superbot-ipc.md` now documents the `approvalHistory` snapshot
  shape, bounds, de-dupe and restart semantics.

## Functional right sidebar

- A rounded light panel (`.sb-sidebar`, 336px column, semantic tokens only, dark-mode safe) sits in
  the shared right column. Pill tabs at the top: **预定任务 / 批准记录 / 人设 / 记忆** (收件箱 is
  intentionally not implemented). Tabs use the real ARIA tablist/arrow/Home/End pattern; Escape while
  focus is inside the sidebar collapses it and returns focus to the topbar `隐藏侧栏/显示侧栏` toggle.
  The toggle is disabled while the browser pane is active. At <=900px the sidebar narrows to
  `min(304px, 36vw)` with no overflow; at <=620px it hides so the chat stream keeps the width.
- **预定任务** calls the real `schedule_overview` through the existing schedules client (same
  `utcOffsetMinutes = -new Date().getTimezoneOffset()` convention), lists enabled schedules sorted by
  next run with name/cron/next time, bounded to 5 rows plus "+N" note and an enabled count. It
  refreshes on tab open, `anvil://superbot-changed` after the first load, `anvil://schedules-changed`
  while active, and task-status changes (task completion). Loading/error+retry/empty states are
  visible. `查看所有预定任务` navigates to the real `/schedules` page.
- **批准记录** renders `snapshot.approvalHistory` (bounded 8 rows + older count) with decision icon,
  locale time, host-redacted preview and empty state; it is read-only.
- **人设** is read-only real host data: identity/description, enabled/proactive/busy status, idle
  threshold, desktop host connection, browser pane mode (`native`/`iframe` from the existing host
  attribute), bundled Pi status/version from `pi_runtime_status`, default model from
  `catalog_snapshot`, and action/capability counts from `snapshot.capabilities`. There are no fake
  edit/save controls; `模型设置` and `运行时设置` navigate to the real `/settings#models` and
  `/settings#runtime` pages. No legacy/native runtime switch API exists in the host, so none was
  invented.
- **记忆** reads the same `memory_overview` command as Settings → Memory: shows inject/record switch
  presence, counts, bounded/truncated real rows (kind/scope/text), loading/error+retry/empty states,
  and `管理记忆` navigates to `/settings#memory` for real add/delete. The sidebar never writes memory.
- Disabled/default state still shows the sidebar's real read-only data but never sends superbot
  commands, starts Pi or polls; no timers were added.

## Persisted selected card + user echo

- `decideApproval` keeps the immediate optimistic selected state; the host snapshot remains
  authoritative. `approvalHistory` entries anchored to an assistant message reconstruct that message's
  resolved `ApprovalDecisionCard`: selected option keeps the dark outline + ✓, the other option is
  dimmed/disabled, an approved/rejected decision echoes one right-aligned user bubble (`批准执行` /
  `拒绝`), and an expired history row renders an expired resolved card with no echo. Missing anchors
  show only in 批准记录. Local and host entries are de-duplicated by approval id, so one decision
  yields one card and one echo; replay/remount does not duplicate either.

## Operation-emoji thinking placeholder + motion

- While `snapshot.enabled && snapshot.busy` after the latest user message and before any assistant
  reply after it (and no read error), one quiet assistant bubble shows one emoji chosen from the
  current host operation (`🤔` thinking, `🔍` search, `🌐` browser, `🤖` subagent, `📖` read/list,
  `✍️` write/create, `🛠️` generic tool, `⏰` schedule, `🧠` memory, `✉️` channel, `⏳` waiting
  approval, `🎙️` meeting) followed by dots cycling `.` → `..` → `...` → `..` → `.`, with the
  sr-only label `正在处理…`. No tool names, raw actions, thinking steps or search/tool process text
  are rendered; task cards and approvals stay separate real records. It disappears when the next
  assistant reply lands, the bot settles, is disabled, or the snapshot read errors. See
  `docs/evidence/superbot-ui/busy-emoji.md` for the mapping, precedence and reduced-motion behavior.
- Motion is transform/opacity-only CSS with no new dependencies: `sb-user-enter` /
  `sb-assistant-enter` subtle bubble entrances, `sb-check-pop` + transition on selected approval
  choices, and `scroll-behavior: smooth` on the stream. The thinking placeholder itself has no
  bounce/float animation; under `prefers-reduced-motion: reduce` its dots render static `...` with
  no interval, `animation: none` covers both thinking nodes, choice transitions are disabled and
  `scroll-behavior` resets to `auto`.

## Automated verification (final)

Frontend run in `frontend/`; logs under ignored `.tmp/superbot-sidebar/`.

| Command | Exit | Result | Log |
|---|---|---|---|
| `./node_modules/.bin/tsc -b` | 0 | ok | `tsc-final2.log` |
| `./node_modules/.bin/vitest run src/pages/superbot/__tests__ src/i18n/__tests__ src/pages/settings/__tests__/memory.test.tsx --maxWorkers=2` | 0 | 6 files, 86 tests passed (after sidebar commit) | `related-tests.log` |
| `./node_modules/.bin/vitest run src/pages/superbot/__tests__ --maxWorkers=2` | 0 | 4 files, 57 tests passed (final focused) | `focused-thinking-2.log` |
| `./node_modules/.bin/vitest run --maxWorkers=4` | 0 | **131 files, 1226 tests passed** (baseline 129 files / 1207 tests; +2 files / +19 tests) | `vitest-full-2.log` |
| `./node_modules/.bin/vite build` | 0 | built; `SuperbotPage-*.js` 50.74 kB / `.css` 27.23 kB | `vite-build-2.log` |

Rust run with `CARGO_TARGET_DIR=/Volumes/work/anvil-target-superbot` in the worktree root:

| Command | Exit | Result | Log |
|---|---|---|---|
| `cargo test --locked --offline -p anvil --lib superbot` | 0 | **96 passed; 0 failed; 4 ignored** (includes 3 new `approval_history_tests`) | `cargo-superbot.log` |
| `cargo test --locked --offline -p anvil --lib` | 0 | **495 passed; 0 failed; 11 ignored** | `cargo-lib.log` |
| `cargo test --locked --offline -p anvil --test host_contract` | 0 | **32 passed; 0 failed** | `cargo-host-contract.log` |
| `cargo check --locked --offline -p anvil` | 0 | ok (existing warnings only) | `cargo-check.log` |
| `cargo build --locked --offline -p anvil` | 0 | desktop binary built for the isolated app wrapper | `cargo-build-desktop.log` |

New test files: `src-tauri/src/superbot/approval_history_tests.rs` (persistence/anchor/redaction/
dedupe/bounds/restart/expiry audit), `frontend/src/pages/superbot/__tests__/sidebar.test.tsx`
(15 tests: snapshot history parser, tabs/real commands/args, schedule/memory/persona data/empty/
error/loading/retry/navigation, history list/bounds, restored selected card+echo, live decide
restoration, browser pane replace/restore, manual toggle/Escape/arrow keys, English locale), and
`frontend/src/pages/superbot/__tests__/thinking.test.tsx` (4 tests: single emoji/no process text,
hide on reply/settle, disabled/already-answered/read-error, CSS motion/reduced-motion/raw-colour
scan). Existing TS fixtures gained only the required `approvalHistory: []`; two Rust prompt-test
literals gained `anchor_message_id: None`; existing assertions were unchanged.

## Real desktop verification (agent-desktop)

Environment: isolated temp `.app` wrapper `.tmp/superbot-sidebar/AnvilDeskSuperbotSidebar.app`
(bundle id `app.anvil.superbotsidebar`) containing the freshly built `anvil` binary, isolated
`HOME/TMPDIR/ANVIL_DATA_DIR/ANVIL_WEBVIEW_DATA_DIR` under ignored `.tmp/superbot-sidebar/run/`,
`ANVIL_FRONTEND_DIST` pointing at the freshly built `frontend/dist`, schema-1 staged bundle
`.tmp/superbot-full-flow/bundle` (Pi 1.8.0, node 24.16.0), `/superbot` initial URL. Real model
configuration: isolated copy of the local `magpie` provider with `auto/deepseek-v4.1-flash`
(`http://127.0.0.1:3425/v1`, synthetic dummy key only); no real `~/.anvil`/`~/.pi`, accounts,
bridge, connectors or credentials were touched. Exactly one app instance at a time; every own
instance was closed with `agent-desktop close-app AnvilDeskSuperbotSidebar`
(`process_instance_exited`, verified) and `pgrep` confirmed no own processes remained.

Isolated synthetic seed (ignored `.tmp/superbot-sidebar/run/data/sessions.sqlite`, created with the
real ledger table shapes): two enabled schedules (`每日站会提醒`, `周报汇总`) plus one disabled
schedule; two long-term memories, one session memory, and `inject=1` / `recordSessions=0`.
Host log evidence (`.tmp/superbot-sidebar/run/data/logs/anvil.log`; no secrets/content):
`window-options: requested=1180x820`, `pi: bundled 1.8.0 (node 24.16.0)`, `layout-probe:
viewport=1180x820 scrollWidth=1180 clientWidth=1180 overflow=false`, and after resize
`layout-probe: viewport=900x640 scrollWidth=900 clientWidth=900 overflow=false`.

Verified interactions on the running app:

1. **Launch/chat-first/sidebar**: fresh isolated run opened `/superbot` disabled with the chat-first
   page intact and the rounded right sidebar showing the four pill tabs and the two real enabled
   schedules with cron/next-run text and `查看所有预定任务`. Screenshot `01…`, AX `ax-01`.
2. **Memory tab + real navigation**: clicking `记忆` rendered the real `memory_overview` rows/
   switches/counts (`02…`); clicking `管理记忆` navigated to `/settings#memory` where the same seeded
   rows are editable in the real memory page (`04…`, `ax-04`).
3. **Schedules navigation**: `查看所有预定任务` navigated to `/schedules`, showing the same seeded
   schedules in the real table (`05…`, `ax-05`).
4. **Persona tab**: `人设` showed `未启用`, proactive off, idle 60, desktop host connected, native
   browser pane mode, `内置 Pi 1.8.0`, default `DeepSeek V4.1 Flash · pi/auto/deepseek-v4.1-flash`,
   and `16 个动作 · 15 个能力域` from real snapshot/capability data, plus `模型设置` / `运行时设置`
   links; no fake edit controls (`03…`, `ax-03`).
5. **Real model approval + persisted selection**: one synthetic structured prompt sent through the
   real bundled Pi + local magpie model produced completed `list_bots` / `list_models` actions and an
   `awaiting_approval` `create_bot` task with an approval card inside the assistant bubble (`06…`,
   `ax-06`). Clicking `批准执行` ran the real one-shot `decide`, completed the action, persisted
   `approvalHistory` (`ap-12`, `approved`, anchor `msg-10`) in `state.json`, showed the selected
   dark-outline option with ✓, the dimmed disabled other option, one right-aligned `批准执行` echo
   bubble and one inline completed task card (`07…`); the 批准记录 tab listed the approved record
   with time/preview (`08…`, `ax-07`).
6. **Restart persistence**: closing the own app and relaunching the same isolated data restored
   messages, tasks, the selected/carded bubble and one echo (`09…`, `ax-08`) and the 批准记录 record
   (`10…`) with no pending approval replay.
7. **Browser pane auto-hide/return**: a second real model prompt started a real dedicated browser
   task `Example check`. The host emitted `browser-show`; the browser pane opened on the right and
   replaced the sidebar (`11…`, `ax-09`; host logged the isolated child webview bounds). The task
   safely handed off (`无法观察专属标签页面…已安全暂停`). Clicking `收起面板` closed the pane and the
   sidebar returned with the previously selected 批准记录 tab and history (`12…`, `ax-10`).
8. **Thinking emoji placeholder**: a third real model turn was captured right after send while busy:
   screenshot `13…` shows the single `✨` placeholder in a quiet assistant bubble below the latest
   user bubble with `工作中` status and only the real task cards beside it; no tool/action/thinking/
   search process text is shown. After the real assistant reply arrived, the placeholder disappeared
   (`14…`, `ax-11`/`ax-12`).
9. **Narrow 900x640**: resizing the window kept the sidebar visible, the chat stream unclipped and
   no horizontal overflow (`15…`, `ax-13`, host `layout-probe overflow=false`). At <=620px the CSS
   hides the sidebar (CSS test coverage; no 620px desktop capture in this round).

No prompt, completion, thinking or credential text is included in the committed screenshots, AX
files or this document; raw captures remain in ignored `.tmp/superbot-sidebar/`.

## Limitations and follow-up

- **Structured pending-choice cards (deferred)**: the snapshot still exposes `pending` only via prompt
  context/follow-up messages; no `pending` snapshot array or `choose_pending` host command exists, so
  no selectable pending-option card or structured pending choice persistence was added. This remains a
  follow-up contract/backend change.
- Rich bubble attachment cards (HTML artifact, scheduled task, image gallery, file, secure-login) and
  the dynamic credential modal are still next follow-up work; the shared attachment slot remains ready.
- No host legacy/native runtime-switch API exists; the persona tab therefore shows real bundled Pi
  runtime/version, model catalog default, browser pane mode and snapshot status/capabilities rather
  than inventing a runtime-mode switch.
- Right sidebar tabs have no long-term archive/paging beyond their bounded lists; approvals beyond
  100 history entries are trimmed oldest-first by design.
- Desktop evidence is light theme only; dark theme uses the same semantic tokens and is covered by the
  CSS token/raw-colour test.
- Scheduled-task calendar (`schedule_calendar`) is not fetched by the sidebar; the sidebar uses the
  bounded `schedule_overview` list and links to the full `/schedules` page.
