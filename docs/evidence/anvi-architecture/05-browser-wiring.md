# ANVI-INT-01 — Wire collaborative browser runtime into main agent tools and operator launch

- Date: 2026-12-28
- Task: ANVI-INT-01 (brief `.tmp/anvi-browser-wiring-brief.md`; plan `docs/superpowers/plans/2026-12-28-anvi-collaborative-agent-plan.md`)
- Spec: `docs/superpowers/specs/2026-12-28-anvi-collaborative-agent-architecture.md`
- Worktree: `/Volumes/work/anvil-wt/anvi-browser-wiring`, branch `feature/anvi-browser-wiring`, base `8e62236`
  (ARCH-01..04 merged).
- Scope: Rust wiring + focused unit/integration tests + evidence only. No GUI, `agent-desktop`, real
  browser site, real account/credential, meeting or microphone was used. Ordinary agent browser path,
  legacy Super Bot operations/tests and frontend UI were left unchanged.

## 1. Deliverables / file map

| File | Purpose |
|---|---|
| `src-tauri/src/anvi/tool_backend.rs` (new) | `AnviSupervisorRuntime` runtime seam, `CollaborativeOperatorLauncher` seam, generic `AnviRuntimeBrowserToolBackend<R, L>` implementing `BrowserToolBackend`, production `NativeCollaborativeLauncher`. Handles open/observe/act/operator.start/send/wait/stop with bounded value-free JSON, single-flight operator handle/control map, terminal fallback, workspace-action visibility. |
| `src-tauri/src/anvi/operator_bridge.rs` | `AnviBrowserControl::perform_credential_injection`; `RuntimeCollaboration::emit_operator_event` auto-processes `SupervisorAction::InjectSavedCredential` through the host credential broker (no duplication; repeat pending state fails closed). |
| `src-tauri/src/anvi/mod.rs` | `mirror_outcome` now mirrors every supervisor action (`AskUserForCredentials`, `RequestCredentialUpdate`, `RequestUserTakeOver`, `InjectSavedCredential`, `SupervisorDecisionRequired`, `WaitingForUser`, `QuestionPending`, `WaitTimedOut`, `ActivationEnded`) into the workspace EventLog with bounded metadata (never values). Declares `tool_backend`. |
| `src-tauri/src/anvi/gate.rs` | Host-issued session `Write` grant per `browser:<session>` scope; ordinary click/fill/press allowed+audited under the grant; declared `SensitiveWrite` still always explicit one-shot; untrusted context retained for sensitive actions/audit but no longer escalates basic page-local browser interaction writes into per-click approval. Tests updated. |
| `crates/anvil-browser-session/src/machine.rs` | `act`/`handle_approval_needed` explicit-approval rule aligned: only declared `SensitiveWrite` always needs explicit approval; untrusted context is still passed to the gate/audit. Tests in `crates/anvil-browser-session/tests/questions_approvals.rs` updated. |
| `crates/anvil-agent/src/tools.rs` | Builtin `browser.act` risk changed `SensitiveWrite` -> `Write` (ordinary browser interaction under host session grant; credential-like fill still rejected by the browser session/broker guard); `browser.operator.send` schema gains optional `requestId`/`authDecision` and optional `instruction`. Catalog/policy contract tests updated. |
| `crates/anvil-agent/tests/agent_core_contract.rs` | Contract updated: browser.act is Write under host scope grant; SensitiveWrite (operator/machine declared) still needs one-shot approval and ignores standing grants. |
| `src-tauri/src/superbot/agent_loop.rs` | Test-only `TurnPolicy` authorize/approve helpers for direct policy assertions; existing browser workspace grant/audit behavior unchanged. |
| `src-tauri/src/superbot/agent_loop_tests.rs` | Browser act test updated to allowed-under-session-grant + audited; new direct `TurnPolicy` test proves browser Write grant executes and SensitiveWrite+untrusted requires explicit one-shot approval. |
| `src-tauri/src/superbot/browser/native.rs` | `OperatorSessionHandle for CollaborativeOperatorSession`; `NativeBrowserRuntime::prepare_collaborative_operator`; `run_collaborative_flow_with`/`run_collaborative` reusing existing PI-08/PI-04/PI-07 lifecycle over the existing session tab, reporting `Done/Blocked/Failed` through the collaboration sink, always `cleanup(true)` (never closes the session tab). Existing `run_native`/`run_native_with_previous` unchanged. |
| `src-tauri/src/superbot/browser/collab.rs` | Wrappers for collaborative session handle (`forced_handoff`, `credential_request`, `credential_update_request`). |
| `src-tauri/src/superbot/browser.rs` | `native` module and `BrowserTaskGuard` made crate-visible so the production collaborative launcher holds the existing single-flight browser guard. |
| `src-tauri/src/superbot/host.rs` | `host::start` registers `AnviRuntimeBrowserToolBackend<HostAnviBrowserRuntime, NativeCollaborativeLauncher>` on `Superbot` whenever `AnviRuntimeHandle` is managed (app handle/data dir/catalog DB). Missing runtime keeps `UnavailableBrowserToolBackend` fallback. |
| `src-tauri/src/superbot/mod.rs` / `tool_backend.rs` | Expose `tool_backend` module crate-wide; `ScriptedApprovalGate` kept as test seam with dead-code allowance. |
| `src-tauri/src/superbot/browser/native_tests.rs` | Fake-runtime collaborative flow tests: existing tab passed to collaborative prepare, no new/legacy tab prepare, `Done`/`Blocked` terminal reported via collaboration sink, cleanup always `keep_open = true`. |
| `src-tauri/src/anvi/runtime_tests.rs` | Runtime collaboration auto-injection tests (UserSupplied + Available auto-fill → `CredentialFilled`, no duplicate; Missing → no injection + model-visible `ask_user_for_credentials`; Rejected → no auto re-injection/re-prompt + `request_credential_update`); tool backend tests over real runtime with fake broker/launcher (open/observe/act credential-fill fail-closed/operator start/single-flight/wait cursor/answer/steer/stop/authDecision + page kept/no new tab). |
| `docs/evidence/anvi-architecture/05-browser-wiring.md` | This evidence file. |

