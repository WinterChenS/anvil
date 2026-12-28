# ANVI-ARCH-07A — Approval hardening, deterministic flaky fix, migration/restart/audit coverage

- Date: 2026-12-28
- Task: ANVI-ARCH-07A (brief `.tmp/anvi-hardening-brief.md`; spec
  `docs/superpowers/specs/2026-12-28-anvi-collaborative-agent-architecture.md` §3.5/§4.2/§5/§6/§7;
  plan `docs/superpowers/plans/2026-12-28-anvi-collaborative-agent-plan.md` ARCH-07)
- Worktree: `/Volumes/work/anvil-wt/anvi-hardening`, branch `feature/anvi-hardening`, base commit
  `e84a7ce` (integration HEAD after ARCH-01..06 + ANVI-INT-01)
- Commit: `[ANVI-ARCH-07A] Harden Anvi approvals, restart recovery and legacy migration` (hash recorded by
  coordinator/review; this file is committed with it).
- Scope: backend/Rust + tests + this evidence only. No `frontend/**`, no `docs/handoffs/**`, no
  `cargo fmt` over the repo, no merge/push/tag, no GUI/`agent-desktop`/real app/real site/real
  account/credential/meeting/microphone/network-install checks. All tests use temp directories,
  scripted/fake reasoners, fake browser/backends and synthetic sentinels only.

## 1. Changed files / implementation map

| File | Purpose |
|---|---|
| `src-tauri/src/anvi/runtime_tests.rs` | Flaky `tool_backend_operator_send_maps_auth_decision_and_missing_auth_is_visible` fixed deterministically with a bounded cursor-based `operator_wait` loop until `auth_required` + mirrored `ask_user_for_credentials` are observed; all assertions preserved; bounded stop-poll window. |
| `src-tauri/src/superbot/tool_backend.rs` | Adds `ToolApprovalStatus` / Condvar-backed `ToolApprovalState`, `ApprovalOutcome::Expired`, and production `SuperbotUiApprovalGate` (real trusted-UI card + bounded wait, no `Inner` lock while waiting). Keeps `PendingHostApprovalGate` fallback and test `ScriptedApprovalGate`. |
| `src-tauri/src/superbot/mod.rs` | `ApprovalRecord.tool_approval` marker; `Superbot::new` installs `SuperbotUiApprovalGate` as production default; `open_tool_approval` / `expire_tool_approval` / `cancel_tool_approval` / `approval_cancelled`; `command_decide` handles tool-loop approvals without legacy job/task; stop/disable/shutdown/expiry wake/cancel tool cards; `command_stop` sets `agent_cancel` before waking pending cards. |
| `src-tauri/src/superbot/agent_loop.rs` | Handles `ApprovalOutcome::Expired` (append expired decision + policy deny + failure result); checks shutdown/disabled/user stop after tool calls and before the next model call; exposes test-only `#[cfg(test)]` synthetic `test.sensitive_write` handler/counter (never in production builtin catalog). |
| `src-tauri/src/superbot/agent_loop_tests.rs` | 8 new tests: approve-once + same-callId replay + forged approval args + untrusted context + sentinel redaction + restart persistence; denial; expiry/disable/global-stop/shutdown bounded wake; pending tool approval dropped on restart; exact policy scopes/untrusted/no standing sensitive grants; legacy state + ARCH workspace coexistence across restart (legacy operations + tool loop); events/audit append-only/root tamper confinement (tool loop + UI whitelist + Unix symlinks); mixed `tool_calls`/legacy `operations` response isolation. |
| `src-tauri/src/superbot/approval_history_tests.rs` | Adds legacy prepared-action approval + tool-loop approval coexistence test (separate ids, independent decide paths, no legacy job for tool approval, both history rows persisted); updates `ApprovalRecord` literal for `tool_approval`. |
| `src-tauri/src/superbot/{goal_tests,prompt_tests,proactive_tests}.rs` | Mechanical `tool_approval: None` in existing `ApprovalRecord` test literals (no behavior change). |
| `docs/evidence/anvi-architecture/07-hardening-migration.md` | This evidence file. |

No existing builtin tool risk classification was changed; `test.sensitive_write` is compiled only under
`#[cfg(test)]`, injected into a test registry, and has no production catalog entry.

