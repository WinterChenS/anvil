# ANVI-ARCH-01 — `crates/anvil-agent` core evidence

- Date: 2026-12-28
- Task: ANVI-ARCH-01 (plan: `docs/superpowers/plans/2026-12-28-anvi-collaborative-agent-plan.md`)
- Spec: `docs/superpowers/specs/2026-12-28-anvi-collaborative-agent-architecture.md`
- Worktree: `/Volumes/work/anvil-wt/anvi-agent-core`, branch `feature/anvi-agent-core`, base commit `8eb0893`
- Scope: new crate `crates/anvil-agent`, root `Cargo.toml` member line, `Cargo.lock` entry, this evidence file.
  No edits to `src-tauri/**`, `frontend/**`, or existing crates. No GUI, real sites, credentials, meetings, mic, or user data.
- Commit: `[ANVI-ARCH-01] Add persistent workspace, event bus, policy, tools core` (hash recorded by coordinator/review; this file is committed with it).

## Deliverables / file map

| File | Purpose |
|---|---|
| `crates/anvil-agent/Cargo.toml` | Library package `anvil-agent`; only workspace-existing deps `serde` (derive) + `serde_json`; no chrono/uuid/new external crates. |
| `src/lib.rs` | Public module map and re-exports for ARCH-03/04 adapters. |
| `src/error.rs` | `Error` (`Io/NotFound/Invalid/Rejected/Bounded`), stable `code()`, wire shape. |
| `src/clock.rs` | `Clock`, `SystemClock`, `ManualClock`, `next_id` (std counters + time + pid; no uuid/chrono). |
| `src/redact.rs` | UTF-8 truncation, control stripping, secret-key redaction, thinking-key omission, bounded serialized summaries, untrusted fencing (`<untrusted-content>`). |
| `src/file_util.rs` | Internal bounded reads/tail reads, JSONL append, atomic write (temp + fsync + rename). |
| `src/events.rs` | `AgentId`, `EventKind` (18 shared kinds), `AgentEvent`, `EventDraft`, `EventLog` (JSONL append, cursor paging, bounded retention/load, self-compaction), payload normalization/redaction. |
| `src/workspace.rs` | `WorkspaceId`, `WorkspaceSnapshot`, `WorkspaceBrowserBinding`, `WorkspaceStatus`, `WorkspaceStore` (`<dataDir>/anvi/workspaces/<id>/`). |
| `src/messages.rs` | `AgentId`-addressed `AgentMessage`, `MessageDraft`, `MessageKind`, `MessageBus` (inbox/outbox, broadcast, cursors, pure polling `wait_for_message`). |
| `src/plan.rs` | `Plan`, `PlanStep`, `PlanStatus`, `StepStatus`, `PlanProgress`, `TaskRecord`, `TaskStatus`, `TaskList`, `plan_updated_event` / `task_status_event` helpers. |
| `src/policy.rs` | `RiskClass`, `PolicyRequest`, `PolicyDecision`, `Authorization`, `ApprovalTicket`, `Grant`, `GrantKind`, `IdempotentRecord`, `AuditEntry`, `AuditDecision`, `AuditLog`, `InMemoryAuditLog`, `WorkspaceAuditLog`, `PolicyEngine`, `InMemoryPolicyEngine`. |
| `src/credentials.rs` | `CredentialState`, `CredentialStatus`, `CredentialFieldMeta`, `SecretString` (Debug redacted, no Serialize), `CredentialSecrets` (no Serialize, Debug keys only), `FillOutcome`, `CredentialBroker`, `InMemoryCredentialBroker`, origin normalization. |
| `src/tools.rs` | `ToolRisk = RiskClass`, `ToolSpec`, `ToolCall`, `ToolResult`, `ToolRegistry`, built-in catalog (`BUILTIN_TOOL_NAMES`, `builtin_specs`), JSON-schema-subset `validate_arguments`. |
| `src/protocol.rs` | Generic `UserQuestion`, `ApprovalDecision`, `WakeReason`, `ToolCallRequest` alias; re-exports `AgentMessage`/`MessageKind`/`ToolCall`. |
| `src/test_support.rs` | `#[cfg(test)]` temp-dir guard under `std::env::temp_dir()` with pid/time/serial. |
| `tests/agent_core_contract.rs` | 5 cross-module contract tests (workspace+tool+policy+audit+replay, restart recovery, credential leak invariants, bus+events, catalog/policy alignment). |
| Root `Cargo.toml` | Added `"crates/anvil-agent"` to `workspace.members` (single line). |
| `Cargo.lock` | Added `anvil-agent` package entry (serde/serde_json already locked). |

