# Super Bot chat-first UI redesign evidence (2026-12-26)

> Partially superseded by [chrome-cleanup.md](chrome-cleanup.md): the topbar
> brand/title/presence block, settings popover, context status bar, composer hint/shortcut
> lines and manual compact control described below were removed, and Super Bot settings moved
> to 设置 → 超级 Bot.

Worktree: `/Volumes/work/anvil-wt/superbot-isolated`, branch `feature/superbot-isolated`,
base `86ebad1` (`[TEST-STABILITY] Wait for calendar loading before asserting empty timeline`).
Commit subject: `[SUPERBOT-UI] Redesign Super Bot as chat-first Muse-style page`.

Scope: frontend-only. Modified `frontend/src/pages/superbot/{SuperbotPage.tsx,superbot.css}`,
`frontend/src/pages/superbot/__tests__/superbot.test.tsx`, `frontend/src/i18n/{catalogue.ts,CATALOGUE.md}`,
`frontend/src/shell/{routes.ts,shell.css}` and evidence/docs. **No Rust, `Cargo.lock`, package
dependency, ACL, backend state machine, `ChatPage`, `client.ts`, or user data was changed.**

## Layout and bubble changes

- **Full-height chat surface.** `SUPERBOT_ROUTE.chrome` is now `chat`; `shell.css` removes the
  shell top padding for `data-route="superbot"` on macOS/Linux so the page owns its top edge
  and only its own conversation stream scrolls. One page, no dashboard columns.
- **Compact top bar** (`sb-topbar`, 52px): brand mark, `超级 Bot` title and presence dot
  (`未启用` / `已启用` / `工作中`), `停止全部任务` only while a live task exists, `设置`
  popover trigger, and `启用超级 Bot` / `停用超级 Bot`. No mega settings panel and no
  separate right tasks panel.
- **Centered single conversation stream** (`.sb-stream` → `.sb-stream-inner`, max 820px)
  containing:
  - right-aligned user bubbles (`--accent-soft`, 18px radius);
  - left-aligned assistant bubbles (`--surface-2`, 18px radius);
  - distinct proactive follow-up bubble (`--warn-soft`, amber border, in-bubble tag);
  - subtle centered system chip (bordered pill, muted text);
  - inline work cards (below), styled as conversation items, not dashboard panels.
- **No avatars, no visible sender-name labels.** Message markup has no avatar, no
  `sb-message-meta` row, and no visible sender header/timestamp: user/assistant role text and
  every `<time>` use `sb-sr-only`; only the proactive follow-up keeps an in-bubble type tag.
  The CSS test asserts the stylesheet has no `.sb-avatar` or `.sb-message-meta` rules and no
  raw colours; all colours are existing semantic tokens (light/dark).
- **Enabled empty welcome**: centered chat icon, `和超级 Bot 聊聊`, short copy and three
  starter chips that only fill the composer (never send). **Disabled welcome**: centered
  `超级 Bot 未启用` card, explanation and `启用并开始对话` CTA; existing records remain below
  while disabled, composer/send disabled. Both use the same stream and composer chrome.
- **Settings popover**: local, opens without host reads or writes; only `主动跟进` switch and
  `空闲分钟数（1–1440）` number + `保存`; closes on outside click, Escape (returns focus to
  trigger when focus was inside) and close button. Invalid idle value shows the inline error
  and sends no command. Draft in the composer is untouched.
- **Anchored composer**: bottom rounded-pill (26px radius, max 820px), auto-growing
  textarea, shortcut hint, quiet circular send icon button; stays available while busy and
  clears only after a successful send.
- **Quiet polish**: live task cards left-aligned with assistant bubbles
  (`max-width: min(88%, 680px)`, 12px radius, no shadow), approval card on a neutral surface
  inside the bubble with an amber accent border/icon, floating `回到最新` chip only when
  scrolled up, responsive rules at 1180px / 900px / 620px.

## Approval in the assistant bubble and duplicate removal

- `BubbleAttachments` is the single attachment slot inside the assistant bubble. Pending
  approvals render there as `ApprovalDecisionCard` (title, host preview, host `expiresAt`
  expiry/countdown, one-shot `批准执行` / `拒绝` buttons, hint that approval comes only from
  local UI and runs the prepared action once). A snapshot with no assistant message still
  gets a synthetic assistant bubble carrying the approval.