## 2. Wiring architecture / behaviors

### 2.1 Main agent browser tool backend

`src-tauri/src/superbot/host.rs::start` constructs the main `Superbot`, then checks the managed
`crate::anvi::AnviRuntimeHandle` (registered in `desktop.rs` `.setup` before Superbot starts) and installs
`AnviRuntimeBrowserToolBackend` with the app handle, host data dir and catalog DB path. When the runtime is
unavailable the existing fail-closed `UnavailableBrowserToolBackend` stays default.

`AnviRuntimeBrowserToolBackend<R, L>` is generic over an `AnviSupervisorRuntime` trait implemented by
`AnviBrowserRuntime<B>` for any broker `B` (production `TauriBrowserBroker`, tests `FakeBrowserBroker`),
and a `CollaborativeOperatorLauncher` (production `NativeCollaborativeLauncher`, tests fake). Every method
returns bounded, value-free JSON or a bounded error:

- `open(url[, sessionId])` → `runtime.open`; returns `{ok, sessionId, tabId, url, title, textSummary,
  refsSummary?, authState, untrusted:true}` (no input values/raw DOM).
- `observe([sessionId])` → `runtime.observe_current`; same bounded observation shape + `authState`.
- `act(action, ref?, text?, url?, timeoutMs?)` → maps `click|fill|press|scroll|navigate|waitFor` into
  `anvil_browser_session::BrowserAct` (`FillValue::Text` for fill; `text` carries press key / scroll
  direction / waitFor condition). Credential-like refs/secret markers fail closed in
  `BrowserAct::validate_public` before any broker action. `SessionError::ApprovalRequired(id)` returns
  `{ok:false, approvalRequired:true, approvalId, action, sessionId}`; success returns a fresh observation
  summary + `action`.
