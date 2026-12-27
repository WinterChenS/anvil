# Super Bot chrome cleanup: remove boxed chrome, move settings to Settings, auto-only compaction

Worktree: `/Volumes/work/anvil-wt/pi-superbot-integration`, branch
`integration/pi-superbot-candidate`, base `73527bc`
(`[SUPERBOT-BUSY-DOTS] Animate three CSS dots in the busy operation pill`).
This evidence records the user-directed UI removal and relocation pass. No external
services, credentials, real desktop session or user data were used.

## User-directed changes

### Removed chrome on `/superbot`

- Top-left brand/title/presence block (`sb-topbar-id`, brand mark, `超级 Bot` title,
  presence dot/label) removed. A screen-reader-only `h1` keeps the page heading without
  visible chrome; the topbar is a flex-end bar carrying only live controls.
- Top-right `设置` popover trigger, popover dialog and its outside-click/Escape handling
  removed, together with the top-right `启用超级 Bot` / `停用超级 Bot` button.
- Bottom context status bar (`约 N tokens`, context window/unknown budget, compacted
  counts) and its `压缩上下文` button removed.
- Composer placeholder (`补充要求或新目标；运行中也可以继续发送。`) and shortcut hint
  line (`Enter 发送 · Shift+Enter 换行` / Ctrl variant) removed. The disabled
  `启用后才能发送。` hint stays when disabled; the send button stays right-aligned.
- Topbar now keeps only the busy status pill (`superbot-busy`), stop-all
  (`superbot-stop-all` when live tasks exist) and `显示侧栏/隐藏侧栏`
  (`superbot-sidebar-toggle`). The disabled welcome CTA (`superbot-enable-cta`,
  `启用并开始对话`) is kept for onboarding and still sends `configure enabled: true`.
- CSS for all removed chrome (brand, presence/pulse, settings popover, switches, idle
  controls, context bar, shortcut hint) is deleted; `sb-settings-label`/`sb-presence`/
  `sb-settings-pop` responsive and reduced-motion references are gone. The busy-pill
  three-dot CSS animation (`.sb-thinking-dot` + `sb-thinking-dot-pulse`, reduced-motion
  `animation: none`) is untouched.

### Settings relocation (`/settings#superbot`)

- New app Settings section `superbot` (nav label `超级 Bot` / `Super Bot`, icon
  `sparkle`, keywords `超级 Bot 主动跟进 空闲 提醒 proactive superbot`).
- New `frontend/src/pages/settings/SuperbotSettingsPanel.tsx` reads the real host
  snapshot through the existing `loadSuperbotSnapshot` / `sendSuperbotCommand` /
  `subscribeSuperbotChanged` client (no new IPC, no polling). It exposes:
  - enabled/disabled switch (`configure enabled`),
  - 主动跟进 toggle (disabled while disabled),
  - 内容主动回复 toggle (disabled while disabled or proactive off),
  - idle minutes number input (1–1440) + `保存` with local validation and
    `aria-invalid` / inline error, disabled with the other controls.
  Host `configure` responses replace the local snapshot, so control state always comes
  from the host response; a failed command leaves controls at the last host state and
  surfaces a safe alert. Snapshot invalidation re-reads the host.
- Test ids:
  - `settings-superbot-panel` (`data-state`: `unavailable` | `loading` | `error` |
    `ready`, `data-enabled`: `true` | `false` | `unknown`),
  - `settings-superbot-enabled`, `settings-superbot-proactive`,
    `settings-superbot-proactive-reply`,
  - `settings-superbot-idle-input` / `settings-superbot-idle-apply` /
    `settings-superbot-idle-error`,
  - `settings-superbot-loading`, `settings-superbot-error` +
    `settings-superbot-retry`,
  - `settings-superbot-action-error` for failed commands,
  - `settings-superbot-unavailable` for the honest sample/plain-browser state.
- Sample and plain-browser routes render `settings-superbot-unavailable` and never read
  or write Superbot state. Error copy contains only the bounded host error; snapshot
  summary text is never included.
- New i18n keys (zh/en + `frontend/src/i18n/CATALOGUE.md`):
  `settings.nav.superbot`, `settings.superbot.title`, `settings.superbot.sub`,
  `settings.superbot.unavailable`. Removed now-dead keys: `superbot.disable`,
  `superbot.settings.{title,button,close}`, `superbot.composer.{placeholder,hint,shortcutEnter,shortcutCtrl}`,
  `superbot.context.{label,tokens,window,windowUnknown,windowUnknownBudget,compacted,compact,compacting}`.
  Existing `superbot.enable` is reused as the Settings enabled-row label.

### Automatic-only context compaction

- Frontend `SuperbotCommand` no longer includes `{ type: 'compact' }`; the context bar
  and manual `compact` action are gone.