- **Duplicate awaiting-approval task card suppressed.** The host persists an
  `awaiting_approval` action task as the bookkeeping twin of its approval record (same
  action, one task per approval). The page now filters `awaiting_approval` tasks out of the
  inline task list while `approvals.length > 0`; the decision lives once, in the bubble.
  When the decision resolves the approval, the task returns as one inline record
  (`running` with stop/plan controls after approve; `stopped` / `用户拒绝` after reject).
  An `awaiting_approval` task with no approval (older/partial snapshot) still renders its own
  card. Other live/terminal tasks keep their full controls: steer, handoff, stop,
  stop-all, plan fold, progress (`step / plan`), `tabId`, restart-interruption note.
- The right-side browser pane remains host-owned and appears only for active browser tasks
  or `browser-show`; no sidebar tabs or rich attachment cards were added in this round.

## Functional wiring preserved (and covered)

- Snapshot read/validation, `anvil://superbot-changed` invalidation refetch, one snapshot on
  mount while disabled, no polling while disabled, no Pi/commands while disabled.
- Enable/disable records preserved, proactive toggle, idle validation (`1..=1440`) and save,
  settings popover accessibility/focus/draft behavior.
- Send / send failure with text preserved and no auto-retry; composer busy state; send
  shortcut (`enter` / `ctrl/meta+enter`).
- Plan fold, progress, `tabId`, steer/handoff/stop/stop-all, non-browser gating.
- Approve/reject one-shot `decide`, countdown local clock only while approvals exist,
  expired disables both buttons without calling `decide`, decide failure surfaced.
- Visibility (`visible` true/false on focus/blur/hidden/unmount) and throttled
  `{type:'activity'}` only when enabled + proactive, with no payload text/shortcut data.
- Loading / missing-host / read-error+retry / stale refresh / malformed / action-error /
  welcome / empty / disabled / restart-interrupted states.
- zh-CN and en-US catalogue parity (`CATALOGUE.md` updated); no Chinese in English render.
- Navigation unaffected; `/superbot` lazy route; `/agents` tool entry; chat draft isolation.

## Test changes (no deletion or weakening)

- Added one chat-first test: an `awaiting_approval` action task + approval renders **once**
  inside the assistant bubble (`superbot-task-a1` absent, unrelated `superbot-task-b1`
  still inline), approve sends one real `decide` command and afterwards the resolved task
  appears once as `已完成`.
- Extended the redesign test to assert user/assistant role spans and timestamps are
  `sb-sr-only`.
- Fixed a pre-existing race in the HEAD browser-pane test: wait for the `browser-show`
  listener to register before firing it (the test failed once on that race before the fix;
  no assertion was removed).
- Existing superbot tests updated only to reflect the new popover/inline-card structure;
  full suite count increased from 129 files / 1205 tests to 129 files / 1206 tests.

## Commands, exit codes and counts

Run in `frontend/` except the evidence path. Logs are under ignored
`.tmp/superbot-ui-redesign/final/`.

| Command | Exit | Result | Log |
|---|---|---|---|
| `./node_modules/.bin/vitest run src/pages/superbot/__tests__ --maxWorkers=2` (before fix, new duplicate test RED) | 1 | 1 failed / 36 passed (`superbot-task-a1` still rendered) | observed in-terminal before the source edit |
| `./node_modules/.bin/tsc -b` | 0 | ok | `tsc.log` |
| `./node_modules/.bin/vitest run src/pages/superbot/__tests__ --maxWorkers=2` (final) | 0 | 2 files, **37 tests passed** | `focused-vitest.log` |
| `./node_modules/.bin/vitest run --maxWorkers=4` (final) | 0 | **129 files, 1206 tests passed** | `vitest-full.log` |
| `./node_modules/.bin/vite build` (final) | 0 | built; separate `SuperbotPage-*.js` (29.07 kB) / `.css` (20.00 kB) | `vite-build.log` |

## Real desktop verification (agent-desktop)

