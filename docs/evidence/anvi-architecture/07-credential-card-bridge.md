# ANVI-ARCH-07B — Collaborative missing credential → trusted credential card bridge

- Date: 2026-12-28
- Task: ANVI-ARCH-07B (plan: `docs/superpowers/plans/2026-12-28-anvi-collaborative-agent-plan.md` ARCH-07;
  spec: `docs/superpowers/specs/2026-12-28-anvi-collaborative-agent-architecture.md` §3.5/§3.7/§4.1/§6.2/§6.6)
- Worktree: `/Volumes/work/anvil-wt/anvi-credential-card`, branch `feature/anvi-credential-card`, base `81ec07b`
- Commit message: `[ANVI-ARCH-07B] Bridge collaborative missing credentials to trusted credential cards`
  (hash recorded by coordinator/review; this file is committed with it)
- Status: PASS for the Rust backend/unit/integration and existing frontend regression scope. No GUI,
  `agent-desktop`, real app, real browser site, real account/password, connector, meeting, microphone or
  network install was used. No frontend file was modified. No merge/push/tag.

## 1. Scope and changed files

| File | Purpose |
|---|---|
| `src-tauri/src/anvi/mod.rs` | Adds value-free `CollaborativeCredentialCardRequest` + `CollaborativeCredentialCardSink` trait, a `RuntimeCore.credential_card_sink` slot with `AnviBrowserRuntime::set_collaborative_credential_card_sink`, and triggers the sink when mirroring `SupervisorAction::AskUserForCredentials` (never for `InjectSavedCredential` / `RequestCredentialUpdate`). |
| `src-tauri/src/anvi/tool_backend.rs` | Adds `user_supplied_credentials` to `AnviSupervisorRuntime` and implements `CollaborativeCredentialContinuation` for `AnviRuntimeBrowserToolBackend`: validates ids, resolves the recorded or default session, calls `user_supplied_credentials`, and reports `true` only when a `CredentialFilled` notice was delivered. |
| `src-tauri/src/superbot/tool_backend.rs` | Adds `CollaborativeCredentialContinuation` host seam plus fail-closed `UnavailableCollaborativeCredentialContinuation`. |
| `src-tauri/src/superbot/credential.rs` | Adds deterministic `card-<requestId>` task-id helpers (`collaborative_task_id`, `collaborative_request_id`, bounded `cred-card-<requestId>` request-id check) and `sanitize_collaborative_request` over the existing `sanitize_runner_request` / `cred-<taskId>` contract; secret-field hints are stripped and non-secret hints redacted/bounded, unknown/value-bearing fields are dropped/fail closed. |
| `src-tauri/src/superbot/mod.rs` | Adds `Superbot.credential_continuation` (default unavailable) + setter; `SuperbotCredentialCardSink` (`Weak<Superbot>`) adapter; `Superbot::ensure_collaborative_credential_card` idempotent card task creation (sanitize → task/attachment → persist + `emit`); `submit_credential` now stores encrypted values + marks the attachment resolved + persists + releases the coordinator lock, then resumes the pending collaborative auth and queues one host event (legacy wording unchanged for legacy cards; collaborative resumed/not-resumed wording for `card-*` tasks). |
| `src-tauri/src/superbot/host.rs` | `host::start` wires the same `AnviRuntimeBrowserToolBackend` instance as both browser tool backend and collaborative credential continuation, and registers `SuperbotCredentialCardSink` on the managed `AnviRuntimeHandle` runtime with a `Weak<Superbot>` (no reference cycle). |
| `src-tauri/src/superbot/credential_tests.rs` | Adds 6 focused bridge tests (see §5) with a fake `BrowserBroker`, real `AnviBrowserRuntime<FakeBroker>` (real state machine/store/policy/audit), real `Superbot` credential sanitizer/persistence/catalog encryption, and synthetic sentinels only. |
| `src-tauri/src/anvi/runtime_tests.rs` | Adds `runtime_card_sink_fires_only_for_missing_credentials_and_stays_value_free` covering the runtime-level sink trigger, missing-only behavior, duplicate request rejection, saved/rejected non-triggering, and value-free metadata. |
| `docs/evidence/anvi-architecture/07-credential-card-bridge.md` | This evidence file. |

