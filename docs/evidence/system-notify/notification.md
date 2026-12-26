# SYSTEM-NOTIFY: foreground-only notifications + Super Bot replies and follow-ups

Worktree: `/Volumes/work/anvil-wt/system-notify-focus` (branch `feature/system-notify-focus`)

## Commits

| Commit | Message |
|---|---|
| `25d89ec` | `[SYSTEM-NOTIFY] Suppress background notifications while focused and hook Super Bot replies` |
| `5002b16` | `[SYSTEM-NOTIFY] Describe background-only notifications in settings copy` |
| `00aa00a` | `[SYSTEM-NOTIFY] Record foreground gate and Super Bot notification tests` |
| (this commit) | `[SYSTEM-NOTIFY] Notify proactive Super Bot follow-up outputs` |

## Behavior

- Automatic notifications (session turn completion, Super Bot assistant replies and proactive Super Bot follow-ups) are suppressed only when the main window is **visible, not minimized and focused**.
- Any other state notifies (fail-open): unfocused visible window, hidden/closed-to-background window, minimized window, missing `main` window, or any window-state read error.
- `notifyOnCompletion` still disables automatic notifications. Suppression happens before the run/message dedupe id is claimed, so a suppressed event does not consume its one-time id and is not replayed later.
- The settings-page test notification (`notification_test` / `send_test`) is unchanged: it ignores both the preference and the foreground gate.
- Suppression writes one bounded host-log line, `notifications: suppressed while the main window is focused and visible`; no reply, prompt, title or conversation text is logged.
- Super Bot: `Backend::notify_assistant(&self, message_id, text)` and `Backend::notify_followup(&self, message_id, text)` are default no-op trait methods. `apply_plan_text` calls `notify_assistant` only for a non-empty `reply` after `append_message` released the coordinator lock and persisted. `tick` calls `notify_followup` for a non-empty proactive follow-up after persist and `emit` released the coordinator lock. `HostBackend` reads preferences through `HostState` and delegates to the shared notification module with `AppHandle`, `HostLog` and language. Assistant title is `Super Bot · 已完成` / `Super Bot · Done`; follow-up title is `Super Bot · 主动跟进` / `Super Bot · Follow-up`; both bodies use `format_body` (sanitized, 160-char cap) and share dedupe id `superbot:<messageId>`. No notification for system messages, task progress, snapshots, empty replies/follow-ups, error turns, or while Super Bot is disabled.
- Settings copy zh/en and `frontend/src/i18n/CATALOGUE.md` now state that completion notifications are sent only while Anvil is in the background; preference keys and IPC API are unchanged.

## Gate truth table (`should_notify_for_window`)

| visible | minimized | focused | notify |
|---|---|---|---|
| `Ok(true)` | `Ok(false)` | `Ok(true)` | **false** (user looking) |
| any other `Ok` combination | | | true |
| any `Err` | any | any | true (fail-open) |
| missing main window | | | true (fail-open) |

## Changed files

- `src-tauri/src/notifications.rs`: pure window gate, main-window read via Tauri `get_window("main")` + `is_visible`/`is_minimized`/`is_focused`, shared gated delivery path, Super Bot `assistant_notification` / `notify_assistant_message` and `followup_notification` / `notify_followup_message`, shared `superbot:<messageId>` dedupe helper, unit tests.
- `src-tauri/src/session.rs`: terminal hook passes `notify_on_completion` into the shared notification path (preference and window gate live in one place).
- `src-tauri/src/superbot/mod.rs`: default no-op `Backend::notify_assistant` and `Backend::notify_followup`; assistant hook after `append_message` in `apply_plan_text`, follow-up hook after persist/`emit` in `tick` only for non-empty text.
- `src-tauri/src/superbot/host.rs`: `HostBackend::notify_output` reads `HostState` preferences/language/log and calls the shared assistant or follow-up helper.
- `src-tauri/src/superbot/tests.rs`: fake backend recorders for assistant and follow-up notifications; tests for message id/text, empty/system/error/disabled turns, follow-up turn reply, proactive follow-up tick, snapshot/restart no replay.
- `src-tauri/src/commands.rs`: test-command doc comment updated (behavior unchanged).
- `frontend/src/i18n/catalogue.ts`, `frontend/src/i18n/CATALOGUE.md`, `frontend/src/pages/settings/__tests__/settings.test.tsx`: zh/en copy and assertions.

