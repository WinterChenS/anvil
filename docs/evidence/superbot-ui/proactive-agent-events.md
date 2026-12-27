# Super Bot proactive host events and live delegated session control

Task: `SUPERBOT-FOLLOWUP` Task R / commit tag `[SUPERBOT-AGENT-EVENTS]`.
Worktree: `/Volumes/work/anvil-wt/pi-superbot-integration`, base `5cb83d8`
(`[SUPERBOT-BROWSER-MODEL] Reuse Superbot default Pi model for browser operator without extra config`).
No frontend edits, no new dependencies, no external services, credentials or
real user data were used. Every test runs in isolated temporary directories with
scripted backends/reasoners; model replies in assertions are synthetic test
script strings.

## User-visible root cause

1. **Approval decision never woke the main Bot.** `command_decide` moved the
   approval to running/stopped and returned, but queued no input for the worker.
   The Bot therefore could not naturally tell the user that execution was
   arranged/in progress (or that a rejected action was cancelled).
2. **Action and delegated session completion/failure never woke the main Bot.**
   `finish_action_task` only appended a raw `superbot: 动作执行失败` system line
   on failure and appended nothing on success for executor jobs. When
   `delegate_to_bot` / `send_existing_session` finished (or failed) the main Bot
   had no proactive report path, matching the "no initiative / no awareness of
   processing tasks" feedback.
3. **Delegated Bot sessions could not be steered or stopped.** `steer_task`
   routed only browser tasks and returned `任务 <id> 不是浏览器任务` for
   everything else (`无法补充任务：任务 task-68 不是浏览器任务`), and the
   coordinator had no session id for an action task, so `stop` could mark the
   task stopped without aborting the real delegated run.

## What changed (Rust host/coordinator only)

- `src-tauri/src/superbot/store.rs`: optional `Task.session_id` (`sessionId`,
  serde default + skip when absent, bounded to 160 chars by
  `bound_task_session_id`; control characters and blank values clear the field).
  Bound on load and before every save; older saved tasks load unchanged.
- `src-tauri/src/superbot/mod.rs`:
  - `Task` constructors carry `session_id: None`; `task_prompt_line` prints
    `会话=<sessionId>` for tasks with one (redacted/bounded) while keeping the
    existing bounded active + recent terminal task selection.
  - `Backend` gained default methods `perform_with_progress`,
    `steer_session` (default unavailable error), `abort_session` (default
    `Ok(false)`), so every existing test backend compiles unchanged.
  - `executor_loop` calls `perform_with_progress`; progress updates go through
    `apply_action_progress`, which records the first valid `sessionId`, keeps the
    task `running`, redacts/bounds the detail and persists/emits. Late progress
    for a stopped or terminal task is ignored.
  - `queue_host_event` pushes one redacted, bounded (1600 chars) `【宿主事件】`
    input into `queue_result` (existing cap 32, oldest dropped) and wakes the
    worker. It never appends an assistant reply: the real model generates the
    reply or next operations.
  - `command_decide`: valid approve after the executor job is sent queues
    `【宿主事件】用户已批准审批 … 动作任务 … 已获授权并开始执行…`; valid reject
    queues `【宿主事件】用户拒绝了审批 … 任务 … 未执行…`; expired, already
    stopped or replayed decisions queue nothing beyond the existing error.
  - `finish_action_task(task_id, result, at, announce)`: executor jobs pass
    `announce=true`; synchronous in-turn actions pass `announce=false`.
    `Ok(value)` with `ok == false` or `status == "failed"` is a failure. For
    `announce=true` and a non-stopped task it updates status/detail/attachments
    and queues one bounded/redacted completion or failure event (real summary +
    real result text up to 1200 chars, plus `sessionId` when present), instead
    of a duplicate raw failure system line; `announce=false` keeps the original
    failure system line and never wakes the model; stopped tasks are never
    modified or announced.
  - `steer_task`: browser live tasks keep the existing control channel;
    `queued/running` action/subagent tasks with a `sessionId` call
    `Backend::steer_session` (`Ok(true)` ok, `Ok(false)` clear "委托会话已结束"
    with `send_existing_session` guidance, `Err` bounded/redacted single-prefix);
    `awaiting_approval` gets a clear "not started yet" error; terminal tasks get
    the existing `已结束（status）… 请向用户说明当前结果` error; other
    non-session tasks get a clear "no delegated session bound" message instead of
    the dead-end "不是浏览器任务".
  - `stop_task` (single and stop-all), `command_configure(enabled=false)` and
    `shutdown` collect live delegated session ids and call
    `Backend::abort_session` after releasing the coordinator lock; abort errors
    are only logged redacted. The task is immediately `stopped`, so the late
    executor result can never overwrite it or wake the model.