No frontend changes were needed (see §4). `docs/handoffs/**`, package manifests/lockfiles, and
`scripts/**` were not touched. Remaining ignored placeholders (`frontend/dist`, `vendor/onnxruntime/...`,
`src-tauri/bundle-runtime`) were left uncommitted.

## 2. Collaborative missing credential → trusted credential card

### 2.1 Trigger and wiring

1. The collaborative operator reports `OperatorEvent::AuthRequired { reason: credentials_missing, ... }`
   through `RuntimeCollaboration::emit_operator_event`; the real `BrowserSessionMachine` validates/sanitizes
   the event and produces `SupervisorAction::AskUserForCredentials` only when
   `CatalogCredentialPolicy` reports `CredentialState::Missing` (`decide_auth_required`).
2. `RuntimeCore::mirror_outcome` appends the existing bounded, value-free workspace event
   (`kind=browser_auth_required`, `source=supervisor_action`, `action=ask_user_for_credentials`, requestId,
   origin, displaySite, bounded field metadata, message) and then calls the registered
   `CollaborativeCredentialCardSink`.
3. `host::start` registers `SuperbotCredentialCardSink` (holds `Weak<Superbot>`) on the managed
   `AnviRuntimeHandle` runtime before any operator run can start. The sink calls
   `Superbot::ensure_collaborative_credential_card`; if the coordinator is gone or metadata is invalid it
   returns `false` fail closed, and the workspace event/supervisor action remain visible.
4. The card is created in `Superbot`'s existing state as a real `Task`:
   - `id = card-<machine requestId>` (reversible mapping, see §3);
   - `kind = "browser"`, `status = "handoff"`, `anchor_message_id = null`, `created_at = now`,
     `title/detail` bounded and descriptive of the site requiring login;
   - `session_id = <browser session id>` (validated/persisted via existing `bound_task_session_id`) so
     submit knows which session to resume;
   - `attachments = [credential_request]` with `requestId = cred-<taskId>`, canonical `site`,
     canonical `displaySite`, sanitized `fields` (`key/type/label/placeholder/required/secret`,
     password type forced `secret=true`), `createdAt`, `resolvedAt: null`.

   With debug off the existing frontend filters to tasks with an attachment and renders the credential
   card; with debug on the task card has `status=handoff` (not live, no steer/stop controls).
5. The runtime/sink trigger is the reliable path: the card exists as soon as the auth action is observed,
   even if the model has not yet called `browser.operator.wait`; `browser.operator.wait` still exposes the
   workspace `ask_user_for_credentials` event/action through the existing tool result.

### 2.2 Sanitization / fail-closed rules

- A card is created only for `SupervisorAction::AskUserForCredentials`. `RequestCredentialUpdate`,
  `SupervisorAction::SupervisorDecisionRequired`, `RequestUserTakeOver`, and `InjectSavedCredential`
  never call the sink, preserving the no-reprompt rule for saved/user-supplied credentials and rejected
  credentials (the collaboration event/action stays visible for the model/UI).
- `CollabCredentialTaskId` requires a valid protocol request id and enforces
  `len("cred-" + "card-" + requestId) <= MAX_REQUEST_ID_CHARS (120)`. Oversized/invalid ids fail closed
  (static log line, no malformed card, no values).
- Origin is canonicalized to an exact `http/https` origin; non-canonical/invalid URLs, empty/duplicate/
  invalid/oversized fields, invalid field types, missing labels, or >6 fields fail closed.
- Field metadata only: secret-field hints are always replaced by an empty string; non-secret hints are
  redacted/bounded; unknown/value-bearing raw keys are not copied by the shared sanitizer. No password,
  account value, thinking text or raw AX text enters the attachment/task/state.
