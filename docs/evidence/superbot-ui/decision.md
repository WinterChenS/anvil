# SUPERBOT-UI evidence (2026-12-26)

> Follow-up: the chat-first Muse-style redesign is recorded in
> [chat-first-redesign.md](chat-first-redesign.md) with desktop screenshots/AX under
> [`chat-redesign/`](chat-redesign/). The functional right sidebar tabs, host-persisted approval
> history/selected state and thinking emoji placeholder are recorded in
> [sidebar-functional.md](sidebar-functional.md) with screenshots/AX under
> [`sidebar-functional/`](sidebar-functional/). The original timeline-page evidence below remains
> the baseline for routing, IPC client, states and wiring.

Worktree: `/Volumes/work/anvil-wt/superbot-isolated`, branch `feature/superbot-isolated`,
base `22a1ae7` (`[SUPERBOT-WEB-GUARD] Pin dedicated browser target/generation and guard refs/actions`).

Scope: frontend navigation/routing, a new lazy `/superbot` page and client, i18n/CATALOGUE
copy, and tests. **No Rust, `Cargo.lock`, package dependency, ACL, backend state machine,
`ChatPage`, or user data was changed.** This is not a SUPERBOT-GATE or real-desktop pass.

## Design and route/IPC mapping

- **Route/navigation.** `/superbot` is a product route (`SUPERBOT_ROUTE`, id `superbot`) in
  `frontend/src/shell/routes.ts` and a lazy route in `App.tsx`
  (`lazy(() => import('./pages/superbot/SuperbotPage'))`, `Suspense` fallback
  `superbot.loading`). The build emits a separate `SuperbotPage-*.js`/`.css` chunk.
  The default primary sidebar keeps the prototype order and puts **超级 Bot / Super Bot** at
  the original Bot slot (`工作台、对话、会议、超级 Bot`). The original `/agents` page and
  route are untouched; the tools/automation menu now has a **Bot 设置 / Bot settings**
  entry linking to `/agents` (its old route id `agents`, grouped as a tool for navigation).
  `/chat`, new chat, history click, drafts, model picker, context menu and the user's default
  Bot are untouched. No `ChatPage` code was modified.
- **Navigation fallback.** `PREF_NAV_RESTORE_LEGACY = 'anvil.nav.restoreLegacy'` in
  `preferences/flags.ts` (localStorage boolean via `useBoolPreference`, the existing
  preference convention). The tools menu holds a one-click toggle
  (`nav-restore-legacy`): off → default Super Bot navigation; on → original navigation
  (`workbench / chat / meetings / agents` primary, original tools without the Bot settings
  duplicate). The source of truth stays the same helper (`sideNavRoutes` / `toolRoutes`),
  so Sidebar and ToolsMenu stay in sync across the preference event/storage.
- **IPC client (`frontend/src/pages/superbot/client.ts`).** Uses the existing host wrapper
  (`invokeHost` / `listenHost`):
  - `superbot_snapshot()` → validated `SuperbotSnapshot` (`enabled`, `proactive`,
    `idleMinutes`, `busy`, `messages[role user|assistant|followup|system]`, `tasks[kind
    browser|action, status/detail/plan/step/tabId]`, `approvals[id/title/preview/expiresAt]`,
    `capabilities`). Extra fields on messages (e.g. thinking/instructions) are dropped and
    never rendered. Malformed snapshots throw and surface as a read failure.
  - `superbot_command({ request })` → validated latest snapshot. Unknown/refused commands
    (`Err(String)`) are surfaced in a visible alert; the UI never retries a write command.
  - `anvil://superbot-changed` is subscribed as an invalidation signal only; its payload is
    ignored and `superbot_snapshot()` is re-read. No snapshot polling is used.
  - The real host checks in `src-tauri/src/superbot/mod.rs`/`host.rs` were verified: commands
    are `configure` (enabled/proactive/idleMinutes), `send`, `steer`, `stop(taskId?)`,
    `handoff`, `decide`, `activity`, `visible`; `awaiting_approval` is an actual action-task
    status in addition to the draft list and is displayed as “等待确认 / Awaiting approval”.
    The implemented approval TTL is 5 minutes (`ACTION_TTL_MS`) while the draft says 10;
    the UI **does not hardcode any TTL**: countdown/staleness uses only host `expiresAt`
    (Unix ms) and local `Date.now()`.
- **Page state (`SuperbotPage.tsx`).**
  - Default-disabled snapshot renders a clear disabled explanation, the enable action, and
    existing records; proactive/idle controls and send are disabled until explicit enable.
    While disabled, the page only reads one snapshot on mount, subscribes to invalidation
    events, and sends no `visible`/`activity`/configure/storage writes.
  - Loading, read error (including malformed payload), stale refresh error, action error,
    missing-host, empty timeline/tasks, disabled and restart-interrupted task explanations
    are separate visible states; a read failure is never rendered as an empty/zero success.
  - Enabled timeline: one chronological list of user/assistant/followup/system messages with
    timestamps, internal fields stripped. Task cards show kind/title/status/detail,
    progress (`step / plan.length`), `tabId`, a foldable plan (default closed), restart
    interruption note, and live controls: per-task steer (browser queued/running), handoff
    (browser), stop task, and stop-all (enabled when a live task exists). The composer
    stays available while busy; Enter shortcut follows the existing send-shortcut
    preference; send clears only after success and keeps text on failure.
  - Approvals: title, host-prepared preview, local expiry time, countdown from `expiresAt`
    (one-second local UI clock only while approvals exist; no host polling), expired/stale
    state disables approve/reject, and approve/reject are enabled only from these local
    buttons (`{type:'decide', id, approve}`). There is no token/approval input or
    model-supplied authorization UI. Approve/reject failures stay visible.
  - Visibility/activity: when enabled, focus/blur/`visibilitychange` and unmount send
    `{type:'visible', visible:true|false}`; leaving the page/blurring/hiding releases browser
    control host-side. `{type:'activity'}` is sent at most once per
    `ACTIVITY_THROTTLE_MS = 30_000` only when `enabled && proactive`; window listeners
    capture no key/text payload (the payload is literally `{type:'activity'}`) and are
    removed when disabled/unmounted.
  - Localization uses the existing catalogue (`zh-CN`/`en-US`) with new `nav.*`,
    `page.superbot.title`, `crumb.superbot`, and `superbot.*` keys plus CATALOGUE.md rows.
    Theme uses existing semantic tokens; page CSS has no raw colours.
