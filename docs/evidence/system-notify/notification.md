# SYSTEM-NOTIFY: foreground-only notifications + Super Bot replies

Worktree: `/Volumes/work/anvil-wt/system-notify-focus` (branch `feature/system-notify-focus`)

## Commits

| Commit | Message |
|---|---|
| `25d89ec` | `[SYSTEM-NOTIFY] Suppress background notifications while focused and hook Super Bot replies` |
| `5002b16` | `[SYSTEM-NOTIFY] Describe background-only notifications in settings copy` |

## Behavior

- Automatic notifications (session turn completion and Super Bot assistant replies) are suppressed only when the main window is **visible, not minimized and focused**.
- Any other state notifies (fail-open): unfocused visible window, hidden/closed-to-background window, minimized window, missing `main` window, or any window-state read error.
- `notifyOnCompletion` still disables automatic notifications. Suppression happens before the run/message dedupe id is claimed, so a suppressed event does not consume its one-time id and is not replayed later.
- The settings-page test notification (`notification_test` / `send_test`) is unchanged: it ignores both the preference and the foreground gate.
- Suppression writes one bounded host-log line, `notifications: suppressed while the main window is focused and visible`; no reply, prompt, title or conversation text is logged.
- Super Bot: `Backend::notify_assistant(&self, message_id, text)` is a default no-op trait method. `apply_plan_text` calls it only for a non-empty `reply` after `append_message` released the coordinator lock and persisted. `HostBackend` reads preferences through `HostState` and delegates to the same notification module with `AppHandle`, `HostLog` and language. Title is `Super Bot · 已完成` / `Super Bot · Done`; body uses `format_body` (sanitized, 160-char cap); dedupe id is `superbot:<messageId>`. No notification for system messages, task progress, snapshots, empty replies, error turns, or while Super Bot is disabled.
- Settings copy zh/en and `frontend/src/i18n/CATALOGUE.md` now state that completion notifications are sent only while Anvil is in the background; preference keys and IPC API are unchanged.

## Gate truth table (`should_notify_for_window`)

| visible | minimized | focused | notify |
|---|---|---|---|
| `Ok(true)` | `Ok(false)` | `Ok(true)` | **false** (user looking) |
| any other `Ok` combination | | | true |
| any `Err` | any | any | true (fail-open) |
| missing main window | | | true (fail-open) |

## Changed files

- `src-tauri/src/notifications.rs`: pure window gate, main-window read via Tauri `get_window("main")` + `is_visible`/`is_minimized`/`is_focused`, shared gated delivery path, Super Bot `assistant_notification` / `notify_assistant_message`, unit tests.
- `src-tauri/src/session.rs`: terminal hook passes `notify_on_completion` into the shared notification path (preference and window gate live in one place).
- `src-tauri/src/superbot/mod.rs`: default no-op `Backend::notify_assistant`, called after assistant message append in `apply_plan_text`.
- `src-tauri/src/superbot/host.rs`: `HostBackend::notify_assistant` reads `HostState` preferences/language/log and calls the shared helper.
- `src-tauri/src/superbot/tests.rs`: fake backend recorder and tests for message id/text, empty/system/error/disabled turns, follow-up turn reply, snapshot/restart no replay.
- `src-tauri/src/commands.rs`: test-command doc comment updated (behavior unchanged).
- `frontend/src/i18n/catalogue.ts`, `frontend/src/i18n/CATALOGUE.md`, `frontend/src/pages/settings/__tests__/settings.test.tsx`: zh/en copy and assertions.

## Verification (macOS arm64, offline)

Environment: `CARGO_TARGET_DIR=/Volumes/work/anvil-target`; `--locked --offline`; `frontend/node_modules` and `vendor` were temporary symlinks to read-only resources in a sibling worktree (removed before handoff; not committed).

| Command | Exit | Result |
|---|---|---|
| `cargo test --locked -p anvil --lib --offline -- notifications::` | 0 | 15 passed; 0 failed (633 filtered) |
| `cargo test --locked -p anvil --lib --offline -- superbot::tests:: superbot::host::` | 0 | 19 passed; 0 failed (629 filtered) |
| `cargo test --locked --workspace --offline` | 0 | 1283 passed; 0 failed; 47 ignored (all ignored are existing live/native suites) |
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
- `notifications::tests::manual_test_notification_bypasses_automatic_gates`
- `superbot::tests::assistant_replies_notify_once_with_message_id_and_never_for_system_or_empty_turns` (exact message id + text, empty/system/error/disabled, follow-up turn reply, snapshot/restart replay check)

## Limitations and caveats

- No real OS notification center was read or triggered; no GUI/desktop acceptance was performed. Verification covers the pure window gate, injectable delivery closure, host-log suppression line, and fake Super Bot backend; platform delivery code is unchanged and remains best-effort.
- The session terminal hook is tested through the shared `deliver_run_completion_notification` helper with injectable decisions; a real Tauri `AppHandle`/window integration test is not constructed in unit tests. Both the session hook and `HostBackend` route through the same `main_window_allows_notification` read at notification time.
- `should_notify_for_window` uses Tauri's per-window `is_visible`/`is_minimized`/`is_focused`; platform window-manager quirks (e.g. macOS app hidden vs window focus, Linux WM reporting) are handled fail-open because any unreadable or non-focused state notifies.
- Super Bot's proactive `tick` emits a `followup` timeline message directly without a model `reply`/`apply_plan_text`; it is not an assistant reply and is not hooked by this task. Assistant replies from follow-up turns (e.g. after a browser/subagent result) are notified.
- The 47 ignored tests in the workspace run are existing ignored live/native suites; none are new notification tests.