- Idempotency: the task id is deterministic per machine request id. If a task with that id already exists,
  `ensure_collaborative_credential_card` returns `true` only if its matching attachment exists and never
  adds a second task/attachment (a resolved card stays resolved and is not re-prompted). A duplicate
  request id is also rejected by the state machine before reaching the sink.

### 2.3 Persistence and restart

- The card task and sanitized attachment are persisted through the existing `Superbot` `state.json`
  (`store::Persisted::bound` re-runs `sanitize_persisted_attachment`; `requestId` equals `cred-<taskId>`).
  `status=handoff` is kept across restart (existing restart logic only marks non-terminal task statuses
  interrupted, and `handoff` is terminal).
- After restart the unresolved card is restored in `superbot_snapshot.tasks[].attachments`, still displays
  and accepts `superbot_submit_credential` with the same `requestId/site/fields`. Because the collaborative
  runtime does not persist pending auth requests, a post-restart submit safely reports `not resumed`, stores
  the encrypted credential and queues one host event so the model can continue on the same persistent page.
- A resolved attachment keeps `resolvedAt/savedAt/savedFields`; later same-request sink calls return
  without creating or reopening a pending card.

## 3. `superbot_submit_credential` resume flow, requestId/session mapping and lock order

### 3.1 Mapping

- Machine `requestId` (`auth-1`, etc.) → card task id `card-<requestId>` → attachment requestId
  `cred-card-<requestId>` (because the existing persisted sanitizer requires `requestId = cred-<taskId>`).
- Reverse mapping is pure string parsing (`collaborative_request_id(task_id)`); session id is persisted on
  the card task (`task.session_id`). No new persistence file/struct is required. Legacy task ids are
  `task-<seq>` and do not match the `card-` prefix, so legacy cards keep their exact legacy behavior.

### 3.2 Ordering and concurrency

`Superbot::submit_credential`:

1. Parse/validate submission (unchanged `parse_submission`); find unresolved attachment (unchanged).
2. Validate against the stored request (unchanged `validate_for_request`, `save=true` enforced, bounded,
   no value in errors).
3. Call the injected `store` closure (production encrypts via `secrets::protect` + catalog
   `Store::store_credential` under `superbot-login:<origin>`) while the coordinator lock is held so a
   concurrent replay cannot pass validation.
4. Mark the attachment `resolvedAt/savedAt/savedFields`, persist, release the coordinator `inner` lock.
5. `emit()` the existing `superbot-changed` invalidation event.
6. If the task id is `card-*`, call `CollaborativeCredentialContinuation::resume_pending_auth` **without**
   holding the coordinator lock. The production adapter (`AnviRuntimeBrowserToolBackend`) calls
   `AnviBrowserRuntime::user_supplied_credentials(session, requestId)`:
   - `CatalogCredentialPolicy` reads the just-stored encrypted row as `UserSupplied`/`Available`;
   - the state machine requires the auth request still pending (`AwaitingUser`/`AwaitingDecision`/
     `Rejected`/`Unavailable`) and its same activation, injects through the broker on the same owned tab
     (no reopen/reload/new tab), delivers `HostCredentialNotice::CredentialFilled` to the waiting
     `RuntimeCollaboration::wait_for_delivery`, and resumes the same activation.
   - Only a delivered `CredentialFilled` returns `true`. Unknown request, cancelled/timed-out/handed-off
     activation, missing runtime, or a rejected/verification/unavailable outcome returns `false` safely
     (no panic, no internal error text, no value).
7. Queue exactly one `【宿主事件】` host event and wake the worker. Legacy cards keep the exact previous
   wording. Collaborative cards get one of two value-free texts:
   - resumed: credentials saved, host notified the collaborative operator on the current persistent page
     to continue; wait/`browser.operator.wait` for real progress, do not reopen/re-dispatch/re-ask, do not
     fabricate success;
   - not resumed: credentials saved, no immediately resumable pending auth (may be expired/handed off);
     continue on the original persistent session/page using the saved credential, do not reopen/re-ask,
     do not fabricate success.
   Both are model input only; every user-visible reply remains generated by the real model.

