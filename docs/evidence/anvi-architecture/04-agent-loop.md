# ANVI-ARCH-04 — Anvi main agent tool loop, workspace/plan tools and browser backend seam

- Date: 2026-12-28
- Task: ANVI-ARCH-04 (plan: `docs/superpowers/plans/2026-12-28-anvi-collaborative-agent-plan.md`)
- Spec: `docs/superpowers/specs/2026-12-28-anvi-collaborative-agent-architecture.md`
- Worktree: `/Volumes/work/anvil-wt/anvi-agent-loop`, branch `feature/anvi-agent-loop`, base commit `232a285`
- Scope: `src-tauri/Cargo.toml` (adds `anvil-agent` path dep), `Cargo.lock` (one dependency line),
  `src-tauri/src/superbot/mod.rs`, `src-tauri/src/superbot/pi.rs`, new
  `src-tauri/src/superbot/{agent_loop,work_tools,tool_backend,agent_loop_tests}.rs`,
  `src-tauri/src/superbot/prompt_tests.rs`, this evidence file.
  No edits to `src-tauri/src/anvi/**`, `src-tauri/src/browser.rs`, `src-tauri/src/superbot/browser/**`,
  `src-tauri/src/lib.rs`, `src-tauri/src/desktop.rs`, or `frontend/**`.
  No GUI/agent-desktop/real-site/credential/meeting/mic checks were run; all tests use fake
  backends, scripted reasoners, scripted approval gates and temporary data directories.
- Commit: `[ANVI-ARCH-04] Add Anvi main agent tool loop and workspace tools` (hash recorded by coordinator/review;
  this file is committed with it).

## Deliverables / file map

| File | Purpose |
|---|---|
| `src-tauri/Cargo.toml` | Adds `anvil-agent = { path = "../crates/anvil-agent" }` only. |
| `Cargo.lock` | Adds `anvil-agent` to the `anvil` package dependency list (package entry already existed from ARCH-01). |
| `src-tauri/src/superbot/pi.rs` | `ToolCallRequested`, `Plan.tool_calls`, strict optional `tool_calls` envelope validation/parsing, `PLAN_RETRY_REMINDER` and `SYSTEM_PROMPT` tool-loop guidance, envelope tests. |
| `src-tauri/src/superbot/agent_loop.rs` | `AgentRuntime` (lazy registry + `WorkspaceStore`), `TurnPolicy` (`InMemoryPolicyEngine` + `WorkspaceAuditLog`), bounded model/tool loop, per-call timeout wrapper, events/audit/approval handling, transcript composition, snapshot workspace summary, prompt workspace section + dynamic tool catalog. |
| `src-tauri/src/superbot/work_tools.rs` | Host handlers for `workspace.*`, `plan.*`, `task.*`, `memory.search`, `ask_user`, `approval.request` guidance and explicit Phase-3 unavailable errors; bounded/redacted JSON helpers. |
| `src-tauri/src/superbot/tool_backend.rs` | `BrowserToolBackend` trait seam, fail-closed `UnavailableBrowserToolBackend`, `HostApprovalGate` seam, `PendingHostApprovalGate`, test `ScriptedApprovalGate`. |
| `src-tauri/src/superbot/mod.rs` | Wires submodules, adds `Superbot` runtime/seam fields + setters/getters, additive `workspace` snapshot field, prompt sections, global stop cancellation, delegates `run_turn` to `agent_loop::run_turn`; existing legacy operations path unchanged. |
| `src-tauri/src/superbot/agent_loop_tests.rs` | 13 isolated integration-style tests of the loop, tools, browser seam, policy/audit, caps and stop paths. |
| `src-tauri/src/superbot/prompt_tests.rs` | Updated prompt assertions for tool-loop guidance, workspace/tool sections. |
| `docs/evidence/anvi-architecture/04-agent-loop.md` | This evidence file. |

## 1. Tool-call envelope (`superbot/pi.rs`)