- `operator_start(goal[, url][, sessionId])` → `runtime.start_operator_at` when `url` given, else
  `runtime.start_operator` (reuses the persistent owned tab; never opens a new tab for the operator).
  Returns `{ok:true, activationId, sessionId, tabId, cursor, reusedTab}`. Spawns a background thread that
  runs the collaborative launcher with the runtime collaboration sink and a control `mpsc` channel; the
  progress callback applies bounded `OperatorEvent::Progress` events; the thread applies a bounded terminal
  `Done/Blocked/Failed` event only if the machine activation is still active (native flow reports its own
  terminal through the sink, so no duplicate event). Per-session operator handle map enforces single-flight;
  the production launcher additionally holds the existing global `BrowserTaskGuard`.
- `operator_send(instruction?, messageId?, requestId?, authDecision?)` → maps to `Answer` when `messageId`
  is present, `AuthDecision { use_vault|ask_user|take_over|cancel, requestId, note }` when `authDecision`
  is present, `Steer` while an activation is `Running`, else `Continue`; routes through
  `runtime.send_supervisor_command`. Steer text is also forwarded to the native control channel. Result
  summarizes deliveries (value-free mirror payloads), actions and activation status.
- `operator_wait(afterSeq?, timeoutMs?)` → bounded poll (disjoint 100 ms iterations, timeout clamped to
  ≤ 20 000 ms) over `runtime.events_since` (machine operator events; serialized via bounded
  `mirror_payload_for_event`) and mirrored workspace events since the session's workspace cursor
  (supervisor action events). Returns
  `{ok, sessionId, cursor, events[], workspaceCursor, workspaceEvents[], activationId?, activationStatus?}`.
  Cursor semantics: `next_cursor` advances over newly read operator events, `workspaceCursor` over
  mirrored workspace events; a second call with the returned cursor and `timeoutMs:0` returns empty events.
- `operator_stop(reason?)` → forwards stop through the native control channel, calls
  `runtime.stop_operator` (keeps the persistent page/session open), frees the per-session handle, and
  returns `{ok, stopped:true, sessionId, reason?, deliveries[], actions[], activationStatus}`.

### 2.2 Real collaborative operator child launch

`superbot/browser/native.rs::run_collaborative` performs the same host preflight as the existing native
browser path (`preflight_native_browser`: gate/platform/policy/bundle/catalog/model/thinking validation),
builds `AppRuntime` and calls `run_collaborative_flow_with`:

- runtime method `prepare_collaborative_operator(tab_id, collaboration)` mounts
  `CollaborativeOperatorSession::prepare_on_session_tab(app, data_dir, catalog_db, tab_id, collaboration)`
  (`AppHost::attach_existing` → `OperatorSession::prepare_with_collaboration`). It never calls the legacy
  dedicated-tab `prepare_operator` and never creates a new tab.
- The existing native state machine (`launch_with_control`, `run_with_handle`, `observe_loop`, PI-04
  ticks, PI-07 steer/stop control, forced handoff detection, bounded outcome mapping) is reused unchanged.
- After the loop, `CollaborativeOperatorSession::report_outcome` emits the terminal `done|blocked|failed`
  event (`handoff` result → `blocked`) through the collaboration sink, then `cleanup(true)` keeps the
  existing session tab/page open on every exit path. `CollaborativeOperatorSession::drop` also keeps page.
- `OperatorSessionHandle` is implemented for `CollaborativeOperatorSession` (tab id, forced handoff,
  handoff/credential metadata, saved credential presence, progress, cleanup, terminal report).
- Existing `run_native`/`run_native_with_previous` and legacy dedicated-tab behavior/tests are untouched.

Production `NativeCollaborativeLauncher` holds `BrowserTaskGuard` for the run and refuses collaborative
launch unless native execution/platform/mode are active; a failure before mount leaves the machine
activation to the backend thread's terminal `Failed` fallback.

### 2.3 Auth auto-injection and model-visible auth actions