## 2. Flaky test fix (`anvi::runtime_tests`)

**Root cause:** `operator_wait` returns on the first new operator event or mirrored workspace event. The fake
collaborative launcher emits a `progress` event synchronously at the start of its background thread and
emits `auth_required` afterwards; under parallel load the test's single `operator_wait` could return the
earlier `progress` event and then fail looking for `auth_required` in that one response.

**Fix:** the test now loops `operator_wait` with the returned `cursor` (bounded 50 iterations × 200 ms),
accumulating observed events/workspace events until it has seen the `auth_required` event, the mirrored
`ask_user_for_credentials` supervisor action, and `activationStatus = waiting_user`. Assertions are unchanged:
`auth_required.payload.requestId == "auth-1"`, `waiting_user`, workspace action
`ask_user_for_credentials`, no broker credential requests, `operator_send {authDecision:"ask_user"}` maps to
`auth_decision` + `waiting_for_user`, and `operator_stop` clears the activation while the broker receives no
credential requests/page stays retained. No product semantics changed. The stop poll window was also widened
to a still-bounded 80 × 25 ms.

**Verification:** 25/25 standalone repeats of the exact test (`--test-threads=1`) passed, and 10/10 parallel
`anvil::` runs (43 tests each, default threads) passed; full workspace run also passed.

## 3. Tool-loop sensitive-write approvals wired to trusted UI

### 3.1 Production gate and card

- `Superbot::new` installs `SuperbotUiApprovalGate::new(Arc::downgrade(&superbot))` as the default
  `HostApprovalGate` (host::start constructs `Superbot::new`, so production inherits it). Tests may still
  override via `set_host_approval_gate(ScriptedApprovalGate)`. The gate holds a `Weak<Superbot>`, avoiding a
  reference cycle.
- On `Authorization::RequireApproval`, the gate opens one real card in `Inner.approvals` via
  `Superbot::open_tool_approval`:
  - id = the policy engine `approval_id` (stable, unique vs legacy `ap-N` ids);
  - title = bounded/redacted `确认动作：<tool>`; preview = bounded/redacted tool/risk/scope + redacted argument
    summary (no full args, no credential value);
  - `createdAt` = host `unix_ms`; `expiresAt` = `createdAt + anvil_agent::policy::APPROVAL_TTL_MS`
    (policy ticket TTL, 10 min; asserted in test) via `saturating_add`;
  - `anchorMessageId = null` (no assistant reply exists yet in the tool round; the existing frontend treats
    null as a synthetic card and renders only existing fields `id/title/preview/expiresAt/anchorMessageId/createdAt`);
  - memory-only like legacy pending approvals; never persisted and dropped on restart.
- Existing `superbot_snapshot` exposes the card in `approvals`, so the existing approvals UI and
  `superbot_command {type:'decide', id, approve}` work without new frontend fields.

### 3.2 Waiting / concurrency / lock order

- The waiting worker blocks on a `ToolApprovalState` (`Mutex<ToolApprovalStatus>` + `Condvar`) in
  `tool_backend::SuperbotUiApprovalGate::decide`, polling with bounded 50 ms waits up to the card deadline.
  It never holds `Superbot::inner` while waiting.
- `command_decide` acquires `inner`, removes the card, records history, resolves the shared state and
  releases `inner`; the waiting worker wakes without needing `inner` for its decision. `open`/`expire`/`cancel`
  briefly lock `inner`, then resolve the state; lock order is never `state` → `inner` in the gate.
- `ApprovalOutcome`: `Approved -> AllowOnce`, `Denied(reason) -> Deny(reason)`,
  `Expired -> Expired`, `Cancelled -> Pending`; `Pending` leaves the tool result `approval_required`.
- Cancellation paths: `command_configure enabled:false` (`cancel_all_work`), global `command_stop` (`stop_task(None)`,
  with `agent_cancel` set before waking cards), per-task stop of matching legacy task records, and
  `Superbot::shutdown` all resolve pending tool states with `Cancelled` and wake waiters. `snapshot` expiry
  (`expire_approvals`) and gate deadline (`expire_tool_approval`) resolve with `Expired`; gate also checks
  shutdown/agent-cancel atomics as a fallback. `agent_loop::run_turn` checks shutdown/disabled/user stop after
  tool calls and before the next model call, so a cancellation during a wait ends the turn without another
  model request or side effect.