- **Chat isolation.** The router does remount `ChatPage` when leaving `/chat` for
  `/superbot`, as it did for every other route. The existing shell-level
  `ChatHistoryProvider` remains mounted (active session, queue, running hint), the host
  continues the in-flight run and reattach logic reads the ledger on return, and
  `useComposerDrafts` flushes on unmount/restores on remount. The navigation test types a
  draft in a live `/chat`, visits `/superbot`, returns via Alt+Left, and verifies the draft
  and persisted draft bucket are preserved while `/superbot` sends no commands while
  disabled. No changed behavior was introduced into ChatPage.

## Red → green and tests

New tests first (RED against base `22a1ae7` with no route/client/page):

- Red log `.tmp/superbot-ui/red-vitest.log`, exit 1, `2 failed (2)`, 5 failed / 1 passed
  (import failure for missing `../client`/`../SuperbotPage`, missing nav/route behavior).
- Baseline before edits (`.tmp/superbot-ui/baseline-vitest.log`): `tsc -b` exit 0; Vitest
  127 files / 1169 tests passed.

Green after implementation:

- `frontend/src/pages/superbot/__tests__/superbot.test.tsx` (20 tests) and
  `navigation.test.tsx` (6 tests): disabled/no-write/no-poll behavior, missing host,
  loading, read failure + explicit retry, malformed snapshot, enable/disable record
  preservation, proactive/idle validation (1..=1440), invalidation refetch ignoring payload,
  four-role timeline without internal fields, busy composer + send failure/no auto-retry,
  plan fold/progress/tabId/steer/handoff/stop/stop-all, non-browser gating,
  approve/reject/expired/countdown/decide error, blur/hidden/focus/unmount visibility
  commands, activity throttle + no payload text + disabled/unmounted suppression, English
  render without Chinese, sidebar slot, tools-menu `/agents`, direct `/agents`, lazy route,
  old routes and Ctrl+K, navigation fallback persistence, chat draft preservation.
- Updated only the assertions that encoded the old primary/tools grouping (`shell.test.tsx`,
  `sidebarPolish.test.tsx`, `routes.test.ts`, `meetings.test.tsx`) to assert the new
  navigation plus the preserved `/agents` tool entry; no test was deleted and test counts
  did not decrease.

## Commands, exit codes and counts

All run in `/Volumes/work/anvil-wt/superbot-isolated/frontend` with logs under ignored
`.tmp/superbot-ui/`:

| Command | Exit | Result | Log |
|---|---|---|---|
| `./node_modules/.bin/tsc -b` (baseline) | 0 | ok | `baseline-tsc.log` |
| `./node_modules/.bin/vitest run --maxWorkers=4` (baseline) | 0 | 127 files, 1169 tests | `baseline-vitest.log` |
| `./node_modules/.bin/vitest run src/pages/superbot/__tests__ --maxWorkers=2` (red) | 1 | 2 files failed, 5 failed / 1 passed | `red-vitest.log` |
| `./node_modules/.bin/vitest run src/pages/superbot/__tests__ --maxWorkers=2` | 0 | 2 files, 26 tests passed | `superbot-focused-3.log` |
| `./node_modules/.bin/vitest run src/shell/__tests__ src/pages/meetings/__tests__/meetings.test.tsx src/i18n/__tests__ src/pages/superbot/__tests__ --maxWorkers=2` | 0 | 18 files, 134 tests passed | `related-2.log` |
| `./node_modules/.bin/tsc -b` (final) | 0 | ok | `final-tsc.log` |
| `./node_modules/.bin/vitest run --maxWorkers=4` (final) | 0 | **129 files, 1195 tests passed** (+2 files, +26 tests vs baseline) | `final-vitest.log` |
| `./node_modules/.bin/vite build` (final) | 0 | built; separate `SuperbotPage-*.js` / `.css` chunks | `final-vite-build.log` |

## jsdom-only limits and residual gaps for SUPERBOT-GATE

- Tests run in jsdom with a mocked `__TAURI_INTERNALS__`; **real desktop / WebView2 /
  `agent-desktop` validation was NOT_RUN** (no screenshots, no fake desktop evidence). No
  real Pi process, model turn, browser tab, connector, channel, schedule, or user data was
  touched.
- Not yet verified on a real desktop: Tauri command allowlist/`main`-webview-only
  enforcement, the real `anvil://superbot-changed` event bridge, native window blur/minimize
  visibility semantics, real host 5-minute approval expiry/decide failure, the right-side
  native browser panel integration for task `tabId` (the page displays host `tabId` and
  leaves the panel host-owned; no new browser UI was built), real Pi/proactive scheduler
  timing, restart recovery, and full ordinary-feature regression after enable/disable.
- The IPC draft still says approvals last 10 minutes while the host uses 5; the UI only
  reads `expiresAt`, but the doc/contract should be reconciled before gate.
- SUPERBOT-GATE and desktop acceptance remain to be run by the gate owner; this evidence
  does not claim them.