- `RuntimeCollaboration::emit_operator_event` forwards the operator event to the machine, then inspects
  `MachineOutcome.actions`: `SupervisorAction::InjectSavedCredential { request_id, .. }` triggers
  `AnviBrowserControl::perform_credential_injection` (implemented by `AnviBrowserRuntime`, host-only broker
  fill). `Available`/`UserSupplied` credentials therefore produce `CredentialFilled` (or
  Verification/Rejected/Unavailable) deliveries and the activation returns to `Running` without a
  credential card or user re-prompt. Repeating the same auth request is idempotently rejected by the
  machine's pending status (`RequestNotPending`/`DuplicateRequestId`), so no duplicate injection occurs.
  `Missing` recommends `AskUserForCredentials`, `Rejected` recommends `RequestCredentialUpdate` /
  `SupervisorDecisionRequired`; neither auto-injects. Supervisor `auth_decision=use_vault` still injects
  inside `handle_auth_decision` (existing path, covered by existing runtime tests).
- `RuntimeCore::mirror_outcome` mirrors all supervisor/auth actions as bounded workspace events
  (`BrowserAuthRequired`/`BrowserQuestion`/`Audit`/`TaskStatus`) with `source:"supervisor_action"` and
  action kind (`ask_user_for_credentials`, `request_credential_update`, `request_user_take_over`,
  `inject_saved_credential`, `supervisor_decision_required`, `waiting_for_user`, `question_pending`,
  `wait_timed_out`, `activation_ended`). `operator_wait` returns newly mirrored workspace events alongside
  machine operator events, so the main model sees `auth_required` metadata and can call `ask_user`/
  `browser.operator.send` authDecision. No credential card or value is fabricated; trusted UI card flow
  remains a later UI task.
- Value-free invariant: all mirrored payloads use `redacted_text`/`bound_text`/`bounded_fields`; tests
  assert the synthetic credential sentinel never appears in workspace events/audit.

### 2.4 Policy classification / grant rationale

- Builtin `browser.act` is classified `Write` (`requiresApproval: true` metadata still reflects write risk
  and the catalog prompt no longer prints the sensitive-only marker). `TurnPolicy` already issues a host
  `GrantKind::Session` `Write` grant for `browser:workspace-default`, so ordinary click/fill/press/
  navigate actions execute under the exact browser scope grant and are audited (`allowed by grant`,
  audit `grantId`). `TurnPolicy` still marks `untrustedContext` only for `SensitiveWrite` requests;
  `SensitiveWrite` never has a standing grant and requires an explicit one-shot ticket (verified by a new
  direct `TurnPolicy` test).
- `AnviActionGate` lazily issues a host session `Write` grant for the exact `browser:<sessionId>` scope
  (`AnviActionGate::ensure_session_write_grant`) on the first gate use of a session. `click/fill/press/
  hover` writes are allowed and audited under that grant; `SensitiveWrite` always produces
  `RequireApproval` and is never covered by a standing grant (existing one-shot approval/deny flow remains).
  The gate keeps `untrusted_context` on the policy request/audit for sensitive actions, but does not
  escalate ordinary page-local browser interaction writes on the owned isolated page into per-click
  approvals: these are direct page input on the host-owned tab, not external sensitive writes. The
  operator's structural safety guard (plan/operator safety state machine) and declared-sensitive approval
  remain authoritative; no site-keyword heuristics were added. Rationale mirrors the Muse principle:
  low-risk allowed browser interactions flow, sensitive writes/authorization require explicit approval.
- `crates/anvil-browser-session/src/machine.rs` aligned its explicit-approval condition with the gate:
  `SensitiveWrite` always needs explicit approval even if the gate returns `Allow`; ordinary untrusted
  interaction writes follow gate/grant while `untrusted_context` is still passed to the gate for audit.
- Existing legacy operator risk guards/handoff and ordinary agent browser path are unchanged; generic
  `anvil-agent` `PolicyEngine` untrusted-write escalation remains unchanged for non-browser tools/tests.

## 3. Tests added / updated