Lock order: `AnviBrowserRuntime::inner` → `Superbot::inner` is the only cross-component order (runtime
mirror calls the card sink); the reverse path never holds `Superbot::inner` while calling the runtime
because `submit_credential` releases `inner` before `resume_pending_auth`. `Weak<Superbot>` in
`SuperbotCredentialCardSink` prevents a reference cycle. Tests cover both the runtime-triggered card path
and submit→runtime resume.

## 4. Frontend compatibility

No frontend files were changed. Existing `frontend/src/pages/superbot/client.ts` already parses
`credential_request` attachments with `kind/requestId/site/displaySite/title/actionLabel/fields/
createdAt/resolvedAt/savedAt/savedFields`, accepts task `kind=browser`, string `status`, `anchorMessageId:
null`, positive integer `createdAt`, and optional `sessionId`. Existing `TaskAttachments`/`CredentialCard`/
`CredentialModal` render the card (keyed by `taskId` + index), disable it when `resolvedAt !== null`, and
submit through `superbot_submit_credential` with `{requestId, site, values, save}`. Credential values remain
only in the controlled modal → host command → encrypted catalog path and never enter snapshot state/logs/DOM
persistence.

## 5. Tests, commands and actual results

Environment: macOS host, pinned toolchain (`rust-toolchain.toml`), `CARGO_TARGET_DIR=/Volumes/work/anvil-target-cred`,
`RUSTUP_AUTO_INSTALL=0`, `--locked --offline`. All Rust tests use isolated temp directories and synthetic
sentinels; no Tauri app/WebView/Pi/model/real site/credential is created.

New focused tests (7):

- `superbot::credential_tests::collaborative_missing_credentials_creates_one_trusted_card_via_runtime_and_tool_wait`
  — real runtime + fake broker + collaboration sink → Superbot snapshot card fields/site/displaySite/
  requestId; `browser.operator.wait` sees `ask_user_for_credentials` + `auth_required`; duplicate event/
  wait/direct sink re-delivery does not duplicate; no secret values in snapshot/state.
- `superbot::credential_tests::collaborative_saved_and_rejected_credentials_never_create_cards`
  — an encrypted saved credential row (`CredentialState::Available`) auto-injects once (broker request
  observed) without a card; rejected credentials are not auto-reinjected and create no card while
  `request_credential_update` stays visible.
- `superbot::credential_tests::collaborative_card_submit_resumes_waiting_operator_on_same_page_without_reprompt`
  — after submit of synthetic `account`/`password`: attachment resolved/savedFields; encrypted
  catalog row payload/name and decrypted equality; waiting sink receives `CredentialFilled` for the same
  request/origin; broker filled once; no new tab/open; activation Running; model gets one safe collaborative
  host event and generates the reply; snapshot/state/catalog bytes/logs/workspace events contain no sentinel;
  replay rejected without store/injection/model wake/state change; a subsequent missing-credential auth
  request after save auto-injects the saved row again and never creates a second card or re-prompt.
- `superbot::credential_tests::collaborative_card_submit_without_pending_auth_still_saves_once_and_does_not_claim_resume`
  — stopped/handed-off auth: submit still saves once, no injection, `not resumed` collaborative host event,
  one model wake, replay rejected, no leak/panic.
- `superbot::credential_tests::persisted_collaborative_card_survives_restart_and_resolved_cards_do_not_repeat`
  — unresolved card restored after restart and submittable with matching requestId; sink cannot duplicate;
  post-restart submit uses safe not-resumed event; resolved card remains resolved across another restart;
  re-ensure does not recreate/reopen it.
- `superbot::credential_tests::malformed_collaborative_metadata_fails_closed_without_card_or_secret_leak`
  — invalid origin/type/empty label/>6 fields/duplicate keys/oversized request id all fail closed; malicious
  raw field `value`/secret hint sentinel is dropped/scrubbed by the shared sanitizer; no task/card/secret in
  snapshot/state.