Environment: fresh isolated `run-final` (HOME/TMPDIR/ANVIL_DATA_DIR/ANVIL_WEBVIEW_DATA_DIR)
under ignored `.tmp/superbot-ui-redesign/`, `ANVIL_FRONTEND_DIST` pointing at the freshly
built `frontend/dist`, staged schema-1 bundle `.tmp/superbot-full-flow/bundle` (Pi 1.8.0,
Node 24.16.0), temp `.app` wrapper `AnvilDeskSuperbotUI.app` (`app.anvil.superbotuidesign`),
`/superbot` initial URL. Real model config: provider `magpie`, model
`auto/deepseek-v4.1-flash`, base URL `http://127.0.0.1:3425/v1` with a local dummy key only.
One app only (pid 77592), own window `w-49808`, focused with `agent-desktop focus-window`.
No credentials, real accounts, real `~/.anvil`/`~/.pi`, bridge, connector or user data touched.

Host log evidence (`.tmp/superbot-ui-redesign/run-final/data/logs/anvil.log`, no secrets):

```text
window-options: requested=1180x820 min=360x560
window-options: initialURL=/superbot
pi: bundled 1.8.0 (node 24.16.0) at /Volumes/work/anvil-wt/superbot-isolated/.tmp/superbot-full-flow/bundle
layout-probe: viewport=1180x820 scrollWidth=1180 clientWidth=1180 overflow=false
i18n-title: title=超级 Bot · Anvil
layout-probe: viewport=900x640 scrollWidth=900 clientWidth=900 overflow=false
```

Measured results on the running app:

- **Visual / no avatar or sender labels**: fresh window-only screenshots at 1180x820 and
  900x640 show soft-blue right user bubbles, soft-gray left assistant bubbles, no avatars,
  no sender name/time headers, no duplicate awaiting-approval card, and no overflow
  (`scrollWidth == clientWidth`). Sanitized AX control lists contain only UI controls
  (search, nav, `设置`, `停止全部任务`, `批准执行`/`拒绝`, composer, send, window buttons),
  no sender-name elements.
- **Settings via real commands**: toggling `主动跟进` changed `state.json` config
  `proactive: true` and back to `false`; entering `0` and pressing `保存` showed the inline
  error and left `idleMinutes: 60` unchanged; entering `45` and saving changed config
  `idleMinutes: 45`; restoring `60` saved `60`; Escape closed the popover and focus returned
  to the page controls.
- **Real model turn / metadata proof**: one prompt was sent (`send`), the UI updated to the
  real assistant reply and approval without manual refresh. `.tmp/superbot-full-flow/monitor.py`
  sampled the app's child only as metadata (`.tmp/superbot-ui-redesign/final/mon-model-turn.json`):
  child pid `78337`, 10 samples, `socket_3425: true`, flags `mode_json`, `print_p`, `na`,
  `nc`, `ne`, `ns`, `np`, `no_themes`, `no_mcp`, `no_session`, `no_tools`,
  `system_prompt`, `trailing_children: 0`. State (content lengths only): messages
  `[] → user(200) → assistant(21)`; task `动作 create_bot` → `awaiting_approval`.
- **Approve (real one-shot `decide`)**: clicking `批准执行` inside the bubble removed the
  approval and resolved the task to `completed` / `已完成`; the isolated `catalog.sqlite-wal`
  was updated by the prepared `create_bot` action, and the task then appeared once as an
  inline completed card. No stop/duplicate task button existed before the decision.
- **Reject (real one-shot `decide`)**: a second turn produced a second approval; clicking
  `拒绝` resolved it to `stopped` / `用户拒绝`; the approval disappeared and the task appeared
  once as an inline stopped card.
- **Disable keeps records**: clicking `停用超级 Bot` changed config `enabled: false`; the
  disabled welcome plus old messages remained visible and composer/send were disabled.
- **Cleanup**: own app closed gracefully via `agent-desktop close-app AnvilDeskSuperbotUI`
  (`process_instance_exited`, `verified: true`); no `superbot-ui-redesign` app or monitor
  processes remained; ignored `.tmp` logs retained.

## Desktop evidence paths

Window-only screenshots (`agent-desktop screenshot --window-id w-49808`, committed under
`docs/evidence/superbot-ui/chat-redesign/`; PNG pixels include the window shadow —
1180x820 window → 1292x932 PNG, 900x640 → 1012x752 PNG):