## Public API downstream adapters should use

- **Workspace**: `WorkspaceStore::open(data_dir, "workspace-default")` or `open_with_clock(data_dir, id, clock)`;
  `snapshot()`, `set_title`, `record_browser_visit(url,title)`, `bind_browser_session`, `set_memory_file`, `set_status`,
  `read_file`, `write_file`, `delete_file`, `list_files`, `append_event`, `events_since(after_seq, limit)`,
  `latest_event_seq`, `event_log()`, `load_plan`, `save_plan`/`update_plan`, `load_tasks`, `save_tasks`,
  `audit_log_path()`, `root()`, `id()`. Path helpers: `validate_relative_path`, `normalize_relative_path`.
- **Events**: `EventDraft::new(kind, agent, payload)` plus `.with_task_id/.with_session_id/.untrusted`;
  `EventLog::open(path, clock)` / `in_memory(clock)`; `append`, `events_since`, `latest_seq`, `recent`, `compact`.
  Event payloads are objects, secret/thinking keys redacted, ≤ 8 KiB.
- **Messages**: `MessageBus::with_clock(clock)` / `with_limits`; `subscribe`, `send(MessageDraft)`, `send_to`,
  `inbox_since(agent, after_seq, limit)`, `outbox`, `take_for(agent, limit)`, `cursor`, `wait_for_message(agent, after_seq, timeout_ms, limit)`.
- **Plan/Task**: `Plan::new/add_step/update_step/set_status/progress/validate/event_draft`;
  `TaskRecord::new(...).with_detail/with_agent/...`, `TaskList::upsert/get/get_mut/set_status/remove`;
  `plan_updated_event`, `task_status_event`, `append_plan_updated`, `append_task_status`.
- **Policy/Audit**: `PolicyEngine::authorize(&PolicyRequest) -> Authorization`
  (`Execute{grant_id} | Replay{ok,result_summary} | RequireApproval{approval_id,summary,scope_key,risk} | Denied{reason}`);
  `decide -> PolicyDecision`; `approve(approval_id, GrantKind, approver) -> Grant`; `deny`; `record_grant`; `check_grant`;
  `is_approved`; `record_result(request, ok, summary)`; `cached_result`; `pending_approvals`.
  `InMemoryPolicyEngine::new(clock)` / `with_audit(clock, Box<WorkspaceAuditLog>)`; `audit().list(limit)`.
  `WorkspaceAuditLog::for_workspace(&workspace)` persists to `<workspace>/audit.jsonl`.
- **Credentials**: `CredentialBroker` trait (`status`, `store_user_credentials`, `fill_saved_login`, `mark_rejected`);
  `InMemoryCredentialBroker::new(clock)` reference impl with test helpers `mark_available`, `set_verification_required`,
  `has_credentials`; `normalize_origin`, `display_site_from_origin`; `CredentialFieldMeta::{new, with_placeholder}`
  (wire field `placeholder`); `SecretString` / `CredentialSecrets` host-only values.
- **Tools**: `ToolRegistry::with_builtin_catalog()` / `new()`; `register`, `unregister`, `get`, `catalog`, `names`,
  `validate_call(&ToolCall) -> &ToolSpec`; free `validate_arguments(schema, args)` and `validate_schema_definition`.
  Master Agent loop is expected to: validate call → build `PolicyRequest` from `ToolSpec.risk` + args → `authorize`
  → approve if needed → execute host handler → `record_result` → append `tool_call`/`tool_result` events.
