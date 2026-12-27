# Super Bot feedback UX fixes: hidden sidebar, resizable right pane, task debug setting, default enabled

Worktree: `/Volumes/work/anvil-wt/pi-superbot-integration`, branch
`integration/pi-superbot-candidate`, base `bf885e9`
(`[SUPERBOT-CHROME-CLEANUP] Remove Superbot chrome, move settings to Settings, make compaction auto-only`).
This evidence records the user-feedback UI/default pass. No external services,
credentials, real desktop session or user data were used.

## User-directed changes

### Sidebar defaults hidden

- `frontend/src/pages/superbot/SuperbotPage.tsx`: `sidebarOpen` starts `false`, so
  `/superbot` opens as a single chat column. The existing topbar toggle still opens
  and closes it (`superbot-sidebar-toggle`, `aria-expanded`, zh/en labels) and stays
  disabled while the browser pane owns the right column.
- The utility sidebar shares the right column with the host browser pane as before;
  a live/opened browser still replaces it, and closing the browser restores the
  sidebar only when the user had it open.

### Resizable chat/right-pane split

- Added `SuperbotRailResizer` in `SuperbotPage.tsx` at the right pane's left edge:
  - `data-testid="superbot-rail-resizer"`, `role="separator"`,
    `aria-orientation="vertical"`, `aria-label` zh/en (`superbot.rail.resize`).
  - Pointer drag and ArrowLeft/ArrowRight (24 px step) resize the shared
    `--sb-rail-w` CSS variable applied to `.sb-layout.has-browser` and
    `.sb-layout.has-side`.
  - Width persists in `localStorage` under `anvil.superbot.railWidth` (default 400,
    remembered range 300–4000). Resizing clamps to minimum 300 and leaves the chat
    column at least 360px and at least 18% of the window, matching ChatRail's
    `RailResizer` rules.
  - The same separator renders for the utility sidebar (`SuperbotSidebar` `resizer`
    prop) and the host browser pane; `LiveBrowser`'s existing ResizeObserver/bounds
    reporting follows the grid width through the shared 8px left-edge grip.
  - Narrow responsive rules keep the browser pane as a bottom sheet at <=900px
    (separator hidden there) and retain capped sidebar widths at <=1180px/<=900px
    and the <=620px single-column sidebar behavior.

### Task debug details behind a Settings preference

- `frontend/src/preferences/flags.ts`: new local preference
  `PREF_SUPERBOT_TASK_DEBUG = 'anvil.superbot.taskDebug'`, default off.
- `frontend/src/pages/settings/SuperbotSettingsPanel.tsx`: new switch row in
  Settings → 超级 Bot, `data-testid="settings-superbot-task-debug"`, labeled
  显示任务调试信息 / Show task debug details with a hint. It writes the local
  preference only and never sends a host command.
- `frontend/src/pages/superbot/SuperbotPage.tsx` `TaskCard` reads the preference
  live (`useBoolPreference`) and sets `data-debug="true|false"`:
  - Off (default): compact rounded card with task icon/title, kind/status badges,
    all task attachments (credential/schedule/file cards stay visible) and live
    handoff/stop actions only. Raw `detail`, step/progress text, tab id, plan
    toggle/list, restart-interrupted note and inline steer form are not rendered.
  - On: previous full debug card renders detail, plan, progress, tab id, steer
    input and interrupted note alongside attachments/actions.
- Added i18n keys `superbot.taskDebug.label` and `superbot.taskDebug.hint` (zh/en +
  `frontend/src/i18n/CATALOGUE.md`).

### Super Bot enabled by default

- `src-tauri/src/superbot/store.rs`: `Config::default().enabled` is now `true` and
  comments describe the idle default (proactive, content-driven proactive reply
  and scheduler remain off; no Pi starts until a send; no storage file is created
  until the first mutation).
- Explicit persisted `enabled:false` still blocks sends, scheduler ticks and
  storage-creating work, and survives restart. All existing explicit-disable
  behavior is preserved.
- Disabled welcome copy (`superbot.disabled.body` zh/en + `CATALOGUE.md`) and
  related `superbot.subtitle` / `settings.superbot.sub` statements no longer claim
  the feature is off by default.
- Updated default-state statements in
  `docs/superpowers/specs/2026-12-25-superbot-design.md` and the contract summary
  in `docs/superpowers/specs/2026-12-25-superbot-ipc.md`.

## Tests added and updated

- `frontend/src/pages/superbot/__tests__/sidebar.test.tsx`:
  - Default-hidden sidebar assertions and toggle open/close behavior.
  - New resizer test covering separator semantics/ARIA, keyboard arrows, pointer
    drag, 300px minimum and chat-width maximum clamps, localStorage persistence
    across remount, and the shared browser-pane separator.
  - Existing sidebar tests open the sidebar explicitly where they exercise tabs,
    schedules, memory, goals, browser replacement and live-task restore.
