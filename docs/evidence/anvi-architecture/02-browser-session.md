# ANVI-ARCH-02 — Collaborative Browser Session Protocol & State Machine Evidence

- Date: 2026-12-28
- Task: ARCH-02 (see `docs/superpowers/specs/2026-12-28-anvi-collaborative-agent-architecture.md`, `docs/superpowers/plans/2026-12-28-anvi-collaborative-agent-plan.md`)
- Worktree: `/Volumes/work/anvil-wt/anvi-browser-session` (branch `feature/anvi-browser-session`)
- Commit message: `[ANVI-ARCH-02] Add collaborative browser session protocol and state machine`
- Status: PASS for pure protocol/state-machine scope. No GUI, real site, account, credential, meeting or microphone was used.

## 1. Scope and changed files

Added a standalone crate; no existing `src-tauri/**` or `frontend/**` source was modified.

| File | Purpose |
|---|---|
| `Cargo.toml` (root) | one added workspace member: `crates/anvil-browser-session` |
| `Cargo.lock` | lockfile entry for the new workspace package (`serde`, `serde_json` already present; no new dependency) |
| `crates/anvil-browser-session/Cargo.toml` | package metadata; deps only `serde` (derive) + `serde_json` |
| `crates/anvil-browser-session/src/lib.rs` | crate docs and public re-exports used by ARCH-03 |
| `crates/anvil-browser-session/src/protocol.rs` | bounded/redacted serde wire protocol and envelopes |
| `crates/anvil-browser-session/src/broker.rs` | `BrowserBroker`/`BrowserSessionStore` traits, session record, `BrowserAct`, credential-fill metadata, in-memory store |
| `crates/anvil-browser-session/src/machine.rs` | `BrowserSessionMachine` lifecycle, queues/cursors, auth collaboration, approval gate, waits/timeouts |
| `crates/anvil-browser-session/tests/support/mod.rs` | pure fakes (`FakeBroker`, `FakeCredentialPolicy`, `FakeGate`, `SharedStore`, `ManualClock`) |
| `crates/anvil-browser-session/tests/{collaboration,auth_flow,questions_approvals,bounds_and_secrets}.rs` | deterministic scenario/contract tests |

## 2. Protocol summary (`protocol.rs`)

- JSON fields are `camelCase`; enum wire values are `snake_case`; operator events, supervisor commands and host credential notices are internally tagged with `kind`. The frozen plan sharing contract
  (`docs/superpowers/plans/2026-12-28-anvi-collaborative-agent-plan.md` §“BrowserOperator 协议”) is followed.
- IDs: `BrowserSessionId`, `TaskId`, `MessageId`, `RequestId`, `ActivationId`, `ActionId`, `ApprovalId`, `AgentId`. Structural validation (`is_valid_id`) rejects empty, over-128-char, whitespace/control/path-ish strings.
- `OperatorEvent`: `progress`, `page_report`, `question`, `auth_required`, `approval_needed`, `done`, `blocked`, `failed`.
- `PageReport.untrusted` is always forced to `true` at ingress; page/report content is external and untrusted.
- `SupervisorCommand`: `continue`, `steer`, `answer`, `auth_decision`, `stop`; `AuthDecisionKind`: `use_vault | ask_user | take_over | cancel`.
- `HostCredentialNotice` (operator-internal, no values): `credential_filled`, `credential_unavailable`, `credential_rejected`, `verification_required`.
- `AuthRequiredReason`: `credentials_missing | credentials_rejected | verification_required | manual_takeover`; `PageAuthState`: `none | login_detected | verification_required`; `CredentialState`: `missing | available | user_supplied | rejected`.
- `CredentialFieldMeta`: `key`, `fieldType` (deserialize alias `type`), `label`, optional `hint`, `required`, `secret`. Secret field hints are replaced by `SECRET_MASK` (`••••••••`). No credential value field exists anywhere.
- `SessionEnvelope<T>`: `id`, `seq`, `at`, `agent`, `taskId?`, `sessionId`, `activationId?`, `untrusted`, `payload`.
- Bounds: text 4k, summary/question-context 2k, URL 2k, title 512, detail/reason 1k, instruction/question 2k, choices 16 × 256, fields 32 × 128, site/scope 512. `bound_text` truncates on char boundaries with `…`.
- Secret safety: `redact_secrets` masks `passwd/pwd/secret/token/api_key/...` `=`/`:` forms (quoted or bare), `Bearer` tokens, URL userinfo and JSON pairs; `sanitize_operator_event`, `sanitize_supervisor_command`, `sanitize_host_credential_notice`, `BrowserObservation::sanitize`, `CredentialFillRequest::sanitize`, `FillOutcome::sanitize` all apply redaction + bounds. `Debug` for free-text payloads/observations/actions prints `<redacted>`.

