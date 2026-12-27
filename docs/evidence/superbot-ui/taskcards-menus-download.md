# SUPERBOT-UI-MENUS — task cards hidden by default, message menus/download, agent-style composer stop

- Date: 2026-12-27
- Base commit: `142ee8f` (`[SUPERBOT-AGENT-EVENTS] Wake main Bot on approvals and action results, steer live delegated sessions`)
- Task ID: `SUPERBOT-UI-MENUS`
- Worktree: `/Volumes/work/anvil-wt/pi-superbot-integration`

## What changed

### Task cards are debug-only

- `TaskCard` returns only `TaskAttachments` when the task-debug preference is OFF
  (default). Task header, status badges, detail, step/progress, plan, tab, steer,
  handoff/stop actions and the task card shell are not rendered.
- Generic browser/action/subagent tasks with no attachments render nothing; task
  timeline groups with no visible task are omitted.
- Rich user-facing attachment cards stay visible without the task shell:
  credential requests, inline scheduled-task cards, HTML cards, image galleries
  and file cards keep their existing `data-testid`s.
- Debug ON restores the full existing card. `SuperbotTask.sessionId` is parsed
  as an optional string; live action tasks with `sessionId` (as well as browser
  tasks) show the steer input in debug mode and submit
  `{type:'steer', taskId, text}`.
- Settings hint copy (zh/en + `CATALOGUE.md`) now describes the new default.

### Message menus, reactions, reply, copy, download

- New `MessageMenu` portal (fixed to `body`, closes on outside press, Escape,
  capture-phase scroll, window resize and blur; ARIA `menu`/`menuitem`).
- Trigger button `superbot-message-more-{id}` on user, assistant and followup
  messages; right-clicking a message bubble opens the same menu at the cursor
  with `preventDefault()`. Message text remains selectable (`user-select: text`).
- Menu header shows today as `今天 HH:mm` (or localized `Today HH:mm`) and older
  messages as a localized date + time.
- Assistant/followup messages get a local reaction row: six base emoji
  (👍 ❤️ 😂 😮 😢 🙏) plus `+` expanding extras (👀 🎉 🔥 💯 🤔 🙌). Toggling
  writes `anvil.superbot.reactions` (`messageId -> emojis[]`) in localStorage
  only; reaction pills render under the message with
  `data-testid="superbot-message-reactions-{id}"` and remove the reaction when
  clicked. User messages have no reaction row. No host command or network call.
- `回复` sets a reply target, shows a dismissible preview
  (`superbot-reply-preview`) above the composer with a role label and a
  whitespace-collapsed snippet capped at 160 chars, focuses the textarea, and
  prepends `> 回复 {role}：{snippet}\n\n` (en: `> Replying to {role}: {snippet}`)
  on send. Cancel or successful send clears the target; composer attachments
  are unaffected.
- `复制` copies full message text with the existing `copyText` helper. When a
  non-empty selection exists inside that message, `复制选中文字` is added and
  copies only the selection. Success/failure shows a short `role="status"`
  notice (`superbot-notice`).
- File-class bot task attachments (`file`/`html`/`image`) anchored by
  `anchorMessageId` to the message add menu entries `下载 {name}`
  (`superbot-menu-download-{index}`); `schedule` and `credential_request` are
  skipped. User messages offer download for `file` attachments. File, HTML and
  image attachment cards also have
  `data-testid="superbot-attachment-download-{taskId}-{index}"`, and schedule /
  credential cards do not. No share item is implemented.
- Download invokes the new `path_download` host command and shows a notice with
  the saved path or error.

### Tauri `path_download`

- `src-tauri/src/file_actions.rs`: `path_download(path)` validates the trimmed
  absolute existing path and requires a regular file (directories and symlinks
  to directories are refused). It resolves `HOME/Downloads` on macOS/Linux or
  `USERPROFILE/Downloads` on Windows, creates the folder if needed, copies with
  `OpenOptions::create_new` to the first free `name`, `name (1).ext`,
  `name (2).ext` candidate (no overwrite), returns the saved display path, and
  errors explicitly when the home directory is unset. No shell is involved.
