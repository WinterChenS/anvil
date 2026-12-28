# Anvi rename: user-facing Super Bot → Anvi (ANVI-RENAME)

Task: `ANVI-RENAME` / `[ANVI-RENAME]`. User request: 超级 Bot 名字改成 “Anvi”.

Worktree: `/Volumes/work/anvil-wt/anvi-rename`, branch `feature/anvi-rename`,
base `323c87a` (`[SUPERBOT-BROWSER-PANEL] Remove browser pane title and running
hint chrome`). Scope is the display/product name only, to exact capitalization
`Anvi`. No executable/bundle rename, no route/command/config/permission change,
no new dependencies, no external services, credentials or real desktop session.
Historical evidence documents and specs were not rewritten.

## Display rename

### Frontend

- `frontend/src/shell/routes.ts`: `SUPERBOT_ROUTE.title` and `.navLabel` are
  `Anvi`; `/superbot`, route id `superbot`, nav/title/crumb keys stay unchanged.
- `frontend/src/i18n/catalogue.ts` zh (`zh-CN`) and en (`en-US`) values renamed
  in place, keys unchanged:
  - `nav.superbot`, `nav.restoreSuperbot`, `page.superbot.title`, `crumb.superbot`
    → `Anvi` / `恢复 Anvi 导航` / `Use Anvi navigation`.
  - `settings.nav.superbot`, `settings.superbot.title`,
    `settings.superbot.unavailable`.
  - `superbot.loading`, `superbot.readFailed`, `superbot.hostUnavailable`,
    `superbot.disabled.title` (`Anvi 未启用` / `Anvi is disabled`),
    `superbot.enable` (`启用 Anvi` / `Enable Anvi`), `superbot.busy`,
    `superbot.welcome.title`, `superbot.role.assistant` (`Anvi`),
    `superbot.composer.label`, `superbot.send.disabledHint`,
    `superbot.pending.hint`.
  - Reply preview/quote copy (`superbot.reply.preview`, `superbot.reply.quote`)
    is derived from `superbot.role.assistant`, so it now reads `回复 Anvi` /
    `Replying to Anvi` without changing its template.
- `frontend/src/i18n/CATALOGUE.md`: rows for all changed keys updated in sync with
  the catalogue values.
- `frontend/src/pages/settings/SettingsPage.tsx`: Settings section search keywords
  now include `Anvi` instead of `超级 Bot`.
- Doc comments in touched frontend files were updated to the new product name;
  technical identifiers (`SuperbotPage`, `SUPERBOT_ROUTE`, `superbot*` symbols and
  test ids) are unchanged.
- Frontend tests asserting the old display name now assert `Anvi` / `Anvi …`:
  `pages/superbot/__tests__/superbot.test.tsx`, `messageMenus.test.tsx`,
  `navigation.test.tsx`, `pending.test.tsx`,
  `pages/settings/__tests__/superbotSettings.test.tsx` (plus comments/test titles
  in `meetings`, `shell`, `sidebarPolish` tests).

### Rust host/coordinator user-visible strings and prompts

- `src-tauri/src/notifications.rs`: coordinator assistant reply notification title
  uses `Anvi` (`Anvi · 已完成` / `Anvi · Done`); proactive follow-up title is
  `Anvi · 主动跟进` / `Anvi · Follow-up`. Notification tests updated to the same
  exact titles. Ordinary session completions keep the session title as before.
- `src-tauri/src/superbot/pi.rs`: the three model system prompts
  (`SYSTEM_PROMPT`, `COMPACTION_SYSTEM_PROMPT`, `PROACTIVE_SYSTEM_PROMPT`) now
  address `Anvil 的「Anvi」…`; all rules, JSON contracts and limits are unchanged.
- `src-tauri/src/superbot/mod.rs`: disabled command errors now say
  `superbot: Anvi 未启用`.
- `src-tauri/src/superbot/actions/schema.rs`: memory capability note says edits
  happen in the memory settings page or the `Anvi` sidebar.
- `src-tauri/src/superbot/actions/host.rs` and
  `src-tauri/src/superbot/subagent.rs`: generic dispatch rejection errors (these
  reach the timeline as `动作 … 准备失败：…` system messages) now say
  `generic Anvi dispatch`; the corresponding assertion in
  `src-tauri/src/superbot/browser/native_tests.rs` was updated.

## Intentionally technical (not renamed)