## 3. Broker / store contract (`broker.rs`)

Implemented by ARCH-03’s Tauri/WebView adapter; the machine only talks to these traits:

- `BrowserBroker`:
  - `open(session, url) -> OpenOutcome { tab: BrowserTabBinding, observation }` — reuse owned persistent tab; create a new tab only when none is attached.
  - `observe(session) -> BrowserObservation` — shared page state for supervisor and operator; includes `authState`, optional `documentId/snapshotId`, `untrusted`.
  - `act(session, BrowserAct) -> BrowserObservation` — public actions `click/fill/press/scroll/navigate/wait_for`; `FillValue` is an enum (`text/toggle/select`) and `validate_public` rejects credential-like refs/values and secret-like URLs so secrets cannot travel through generic acts.
  - `inject_credential_fill(session, CredentialFillRequest) -> FillOutcome` — host-internal only; request/outcome carry field metadata/names and status (`Filled | VerificationRequired | Rejected | Unavailable`), never values.
  - `close(session)` — explicit close; optional `status(session)`.
- `BrowserSessionStore`: `load(id)`, `save(record)`, optional `list()`.
- `BrowserSessionRecord`: `id`, optional `tab: BrowserTabBinding`, `lastUrl`, `lastTitle`, `updatedAt`, `state` (`active | closed`), cached `lastObservation`, `lastGoal`. `InMemoryBrowserSessionStore` is bounded to 64 sessions and sanitizes on save.
- `ManualClock`/`SessionClock` keep all wait/timeout tests deterministic with no real sleeps.

## 4. State machine (`machine.rs`)

Public API for ARCH-03/04:

- lifecycle: `ensure_session`, `session_record`, `activation_status`, `open_page`, `observe_current`, `start_activation(StartActivation)`, `continue_activation`, `close_session` (explicit only).
- protocol: `apply_operator_event(session, OperatorEvent) -> MachineOutcome { event?, deliveries, actions }`, `apply_supervisor_command(session, SupervisorCommand) -> MachineOutcome`, `events_since(session, cursor, limit) -> EventBatch`, `deliveries_for(session, cursor, limit) -> DeliveryBatch`.
- auth: `perform_credential_injection(session, requestId)`, `user_supplied_credentials(session, requestId)`, `user_completed_verification(session, requestId)`, plus pure `decide_auth_required(reason, state) -> AuthRecommendation`.
- approvals/actions: `resolve_approval(session, approvalId, approved)`, `act(session, BrowserAct)` (returns `ApprovalRequired` ticket when gated), `act_approved(session, approvalId, BrowserAct)` (one-shot signature-bound).
- waits/loss: `tick(session)` (deadline expiry), `timeout_waiting(session)` (explicit expiry), `stop_activation(session, reason)`, `disconnect_operator(session)`, `on_tab_closed(session)`.
- persistence: every mutation persists the sanitized session record through `BrowserSessionStore`; events/deliveries logs are bounded in-memory queues with cursors (see limits).

### 4.1 Activation / page lifecycle

- `start_activation` creates/reuses the session, opens/navigates via broker only when required (`open` reuses the bound tab; follow-up activations call `observe` on the same tab; a lost tab detected via `TabClosed` or `on_tab_closed` is the only path that clears the binding and allows a new binding on the next activation).
- Operator `Done`/`Blocked`/`Failed` end only the activation (`ActivationEnded` action, no `close`, session stays `active`, tab binding/detail retained). `continue_activation` starts a follow-up activation on the same session/tab with the previous goal when no activation is active, or resumes a waiting/running activation with `Continue`.
- `stop_activation` / `Stop` / `disconnect_operator` / wait timeouts fail closed: host `Blocked` event + `Stop` delivery (where a live operator exists), activation terminal, **page/session/tab kept**.
- `close_session` is the only explicit close: marks record `closed`, clears tab, calls `broker.close`; subsequent operations reject with `SessionClosed`.
- Question pending bound = 2; auth pending bound = 8; approval pending bound = 32; event log = 512 retained / 128 per page; delivery queue = 128 retained / 128 per page; activation/other histories bounded.
- `Question` waits for correlated `Answer`; late/duplicate answers after timeout/resolution are ignored without new deliveries; unknown IDs are rejected.
- Untrusted taint: any untrusted broker observation or `PageReport` sets `activation.untrusted_context = true`, propagated to `GateRequest`/`ActionDescriptor`, stored with the record, and enforced by the machine.