- `src-tauri/src/superbot/actions.rs` + `actions/host.rs`: new
  `execute_task_with_progress` / `execute_with_task_progress` seam.
  `execute_delegate_to_bot` reports `{"sessionId": opened.id, "detail":
  "委派会话运行中"}` before the blocking `session.send`; `execute_send_existing`
  reports `{"sessionId": session_id, "detail": "既有会话运行中"}` before
  `dispatch_existing_guarded`. Existing `execute_task`/`execute_with_task`
  wrappers stay no-op progress for existing tests and callers.
- `src-tauri/src/superbot/host.rs`: `HostBackend` implements
  `perform_with_progress` via `actions::execute_task_with_progress`,
  `steer_session` via `SessionState::steer(session_id, text, &[])` and
  `abort_session` via `SessionState::abort(session_id)` (made `pub(crate)` in
  `session.rs`). No prompt or credential is logged.
- `src-tauri/src/superbot/pi.rs`: `SYSTEM_PROMPT` now states that `【宿主事件】`
  is trusted host lifecycle context (not a user message), forbids fabricated
  results, repeating already executed/rejected actions and claiming un-sent
  steering; it documents live `sessionId`-bound delegated steer/stop and using
  `send_existing_session` (needs local UI approval) or re-delegation after a
  delegated session ends, and keeps the existing browser/terminal rules.
  `TASK_PROMPT_GUIDANCE` carries the same delegated-control and host-event note.
- Docs: `docs/superpowers/specs/2026-12-25-superbot-design.md` and
  `docs/superpowers/specs/2026-12-25-superbot-ipc.md` updated (task
  `sessionId`, host lifecycle events, delegated steer/stop semantics).

## Event flow

1. User approves/rejects in the local UI → `command_decide` validates and applies
   the decision atomically (approval history + task state persisted).
2. Approve: the host-held prepared token is sent to the executor job queue; only
   after the job is accepted is the approval `【宿主事件】` queued and the worker
   woken. The model generates the "arranged/in progress" reply.
3. Executor runs the action with `perform_with_progress`. For
   `delegate_to_bot`/`send_existing_session` the real session id is emitted
   before blocking, recorded on the task (`sessionId`, status `running`, detail)
   and made visible in `【活动任务】` for `steer`/`stop`.
4. While the delegated session runs: UI or model `steer` reaches
   `SessionState::steer`; `stop` aborts via `SessionState::abort` after the lock.
5. Executor finishes → `finish_action_task(announce=true)` updates the task
   status/detail/attachments and queues one bounded/redacted completion or
   failure `【宿主事件】`; the worker model produces the user-facing report and
   any next operations. Browser and generic-subagent terminal result wakes are
   unchanged and not duplicated.

## Safety boundaries

- Approval remains local-UI only; the model can never approve, mint tokens or
  bypass `prepare`/`execute` checks. Startup/restart semantics are unchanged
  (in-memory approvals gone, unfinished tasks marked failed, no replay).
- Host events are redacted (`actions::redact_text`) and bounded (1600 chars;
  result payload 1200 chars; per-field bounds) before entering `queue_result`;
  approval title/preview, task detail/title and result text are all redacted.
  No prompt, page content or credential is ever placed in logs or the event.
- `steer` on a live delegated session reuses the task's existing user-approved
  readonly delegation and does not grant new permissions; terminal/stopped
  tasks reject steer; `Ok(false)`/error never claims the instruction was sent.
- `announce=true` failures do not append the raw failure system line; `stopped`
  tasks are never resurrected, announced or overwritten by late results.
- No new dependencies; frontend untouched (`frontend` parser already ignores
  unknown fields; a later frontend task can display `sessionId`).

## Tests added and updated

New `src-tauri/src/superbot/event_tests.rs` (10 tests):

- `task_session_id_is_optional_bounded_serialized_and_restored` — serde
  round-trip, omission when absent, legacy task without field, 160-char bound,
  trim/control/blank handling, coordinator persistence + restart.
- `prompt_shows_task_session_id_and_guides_host_events_and_live_delegation` —
  `会话=<sessionId>` in prompt for live & terminal tasks, redaction, delegated
  steer/stop vs terminal rules, host-event system prompt phrases.