- **Protocol**: `UserQuestion::{new, with_choices}`, `ApprovalDecision::{approve, deny}` (feeds `PolicyEngine::approve`/`deny`),
  `WakeReason`, `ToolCallRequest = ToolCall`.

## Security / bounds summary

- **Path confinement**: workspace id `[A-Za-z0-9_-]{1,96}`; file paths are relative `/`-separated only: rejects `..`/`.`,
  empty segments, absolute/leading-trailing `/`, `\`, `:` (drive/stream), control chars/NUL, `< > " | ? *`,
  leading/trailing space or trailing dot, Windows reserved names (`CON`, `PRN`, `AUX`, `NUL`, `COM1-9`, `LPT1-9`),
  component ≤ 64 B, path ≤ 200 B, ≤ 16 segments. Every existing component is checked with `symlink_metadata` and
  canonicalized parent must stay under canonical `files/`. Root and `files/` replaced by symlinks are rejected.
- **Workspace bounds**: file ≤ 256 KiB (`MAX_FILE_BYTES`), list ≤ 500 (`MAX_LISTED_FILES`), metadata/plan ≤ 256 KiB,
  tasks.json ≤ 1 MiB, task count ≤ 200, plan steps ≤ 50, plan goal ≤ 4 KiB, step title ≤ 512 B, note ≤ 2 KiB,
  task title ≤ 512 B, detail ≤ 4 KiB, URL ≤ 2048 B. All JSON writes atomic (`tmp` + `sync_all` + rename).
  Corrupt/missing `workspace.json`/`plan.json`/`tasks.json` fall back to safe defaults; corrupt event JSONL lines skipped.
- **Event bounds**: payload must be JSON object; secret-like keys (`password/passwd/pwd/secret/token/cookie/authorization/
  credential/api_key/apikey/otp/cvv/session_key/private_key`, case-insensitive) → `"[redacted]"`; thinking-like keys
  (`thinking/reasoning/chain_of_thought/internal_thought`) → `"[omitted]"`; per-string ≤ 16 KiB; payload ≤ 8 KiB;
  in-memory retention 2,000 events; page ≤ 500; file load tail ≤ 8 MiB; auto-compaction rewrites retained events atomically
  when file exceeds 8 MiB. Task/session ids ≤ 128 B, no controls.
- **Message bounds**: per-agent inbox/outbox ≤ 200; page/take ≤ 50; body ≤ 4 KiB control-stripped (newlines/tabs kept);
  distinct agents ≤ 64; sender != recipient; broadcast to subscribers + broadcast log; pure polling cursor (no sleep).
- **Policy rules implemented & tested**: read auto-allow; write require approval unless exact `scope_key` + exact risk +
  unexpired grant; `sensitive_write` always requires explicit approval and only `Once` grants can be approved/recorded;
  untrusted context escalates write/sensitive to one-shot (session/task/time grants ignored); approval tickets expire
  after 10 min and are one-shot; agents (`anvi`, `browser-operator`, `model`, `assistant`, `subagent:*`, or the ticket's
  own agent id) cannot approve/deny; `Once` consumed on first matching authorize; `Session` not consumed; `Time{ttlMs}`
  expires on clock; approval queue ≤ 128; grants ≤ 512; idempotency cache ≤ 500 keyed `agent + tool + key`;
  audit in-memory ≤ 1,000 (page ≤ 500), file log bounded tail 4 MiB, no clear/delete API; all args/results summaries redacted/bounded.
- **Credential invariants**: `SecretString` has redacted `Debug`, no `Serialize`/`Display`; `CredentialSecrets` has
  redacted `Debug` (keys only), no `Serialize`; `CredentialStatus`/`FillOutcome`/`CredentialFieldMeta` serialize only
  origin/displaySite/state/field metadata/field keys/reason codes; `InMemoryCredentialBroker` Debug prints origin count.
  Origin normalization lowercases `scheme://host[:port]`, strips path/query/fragment, rejects control chars, missing scheme/host,
  whitespace in authority, and embedded userinfo (`@`). States: `missing`, `available`, `user_supplied`, `rejected`;
  both `available` and `user_supplied` report `has_saved_credentials() == true` (no re-prompt); `rejected` clears stored
  values and returns `FillOutcome::Rejected` until user updates. Secret values ≤ 4 KiB, fields ≤ 16, origins ≤ 128,
  field key ≤ 64 B, fill request fields ≤ 16, grant expiry checked.