- `frontend/src/pages/superbot/__tests__/superbot.test.tsx`:
  - New compact-card test: default `data-debug="false"`, hidden raw details/steer,
    visible file/schedule/credential attachments and handoff/stop actions, then
    live preference toggle to `data-debug="true"` restoring debug details.
  - Existing debug-detail/steer/interrupted/localization tests enable the debug
    preference explicitly. Disabled welcome copy and English sidebar label updated.
- `frontend/src/pages/superbot/__tests__/rich-cards.test.tsx` and
  `scheduleInline.test.tsx`: open the sidebar explicitly where they verify
  schedule-list sync.
- `frontend/src/pages/settings/__tests__/superbotSettings.test.tsx`: new test for
  the task-debug switch default off, localStorage write (`'1'`/`'0'`), persistence
  across remount and no host command.
- Rust `src-tauri/src/superbot/tests.rs`, `boundary_tests.rs`, `gate_tests.rs`,
  `proactive_tests.rs`, `pending_choice_tests.rs`: default `enabled=true` assertions,
  idle no-storage/no-side-effect assertions, explicit-disable send refusal and
  persisted-disable reload, and corrupt-storage default check.

## Validation (actual runs)

Worktree platform: macOS (Darwin dev volume); Rust `1.95.0` with
`CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration`.

- Rust focused Superbot:
  `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration cargo test --locked --offline -p anvil --lib superbot::`
  → exit 0, `275 passed; 0 failed; 16 ignored; 420 filtered out`.
- Rust full workspace:
  `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration cargo test --locked --offline --workspace`
  → exit 0; all test binaries reported `0 failed` (lib `688 passed; 23 ignored`,
  plus integration suites including `359 passed`, `126 passed`, `55 passed`,
  `42 passed`, `32 passed`, `24 passed`; ignored live-Pi cases unchanged).
- Frontend focused (superbot + settings + i18n):
  `npm --prefix frontend test -- src/pages/superbot src/pages/settings src/i18n --run`
  → exit 0, `21 passed` files, `244 passed` tests.
- Frontend full:
  `npm --prefix frontend test -- --run`
  → exit 0, `143 passed` files, `1356 passed` tests.
- Frontend build:
  `npm --prefix frontend run build` (`tsc -b && vite build`)
  → exit 0; `SuperbotPage-*.js` and `SuperbotPage-*.css` chunks emitted.
- Whitespace check: `git diff --check` → exit 0.

## Limitations

- No real desktop GUI/screenshot or Windows 10 22H2 real-machine acceptance was
  performed in this pass: the worktree is on macOS and these changes are covered by
  DOM/Vitest assertions, Rust unit/integration suites and the production build.
- The native browser bounds follow path relies on the existing `LiveBrowser`
  ResizeObserver and was verified by existing bounds tests, not a real isolated
  child webview session.
- Real-model / bundled-Pi tests remain ignored without `ANVIL_NATIVE_BUNDLE_DIR` or
  the local magpie endpoint; no external service or model was called.
- Browser native gate and attachments were intentionally not changed in this task.

## SUPERBOT-FEEDBACK Task 2B — Composer attachments UI

Worktree: `/Volumes/work/anvil-wt/pi-superbot-integration`, base/HEAD `c40629b`
(`[SUPERBOT-ATTACH-CORE] Carry user files, folders and images into Superbot turns`).
Frontend only; no backend, browser-gate, dependency, external service or credential
changes.

### Client contract

- `frontend/src/pages/superbot/client.ts`:
  - Added `SuperbotInputAttachment { kind: 'file' | 'dir'; path; label?; name? }`
    and `SuperbotMessageAttachment { kind; name; path; label?; bytes? }`.
  - `SuperbotMessage.attachments?` is parsed strictly when present (array, valid
    kind, string name/path, optional string label, optional non-negative integer
    bytes) and defaults to `[]` for legacy snapshots/messages.
  - `SuperbotCommand` send accepts optional `attachments?: SuperbotInputAttachment[]`;
    existing text-only callers stay type-compatible.
- `SuperbotPage.tsx` sends `{ type: 'send', text, attachments: [{ kind, path, label }] }`
  with `label` set to the draft alias (`[图片1]` / `[文件1]` / `[文件夹1]`, language-aware
  via `chat/attachmentTokens`).

### Composer interaction

- `data-testid="superbot-composer-plus"` opens `data-testid="superbot-attachment-drawer"`
  with file multi-select (`pickWorkspaceFiles`, `superbot-add-file`) and folder
  select (`pickWorkspace`, `superbot-add-dir`); disabled while the page is off or
  eight attachments are present. Drawer closes on selection, Escape and outside
  press.