### 3.3 Decision semantics and legacy compatibility

- Tool-loop approval branch in `command_decide` (distinguished by `ApprovalRecord.tool_approval`):
  - approve -> resolves waiter `Approved`, writes approval history `approved`, no legacy task status change,
    no `executions_in_flight` increment, no legacy `ExecuteJob` queue send; the waiting loop performs
    `PolicyEngine::approve(id, GrantKind::Once, "host-approval")`, re-authorizes the same request (consuming the
    one-shot grant), appends one `approval_decided` event with the grant id, executes the handler once, and
    records the idempotent result.
  - deny -> resolves `Denied("用户拒绝")`, writes history `rejected`, no execution; the loop writes policy deny
    audit, `approval_decided` denied event and a failure `tool_result`.
  - expired -> history `expired`, waiter `Expired`; loop writes policy deny audit + `approval_decided` expired +
    failure `tool_result`. A late decide returns the existing `不存在或已处理` error.
  - History row: `taskId` is the empty string (no legacy task was fabricated), `anchorMessageId` null, preview
    redacted/bounded and persisted in `state.json`; legacy decisions keep their real `taskId`/task transitions.
- Legacy prepared-action approvals keep their exact existing flow (`prepared` job -> `ExecuteJob` ->
  `backend.perform_with_progress`, task `awaiting_approval` -> `running`/`stopped`, host event wake text).
  A tool card never creates a task and never sends a legacy job; `command_decide` on either id only handles
  its own record. Coexistence test proves both cards can be pending together, deciding legacy executes one
  legacy job and leaves the tool card, deciding the tool card runs only through policy and leaves one legacy
  task, ids never collide, and both history rows persist.
- Model cannot self-approve/bypass: `approval.request` still refuses; schema validation rejects extra
  `approval` fields on the synthetic sensitive tool; policy rejects non-`Once` grants for SensitiveWrite;
  untrusted context still requires explicit approval and is audited with `untrustedContext: true`.

## 4. Migration / restart / idempotency / audit / redaction / policy hardening