- **Tools**: name `^[a-z][a-z0-9_.-]{0,63}$` without leading/trailing/double dots; description ≤ 1024 B (constructors and
  register sanitize/truncate); schema ≤ 16 KiB, ≤ 512 nodes, depth ≤ 16; root type must include `object`; arguments must be
  object, ≤ 16 KiB serialized, ≤ 16 depth, ≤ 2048 nodes. Supported schema keywords: `type` (string/array incl. integer),
  `properties`, `required`, `additionalProperties` (bool/schema), `items`, `enum`, `maxLength`, `minLength`, `maximum`,
  `minimum`, `maxItems`, `minItems`, `maxProperties`. Registry ≤ 256 tools; duplicate names rejected.
- **Built-in catalog** (24 names, exact set asserted in tests): `workspace.read/write/list`, `plan.get/update`,
  `task.get/list`, `browser.open/observe/act/operator.start/send/wait/stop`, `agent.spawn/send/wait/stop`, `ask_user`,
  `approval.request`, `schedule.create/list/cancel`, `memory.search`. `browser.act` is `sensitive_write`; other mutating
  tools are `write`; read tools auto-allow; handlers are metadata only (`"host"`), none implemented here.

## Verification (actual commands & results)

Environment: macOS arm64 (`Darwin 24.4.0`), Rust 1.95.0 (rust-toolchain pinned), offline.
Note: repo `.cargo/config.toml` pins `target-dir = "D:/anvil-target"` (Windows path); commands below set
`CARGO_TARGET_DIR=/tmp/anvil-target` for this macOS validation without editing `.cargo/config.toml`.

| Command | Exit | Result |
|---|---|---|
| `CARGO_TARGET_DIR=/tmp/anvil-target cargo test --locked --offline -p anvil-agent` | 0 | **90 passed, 0 failed, 0 ignored** (85 unit + 5 integration + 0 doc) |
| `CARGO_TARGET_DIR=/tmp/anvil-target cargo clippy --lib -p anvil-agent --offline` | 0 | **0 warnings** after cleanup |
| `cargo fmt -p anvil-agent` | 0 | formatted crate sources |
| `git diff --check` | 0 | clean (no whitespace errors) |
| `CARGO_TARGET_DIR=/tmp/anvil-target cargo test --locked --offline --workspace --exclude anvil` | 0 | all library crate tests passed (anvil-agent 85+5, catalog 126+42+1+1+3, devtools 55+12, paths 0, session 359+24 + ignored live suites) |
| `CARGO_TARGET_DIR=/tmp/anvil-target cargo test --locked --offline --workspace` | 101 | fails compiling desktop package `anvil` (`src-tauri`): build script `resource path '../frontend/dist' doesn't exist` on this macOS checkout; not caused by `anvil-agent` (no `src-tauri/frontend` edits). Reported honestly; Windows/desktop workspace validation deferred to desktop environment/CI. |

Unit test breakdown (85): workspace 13, policy 15, credentials 10, events 9, plan 8, tools 8, messages 7, redact 5,
protocol 4, clock 4, error 2. Integration tests (5) in `tests/agent_core_contract.rs` cover:
1. workspace + event log + tool validation + policy approval/execute/replay + workspace `audit.jsonl` persistence
   (asserts audit sequence `require_approval`, `allow` (approval), `allow` (grant), `replay`; model self-approval rejected);
2. full workspace metadata/plan/tasks/events/file restart recovery;
3. credential value sentinel never appears in `CredentialStatus`/`FillOutcome`/Debug/broker Debug/event JSON/audit JSON/
   `ToolResult`/`workspace.json`/`events.jsonl`/`audit.jsonl` (payload password field redacted);