## Verification (macOS arm64, offline)

Environment: `CARGO_TARGET_DIR=/Volumes/work/anvil-target`; `--locked --offline`; `vendor` was a temporary symlink to read-only resources in a sibling worktree (removed before handoff; not committed). Frontend checks below were run in the preceding SYSTEM-NOTIFY task; frontend code and tests are unchanged by the follow-up commit.

| Command | Exit | Result |
|---|---|---|
| `cargo test --locked -p anvil --lib --offline -- notifications::` | 0 | 18 passed; 0 failed (634 filtered) |
| `cargo test --locked -p anvil --lib --offline -- superbot::tests:: superbot::host::` | 0 | 20 passed; 0 failed (632 filtered) |
| `cargo test --locked --workspace --offline` | 0 | 1287 passed; 0 failed; 47 ignored (all ignored are existing live/native suites; 28 test result groups) |
| `cargo build --locked -p anvil --offline` | 0 | debug host binary built |
| `frontend/./node_modules/.bin/tsc -b` | 0 | type check clean |
| `frontend/./node_modules/.bin/vite build` | 0 | frontend dist built |
| `frontend/./node_modules/.bin/vitest run src/pages/settings/__tests__/settings.test.tsx src/i18n/__tests__/catalogue.test.ts` | 0 | 2 files, 32 tests passed |
| `frontend/./node_modules/.bin/vitest run` | 0 | 140 files, 1297 tests passed |

Rust unit tests added/updated:
- `notifications::tests::window_gate_suppresses_only_focused_visible_non_minimized` (all window combinations, read errors, missing window)
- `notifications::tests::suppressed_or_pref_off_delivery_does_not_claim_and_unfocused_delivers_once` (preference off, focused suppression, no dedupe claim, unfocused once, duplicate suppressed, aborted no claim, no content logged)
- `notifications::tests::assistant_notification_uses_super_bot_title_and_localized_copy`
- `notifications::tests::assistant_delivery_respects_preference_focus_dedupe_and_language` (zh/en, pref off, focused skip, dedupe, empty reply)
- `notifications::tests::followup_notification_uses_super_bot_title_and_localized_copy` (zh/en follow-up title, empty/control-only silent, 160-char cap)
- `notifications::tests::followup_delivery_respects_preference_focus_dedupe_and_language` (pref off skip, focused suppressed without logging text, unfocused delivers once, dedupe one-time, zh/en title, empty no notify/no dedupe claim)
- `notifications::tests::assistant_and_followup_hooks_share_one_dedupe_namespace` (no duplicate across both hooks in either order; distinct ids keep their own titles)
- `notifications::tests::manual_test_notification_bypasses_automatic_gates`
- `superbot::tests::assistant_replies_notify_once_with_message_id_and_never_for_system_or_empty_turns` (exact message id + text, empty/system/error/disabled, follow-up turn reply, snapshot/restart replay check)
- `superbot::tests::proactive_followup_tick_notifies_once_with_message_id_and_never_for_system_or_duplicate_turns` (tick hook notifies once with persisted message id/text, system/empty ticks never notify, assistant hook gets no duplicate, later ticks/snapshots/restart no replay)

## Limitations and caveats

- No real OS notification center was read or triggered; no GUI/desktop acceptance was performed. Verification covers the pure window gate, injectable delivery closure, host-log suppression line, and fake Super Bot backend; platform delivery code is unchanged and remains best-effort.
- The session terminal hook is tested through the shared `deliver_run_completion_notification` helper with injectable decisions; a real Tauri `AppHandle`/window integration test is not constructed in unit tests. Both the session hook and `HostBackend` route through the same `main_window_allows_notification` read at notification time.
- `should_notify_for_window` uses Tauri's per-window `is_visible`/`is_minimized`/`is_focused`; platform window-manager quirks (e.g. macOS app hidden vs window focus, Linux WM reporting) are handled fail-open because any unreadable or non-focused state notifies.
- Super Bot's proactive `tick` follow-up is hooked through `Backend::notify_followup` and delivered with the localized `Super Bot · 主动跟进` / `Super Bot · Follow-up` title, the shared preference/foreground gate and the `superbot:<messageId>` dedupe namespace. It never notifies for empty follow-up text; assistant replies from follow-up turns keep using `Backend::notify_assistant`.
- The 47 ignored tests in the workspace run are existing ignored live/native suites; none are new notification tests.