| Requirement | Code status / test evidence |
|---|---|
| Legacy `state.json` missing fields / old tasks / approvals / operations / messages load & save | Existing `legacy_state_without_timeline_fields_loads_with_empty_anchors_and_zero_time` + `errors_recover...`; new `legacy_state_and_arch_workspace_coexist_across_restart_without_replay` seeds a minimal old-shape state (including old approval history without anchor, `awaiting_approval` legacy task), boots, snapshots, runs legacy `pending` operations and a new tool-loop `workspace.read`, then restarts twice and verifies legacy messages/tasks/pending/goals/approvalHistory and ARCH workspace plan/files/events/audit all persist; no old approval id replay. |
| Legacy operations vs `tool_calls` coexistence / mutual exclusion | New `mixed_tool_calls_and_legacy_operations_response_executes_tool_calls_only`: a response containing both executes only `tool_calls` (legacy `pending` ignored), then a later legacy-only response still executes `pending`; archive-state migration test also runs legacy operations after boot. |
| Unfinished legacy task/agent marked interrupted/failed, never replayed | Existing `restart_marks_unfinished_tasks_failed_and_never_replays_them` + `unfinished_agents_are_marked_interrupted_on_restart_and_never_replayed`; new coexisting/migration test covers legacy `awaiting_approval` task becoming `failed` `interrupted by restart` with no model/backend calls, plus cross workspace persistence. |
| `events.jsonl` / `audit.jsonl` append-only, not deleted/forged by agent/UI | New `workspace_events_and_audit_are_append_only_and_root_files_cannot_be_tampered`: tool-loop attempts `../events.jsonl`, `../audit.jsonl`, `../workspace.json`, `../plan.json`, absolute path, backslash traversal, reserved `CON.txt`, `../audit.jsonl` read, and (Unix) symlinks in `files/` to an outside file and the root audit log; all fail, root files keep their exact bytes/prefix, out-of-root files untouched, root logs not listed. UI command `anvi_ui_command` rejects the same paths (`../events.jsonl`/`../audit.jsonl`/`../workspace.json`/`../plan.json`/backslash/absolute/`CON.txt`) and unsupported actions (`events.delete`, `audit.clear`, `workspace.delete`, `approval.decide`, `credential.submit`) without echoing content or mutating files. Existing `workspace.rs`/`ui.rs` confinement tests remain green. |
| `approval_history` persistence | Existing legacy approve/reject/expiry restart test; new tool approve/deny/expiry/coexist tests verify persisted history (`approved`/`rejected`/`expired`), legacy `taskId`, tool empty `taskId`, redacted preview; after restart pending cards empty and old ids rejected. |
| Pending approvals cleared on restart, never auto-executed | Existing legacy restart test + new `pending_tool_approval_is_dropped_on_restart_without_execution`: a pending tool-loop card copied with `state.json` into a fresh data dir yields empty `approvals`, rejected old id, zero model/backend calls and no side effect. |
| Idempotency key replay returns original result without duplicate side effects | Existing `anvil-agent` policy/contract idempotency tests (`policy.rs::idempotency_cache_prevents_duplicate_execution`, `agent_core_contract.rs::workspace_tool_policy_audit_and_replay_flow`) + existing `agent.spawn` idempotency test; new approval test emits two tool calls with the same `callId` in one turn: only one approval card/request, the second call returns cached success (`replay` audit) without a second execution/handler call. |
| Approval card / history / events / audit / prompt / state / snapshot redaction | New sensitive tool tests place synthetic sentinels in both a secret-named argument key and free-text `note`; assertions cover pending card title/preview/history (pending snapshot), history, `state.json`, `events.jsonl`, `audit.jsonl`, prompts/system text, backend logs and the settled snapshot. Existing legacy approval history preview redaction and `anvi_ui_snapshot` sentinel/thinking tests remain green. |
| Untrusted page text grants nothing; SensitiveWrite still explicit; Write grant scope exact | New `policy_scopes_are_exact_and_untrusted_context_never_bypasses_approval`: exact browser scope Write executes under host grant, wrong scopes (`browser:other-session`, suffix-extra, `workspace:other`, `browser:`) require approval, Read auto-allows, untrusted Write requires approval, SensitiveWrite never accepts Session/Time grants and consumes Once exactly once. Approval test starts with a fake `browser.observe` untrusted result before the synthetic SensitiveWrite and asserts `require_approval` with `untrustedContext: true`. Existing browser `gate.rs`/runtime/operator tests keep their exact-scope and one-shot behavior. |
| Inline credential / credential modal only host encrypted store; `anvi_ui_command` whitelist | Existing `credential_tests` (inline sanitized model context, encrypted store, no plaintext in state/logs/snapshot), existing `anvi::ui::tests` whitelist/static-error tests, plus the new UI action/path assertions above; no new code path was added for credentials. |
| Workspace path confinement `..` / absolute / symlink / Windows reserved | Existing `anvil-agent` workspace tests + `anvi::ui` tests; new tool-loop + UI root-tamper/symlink/reserved test above; all passed on macOS arm64. |

## 5. Verification (actual commands & results)

Environment: macOS arm64, pinned Rust 1.95.0, offline, `RUSTUP_AUTO_INSTALL=0`,
`CARGO_TARGET_DIR=/Volumes/work/anvil-target-hardening` (dedicated target dir outside the worktree). Ignored
local build placeholders `frontend/dist/`, `vendor/onnxruntime/lib/libonnxruntime.dylib`,
`src-tauri/bundle-runtime/` were present and are not committed.

