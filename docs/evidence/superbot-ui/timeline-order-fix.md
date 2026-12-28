# SUPERBOT-TIMELINE — Order bubbles by actual event time and preserve host message order

- Date: 2026-12-28
- Base commit: `b56c01c`
- Task ID: `SUPERBOT-TIMELINE`
- Worktree: `/Volumes/work/anvil-wt/timeline-order` (branch `fix/timeline-order`)

## Observed state from isolated Flow B E2E

Host `superbot/state.json` message array order (synthetic fixture, no real
credentials or values):

| Array position | Message | Host `at` (Unix ms) | Local time |
|---|---|---|---|
| 0 | `msg-1` user | `1798426278271` | 10:51:18 |
| 1 | `msg-2` assistant handoff | `1798426278271` | 10:51:18 |
| 2 | `msg-4` assistant | `1798426278271` | 10:51:18 |
| 3 | `msg-5` assistant ack (“已收到凭证保存成功，正在重新派发浏览器任务”) | `1798426464981` | 10:54:24 |
| 4 | `msg-7` assistant completion report | `1798426278271` | 10:51:18 (stale) |

Task-3 handoff was created at 10:51:18; task-6 (re-dispatched after the
credential card save) completed at 10:54:50 and was anchored to `msg-5`. The
host array order is `msg-5` then `msg-7`, but `msg-7.at` still equals the
original send time, so sorting items by raw `message.at` rendered the
completion report above the earlier host-event reply.

## Root cause

1. Backend: `Superbot::finish_browser_task` stamped the credential request
   `createdAt` and the queued result `at` with `inner.last_observed_ms`. That
   field only advances on send/configure/proactive observation ticks, so a
   browser task that finishes at 10:54:50 after a 10:54:24 host event kept the
   original 10:51:18 timestamp. The main Bot turn then persisted its assistant
   reply at that stale `at`.
2. Backend: the background executor path passed `job.at` (approval decision /
   job start time) into `finish_action_task(..., announce=true)` and
   `finish_subagent_execution`, so a slow approved action also announced its
   completion with a stale timestamp.
3. Frontend: `buildSuperbotTimeline` sorted every item by raw
   `message.at`, so a non-monotonic persisted message timestamp moved a later
   host message above an earlier one and mis-placed its anchored task/echo.

## Fix

Backend (`src-tauri/src/superbot/mod.rs`):

- `finish_browser_task` captures `completed_at =
  anvil_session::clock::unix_millis()` once at task finish and uses it for the
  sanitized credential request `createdAt` and the queued result `at` on all
  terminal paths (handoff, completed, failed). It no longer reads
  `last_observed_ms`.
- `executor_loop` captures `completed_at` after the background action returns
  and passes it to `finish_subagent_execution` and
  `finish_action_task(..., announce=true)`. `ExecuteJob` no longer carries a
  stale `at` field.
- Synchronous in-turn action semantics, direct `finish_action_task` call
  signatures, command-time host events from `submit_credential` / `decide`, and
  the async subagent observer (`clock::unix_millis()`) are unchanged.

Frontend (`frontend/src/pages/superbot/timeline.ts`):

- Normalizes message times monotonically in host array order:
  `effectiveAt[i] = max(previousEffective, rawAt when finite and > 0)`.
- Uses the effective times consistently for message `sortTime`, `gapAt`,
  fallback/last message time, anchored task placement, and anchored
  approval/pending echo times. Host array order therefore always wins over a
  stale or clock-jumped message `at`; existing strict chronological ordering and
  tie behavior for tasks, cards, compactions, synthetic buckets and echoes are
  otherwise preserved.

## Tests

Backend:

- New `superbot::credential_tests::browser_completion_after_host_event_uses_real_finish_time_and_keeps_host_order`
  reproduces Flow B (send → handoff → credential-card prompt → credential save
  host event → auto-continue browser completion) and asserts host message array
  order, non-decreasing message `at`, completion `at` within the real wall-time
  bounds around the finish, completion after the ack, and the re-dispatched
  task anchored to the ack message. It fails against the stale
  `last_observed_ms` behavior.
- Updated `browser_handoff_credential_request_is_sanitized_persisted_and_restored`
  to assert the credential card `createdAt` is within the real completion
  bounds and newer than the controlled send time.
- Extended `event_tests::approve_wakes_model_for_arranged_reply_and_completion_reports_real_result`
  to assert the slow approved action's completion report uses the real finish
  time (within `before_release..=after_release`), is newer than the approval
  time, and keeps host message timestamps non-decreasing.

Frontend:

- New `timeline.test.tsx` case `keeps host message array order when a later
  persisted timestamp is stale (Flow B regression)`: messages
  `[u@T, handoff@T, ack@T+190s, completion@T]` plus anchored task-6 under the
  ack render as `u → handoff → ack → task-6 → completion`.

## Validation

Logs: `.tmp/timeline-order-cargo-test.log` (git-ignored). Local ignored build
prerequisites in this fresh worktree were staged from sibling worktrees
(`vendor/onnxruntime` dylib, `frontend/node_modules`) and `frontend/dist` was
built; none are tracked or committed.

| Command | Exit | Result |
|---|---|---|
| `npm --prefix frontend test -- --run src/pages/superbot/__tests__/timeline.test.tsx` | 0 | 1 file / 8 tests passed |
| `npm --prefix frontend test -- --run` | 0 | 147 files / 1396 tests passed |
| `npm --prefix frontend run build` | 0 | `tsc -b && vite build` succeeded |
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline -p anvil --lib superbot::credential_tests::browser_completion_after_host_event_uses_real_finish_time_and_keeps_host_order` | 0 | 1 passed; 774 filtered out |
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline -p anvil --lib superbot::` | 0 | 331 passed / 0 failed / 17 ignored |
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline --workspace` | 0 | 1414 passed / 0 failed / 52 ignored across 28 suites |
| `git diff --check` | 0 | clean |

## Limitations

- No GUI / `agent-desktop` real-desktop run in this pass by instruction (one
  isolated real-desktop E2E may be active). Coordinator runs the real desktop
  Flow B follow-up after this lands.
- Old persisted messages keep their raw `at` in `state.json`; the frontend
  monotonic normalization corrects display order without rewriting stored
  history. Existing persisted marker/compaction/approval/pending timestamps are
  not migrated.
- macOS arm64 tests only; Windows 10 22H2 and other targets were not rerun for
  this change.
