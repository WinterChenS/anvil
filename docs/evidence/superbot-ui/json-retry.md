# Super Bot coordinator JSON envelope retry (SUPERBOT-JSON-RETRY)

Branch/worktree base: `baef2e6`. Scope is only the Rust coordinator turn path
(`src-tauri/src/superbot/mod.rs`, `pi.rs`) and its focused tests: no frontend,
no new dependencies, no external services, credentials or real desktop app.

## Behavior

- `pi::plan_envelope_valid` checks only the top-level coordinator envelope:
  strip code fence, valid JSON object, `reply` absent/null/string, `operations`
  absent/null/array with at most `MAX_OPERATIONS` (8). It mirrors the existing
  `apply_plan_text` top-level checks and intentionally does not inspect
  individual operation entries.
- `Superbot::run_turn` applies the first output as before when its envelope is
  valid. A valid empty `reply`, per-operation invalid entries and valid replies
  with ignored operations never retry.
- When the first output violates only the top-level envelope, the same turn is
  retried exactly once with the same system prompt, the original prompt plus
  `pi::PLAN_RETRY_REMINDER` (`【格式提醒】请只输出一个合法 JSON 对象…`), and the
  same `attachments`. No assistant message, system error or operation is
  produced for the first failure.
- If the retry output is valid it is applied normally (one assistant reply and
  one operation application). If the retry output is still invalid or the
  reasoner returns `Err`, the existing final behavior applies: one bounded
  system error (`模型输出无效` / envelope message or `模型推理失败`), no
  operations and no loop beyond the single retry.
- If the host is disabled or shut down while the first reasoner call was in
  flight, the turn stops quietly before the retry: no second model call, no
  message and no side effect.

## Evidence

All commands from the worktree root with
`CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0`
and `--locked --offline`; logs in `.tmp/json-retry-*.log` (ignored).

| Command | Exit | Result |
|---|---|---|
| `cargo test --locked --offline -p anvil --lib superbot::json_retry_tests` | 0 | 8 passed / 0 failed |
| `cargo test --locked --offline -p anvil --lib superbot::` | 0 | 313 passed / 0 failed / 17 ignored |
| `cargo test --locked --offline --workspace` | 0 | 1396 passed / 0 failed / 52 ignored |
| `git diff --check` | 0 | clean |

New tests in `src-tauri/src/superbot/json_retry_tests.rs` (scripted reasoner,
isolated temp data, no real Pi/network):

1. `non_json_output_retries_once_and_applies_the_second_plan` — 2 model calls,
   same system prompt, second prompt ends with the format reminder, 1 assistant
   reply, 1 pending operation, no system error.
2. `second_invalid_output_reports_one_system_error_without_side_effects` — 2
   calls, 1 final system error, no assistant reply, no pending/task.
3. `valid_first_plan_is_applied_without_retry` — 1 call unchanged.
4. `invalid_operation_entries_stay_lenient_and_do_not_retry` — valid envelope
   with forged/invalid ops still applies per-operation leniency once.
5. `valid_empty_reply_applies_without_retry_or_message` — 1 call, no message.
6. `retry_preserves_attachments_and_original_prompt` — PNG attachment path kept
   on both requests, prompt and reminder preserved.
7. `disabling_between_attempts_stops_without_retry_or_message`.
8. `shutdown_between_attempts_stops_without_retry_or_message`.

`memory_tests::only_non_empty_assistant_replies_are_recorded_as_session_conclusions`
now scripts two invalid outputs so its final-failure assertion still covers the
retry-exhausted system line instead of being satisfied by a default scripted
retry reply.

## Limits

- Retry is bounded to one extra model call per turn; real-model/production Pi
  behavior was not exercised here (host app, browser, external services not
  run).
- macOS arm64 unit/integration tests only; Windows 10 22H2 / other targets were
  not rerun for this change.
- `parse_plan` and per-operation parsing semantics are unchanged.