| Command | Exit | Result |
|---|---|---|
| `cargo check --locked --offline -p anvil --lib` | 0 | compiles; no new warnings in changed files (only pre-existing unrelated warnings) |
| `cargo test --locked --offline -p anvil --lib 'superbot::agent_loop_tests::sensitive_tool_approval' -- --test-threads=1` | 0 | **3 passed, 0 failed** |
| `cargo test --locked --offline -p anvil --lib 'superbot::agent_loop_tests::' -- --test-threads=1` | 0 | **30 passed, 0 failed** (22 existing + 8 new) |
| `cargo test --locked --offline -p anvil --lib 'superbot::agent_loop_tests::'` (default parallel threads, 5 repeated runs) | 0 | **5/5 runs passed, 30 passed each** |
| `cargo test --locked --offline -p anvil --lib 'superbot::approval_history_tests::' -- --test-threads=1` | 0 | **4 passed, 0 failed** (3 existing + 1 new) |
| `cargo test --locked --offline -p anvil --lib 'superbot::approval_history_tests::'` (parallel, 5 repeated runs) | 0 | **5/5 runs passed, 4 passed each** |
| `cargo test --locked --offline -p anvil --lib 'anvi::runtime_tests::tool_backend_operator_send_maps_auth_decision_and_missing_auth_is_visible' -- --test-threads=1` (25 repeated runs) | 0 | **25/25 passed** |
| `cargo test --locked --offline -p anvil --lib 'anvi::'` (default threads, 10 repeated runs) | 0 | **10/10 runs passed, 43 passed each** |
| `cargo test --locked --offline -p anvil --lib 'superbot::'` | 0 | **415 passed, 0 failed, 17 ignored** |
| `cargo test --locked --offline --workspace --no-fail-fast` | 0 | **37 test targets, 1696 passed, 0 failed, 52 ignored** (anvil lib **896 passed / 24 ignored**, host_contract 34, anvil-agent 85 unit + 5 contract, anvil-browser-session 10+11+6+9+9, anvil-session 359 + integration, doc-tests 0) |
| `git diff --check` | 0 | clean |

Counts: **9 new tests** added (8 in `superbot::agent_loop_tests`, 1 in `superbot::approval_history_tests`);
the flaky runtime test was rewritten in place without weakening assertions.

## 6. Limitations / explicit non-scope (honest)

- **`agent.spawn role=worker` remains read-only native reviewer**: no Anvi-workspace-only filesystem write
  sandbox exists yet; worker role reports `writesEnabled:false` and writes stay on the main Agent's
  `workspace.write`.
- **Real Pi native child dispatch / live scheduler tick / real desktop E2E were not run** in this task; the
  coordinator will run real desktop + real local model + local synthetic-site acceptance separately. No GUI,
  `agent-desktop`, real app bundle, real site/account/credential, meeting or microphone was touched.
- **Windows 10 22H2 (`win-x64`) and Linux were not validated**; tests ran on macOS arm64 with the pinned
  Rust toolchain. Windows-reserved path rejection is covered by platform-independent path validation tests.
- **Idempotency persistence boundary**: `TurnPolicy` is per user turn with an in-memory policy engine; the
  same `callId` replay within a turn returns the cached result and is audited (`replay`), but the idempotency
  cache is not persisted across turns/restarts (pre-existing ARCH-04 boundary; no unfinished task/agent is
  auto-replayed on restart). `approval_history`, `events.jsonl` and `audit.jsonl` are persisted.
- **Tool-loop approval cards have no legacy task/job**: `approvalHistory.taskId` is `""` and
  `anchorMessageId` is `null` for these rows; the existing UI accepts those fields and renders the card in
  the approvals tab (and synthetic timeline placement while pending). No new frontend fields or commands were
  added.
- **Pending approvals are memory-only**: pending tool-loop cards (like legacy approvals) are dropped on
  restart and never executed; expiry TTL for tool cards equals the policy ticket TTL (10 min), while legacy
  prepared-action cards retain their existing 5-min host expiry. Expiry tests use a `#[cfg(test)]` shortened
  gate TTL; production uses the policy TTL (asserted in the approve test).
- **Cancellation semantics**: disable/global stop/shutdown while waiting returns `Pending` from the gate (no
  execution, card cleared; the loop then returns at its shutdown/disabled/stop check). A global stop appends
  the existing `用户已停止本轮工具循环` system line; disable/shutdown return quietly. The `Expired` outcome
  writes a policy deny audit entry and an `approval_decided` expired event.
- **Synthetic test tool**: `test.sensitive_write` exists only under `#[cfg(test)]` with a workspace counter
  handler; no production sensitive tool was added and no builtin risk class changed.
- **No real credential/UI card acceptance**: all new approval/redaction/migration checks use temp dirs,
  scripted reasoners and synthetic sentinels; real desktop verification, real trusted-UI rendering and real
  credential modal behavior remain for the unified coordinator E2E.
- No merge/push/tag; no repo-wide formatter was run.