- i18n keys `superbot.*`, `settings.nav.superbot`, `settings.superbot.*`; route
  path `/superbot`; route id `superbot`; `SUPERBOT_*` constants; Rust module and
  type names (`Superbot`, `SuperbotPage`, `superbot_snapshot`,
  `superbot_command`, `anvil://superbot-changed`); JSON config keys
  (`proactiveAutoReply`, persisted state, permissions/policy labels).
- Executable/installer/data identity stays **Anvil** (`Anvil`, bundle/app
  identifier, `Anvil · 测试通知`, `Anvil · Test notification`, `ANVIL_*`).
- Internal comments and generated technical policy labels in `src-tauri/src` that
  still say `Super Bot` as the component/codename:
  comments in `notifications.rs`, `session.rs`, `superbot/mod.rs`,
  `superbot/attachments.rs`, `superbot/store.rs`, `subagent.rs`,
  `browser/native.rs`, `browser_runtime.js`,
  `actions/dispatch_real_tests.rs`, `memory_tests.rs`, `proactive_tests.rs`,
  `real_model_tests.rs`, `input_attachment_tests.rs`; the generated extension
  header and `block(...)` policy reasons in `subagent.rs` /
  `browser/operator_extension.rs`; and the assertion failure message string in
  `actions/dispatch_tests.rs`.
- `crates/anvil-session/src/store.rs` keeps its in-memory session-title test
  fixture `"超级 Bot"`; `crates/anvil-session/src/native_lifecycle.rs` keeps
  comments naming the internal `Super Bot` browser-operator owner session.
- Historical `docs/` (evidence, plans, specs, ADRs) were left byte-for-byte
  unchanged; only this new evidence file was added.

## Verification

Environment: macOS worktree; all Cargo commands used
`CARGO_TARGET_DIR=/Volumes/work/anvil-target` (instead of the config's
Windows `D:/anvil-target`) and `--locked`. Ignored `vendor/onnxruntime` was
staged locally from a sibling worktree with the same project revision so the
Tauri build script could link `libonnxruntime.dylib`; ignored
`frontend/node_modules` was populated from a sibling worktree with an identical
`package-lock.json`. Neither ignored directory is committed.

| Command | Exit | Result |
|---|---|---|
| `npm --prefix frontend test` | 0 | 145 test files passed; 1378 tests passed, 0 failed |
| `npm --prefix frontend run build` | 0 | `tsc -b && vite build` succeeded |
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target cargo test --locked -p anvil notifications` | 0 | 18 passed / 0 failed (739 filtered out) |
| `cargo test --locked -p anvil --lib superbot::prompt_tests` | 0 | 7 passed / 0 failed (750 filtered out) |
| `cargo test --locked -p anvil --lib superbot::context_tests` | 0 | 10 passed / 0 failed |
| `cargo test --locked -p anvil --lib system_prompt` | 0 | 3 passed / 0 failed (prompt, goal, proactive system prompt tests) |
| `cargo test --locked -p anvil --lib superbot::event_tests::prompt_shows_task_session_id_and_guides_host_events_and_live_delegation` | 0 | 1 passed / 0 failed |
| `cargo test --locked -p anvil --lib superbot::browser::native_tests::browser_dispatch_rejections_fail_before_any_process_or_gate_bypass` | 0 | 1 passed / 0 failed |
| `cargo test --locked -p anvil --lib superbot::actions::` | 0 | 27 passed / 0 failed / 8 ignored |
| `cargo test --locked -p anvil --lib superbot::tests::` | 0 | 20 passed / 0 failed |
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target cargo test --locked --workspace` | 0 | 28 suites; 1396 passed / 0 failed / 52 ignored |
| `git diff --check` | 0 | clean |

Leftover scan:

- `rg -n "超级 ?Bot|Super ?Bot" frontend/src` → **0 matches**.
- `rg -n "超级 ?Bot|Super ?Bot" src-tauri/src` → **47 matches**, all listed
  above as comments, generated technical policy labels or a test failure message;
  no user-visible string remains.
- `rg -n "超级 ?Bot|Super ?Bot" crates` → 5 matches: 2 in the
  `anvil-session/src/store.rs` test fixture/assertion and 3 comments in
  `native_lifecycle.rs`; no product UI copy.

No real desktop app interaction or OS notification visual acceptance was run in
this task; coverage is unit/integration tests plus frontend production build.