- Model output remains a single JSON object; `tool_calls` is optional (missing/null = `[]`).
- Accepted shape: `{"reply":"...","tool_calls":[{"name":"...","arguments":{...},"callId":"..."}],"operations":[...]}`.
- Limits: `MAX_TOOL_CALLS = 8` per response (`MAX_OPERATIONS = 8` unchanged).
- Entry validation is strict: object only with keys `name`/`arguments`/`callId`; `name` must pass
  `anvil_agent::tools::validate_tool_name` syntax; `arguments` must be a JSON object; optional `callId`
  must be a trimmed non-empty string ≤ 128 bytes with no control characters. Missing `arguments`,
  non-object arguments, unknown entry keys, extra top-level non-array `tool_calls`, > 8 entries or malformed
  entries fail `plan_envelope_valid` and go through the existing single retry path with the updated
  `PLAN_RETRY_REMINDER` (mentions `tool_calls`).
- Legacy `{"reply","operations"}` (no `tool_calls`) still validates and reaches the existing
  `apply_plan_text`/`apply_operations` path unchanged; legacy invalid-operation leniency is unchanged.
- Syntactically valid but unregistered tool names and schema-invalid arguments pass the envelope and become
  structured `tool_result` failures for the model to replan (not a retry).
- `Plan` gained `tool_calls: Vec<ToolCallRequested>`; `parse_tool_calls` is the loop helper.
- `SYSTEM_PROMPT` explains: tool_calls loop format, available tool catalog section, real results, no
  fabricated names/results, bounded 16 model calls / 32 tool calls, sensitive approval is host-managed,
  untrusted fencing, first-wave vs Phase-3 availability, and "do not mix tool_calls and operations in one
  response". `TASK_PROMPT_GUIDANCE` gained the matching tool-loop paragraph.

## 2. Main agent loop (`agent_loop.rs`)

- Entry: `Superbot::run_turn` still calls `maybe_auto_compact` + `build_prompt_and_images`, then delegates to
  `agent_loop::run_turn(superbot, prompt, images, at)`.
- Initial model call + single envelope retry behavior is preserved exactly (first invalid envelope retries
  once with `prompt + PLAN_RETRY_REMINDER`, same system prompt/attachments; second invalid calls
  `apply_plan_text` for the existing single system error). Retries count as model iterations.
- Sequential tool execution per response; each call is validated by
  `ToolRegistry::with_builtin_catalog()` + `ToolRegistry::validate_call`, authorized by `TurnPolicy`, executed
  by a host handler, cached in the policy idempotency result, and appended to the workspace event log.