- Pure helper `copy_into_downloads(source, downloads)` keeps unit tests in
  isolated temp directories; no real user Downloads path is touched.
- Registered in `APP_COMMANDS`, `desktop.rs` invoke handler,
  `capabilities/main.json` (`allow-path-download`),
  `permissions/anvil.toml`, and the `host_contract` permission parity list.

### Topbar and composer action

- Removed the topbar busy pill (`superbot-busy` / `超级 Bot 正在工作`) and
  stop-all button (`superbot-stop-all` / `停止全部任务`) from JSX and CSS. The
  sidebar toggle and other live controls remain; the busy placeholder and
  composer action carry working state.
- Composer action follows ChatPage: `hasDraft = composer.trim().length > 0 || attachments.length > 0`;
  `stopMode = enabled && busy && !hasDraft`. The single button is
  `data-testid="superbot-send"` with `data-mode="stop"|"send"`, `type` button vs
  submit, `pause` vs `send` icon, stop/send labels, stop calling
  `{type:'stop'}` under pending key `stop`, disabled while pending, and send
  disabled only when `!enabled || !hasDraft || pending send`. Busy with a draft
  or attachments sends/queues. CSS copies the ChatPage danger/accent
  `data-mode` rules using Superbot semantic tokens.

## Changed files

- `frontend/src/pages/superbot/SuperbotPage.tsx`
- `frontend/src/pages/superbot/MessageMenu.tsx` (new)
- `frontend/src/pages/superbot/client.ts`
- `frontend/src/pages/superbot/superbot.css`
- `frontend/src/i18n/catalogue.ts`
- `frontend/src/i18n/CATALOGUE.md`
- `frontend/src/pages/superbot/__tests__/superbot.test.tsx`
- `frontend/src/pages/superbot/__tests__/rich-cards.test.tsx`
- `frontend/src/pages/superbot/__tests__/timeline.test.tsx`
- `frontend/src/pages/superbot/__tests__/thinking.test.tsx`
- `frontend/src/pages/superbot/__tests__/messageMenus.test.tsx` (new)
- `src-tauri/src/file_actions.rs`
- `src-tauri/src/lib.rs`
- `src-tauri/src/desktop.rs`
- `src-tauri/capabilities/main.json`
- `src-tauri/permissions/anvil.toml`
- `src-tauri/tests/host_contract.rs`

## Verification

| Command | Result | Summary |
| --- | --- | --- |
| `npm --prefix frontend test` | exit 0 | 145 files, 1378 tests passed, 0 failed |
| `npm --prefix frontend run build` | exit 0 | `tsc -b && vite build` succeeded; only existing large-chunk warning |
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline --workspace` | exit 0 | 28 test-result suites ok; 1382 passed, 0 failed, 52 ignored |
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo build --locked --offline -p anvil` | exit 0 | built `anvil` with existing dead-code warnings only |
| `cargo test --locked -p anvil --lib file_actions::tests` | exit 0 | 8 passed; includes 4 new `path_download` helper tests |
| `cargo test --locked -p anvil --test host_contract` | exit 0 | 32 passed; capability/ACL parity includes `allow-path-download` |
| `git diff --check` | exit 0 | no whitespace errors |

New frontend coverage in `messageMenus.test.tsx`: menu open via `...` and
right-click, timestamp, no `分享`, reaction toggle/expand/persist/remove, reply
preview/quote/cancel, full + selected copy success/failure, menu and attachment
`path_download` calls with saved/error notices, user file download, topbar
busy/stop-all absence, and composer stop/send mode payloads while busy with
draft or attachment-only input and while a stop command is pending.

Rust coverage: unique naming and non-overwrite copy, Downloads folder creation
and extensionless names, refusal of relative/missing/directory/symlink-to-dir
paths, and missing/empty home resolution; no test touches real user Downloads.

## Limits

- No external services, network, real user app data or real Downloads folder
  were used in tests; manual real-desktop click-through of the new menu styling
  was not run in this task (Vitest/jsdom + Rust host contract only).
- `share` is intentionally unimplemented per feedback.
- Old i18n keys (`superbot.busy`, `superbot.task.stopAll`) are kept compilable
  although their topbar controls are removed.