- `approve_wakes_model_for_arranged_reply_and_completion_reports_real_result` —
  scripted custom approval ack and completion report prove the host does not
  hardcode user-facing text (assistant messages are exactly the model replies);
  approval event redacts preview; completion event carries the real result;
  single execute; task running → completed; no duplicate system chip.
- `reject_wakes_model_and_expired_decision_queues_no_event` — reject wakes the
  model with the rejection event, never executes, task stopped; expired decide
  returns the existing error with no model wake and no new message.
- `delegated_session_records_session_id_accepts_steer_and_stop_aborts_late_result`
  — progress records `sessionId` while running; UI and model `steer` reach
  `steer_session`; `Ok(false)` and backend `Err` are clear/bounded/redacted;
  `stop` calls `abort_session` (error logged redacted), and the late result is
  never announced or applied.
- `delegated_action_completion_wakes_model_to_report_real_result` — executor
  completion event wakes the model with real result + `sessionId`, redacted
  credentials, single delegation.
- `send_existing_session_records_session_and_announces_success_and_failure` —
  existing-session binding, completion event and genuine failed-run event (no
  raw failure system line).
- `finish_action_task_announces_bounded_redacted_success_and_failure` — direct
  event text bounds/redaction; `ok=false` and `Err` failures announce once and
  wake the model; no duplicate raw failure chip.
- `finish_action_task_keeps_synchronous_and_stopped_tasks_silent` — sync
  `announce=false` keeps the raw failure system line with no wake; stopped task
  stays stopped with no event.
- `host_events_are_capped_at_the_result_queue_bound` — while the worker is busy,
  `queue_result` never exceeds 32 and drains once released.

New test in `src-tauri/src/superbot/actions/service_tests.rs`:

- `delegated_session_actions_report_session_progress_before_dispatch` — real
  host action layer emits `{"sessionId": <new id>, "detail": "委派会话运行中"}`
  for `delegate_to_bot` and `{"sessionId": <bound id>, "detail":
  "既有会话运行中"}` for `send_existing_session`, while the legacy
  `execute_with_task` wrapper stays no-op.

Updated existing tests only for the new field/behavior:
- `proactive_tests.rs`, `goal_tests.rs`, `prompt_tests.rs`: `session_id: None`
  in `Task` literals.
- `subagent_tests.rs`: fake reasoner answers `【当前输入】\n【宿主事件】` prompts
  with a fixed acknowledgement so user-turn scripts stay aligned; the sync
  priority test asserts the approval host event fired and filters it out of the
  user-result ordering assertions.

## Commands and results

All commands ran offline with the locked toolchain and the shared integration
target directory; logs are in `.tmp/agent-events/` (not committed).

```text
CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 \
  cargo check --locked --offline -p anvil --lib --tests
exit 0

CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 \
  cargo test --locked --offline -p anvil --lib superbot::event_tests::
exit 0 — 10 passed; 0 failed; 0 ignored

CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 \
  cargo test --locked --offline -p anvil --lib superbot::actions::service_tests::delegated_session_actions_report_session_progress_before_dispatch
exit 0 — 1 passed; 0 failed

CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 \
  cargo test --locked --offline -p anvil --lib superbot::
exit 0 — 302 passed; 0 failed; 17 ignored

CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 \
  cargo test --locked --offline --workspace
exit 0 — totals across all targets: 1378 passed; 0 failed; 52 ignored
```

## Limitations

- Real desktop interaction (approval cards, live delegated Bot with a real Pi
  session, UI display of `sessionId`/steer/stop) was not run in this task; the
  focused/workspace Rust suites use scripted backends/reasoners and isolated
  temporary directories. A frontend task is expected to surface `sessionId` and
  live delegated control; the existing parser tolerates the extra field.
- `HostBackend::steer_session`/`abort_session` delegate to the existing
  `SessionState::steer`/`abort` (per-session steer channel and cancel flag);
  behavior against a real streaming Pi turn relies on those already-verified
  session paths and was not re-verified end-to-end here.
- The short-lived (in-memory) approval event is not persisted: if the host
  restarts between the approval and the event turn, the event is dropped like
  other queued inputs (restart safety unchanged).
- Host events are model input, so the exact user-facing wording is generated by
  the real model and stays subject to its normal prompt compliance; tests prove
  the host supplies only bound, redacted real state and never hardcodes replies.