- `anvi::runtime_tests::runtime_card_sink_fires_only_for_missing_credentials_and_stays_value_free`
  — runtime-level sink gets missing-credential request once with session/origin/fields; secret hint masked
  to `SECRET_MASK`; duplicate request id no second call; saved/available and rejected paths do not trigger;
  workspace events carry no sentinel.

Commands and results:

| Command | Exit | Result |
|---|---|---|
| `cargo check --locked --offline -p anvil --lib` (from `src-tauri` / workspace) | 0 | Library compiles; only pre-existing warnings. |
| `cargo test --locked --offline -p anvil --lib superbot::credential_tests` | 0 | 20 passed, 0 failed (15 existing credential/inline tests + 5 new collaborative tests in this module; plus separate persisted/malformed runs below). |
| `cargo test --locked --offline -p anvil --lib superbot::credential_tests::collaborative` | 0 | 4 passed, 0 failed. |
| `cargo test --locked --offline -p anvil --lib superbot::credential_tests::persisted_collaborative` | 0 | 1 passed, 0 failed. |
| `cargo test --locked --offline -p anvil --lib superbot::credential_tests::malformed_collaborative` | 0 | 1 passed, 0 failed. |
| `cargo test --locked --offline -p anvil --lib anvi::runtime_tests` | 0 | 15 passed, 0 failed (14 existing + new sink test). |
| `cargo test --locked --offline --workspace --no-fail-fast` | 0 | 37 test binaries/suites: 1703 passed, 0 failed, 52 ignored, 0 filtered out; doc-tests 0. |
| `npm --prefix frontend test -- --run` (temporary symlink to integration `node_modules`, removed after) | 0 | 149 test files passed, 1430 tests passed. |
| `npm --prefix frontend run build` | 0 | TypeScript + Vite build succeeded (ignored `frontend/dist` only). |
| `git diff --check` | 0 | No whitespace errors. |

(Note: the `superbot::credential_tests` module has 20 tests total; the 6 new collaborative/persisted/malformed
tests are included in that module count and were also run individually by name.)

## 6. Limitations / deferred (honest scope)

- **No real desktop / real model / real browser E2E in this task.** The wiring is verified through the real
  Rust state machine/store/policy/audit, real coordinator persistence/sanitizer, real encrypted catalog store
  and a fake `BrowserBroker`; no `agent-desktop`, WebView, Tauri app, Pi/model, local synthetic site or real
  credential was used. Coordinator/后续统一 E2E acceptance remains for spec §6 desktop scenarios.
- **Frontend was not changed** because the existing parser/card/modal already accepts this task/attachment
  shape; full existing frontend tests (1430) and build pass. Real desktop visual proof of the card remains
  part of later acceptance.
- **No coordinator lock held across runtime resume**; the continuation is invoked through the host seam
  installed by `host::start`. If `AnviRuntimeHandle` is absent, the fail-closed default simply persists the
  credential and emits the not-resumed host event.
- **Post-restart resume is intentionally safe-not-resumed**: `BrowserSessionMachine` does not persist pending
  auth requests, so after an app restart submit stores the credential and wakes the model with the
  not-resumed event; the next operator activation on the same persistent session/page auto-uses the saved
  credential (existing policy/prompt behavior). The card remains submittable/visible across restart.
- **Oversized/unsupported machine request ids** where `cred-card-<requestId>` exceeds 120 chars fail closed
  (no malformed card); the existing workspace `browser_auth_required` event and supervisor action remain
  visible for the model/user. Real operator request ids are bounded `auth-<n>`-style ids.
- **Operator core auth-wait behavior** (`superbot/browser/operator.rs`) was not modified (outside the
  allowed file scope); this task bridges the supervisor action to the trusted card and resumes a waiting
  `RuntimeCollaboration` on save. Real native child behavior on `CredentialUnavailable` remains covered by
  existing ARCH-03/05 tests and later desktop acceptance.
- No merge/push/tag and no global formatting pass; the tracked diff is limited to the files in §1.