- `src-tauri/src/anvi/runtime_tests.rs` — **5 new tests** (plus the rewritten `act_uses_gate_audit_approval_and_mirrors_events`):
  1. `runtime_collaboration_auto_injects_user_supplied_and_available_credentials` (UserSupplied auto-fill
     → `CredentialFilled`, activation Running, duplicate auth request no duplicate fill, workspace events
     value-free; restart Available auto-fill).
  2. `runtime_collaboration_missing_credentials_show_ask_user_action_without_injection` (no broker fill,
     `WaitingUser`, machine `auth_required` event, workspace `ask_user_for_credentials` action visible,
     no inject action).
  3. `runtime_collaboration_rejected_credentials_do_not_auto_reinject_or_reprompt` (no injection, no
     card/re-prompt, workspace `request_credential_update` action visible, `WaitingSupervisor`).
  4. `tool_backend_services_browser_and_operator_tools_against_real_runtime` (open/observe/act mapping,
     credential-like fill fails closed, operator start reuses tab, single-flight duplicate rejected,
     wait cursor/events/workspace action visibility, answer/steer mapping + control-channel steer, stop
     keeps tab/no new tab).
  5. `tool_backend_operator_send_maps_auth_decision_and_missing_auth_is_visible` (auth_required metadata in
     wait, `ask_user_for_credentials` action, `authDecision=ask_user` mapping/WaitingUser, stop keeps
     page).
  Plus the rewritten `act_uses_gate_audit_approval_and_mirrors_events` (click/fill allowed+audited under
  host grant, credential-like fill fails closed, untrusted SensitiveWrite requires explicit approval and
  denial audited/mirrored).
- `src-tauri/src/anvi/operator_bridge.rs` — **1 new test**
  `collaboration_auto_injects_saved_credential_actions_only` (Inject action calls injection; AskUser does
  not).
- `src-tauri/src/superbot/browser/native_tests.rs` — **2 new tests**:
  `collaborative_flow_mounts_existing_tab_reports_done_and_keeps_page_open`,
  `collaborative_flow_handoff_reports_blocked_and_keeps_page_open` (fake runtime: collaborative prepare
  receives the existing tab id + sink, legacy `prepare_operator` never called, terminal event reported
  through collaboration, cleanup always `true`).
- `src-tauri/src/anvi/gate.rs` — gate tests rewritten/added: `write_actions_allowed_under_host_session_grant_and_audited`
  (click + untrusted fill allowed/audited with grant id), `sensitive_write_needs_explicit_one_shot_approval_even_untrusted`
  (one-shot once, denial audited, untrusted flag audited), `shared_gate` updated to SensitiveWrite.
- `crates/anvil-browser-session/tests/questions_approvals.rs` — untrusted tests updated: basic Write
  auto-allowed under gate allow while still passing `untrusted_context`; SensitiveWrite requires approval.
- `crates/anvil-agent/src/tools.rs` / `tests/agent_core_contract.rs` — risk metadata updated (browser.act
  Write; no builtin SensitiveWrite now exists; synthetic SensitiveWrite policy contract verified).
- `src-tauri/src/superbot/agent_loop_tests.rs` — browser.act test now asserts two calls execute under the
  host session grant with `allow`+`grantId` audit and no approval events; new
  `turn_policy_grants_browser_write_but_requires_explicit_sensitive_approval` verifies browser Write grant
  and SensitiveWrite+untrusted one-shot requirement.
- `src-tauri/src/superbot/tool_backend.rs` — `browser.operator.send` schema extended with optional
  `requestId`/`authDecision` (and optional `instruction`).

## 4. Verification (actual commands & results)

Environment: macOS arm64 host, pinned Rust 1.95.0 (`rust-toolchain.toml`), offline,
`RUSTUP_AUTO_INSTALL=0`, `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration` (external to worktree).
Ignored local build placeholders `frontend/dist/` (empty dir) and
`vendor/onnxruntime/lib/libonnxruntime.dylib` (empty file) were created for Tauri build-script resource
checks; they are gitignored/untracked and not part of the commit.