### 4.2 Auth collaboration rules and no-reprompt invariant

`decide_auth_required(reason, credential_state)`:

| Request reason | Missing | Available / UserSupplied | Rejected |
|---|---|---|---|
| `credentials_missing` | `AskUserForCredentials` | **`InjectSavedCredential`** (never card) | `RequireSupervisorDecision` |
| `credentials_rejected` | `RequireSupervisorDecision` | `RequireSupervisorDecision` (never auto-inject) | `RequireSupervisorDecision` |
| `verification_required` | `RequestUserVerification` | `RequestUserVerification` | `RequestUserVerification` |
| `manual_takeover` | `ManualTakeOver` | `ManualTakeOver` | `ManualTakeOver` |

Transitions:

- `CredentialsMissing` + `Available`/`UserSupplied`: pending request becomes awaiting injection, action `SupervisorAction::InjectSavedCredential`; **no `AskUserForCredentials` action, no credential-card delivery, no broker call until host invokes `perform_credential_injection` (or supervisor sends `AuthDecision::UseVault`)**. Injection `Filled` → `CredentialFilled` notice delivered to operator, activation resumes `Running`.
- `CredentialsMissing` + `Missing`: activation `WaitingUser`, action `SupervisorAction::AskUserForCredentials` (host/UI creates the secure card); broker is not called. `user_supplied_credentials` verifies policy now reports `UserSupplied`/`Available` (else `CredentialsMissing`, no broker call) and then injects.
- `CredentialsRejected`: activation `WaitingSupervisor`; `RequestCredentialUpdate` or `SupervisorDecisionRequired` surfaced; no auto-injection even if stale credentials remain `Available`. Supervisor explicitly chooses `AuthDecision::AskUser` (waiting user + card update) / `TakeOver` / `Cancel` / `UseVault`. Explicit `UseVault` performs at most one broker attempt; `FillOutcome::Rejected` marks policy `Rejected`, delivers `CredentialRejected` notice and `RequestCredentialUpdate` action — no blind retry loop.
- `VerificationRequired` / `ManualTakeover`: activation `WaitingUser`, `RequestUserTakeOver` action and `AuthDecision::TakeOver` delivery; no saved credential injection. Host calls `user_completed_verification(requestId)` after the user finishes on the same page → `UserCompleted`, delivery `Continue`, activation `Running`, same section/tab (no `open`).
- `FillOutcome::VerificationRequired` from a vault fill similarly switches to `WaitingUser` + `CredentialNotice::VerificationRequired` + `RequestUserTakeOver`, resumable via `user_completed_verification`.
- `FillOutcome::Unavailable{state}` delivers `CredentialUnavailable` and surfaces `AskUserForCredentials` (state Missing), `RequestCredentialUpdate` (Rejected), or `SupervisorDecisionRequired` (Available/UserSupplied), without looping.
- `UseVault` → broker `inject_credential_fill`; `AskUser` → `WaitingUser` + `WaitingForUser` action + decision delivery; `TakeOver` → `WaitingUser` + `RequestUserTakeOver` + decision delivery; `Cancel` → `Stopped`, decision + `Stop` deliveries, host `Blocked` event, page/session kept.
- Duplicate decisions on resolved/filled requests return `RequestNotPending`; unknown/invalid request IDs are denied. Broker injection errors fail closed (activation `Blocked` with `CredentialUnavailable` notice, page kept).

### 4.3 Approval / policy hook rules

- Local `ActionGate { classify, check }` with `GateRequest { sessionId, activationId?, taskId?, action, effectiveRisk }` and `GateDecision { Allow | RequireApproval | Deny }`; effective risk is `max(declared, classified)`.
- `ApprovalNeeded`: `Read` allowed by policy auto-decides `ApprovalDecided{approved:true, auto:true}` + `Continue` delivery; `Write` per gate requires a pending ticket (`WaitingApproval`) resolved only by `resolve_approval` (`ApprovalDecided{auto:false}`) which routes `Continue` (granted/denied) to the operator; `Deny` surfaces denied without a ticket.
- `SensitiveWrite` always creates a pending ticket even if the gate returns `Allow`; untrusted context + `Write` similarly cannot auto-approve. Operator events have no path to call `resolve_approval` — no model self-approval.
- `act`/`act_approved` enforce the same gate for supervisor direct actions; approval execution is one-shot and bound to a hashed action signature (different fill value cannot reuse a ticket).
- Waits (questions/auth/approvals) expire on `tick`/`timeout_waiting` to activation `Blocked` + host `Blocked` event + `Stop` delivery while keeping the page.