- Host `superbot` coordinator removed `command_compact`, `queue_compact` queue/busy
  state, the `"compact"` command branch, `run_manual_compact`, `Work::Compact` and the
  worker queue handling. A `compact` command now fails with the ordinary unknown-command
  error and has no side effects or model call.
- Retained: automatic compaction before the main turn (`maybe_auto_compact`), rolling
  summary merge, bounded summary prompt, compaction markers (`trigger: "auto"` for new
  records), snapshot `context` stats, and legacy persisted `manual` markers/summary
  `trigger` compatibility (rendered as `上下文已手动压缩 · 覆盖 N 条消息` when old data is
  present). Automatic failure logging and non-blocking main turn behavior are unchanged.

## Superseded tests and replaced coverage

- Rust `context_tests.rs`
  - `manual_compact_enqueues_merges_previous_summary_and_emits_marker` replaced by
    `auto_compaction_merges_previous_summary_and_emits_marker` (previous summary merge,
    bounded prompt, blocked `compacting` state, marker, prompt tail).
  - `compact_command_rejects_disabled_busy_and_insufficient_context` replaced by
    `compact_command_is_no_longer_accepted` (unknown command, no storage, no model call).
  - `manual_compaction_failure_keeps_summary_and_writes_safe_system_error` removed
    (manual-only); `auto_compaction_failures_are_logged_and_never_block_the_main_turn`
    and all parsing/legacy/auto/prompt tests are preserved.
- Frontend
  - `superbot/__tests__/context.test.tsx`: old context-bar and manual compact button
    tests replaced with removed-chrome assertions; timeline marker tests (auto and
    legacy manual rows) preserved.
  - `superbot/__tests__/superbot.test.tsx`: old topbar enable/disable, presence and
    settings-popover/outside-click/Escape tests replaced with disabled-CTA enable,
    topbar live-controls-only, removed-chrome/placeholder/hints assertions, legacy
    snapshot parsing and CSS contract updates.
  - `superbot/__tests__/thinking.test.tsx`: removed `sb-pulse`/`sb-pop-in` keyframe
    assertions with the deleted chrome; three-dot animation and reduced-motion
    assertions unchanged.
  - `superbot/__tests__/pending.test.tsx`: removed `compact` case from its test host.
  - New `settings/__tests__/superbotSettings.test.tsx`: unavailable sample/plain entry,
    loading/ready, configure payloads for enable/proactive/reply, disabled gating,
    idle validation, load error + retry, safe command error, invalidation refresh,
    English labels/no raw keys.
  - `settings/__tests__/settings.test.tsx`: section order now includes `superbot` after
    `meeting`; navigation, deep-link and keyword filter cover the new section.
- Historical evidence under `docs/evidence/superbot-ui/chat-redesign/` and
  `chat-first-redesign.md` still describes the earlier topbar/settings popover/context
  bar; `chat-first-redesign.md` carries a superseded note and those screenshots/AX JSON
  are intentionally left untouched.

## Validation (actual runs)

Worktree platform: macOS (Darwin dev volume); Node `v22.19.0`; Rust `1.95.0` with
`CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration`.

- Rust focused:
  `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration cargo test --locked --offline -p anvil --lib superbot::context_tests`
  → exit 0, `10 passed; 0 failed; 0 ignored; 701 filtered out`.
- Rust Superbot suite:
  `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration cargo test --locked --offline -p anvil --lib superbot::`
  → exit 0, `275 passed; 0 failed; 16 ignored; 420 filtered out` (ignored cases require
  local magpie/bundle and are unrelated).
- Rust full workspace:
  `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration cargo test --locked --offline --workspace`
  → exit 0; all test binaries reported `0 failed` (lib `688 passed; 23 ignored`, plus
  crate/integration suites such as `359 passed`, `126 passed`, `55 passed`, `42 passed`,
  `32 passed`, `24 passed`).
- Frontend focused (settings + superbot + i18n):
  `npm --prefix frontend test -- src/pages/superbot src/pages/settings src/i18n`
  → exit 0, `21 passed` files, `241 passed` tests.
- Frontend full:
  `npm --prefix frontend test`
  → exit 0, `143 passed` files, `1353 passed` tests.
- Frontend build:
  `npm --prefix frontend run build` (`tsc -b && vite build`)
  → exit 0; `SuperbotPage-*.js` and `SuperbotPage-*.css` chunks emitted.
- Whitespace check: `git diff --check` → exit 0.

## Limitations

- No real desktop GUI/screenshot or Windows 10 22H2 real-machine acceptance was
  performed in this pass: the worktree is on macOS and the change is covered by
  DOM/Vitest assertions, Rust unit/integration suites and the production build.
- Real-model / bundled-Pi tests remain ignored without `ANVIL_NATIVE_BUNDLE_DIR` or the
  local magpie endpoint; no external service or model was called.
- The node available in this environment is v22.19.0 (the Windows baseline documents
  v24.16.0); no dependency or lockfile was changed.