| Command | Exit | Result |
|---|---|---|
| `cargo check --locked --offline -p anvil --lib` | 0 | library compiles (only pre-existing warnings in unrelated modules). |
| `cargo test --locked --offline -p anvil --lib anvi::` | 0 | **35 passed, 0 failed** (includes new runtime/gate/operator-bridge/tool-backend tests). |
| `cargo test --locked --offline -p anvil --lib superbot::agent_loop_tests` | 0 | **14 passed, 0 failed**. |
| `cargo test --locked --offline -p anvil --lib superbot::browser::collab` | 0 | **12 passed, 0 failed**. |
| `cargo test --locked --offline -p anvil --lib superbot::browser::native_tests::collaborative_flow` | 0 | **2 passed, 0 failed**. |
| `cargo test --locked --offline -p anvil-agent -p anvil-browser-session` | 0 | `anvil-agent` **85 unit + 5 contract**; `anvil-browser-session` **10 unit + 11 auth_flow + 6 bounds_and_secrets + 9 collaboration + 9 questions_approvals**, all passed. |
| `cargo test --locked --offline --workspace -- --skip dispatch_policy_source_stays_narrow_and_native_state_keeps_extension_controls` | 0 | All workspace test targets passed: `anvil` lib **858 passed / 24 ignored** (1 filtered — see limitations), main/integration 6+34; `anvil-agent` 85+5; `anvil-browser-session` 10+11+6+9+9; `anvil-catalog` 126+1+42+1+3; `anvil-devtools` 55+12; `anvil-session` 359+2 (28 live ignored); doc-tests 0. |
| `git diff --check` | 0 | No whitespace errors. |

## 5. Limitations / deferred (honest scope)

- **No real GUI/desktop/real-site verification yet**: all tests use fake brokers/launchers/fake hosts,
  scripted reasoners, isolated temp dirs and an encrypted catalog sentinel; no `agent-desktop`, WebView,
  real Pi child/model, real login site or user credential was used. The production `NativeCollaborativeLauncher`
  and `native::run_collaborative` compile and are wired, while their end-to-end native dispatch path is
  exercised through the generic flow seam (`run_collaborative_flow_with`) with a fake runtime, and the
  backend through a fake launcher + real runtime/fake broker. Real desktop/model acceptance belongs to
  ARCH-07.
- **First-time credential card / trusted UI flow not built here**: `AskUserForCredentials` /
  `RequestCredentialUpdate` / `RequestUserTakeOver` are exposed as model-visible workspace events and
  operator decision targets (`ask_user` / `operator.send authDecision`), but no new trusted UI credential
  card or Tauri command is added (ARCH-06/07). Missing credentials never auto-fabricate values.
- **`browser.act` no longer gates every click via tool-loop approval**: ordinary click/fill/press/
  navigate run under the host-issued browser session Write grant and are audited; sensitivity is carried
  by structural/declared risk (credential-like fills rejected, declared `SensitiveWrite` always one-shot
  approval, operator safety guard retained). There is no per-page/site keyword classifier.
- **`operator_wait` returns availability-bounded pages**: it returns on the first new operator event or
  workspace event (or activation terminal/timeout) and may first surface a `progress` event before
  `page_report`; the model/supervisor calls again with the returned cursor. A wait never blocks longer
  than 20 s and `operator_send`/control delivery into an in-flight child remains bounded by the existing
  native control/timeout lifecycle (deep mid-turn interruption is not added here).
- **Path-dependent pre-existing test**: `superbot::actions::dispatch_tests::dispatch_policy_source_stays_narrow_and_native_state_keeps_extension_controls`
  fails in this worktree because its generated config path contains the substring `browser`
  (`anvi-browser-wiring`), matching the same environment-only failure already reported in ARCH-03; it is
  not caused by this diff. All other workspace tests pass with that single skip.
- **Platform**: unit/contract validation ran on macOS arm64 with pinned toolchain; Windows 10 22H2
  (`win-x64`) real-machine acceptance remains for ARCH-07/release gates. No merge/push/tag; no global
  formatter pass was run.
