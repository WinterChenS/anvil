# Super Bot scheduled-task inline expand/edit panel evidence (2026-12-26)

Worktree: `/Volumes/work/anvil-wt/superbot-isolated`, branch `feature/superbot-isolated`,
base `f60d89f` (`[SUPERBOT-UI] Record timeline IME and restore evidence`).

Code commit (no merge/push/tag):

| Commit | Subject | Scope |
|---|---|---|
| `31c72a8` | `[SUPERBOT-UI] Expand and edit scheduled task cards inline` | Frontend only: new `scheduleInline.ts`, `ScheduleAttachmentCard.tsx`, `SuperbotPage.tsx`, `superbot.css`, zh/en catalogue + `CATALOGUE.md`, rewritten `rich-cards.test.tsx`, new `scheduleInline.test.tsx` |

No frontend dependencies, Rust code, ACL/capabilities, host commands, sessions, real user config or
accounts were added or modified. No GUI was launched; see the real-desktop limitation below.

## Required behavior

- Clicking `查看预定任务` (`superbot-attachment-schedule-view-<scheduleId>`, kept label/testid/classes)
  now toggles an inline panel inside the same `.sb-attach-schedule` card. It never calls React Router
  `navigate`, never mounts `/schedules`, and keeps the route at `/superbot` (asserted with a
  MemoryRouter location probe in the new tests). The old `navigateSchedule` callback and its
  `useNavigate` import were removed. Collapsed label stays `查看预定任务` / `View scheduled task`;
  expanded label is `收起预定任务` / `Hide scheduled task`, with `aria-expanded`/`aria-controls`.
- On each expand the panel calls the real `loadSchedules()` (`schedule_overview` with
  `{utcOffsetMinutes: -new Date().getTimezoneOffset()}`), finds the row by `scheduleId` (not by
  list order), shows a compact `role="status"` loading line while pending, and renders the real
  record. A rejected read shows an inline `role="alert"` with the host message and a `重试`/`Retry`
  button; a missing row shows a visible inline not-found alert (`未找到预定任务 <id>`) with retry;
  both retry through the real command. Closing/collapse ignores stale in-flight responses.
- Editable fields (all trimmed before save, current host values loaded from the record):
  - name (`schedules.form.name`): required; empty/whitespace rejected inline with the existing
    schedule validation message and no host call.
  - cron (`schedules.form.cron`): validated client-side with the existing `parseCron` helper;
    invalid values stay inline (`schedules.validation.cronInvalid`) and the existing `schedules.form.cronHint*`
    helper shows a real next-run preview (via `nextRunAfter` + `formatNextRun`) when valid, paused
    when disabled, or invalid/no-match hints. Host errors are also surfaced inline.
  - time zone (`schedules.form.timezone`): editable, defaults to the record's `timeZone`.
  - prompt (`schedules.form.prompt`): textarea; mirrors `NewScheduleDialog` and the host contract
    (`schedule::save` requires non-empty prompt) with `prompt.trim() || name.trim()`.
  - enabled: native checkbox (`role=checkbox`) immediately calls the real
    `toggleSchedule(scheduleId, next)` (`schedule_toggle`), not a fake local toggle. The card and
    panel only change after the host returns the real record; rejection leaves the switch unchanged
    and shows an inline alert.
- Read-only facts rendered from the real `ScheduleRecord` only (no invented values, and no editable
  Bot/model controls): `agentName` + `agentId`, `runtimeId`/`model`, localized permission,
  localized output target (raw value in `data-value`), output channel/recipient when present,
  notify channel/recipient when present, next run, last run, last status, and schedule id.
- Actions:
  - `保存修改`/`Save changes` calls the real `saveSchedule` with the full `ScheduleDraft`:
    `id`, trimmed `name`/`cron`/`timeZone`, `prompt` fallback, `utcOffsetMinutes()` computed at save
    time, and untouched host-owned fields preserved (`agentId`, `permission`, `outputTarget`,
    `channelId`/`channelPeerKey`, `notifyChannelId`/`notifyChannelPeerKey`, current `enabled`).
  - `取消`/`Cancel` closes without calling `schedule_save` or `schedule_toggle` and discards local
    edits; the next expand re-fetches the host row.
  - `schedule_save`/`schedule_toggle` rejections stay in the open panel with a `role="alert"` and
    draft intact, never lose the panel, and do not create unhandled rejections. Saving/toggling
    disables all panel controls, the card toggle and the enable switch (single host call), while
    the chat composer stays enabled.
  - On success the panel/card update from the returned real record and show a subtle
    `role="status"` notice (`已保存「…」` / existing `schedules.notice.toggleLive`). The card header
    reflects the host name/cron/time zone/enabled state; the sidebar refreshes through the existing
    `SuperbotPage` `sidebarRevision` prop (`SuperbotSidebar` re-reads real `schedule_overview` when
    `revision` changes). The host emits no `schedules-changed` event for save/toggle, so no new
    event dispatch or ACL was invented; the existing revision re-fetch path is reused and covered
    by tests.