- Local list capped at 8 (backend `MAX_INPUT_ATTACHMENTS`), rendered as wrapping
  chips in `data-testid="superbot-composer-attachments"`
  (`data-testid="superbot-composer-attachment-{index}"`,
  `data-testid="superbot-composer-attachment-remove-{index}"`) above the textarea.
  Picker/paste inserts aliases at the caret with `insertAttachmentTokens`, focuses
  the field and restores the caret; remove drops the chip and `removeAttachmentToken`;
  re-picking the same path updates metadata without a duplicate chip/token; overflow
  shows the safe limit notice.
- Textarea `onPaste` reuses `pastedImageFiles` / `pasteSignature` / `savePastedImages`
  with a 400 ms duplicate-paste guard; text paste is untouched and disabled pages do
  not save images. Paste failures show the existing safe action error.
- DOM drag events on `/superbot` show `data-testid="superbot-drop-overlay"` when
  `dataTransfer.types` contains `Files`, dismiss on leave/drop, save dropped images
  through `savePastedImages`, and show a safe notice for non-image files without a
  local path.
- Native Tauri drag events (`tauri://drag-enter|drag-over|drag-leave|drag-drop`) are
  subscribed through existing `listenHost` only while enabled and unsubscribed on
  disable/unmount. Native drops classify each path with `ensureWorkspace` (success =
  folder, failure = file), attach `dir`/`file`, dedupe repeated paths and ignore an
  immediate DOM echo.
- Send is allowed with trimmed text or attachments alone; success clears both the
  draft and chips, failure keeps both and surfaces the existing safe error, and
  pending sends block duplicate submits. IME/Enter/Ctrl+Enter behavior is unchanged.
- Sent user messages render quiet attachment chips
  (`data-testid="superbot-user-attachments-{message.id}"`,
  `data-testid="superbot-user-attachment-{message.id}-{index}"`) with kind icon and
  label/name, including empty-text attachment turns; legacy messages render none.
- `superbot.css` adds semantic-token styles for chips, drawer, drop overlay and user
  chips, wrapping/narrow rules and reduced-motion handling; existing busy-dots
  animation, resizable pane and compact task card styles are unchanged.
- Added i18n keys `superbot.composer.{addAttachment,attachmentsLabel,dropHint,limit,dropNoPath}`
  in `catalogue.ts` zh/en and `CATALOGUE.md`; existing `chat.composer.*` picker/remove
  keys reused where suitable.

### Tests added and updated

- New `frontend/src/pages/superbot/__tests__/attachments.test.tsx` (12 tests):
  client attachment parsing (legacy default + strict invalid rejection), + drawer
  file/folder selection at caret, Escape/outside dismissal and disabled state,
  chip removal/re-pick dedupe/8-item cap, pasted screenshot save + echo dedupe +
  text paste untouched, paste failure/disabled, DOM drop overlay/image/non-image
  notice, native drag-enter/leave/drop path classification + dedupe + unmount
  unsubscribe, attachment-only send payload/clear, failure keeps draft and pending
  duplicate send guard, sent/legacy user message chips.
- Updated exact send-payload assertions in
  `frontend/src/pages/superbot/__tests__/ime.test.tsx` and
  `timeline.test.tsx` to include `attachments: []`.

### Validation (actual runs)

- Focused frontend (new attachments suite):
  `npm --prefix frontend test -- src/pages/superbot/__tests__/attachments.test.tsx --run`
  → exit 0, `1 passed` file, `12 passed` tests.
- Focused frontend (superbot + settings + i18n):
  `npm --prefix frontend test -- src/pages/superbot src/pages/settings src/i18n --run`
  → exit 0, `22 passed` files, `256 passed` tests.
- Full frontend:
  `npm --prefix frontend test -- --run`
  → exit 0, `144 passed` files, `1368 passed` tests.
- Frontend build:
  `npm --prefix frontend run build` (`tsc -b && vite build`)
  → exit 0; `SuperbotPage-*.js` and `SuperbotPage-*.css` chunks emitted.
- Whitespace check: `git diff --check` → exit 0.

### Limitations

- No real desktop GUI, OS file-manager drag gesture or Windows 10 22H2 real-machine
  acceptance was run in this pass; behavior is covered by DOM/Vitest assertions with
  mocked host commands/events and the production build.
- Real image thumbnails were not added; image chips use the existing icon.
- Optional click-to-preview from a sent user attachment chip was not implemented;
  task-attachment image preview unchanged.
- Backend attachment validation/turn preparation and the browser gate were not
  changed.