| File | State |
|---|---|
| `01-disabled-welcome-1180x820.png` | disabled welcome, fresh isolated data |
| `02-enabled-welcome-1180x820.png` | enabled empty welcome after CTA |
| `03-settings-popover-1180x820.png` | settings popover open (proactive off, idle 60) |
| `04-settings-idle-validation-1180x820.png` | idle `0` inline validation, proactive on, no write |
| `05-chat-approval-in-bubble-1180x820.png` | real model turn: user + assistant bubbles, approval inside assistant bubble, no duplicate task card |
| `06-after-approve-1180x820.png` | after approve: approval gone, one inline completed task card |
| `07-after-reject-1180x820.png` | after reject: one inline stopped (`用户拒绝`) task card too, no duplicate approval |
| `08-chat-narrow-900x640.png` | narrow 900x640 conversation, no overflow |
| `09-disabled-with-records-900x640.png` | disabled state preserving old records |

Sanitized AX snapshots (`docs/evidence/superbot-ui/chat-redesign/ax-*.json`): interactive-only
(`snapshot -i --compact`) captures of the same window, sanitized so static text is omitted,
non-trivial text-field values are reduced to lengths and only UI labels/roles/states/DOM ids
remain. No prompt, reply, credential or thinking content is in these AX files; raw captures
remain in ignored `.tmp`.

- `ax-01-disabled-welcome.json`: disabled controls, send disabled, no settings popover.
- `ax-02-enabled-welcome.json`: enabled welcome starters, topbar settings/enable controls.
- `ax-03-settings-popover.json`: dialog `运行设置`, proactive switch, idle textfield value 60.
- `ax-04-settings-idle-validation.json`: proactive checked, idle value `0`, save focused.
- `ax-05-chat-approval-in-bubble.json`: only `批准执行` / `拒绝` decision buttons plus
  `停止全部任务`; no task-card stop button and no duplicate approval control.
- `ax-06-after-reject.json`: decision buttons gone.
- `ax-07-narrow-900x640.json`, `ax-08-disabled-with-records.json`: narrow bounds and
  disabled controls.

Screenshots show the synthetic isolated prompt/reply used for the UI check; no real user
content, credentials, or model reasoning/thinking is included.

## Limitations and follow-up

- Not implemented in this round (pending a backend/contract decision): right sidebar tabs
  (`预定任务` / `批准记录` / `人设` / `记忆`), rich bubble attachments (HTML artifact,
  scheduled task, image gallery, file, secure-login cards) and the dynamic credential modal.
  The shared attachment slot (`BubbleAttachments`) and `.sb-layout.has-side` grid slot are
  ready for them; no fake tabs/cards were added.
- Full-flow E2E is still pending: proactive follow-up wake, restart recovery, real browser
  task with the right-side pane/tab controls and steer/handoff/stop/plan on a real browser
  task were not exercised on the desktop in this round (covered by jsdom tests and earlier
  SUPERBOT-GATE work).
- Desktop screenshots are light theme only; dark theme uses the same semantic tokens and is
  covered by the CSS token scan test, not by a fresh dark screenshot.
- Existing contract note remains: the IPC draft says approvals last 10 minutes while the host
  uses 5; the UI only consumes host `expiresAt`.

## Final polish addendum (after Muse/choice feedback)

- Bubbles contain no avatars and no visible sender-name labels; user soft-blue right,
  assistant soft-gray left; no yellow alert box and no nested white preview. Approval
  choices are full-width pill buttons inside the assistant bubble, and the duplicate
  awaiting-approval task card is suppressed.
- Selected state: after approve/reject, the original card stays in the bubble with the chosen
  choice in dark outline + ✓ checkmark and the other choice dimmed/disabled; the selected
  label echoes as a right-side user bubble (for example `批准执行`). The real one-shot
  `decide` command remains authoritative. Selection persistence across refresh/restart is
  still session-local pending host-persisted resolved-choice/approval history (follow-up).
- Final screenshots replaced from the final3 capture: `05-chat-approval-in-bubble-1180x820.png`,
  `06-after-approve-1180x820.png`, `08-chat-narrow-900x640.png`.
- Coordinator final verification: `tsc -b` exit 0; `vite build` exit 0;
  `vitest run --maxWorkers=4` exit 0, **129 files / 1207 tests passed**.
- Delivered in follow-up [sidebar-functional.md](sidebar-functional.md): right sidebar tabs
  (`预定任务` / `批准记录` / `人设` / `记忆`), host-persisted approval history with selected state and
  echo restored across refresh/restart, single-emoji thinking placeholder and subtle motion.
- Remaining follow-up: structured pending-choice cards (`choose_pending`), rich bubble cards
  (HTML/schedule/image/file), dynamic secure credential storage/modal, and full-flow E2E on this
  new chat UI.