- State is owned by one page-level `useScheduleInlineController` hook keyed by `scheduleId`, shared
  by every attachment occurrence via one `ScheduleAttachmentCard` component. Distinct cards expand,
  edit and save independently; unsaved drafts/expansion survive timeline re-renders (tested by
  forcing a group-key remount through `anvil://superbot-changed`). State is not persisted across
  app restart (not required); cancel/collapse closes it.
- UI/accessibility: all buttons are `type="button"`; inputs are labelled; text inputs are not in a
  `<form>`, so Enter in a field never submits the chat composer/composer draft (tested). The panel is
  the quiet chat card's own inline `<section>` (not a modal/route), uses semantic light/dark tokens
  only (existing CSS scan asserts no raw colors), stacks to one column at `<=620px`, and adds a
  subtle `sb-schedule-panel-in` opacity/translate animation disabled under
  `@media (prefers-reduced-motion: reduce)`.
- Existing schedule attachment parsing/snapshot behavior, sidebar schedule tab and
  `查看所有预定任务` navigation are unchanged; no Rust change was needed.

## Automated verification

Frontend commands executed from `frontend/` on macOS arm64 with Node v22.19.0. Logs are under the
ignored `.tmp/schedule-inline/`.

| Command | Exit | Result | Log |
|---|---|---|---|
| `./node_modules/.bin/tsc -b` | 0 | ok | `tsc-final.log` |
| `./node_modules/.bin/vite build` | 0 | built `dist/` (SuperbotPage JS 95.21 kB / CSS 45.42 kB; existing >500 kB chunk warning only) | `vite-build-final.log` |
| `./node_modules/.bin/vitest run src/pages/superbot/__tests__/rich-cards.test.tsx src/pages/superbot/__tests__/scheduleInline.test.tsx --maxWorkers=2` | 0 | **2 files, 20 tests passed** (rich-cards 6, scheduleInline 14) | `focused-final.log` |
| `./node_modules/.bin/vitest run src/pages/superbot/__tests__ src/i18n/__tests__ --maxWorkers=2` | 0 | **12 files, 119 tests passed** | `superbot-suite.log` |
| `./node_modules/.bin/vitest run --maxWorkers=4` | 0 | **137 files, 1268 tests passed** (baseline 136 files / 1254 tests; +1 file / +14 tests; `rich-cards` remains 6 tests) | `vitest-full-final2.log` |

Full-suite note: an earlier full run (`vitest-full-final.log`) exited 1 with one failure in
`src/pages/chat/__tests__/paste.test.ts` (`collapses one clipboard picture reported twice by the
webview`, a pre-existing same-millisecond `File.lastModified` signature flake in an unrelated chat
module; no file in this task touches `paste.ts` or that test). The suite was not modified or
weakened; the immediate full rerun (`vitest-full-final2.log`) passed 137 files / 1268 tests. A
preceding full run before adding the 14th test also passed 137 files / 1267 tests
(`vitest-full-1.log`).

New/updated tests:

- `frontend/src/pages/superbot/__tests__/scheduleInline.test.tsx` (14 tests): pending loading state
  with real `schedule_overview` args and route `/superbot`; read-only host facts and absence of
  agent/model comboboxes; inline load error + retry; inline not-found error + retry; exact full
  draft save preserving agent/permission/output/channel/notify + trimmed fields + sidebar/card
  update; prompt fallback to trimmed name; empty-name/invalid-cron inline validation without host
  calls; `schedule_save` rejection alert/draft preservation/retry; disabled controls/single save
  while saving with composer enabled; `schedule_toggle` success updating card/switch/sidebar and
  refresh re-fetch; `schedule_toggle` rejection leaving the switch unchanged; cancel/no-write +
  re-fetch + Enter does not send the composer; independent multiple cards; open draft surviving a
  timeline re-render/remount; English labels/read-only facts with no Chinese copy.
- `frontend/src/pages/superbot/__tests__/rich-cards.test.tsx`: the old navigate-to-`/schedules`
  test was replaced with the inline expand/save/toggle/cancel/error flow asserting no
  `schedules-page`, real command payloads, card and sidebar reflection, and new semantic CSS/
  reduced-motion assertions. Existing attachment parsing/HTML/image/file tests remain unchanged.

## Real desktop limitation

Per the task brief, no GUI was launched (only one GUI globally; coordinator will run final E2E).
Therefore real desktop interaction for this card — clicking the actual WebView card, editing on the
real Tauri host with a live catalog agent, and seeing native scrolling/layout inside the real
window — is **not** claimed as desktop-verified here. It will be re-verified in the final Superbot
E2E on the real desktop; all host-command payloads, state transitions, errors, loading, cancel,
independent cards, i18n and CSS constraints above are verified by the automated tests in this
commit.