4. message bus cursors + broadcast/wait polling + event log cursor/untrusted/session correlation;
5. built-in catalog risk metadata feeds policy (read allow, sensitive write one-shot approval, invalid/unknown calls rejected first).

Additional unit coverage highlights:
- workspace: traversal/absolute/control/reserved/overlong/deep rejection; symlink component and symlink `files/` rejection (unix);
  file size/UTF-8 bounds; list cap 500; corrupt/missing JSON fallback; metadata bounds; workspace isolation.
- events: monotonic seq, cursor pages, retention cap 2000, payload object/redaction/8 KiB bound, untrusted fencing,
  JSONL restart + corrupt-line skip, manual compaction.
- policy: all branches above plus invalid request denial, approval queue bound, audit retention/redaction, workspace audit
  persistence with torn line, `Grant::new`/`record_grant` validation, serde camelCase/redaction.
- credentials: missing → store → fill, rejected/update flow, verification-required, available/no-reprompt states,
  grant expiry, origin normalization rejecting embedded credentials/control chars, secret/field/origin bounds.
- tools: exact 24-name catalog, duplicate/bounds validation, schema/argument subset keywords, unknown/extra/missing/type/enum/
  maxLength/integer/maximum/maxItems/extra-properties failures, depth/size bounds, `ToolResult` sanitization, serde camelCase.
- plan: step/task caps, text bounds, timestamp ordering, progress, duplicate ids, event drafts.
- messages: ordering/cursors/take, broadcast subscribers + log, retention cap/page clamp, agent cap, wait semantics, body bounds.

## Limitations / explicit non-scope

- **No Tauri/UI/GUI/browser integration yet**: no host tool handlers, no live model loop, no real browser; ARCH-03 (BrowserBroker/
  operator adapter) and ARCH-04 (main agent tool loop) consume these contracts next. No agent-desktop/real-site/credential/
  meeting/mic checks were run (none required for this task).
- **In-memory state not persisted across restart**: `InMemoryPolicyEngine` grants/approvals/idempotency cache and
  `MessageBus`/`InMemoryCredentialBroker` live in memory; only workspace JSON, `events.jsonl` and `audit.jsonl` persist.
  Restart recovery of pending approvals/idempotency records and interrupted-task marking are left to ARCH-07 hardening.
- **Credentials**: `InMemoryCredentialBroker` is a reference/fake; production adapter must wrap the encrypted catalog
  (`anvil-catalog` secrets / `superbot-login:<origin>` migration). `SecretString` is not zeroized on drop; host memory
  hygiene/zeroization remains a production-adapter concern. No plaintext values are ever written to disk by this crate.
- **Event log**: JSONL append flushes but does not `sync_all` each line (workspace JSON/plan/task writes do fsync+rename);
  crash may lose the last un-flushed line, which reload tolerates by skipping corrupt lines. Auto-compaction only triggers
  above 8 MiB and keeps the newest 2,000 events.
- **Audit log**: append-only file with no delete/clear API in this crate; OS-level tamper resistance/permissions are the
  host's responsibility. Reading scans only the newest 4 MiB and returns the newest ≤ 500 entries.
- **Path/model edge cases**: path rules intentionally reject Windows-reserved names and ambiguous names on all platforms;
  Unicode filenames are allowed if they pass length/control checks, but `list_files` skips non-UTF-8 names and symlinks.
- **Policy scope model**: `GrantKind::Task` validation relies on the caller encoding the task id into `scope_key`; grants
  have no separate agent/task columns (matches brief field list). `decide` and `authorize` both have side effects; callers
  should call `authorize` once per execution attempt (documented on trait). `check_grant` cannot evaluate untrusted
  escalation because it has no request context; use `is_approved(&request)` for that.
- **No OS sandbox**: workspace confinement is path/symlink validation in-process, not filesystem sandboxing; spec defers
  OS-level isolation to a later ADR. Full desktop workspace test (`--workspace`) blocked on macOS by missing
  `frontend/dist` in `src-tauri` build script; see table.