- Real results are fed back in the next `ReasonRequest` as `original prompt + 【工具调用与结果】`: each entry
  contains call name/callId/redacted argument summary, bounded success/failure/approval-pending summary and
  bounded output preview (`MAX_TOOL_RESULT_OUTPUT_CHARS = 3_000`); untrusted browser output is wrapped in
  `<untrusted-content>…</untrusted-content>` with an explicit data-not-instructions note. The transcript is
  bounded to `MAX_TOOL_TRANSCRIPT_CHARS = 20_000` (newest entries kept, older omitted note), and the whole
  prompt to `MAX_TOOL_PROMPT_CHARS = 44_000` (below Pi's 48k truncation so newest results survive).
- Intermediate `reply` on a response that still has `tool_calls` is not appended; only a response without
  `tool_calls` reaches `apply_plan_text`, so the final assistant reply/operations are model-generated through
  the existing path. No hardcoded replies.
- Bounds: `MAX_AGENT_ITERATIONS = 16` model calls per user turn, `MAX_TOOL_CALLS_PER_TURN = 32` total tool
  calls, 8 calls per response from the envelope parser. Exceeding a bound stops the loop and appends one
  system message (per existing style); remaining scripted calls are not executed.
- Stop checks between every step/call: `shutdown`, `config.enabled == false`, and `agent_cancel` (set by a
  global user stop `{"type":"stop"}` without `taskId`; cleared at the start of each turn). Shutdown/disabled
  return quietly; user stop appends `superbot: 用户已停止本轮工具循环`.
- Per-call timeout: browser and `memory.search` handlers are invoked through
  `call_with_timeout(TOOL_CALL_TIMEOUT_MS = 65_000, …)` on a detached worker thread with a channel
  `recv_timeout`; a stuck backend yields a structured timeout `tool_result` instead of blocking the
  coordinator worker. Workspace/plan handlers are local, path-confined and size-bounded by
  `anvil_agent::WorkspaceStore`, so they run directly; their outputs are additionally bounded to 8 000 bytes.
  Command output truncation/redaction (`bounded_json`, `summarize_value`) and failure summaries are bounded.
- Every model/handler error path ends as a system message or structured `tool_result`; the worker never
  panics or blocks indefinitely on tool input.

## 3. Workspace runtime and tool handlers

- `AgentRuntime` is initialized lazily on the first tool call at `<dataDir>/anvi/workspaces/workspace-default`
  via `WorkspaceStore::open(dataDir, "workspace-default")`; on restart, `initial_runtime` eagerly opens an
  existing workspace directory so snapshots show persisted plan/files without creating directories on a
  fresh install. A registry failure logs and falls back to an empty registry; a workspace failure logs
  `superbot: anvi workspace unavailable: <code> (<detail>)` and keeps `workspace: None`, so legacy
  operations continue and workspace tools return a structured `工作区不可用` error.
- `workspace.read` / `workspace.write` / `workspace.list`: confined `WorkspaceStore` calls (path traversal,
  symlink, reserved-name and size checks from ARCH-01); read output bounded to 8 000 bytes; write appends a
  `workspace_change` event with path/bytes/chars; list returns bounded JSON files.
- `plan.get` / `plan.update`: persistent `plan.json` load/save through `WorkspaceStore::load_plan` /
  `update_plan`; `plan.update` accepts `goal`, `status` (`active|done|blocked|paused`) and `steps`
  (`id/title` required, `status` `todo|doing|done|blocked|skipped`, `note` bounded), validates through
  `Plan::validate`/`save_plan`, updates timestamps so step `updatedAt <= plan.updatedAt`, and appends a
  `plan_updated` event; result summary includes status/progress.
- `task.get` / `task.list`: read the live coordinator state via the parent module; return safe public fields
  only — bounded recent tasks (≤ 20), current approvals without prepared tokens/tokens (id/title/preview/
  expiresAt/createdAt), goals and pending decisions. `task.get` searches task → approval → goal → pending
  and returns a structured not-found error.
- `memory.search`: read-only call to the existing `Backend::context(query)`; result is passed through
  `anvil_agent::redact::redact_value` and bounded to 4 000 bytes; optional `limit` truncates `memories`;
  never writes memory.
- `ask_user`: creates a real coordinator `Pending` card through `add_pending` with the question as
  title/background, provided `choices` (≤ 12) or default `["继续"]`, `next = "等待用户回复"`, and returns
  `{"status":"pending_question","pendingId":...,"question":...,"options":[...]}` as the tool result.
- `approval.request`: read-risk policy allow then handler returns a structured refusal explaining approvals
  are host-managed and the model cannot self-approve/mint tickets.
- `agent.*` and `schedule.*` (Phase 3/5): validated and audited as host capability denies, then return a
  structured "尚未接入…没有执行任何副作用" tool error; no fake success.
- Additive snapshot field `workspace`: `{initialized, id, title, status, files(≤50), fileCount, plan{id,goal,
  status,progress,stepCount,steps(≤20)}, latestEventSeq}` or `{initialized:false,id,error?}`; existing
  snapshot keys are unchanged and the existing frontend ignores unknown fields.
- Prompt adds `【工作区与计划】` (bounded ≤ 1 600 chars, says `尚未初始化` when fresh) and `【Anvi 工具】`
  built dynamically from the live registry catalog (fallback `builtin_specs()` before initialization):
  tool name, property names with `*` on required fields, sensitive marker on `browser.act`, and 44-char
  description; bounded ≤ 2 400 chars.

## 4. Browser backend seam for ARCH-03/ARCH-07

In `src-tauri/src/superbot/tool_backend.rs`:

```rust
pub(crate) trait BrowserToolBackend: Send + Sync {
    fn open(&self, args: &Value) -> Result<Value, String>;           // browser.open
    fn observe(&self, args: &Value) -> Result<Value, String>;        // browser.observe
    fn act(&self, args: &Value) -> Result<Value, String>;            // browser.act
    fn operator_start(&self, args: &Value) -> Result<Value, String>; // browser.operator.start
    fn operator_send(&self, args: &Value) -> Result<Value, String>;  // browser.operator.send
    fn operator_wait(&self, args: &Value) -> Result<Value, String>;  // browser.operator.wait
    fn operator_stop(&self, args: &Value) -> Result<Value, String>;  // browser.operator.stop
}
```

- `args` is the already schema-validated tool arguments object (`anvil_agent::builtin_specs`:
  url/sessionId/goal/instruction/messageId/afterSeq/timeoutMs/action/ref/text/reason etc.); return a
  bounded JSON value (redacted/bounded again by the host, output preview 8 000 bytes in prompt, event summary
  only) or an error string. Never return credential values or raw AX dumps.
- Default registration is `UnavailableBrowserToolBackend`, whose error is
  `浏览器工具后端尚未接入：<tool> 没有可用的 BrowserToolBackend 实现（ARCH-03/07 负责注册）`.
- Connection points on `Superbot` (ARCH-03/07 are in the same crate; `host.rs::start` has the
  `Arc<Superbot>`):
  - `Superbot::set_browser_tool_backend(&self, Arc<dyn BrowserToolBackend>)`
  - `Superbot::set_host_approval_gate(&self, Arc<dyn HostApprovalGate>)`
  - getters `browser_tool_backend()` / `host_approval_gate()` used by the loop.
- Browser tool results are marked untrusted: prompt output is fenced with `<untrusted-content>`, tool_result
  events carry `untrusted: true`, and `untrusted_seen` marks subsequent `SensitiveWrite` policy requests with
  `untrustedContext: true`.
- Legacy `operations.browser` continues to use `Backend::browser_run` / existing browser path unchanged.
  ARCH-03 will later replace/adapt that path through the browser session runtime; this task does not depend
  on `src-tauri/src/anvi/**`.

## 5. Policy / approval / audit

- `TurnPolicy` is created lazily on the worker thread for each user turn with `InMemoryPolicyEngine` +
  `WorkspaceAuditLog::new(<workspace>/audit.jsonl)` (or `InMemoryAuditLog` when no workspace is available).
  It lives on the worker thread because `anvil_agent::policy::AuditLog` is not `Send`; no unsafe is used.
- Host-issued `GrantKind::Session` grants (grantedBy `host`) cover two exact write scopes:
  `workspace:workspace-default` (`workspace.write`, `plan.update` local sandbox writes) and
  `browser:workspace-default` (`browser.open`/`browser.operator.start|send|stop` host-delegated navigation and
  operator control). Read tools are auto-allowed by `PolicyEngine`. `browser.act` is `sensitive_write` and
  never has a standing grant: policy returns `RequireApproval`.
- Pending approval flow: the host calls `HostApprovalGate::decide(&PolicyRequest, approval_id)`.
  `PendingHostApprovalGate` (default) returns `ApprovalOutcome::Pending`; the loop returns
  `ToolResult::approval_required` with the ticket summary and appends a `tool_result` event — no execution.
  `AllowOnce` calls `PolicyEngine::approve(..., GrantKind::Once, "host-approval")`, appends
  `approval_decided`, re-authorizes the same request (consuming the one-shot grant — a second sensitive call
  requires new approval), then executes. `Deny(reason)` calls `PolicyEngine::deny(..., "host-approval", …)`,
  appends `approval_decided` denied and returns a failure `tool_result` without calling the backend.
- Audit: every call goes through `PolicyEngine::authorize`, producing an `AuditEntry` in `audit.jsonl`
  (`read allowed`, `allowed by grant`, `require_approval`, `deny`, or `replay`). Unknown tools, invalid
  tool-call validation and unwired Phase-3 tools append manual `AuditDecision::Deny` entries. Argument
  summaries are built by `args_summary_redacted` before policy/audit/events/prompts: sensitive keys become
  `[redacted]` and free-text payload keys (`content`, `message`, `instruction`, `question`, `text`, `prompt`,
  `note`, `background`, `description`) become `<N 字符>` so pasted secrets never land in audit/events; other
  strings are trimmed to 128 chars and serialized ≤ 1 024 bytes. Policy idempotency key is `turnId:callId`
  (synthetic host callId when omitted), so replay within a turn returns the cached summary without re-running.
- Events appended to `<workspace>/events.jsonl` (bounded/payload-redacted by `anvil-agent`):
  `tool_call` (callId/name/risk/scope/argsSummary/untrustedContext), `tool_result`
  (callId/name/ok/approvalRequired/summary/error; no raw output content), `workspace_change` on writes,
  `plan_updated` on plan saves, `approval_requested`/`approval_decided` from host decisions. Existing
  timeline/UI messages are untouched; tool events stay in the workspace event log.
- Models cannot self-approve: `approval.request` handler refuses; policy ticket approval requires the
  injected host gate (`host-approval`, rejected by `PolicyEngine` for `anvi`); sensitive writes require
  `GrantKind::Once`.

## Tests added / updated

- `superbot/agent_loop_tests.rs` — **13 tests** (all isolated temp dirs + fakes):
  1. `workspace_and_plan_tool_loop_persists_events_audit_and_restart_summary` — multi-step workspace.write/
     list/plan.update tool loop, next prompt carries real results, files/plan/events/audit persisted, host
     grant audit, final assistant reply, restart snapshot shows persisted workspace/plan.
  2. `browser_tools_route_through_fake_backend_and_fence_untrusted_output` — fake `BrowserToolBackend`
     receives open/observe/operator.start/send/wait/stop args in order, results reach next prompt, untrusted
     observe/wait output fenced, audit/event entries written.
  3. `missing_browser_backend_returns_structured_error_and_model_replans` — default unavailable backend gives
     structured tool error; model replans and final reply is applied.
  4. `browser_act_requires_explicit_one_shot_approval_and_deny_is_audited` — scripted gate AllowOnce executes
     exactly one `browser.act`; second call in same turn stays `approval_required`; separate Deny run never
     calls backend and writes deny audit/approval_decided event.
  5. `invalid_tool_unknown_args_and_unwired_tools_become_tool_results` — unknown tool, path traversal write,
     schema-invalid browser.observe args, schedule.list and agent.spawn all become failure tool results; next
     prompt carries real errors; no escaped file; audit deny entries for unwired/unknown tools.
  6. `task_memory_and_ask_user_tools_use_real_host_state` — memory.search calls host `Backend::context`
     redacted/bounded, task.list returns public snapshot JSON, ask_user creates a real pending card with
     choices/next and returns its id.
  7. `workspace_tool_arguments_and_content_never_leak_into_events_or_audit` — file content containing a
     secret sentinel is writable but never appears in `events.jsonl`/`audit.jsonl`; audit args summary shows
     character count instead of content.
  8. `malformed_tool_calls_envelope_uses_single_retry_then_executes` — missing arguments triggers exactly one
     retry with `PLAN_RETRY_REMINDER`, then valid tool_calls execute and restart-free final reply applies.
  9. `tool_loop_respects_iteration_and_total_tool_call_caps` — scripted infinite loops stop at 16 model calls
     and 32 total tool calls with one system cap message; events count confirms.
  10. `disabled_shutdown_and_user_stop_cancel_tool_execution` — blocked reasoner in flight: configure
      `enabled:false` and shutdown flag stop quietly with no workspace/tool side effects; global user stop
      sets cancel and appends the system stop line without executing tools.
  11. `tool_call_timeout_is_enforced_by_the_host_wrapper` — slow closure returns timeout error well before its
      sleep completes.
  12. `workspace_failure_logs_and_legacy_operations_still_work` — `anvi` blocked by a regular file makes
      workspace open fail; host logs the failure, workspace tool returns `工作区不可用`, legacy `pending`
      operation still executes and snapshot shows `initialized:false` with error.
  13. `task_get_returns_public_task_record_and_missing_id_error` — missing id structured error and
      `approval.request` refuses self-approval while audit still records both calls.
- `superbot/pi.rs` — **3 new envelope tests** (7 total in module):
  `tool_calls_envelope_accepts_valid_mixed_and_legacy_shapes`,
  `tool_calls_envelope_rejects_malformed_entries_and_bounds`,
  `retry_reminder_mentions_tool_calls_envelope` (also asserts `SYSTEM_PROMPT` mentions `tool_calls` and
  `【Anvi 工具】`).
- `superbot/prompt_tests.rs` — updated assertions for new system/guidance phrases and `【工作区与计划】`/
  `【Anvi 工具】` tool catalog entries in the empty-state prompt; existing 9 tests still pass.

Total new tests: **16** (13 loop tests + 3 envelope tests); existing test counts unchanged elsewhere
(833 anvil lib tests total, 24 ignored real-model/live suites).

## Verification (actual commands & results)

Environment: macOS arm64 (`Darwin 24.4.0`), Rust 1.95.0 (`rust-toolchain.toml` pinned), offline,
`CARGO_TARGET_DIR=/tmp/anvil-target` to avoid the repo's Windows `D:/anvil-target` target-dir.
The Tauri build script checks packaging resources that only exist in a staged desktop checkout; for this
macOS validation I created ignored, untracked placeholders `frontend/dist/` (empty dir) and
`vendor/onnxruntime/lib/libonnxruntime.dylib` (empty file). Neither is in the commit or `git status`.

| Command | Exit | Result |
|---|---|---|
| `CARGO_TARGET_DIR=/tmp/anvil-target cargo check --offline -p anvil` | 0 | compiled after updating `Cargo.lock` |
| `CARGO_TARGET_DIR=/tmp/anvil-target cargo test --locked --offline -p anvil --lib superbot::agent_loop_tests -- --test-threads=1` | 0 | **13 passed, 0 failed** |
| `CARGO_TARGET_DIR=/tmp/anvil-target cargo test --locked --offline -p anvil --lib superbot::pi::tests -- --test-threads=1` | 0 | **7 passed, 0 failed** (4 old + 3 new) |
| `CARGO_TARGET_DIR=/tmp/anvil-target cargo test --locked --offline -p anvil --lib superbot::prompt_tests -- --test-threads=1` | 0 | **9 passed, 0 failed** |
| `CARGO_TARGET_DIR=/tmp/anvil-target cargo test --locked --offline -p anvil --lib superbot::` | 0 | **371 passed, 0 failed, 17 ignored** (real-model tests ignored: require local magpie `deepseek-v4.1-flash` + staged bundle) |
| `CARGO_TARGET_DIR=/tmp/anvil-target cargo test --locked --offline --workspace` | 0 | all workspace test targets passed: `anvil` lib **809 passed / 24 ignored** (plus main 0, integration 6+34), `anvil-agent` 85+5, `anvil-browser-session` 10 unit + 11+6+9+9 integration, `anvil-catalog` 126+1+42+1+3, `anvil-devtools` 55+12, `anvil-paths` 0, `anvil-session` 359+24 (23/1/1/1/1 ignored live suites) |
| `git diff --check` | 0 | clean (no whitespace errors) |

`cargo check --offline -p anvil` produced pre-existing repository warnings; no new compile errors. A few
expected dead-code warnings remain in non-test lib builds for seam items used only by tests/future adapters
(`set_browser_tool_backend`, `set_host_approval_gate`, `ApprovalOutcome::AllowOnce/Deny`, `Plan.tool_calls`
read by tests); none affect behavior.

## Limitations / explicit non-scope

- **Real browser runtime not wired yet**: default `UnavailableBrowserToolBackend` returns structured errors.
  ARCH-03 must implement `BrowserToolBackend` over the persistent browser session/AX observation/operator bus
  and register it with `Superbot::set_browser_tool_backend`; ARCH-07 wires the trusted approval UI via
  `Superbot::set_host_approval_gate`. `browser.act` remains `approval_required` under the default gate;
  credential injection/no-reprompt and operator long-poll are backend responsibilities.
- **Phase 3/5 tools not wired**: `agent.spawn/send/wait/stop` and `schedule.create/list/cancel` are registered
  specs but return explicit unavailable errors and host-denied audits. Skills/schedules/multi-agent bus remain
  for ARCH-05.
- **Policy/audit scope per turn**: `TurnPolicy` is per-user-turn; session grants, approval tickets,
  idempotency results and pending approvals live in memory for that turn. `audit.jsonl` and `events.jsonl`
  persist across turns/restarts, but pending approval tickets and idempotency replay across restarts are not
  persisted (ARCH-07 hardening). Only untrusted-after-browser taint is applied to `SensitiveWrite` policy
  requests in Phase 2; browser outputs are fenced in the prompt and flagged untrusted in events. Full
  tainted-egress/approval UI coverage is ARCH-07.
- **Intermediate legacy operations**: a response containing `tool_calls` does not execute `operations` in the
  same response; the system prompt explicitly tells the model not to mix them, and legacy responses without
  `tool_calls` keep their exact existing path. This avoids partial/ambiguous execution ordering in Phase 2.
- **Tool timeout semantics**: browser/memory calls run on a detached timeout worker; on timeout the loop
  returns a structured timeout result but the detached backend thread is not force-killed. Browsers/backends
  must honor their own bounded timeouts (ARCH-03); workspace/plan local bounded operations run synchronously.
- **`ask_user`**: uses the existing coordinator pending card (`Pending` with options/next) rather than a new
  dedicated question UI; ARCH-06 will present the collaborative event/approval timeline. Default choices are
  `["继续"]` when the model supplies none.
- **Real-model / desktop E2E**: not run here per red lines (no GUI, agent-desktop, real sites, credentials,
  meetings or mic). Local real-model tests remain ignored/require the staged local magpie bundle; desktop
  synthetic-site and ordinary-Agent regression acceptance is ARCH-03/07 with coordinator desktop validation.
- **Audit result summaries**: `PolicyEngine::authorize` writes decision/args summaries to `audit.jsonl`; the
  actual bounded tool result is recorded in the `tool_result` event and idempotency cache, not overwritten
  into the audit entry (the engine's audit API is append-only). ARCH-07 can add result-audit integration if
  required.
- **URL/text redaction**: free-text argument keys are replaced by character counts; URLs are truncated but
  embedded query secrets are not parsed/redacted. Credential values are never supplied to the model/loop by
  host design, and credential broker/adapter work remains ARCH-03/07.
- **macOS resource placeholders**: `cargo test` for the desktop package needed ignored local placeholder
  files (`frontend/dist/` and `vendor/onnxruntime/lib/libonnxruntime.dylib`) to satisfy Tauri build-script
  resource checks; they are untracked and not part of this change. Windows/staged checkouts have real
  resources.