## 5. Tests and results

Static counts: **45 tests** in crate:

| Suite | Count | Coverage |
|---|---|---|
| `src` unit tests (`protocol`, `broker`) | 10 | wire shapes/camelCase/tag/alias, id validation, truncation, redaction patterns/idempotence, untrusted force, observation/act debug+JSON secret safety |
| `tests/collaboration.rs` | 9 | main scenario (goal → PageReport → observe_current → AuthRequired missing + saved vault injection → CredentialFilled → Progress → Done), persistent tab across 3 activations (open count stays 1), active-start rejection/continue, tab loss & new binding, stop/disconnect/close explicit, continue/steer/terminal commands, Blocked/Failed terminal keep session, independent sessions, active tab-closed block |
| `tests/auth_flow.rs` | 11 | recommendation table / never card for Available & UserSupplied, missing ask-user + supply, explicit AskUser waiting-user, rejected decision/no auto-reinject, rejected fill outcome single attempt, verification/manual takeover resume same tab, vault verification switch, cancel keeps page, broker fill error fail-closed, unknown/invalid auth requests |
| `tests/questions_approvals.rs` | 9 | question/answer correlation + two-pending bound + late answer ignored, tick & explicit timeout fail-closed, Read allow / Write require+approve+deny, Sensitive always approval, untrusted escalation Read vs Write, approval timeout, host act gate/approved one-shot/signature binding/deny/sensitive, public act rejects credential fills/URLs, untrusted broker observation taint |
| `tests/bounds_and_secrets.rs` | 6 | sentinel scan across JSON/Debug/events/observations/deliveries/gate/fill request/record (no sentinels), oversize truncation & collection bounds, invalid IDs/unknown requests denied, event/delivery queue bounds + cursors, pending auth/approval bounds, persisted record restore + InMemory store sanitization |

Commands run (macOS arm64 host; explicit scratch target dir outside worktree to avoid the Windows `D:/` target dir):

```text
CARGO_TARGET_DIR=/tmp/anvil-target-arch02 cargo test --locked --offline -p anvil-browser-session
-> PASS: 45 passed, 0 failed (10 unit + 11 auth_flow + 6 bounds_and_secrets + 9 collaboration + 9 questions_approvals; doc-tests 0)

CARGO_TARGET_DIR=/tmp/anvil-target-arch02 cargo clippy --locked --offline -p anvil-browser-session --all-targets -- -D warnings
-> PASS (clippy clean)

cargo fmt --check -p anvil-browser-session
-> PASS

CARGO_TARGET_DIR=/tmp/anvil-target-arch02 cargo test --locked --offline --workspace --exclude anvil
-> PASS (all other workspace crates/tests pass; existing live Pi tests remain ignored as before)

CARGO_TARGET_DIR=/tmp/anvil-target-arch02 cargo test --locked --offline --workspace
-> FAIL only at `src-tauri` build script: `resource path '../frontend/dist' doesn't exist` (the frontend bundle is not built in this worktree; crate code and other members compiled/tested). Not caused by this crate; no src-tauri/frontend edits were made.

git diff --check
-> PASS (no whitespace errors)
```

## 6. Limits / handoff to ARCH-03

- This task intentionally adds **no** Tauri/WebView/browser integration, GUI run, real site, real credential or desktop acceptance. ARCH-03 must implement `BrowserBroker`/`BrowserSessionStore`/`CredentialPolicy`/`ActionGate` against the real browser and credential stack and forward `MachineOutcome.event`/deliveries into the Anvi event bus/operator channel.
- Fakes are pure in-memory Rust (`tests/support/mod.rs`); `FakeBroker` keeps a dummy secret value only to prove outputs never contain it.
- Event/delivery logs are bounded in-memory queues per host process; the persisted store covers the `BrowserSessionRecord` (tab binding, URL/title/observation, activation goal, lifecycle state). ARCH-03/04 should mirror events to `anvil-agent` EventLog for restart audit; a file-backed store can implement the same trait later.
- `redact_secrets` is defense-in-depth text filtering, not an authorization boundary; the real boundary is that credential values are never represented in protocol types and only the host calls `inject_credential_fill`.
- Wait timeouts use the injected `SessionClock`; ARCH-03 should wire a real clock/tick driver. Default timeout 30s, configurable via `set_wait_timeout_ms`.
- Real desktop/live-model/synthetic-site acceptance for the collaborative flow remains part of ARCH-03/ARCH-07 gates, not this task.
