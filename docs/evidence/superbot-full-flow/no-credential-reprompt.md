# No credential re-prompt — never ask for already-supplied credentials unless the model requests an update (NO-CREDENTIAL-REPROMPT)

Worktree: `/Volumes/work/anvil-wt/no-credential-reprompt`, branch `fix/no-credential-reprompt`,
base `032c20f`. No GUI, agent-desktop, real site, real account or credential was used; all
tests run against synthetic refs/sentinel values and isolated temp catalog DBs. No dependency,
`Cargo.lock`, capability, permission or frontend source change.

Commit subject: `[SUPERBOT-BROWSER] Do not re-request already provided credentials; let model request updates`

## A. User complaint and the faulty auto-card rule

User feedback (2026-12-28, screenshot from failing E2E): user had already sent the site URL,
账号 and 密码; the host saved the credential encrypted. The host auto-fill failed (pointer overlay
bug now fixed) and the browser task handed off with a **credential card "安全存储 登录 <site> [添加]"**.
The bot then asked the user to fill/update the card, which is absurd because the exact-origin
credential was already supplied and safely stored.

Before this change:

- `OperatorCore::accept_observation` refreshed `credential_request` on every login-page observation;
  `force_handoff` / `force_structured_login_handoff` attached that request on every host forced
  handoff (fill failure, captcha/verification, submit cap, navigation timeout, host block/cancel),
  even when an exact-origin saved credential already existed.
- `native.rs::map_terminal_outcome` attached `observation.credential_request` on **every** model
  `handoff`, with no provenance check and no model judgement. `HandoffSnapshot` also fell back to
  `observation.credential_request` when the forced request was absent.
- Saved-login failure reasons could say `页面出现密码输入框，需要用户本人登录` / `需要用户本人接管`
  without telling the user their saved credential was still safe and the page was kept for takeover.
- Main Bot prompts unconditionally told the user to "接管页面或在凭证卡更新后重试".

## B. New provenance + model-request behaviour

### 1. Saved credential presence (`operator.rs`; existing `operator_credentials.rs` lookup reused)

- `OperatorCore` now tracks `saved_credential_checked`, `saved_credential_present: bool` and the
  single loaded `Option<SavedCredential>` (host memory only, never `Debug`/`Serialize`).
- On the first password-bearing observation of a task, `note_saved_credential_presence` calls
  `SavedCredential::for_observation(credential_database, observation)` once; later snapshots only
  read the cached boolean (no re-read/decrypt per snapshot). `prepare_saved_login` reuses the
  cached value and only falls back to a load if it was bypassed (setting `saved_credential_present`
  as well). `saved_credential_present` means "the user already supplied credentials for this exact
  origin" — including incomplete/sensitive/captcha pages, where no auto-fill happens.
- Latest sanitized `credential_request` metadata (site + observed field metadata, never values) is
  still refreshed from login observations so a model-requested update can attach fields later.

### 2. Auto-attached card is suppressed when a saved credential exists

- `OperatorCore::credential_request()` (the handoff card accessor, also used by
  `OperatorStatusSnapshot`, `OperatorSession::take_handoff` and `OperatorHandoff`) returns `None`
  whenever `saved_credential_present == true`. `credential_update_request()` exposes the latest
  sanitized metadata for a model-requested update only.
- `BrowserOperatorHost` / `OperatorSession` gain matching `credential_update_request()` and
  `saved_credential_present()`; the native `OperatorSessionHandle` trait forwards both.
- Forced handoff reasons are rewritten when a saved credential exists
  (`SAVED_CREDENTIAL_TAKEOVER_NOTICE`: `已保存凭证仍安全保存，页面已保留供接管，无需重新输入同一账号密码`):
  the legacy `页面出现密码输入框，需要用户本人登录` becomes
  `自动登录尚未完成，已保存凭证未能自动完成登录`, and fill failure, guard/document/origin/field
  mismatch, captcha/verification, invalid URL, submit cap and navigation-timeout handoffs all carry
  the takeover notice. No saved-login reason asks the user to re-enter the same credentials or
  fill a card.
  * Fill failure after retry: `已保存凭证自动填写失败，未提交登录；已保存凭证仍安全保存，页面已保留供接管，无需重新输入同一账号密码`.
  * Submit cap: `登录提交后页面仍显示登录表单，已达到提交次数上限；已保存凭证仍安全保存，页面已保留供接管，无需重新输入同一账号密码`.
- `force_handoff` / `force_structured_login_handoff` still record the latest sanitized metadata
  internally, but the externally visible handoff request is suppressed while saved credentials
  exist. Host-block/lost/hidden/cancel handoffs no longer carry a card either.
- When `saved_credential_present == false` (first-time login for the origin), behavior is preserved:
  host forced handoffs and model handoffs attach the fresh unresolved `credential_request` card,
  which is how the user supplies credentials.

### 3. Model-driven credential update request

- `operator_extension.rs::OUTPUT_SCHEMA`: added optional `"requestCredential":{"type":"boolean"}`
  (not in `required`, outcome enum unchanged, `additionalProperties:false`).
- `AGENT_PROMPT` instructions:
  * when the host auto-filled a saved credential, never ask the user to re-enter the same 账号密码
    and never tell them to fill a card in `reason`/`summary`;
  * loading/operation error/verification/ambiguous state → handoff **without** `requestCredential`
    (or `false`) and state what the user can do on the kept page;
  * only when the page explicitly shows the stored credentials are wrong/expired/invalid and the
    user must update them → handoff with `"requestCredential":true` and a brief reason that
    credentials need updating (never echo values);
  * first-time login without a saved credential: host supplies the card, model just hands off
    normally; `requestCredential` is only meaningful for handoff.
- `crates/anvil-session/src/native_lifecycle.rs`: `NativeStructuredOutput.request_credential:
  Option<bool>`; `parse_structured_output` accepts absent (`None`), `true`, `false`, and fails
  closed for every other present value (`"true"`, `1`, `{}`, `null`). `request_credential` is only
  consumed for `Handoff`; `Done`/`Blocked` ignore it.
- `native.rs::map_terminal_outcome`:
  * host forced handoff uses only `forced.credential_request` (the operator suppresses it when a
    saved credential exists; the old `observation.credential_request` fallback is removed);
  * model `handoff` with `saved_credential_present == true`: attaches
    `observation.credential_request` metadata **only** when `request_credential == Some(true)`;
    absent/false → `credential_request: None` (no card);
  * model `handoff` with `saved_credential_present == false` (first-time login): keeps the
    host-supplied sanitized card as before;
  * `credential_request` metadata never contains values (site + observed field metadata only) and
    `finish_browser_task` still sanitizes it through `credential::sanitize_runner_request`.

### 4. Saved-login fill bounded retry (`prepare_saved_login`)

- One transient `ok != true` host `fill` reply now triggers a bounded retry: the host re-checks the
  host block, re-observes through `observe_with_pointer`, re-validates the same document/exact
  origin/guard/no-captcha/no-verification and identical field slots (`verified_login_fills`), then
  retries that same fill once with the fresh verified ref. `MAX_SAVED_LOGIN_FILL_ATTEMPTS = 2`
  attempts total per field; host block or any origin/document/guard/captcha/field change stops
  immediately with a saved-credential handoff reason.
- Retry success returns to the normal Prepared observation; the model still chooses the submit
  control. No plaintext or secret value is logged or placed in a reason/progress/tool output.

### 5. Main Bot prompts truthfulness

- `pi.rs::SYSTEM_PROMPT` and `mod.rs::TASK_PROMPT_GUIDANCE` now make the card conditional:
  * result carries a credential card (first-time login with no saved credential, or model
    requested an update): explain card fill/update once, saving auto-continues/re-dispatches;
  * saved credential existed but auto-login did not complete and no card is attached: explain
    auto-login is incomplete and the Super Bot browser page is kept open for direct takeover; do
    **not** tell the user to re-fill the card or re-send the same 账号/密码. Only when the page
    shows 账号/密码错误/过期 and an update is actually needed may the user send updated site URL +
    账号/密码 in the next message or update when the card appears.
  * Prior no-marker/no-fabrication/no-secret-repetition rules remain.
- `prompt_tests.rs` updated for the conditional wording and asserts the old unconditional
  `可接管页面或在凭证卡更新后重试` phrase is gone.

## C. Safety boundaries

- Exact-origin saved credential lookup only (`SavedCredential::for_observation` canonical origin);
  no cross-origin reuse. Presence check runs once per task; no per-snapshot decrypt.
- Sanitized metadata only: site/displaySite/field label/placeholder/type/required/secret; no
  input values, no page body, no secret in reasons, progress, status, logs or attachments.
- Host forced handoffs with a saved credential never attach a card; `HandoffSnapshot` cannot fall
  back to metadata; model handoff requires explicit `requestCredential:true` and saved provenance
  for an update card.
- Fill retry stops on host block or any changed document/origin/guard/captcha/verification/field
  mapping; never submits, never auto-clicks, never retries beyond 2 attempts per fill.
- Parser fails closed on non-boolean `requestCredential`; outcome enum and `additionalProperties:
  false` unchanged.

## D. Tests and commands

Focused runs (synthetic fakes, isolated temp dirs, no GUI/real site):

- `CARGO_TARGET_DIR=/Volumes/work/anvil-target-superbot cargo test --locked --offline -p anvil superbot::browser::`
  — **177 passed, 0 failed**.
  * `saved_login_fill_failure_after_retry_hands_off_without_card_no_retry_or_secret`: two fill
    attempts (max 2) then handoff; `credential_request()` None; reason contains
    `已保存凭证自动填写失败，未提交登录` + takeover notice and no `凭证卡`; metadata still sanitized;
    no sentinels leaked; follow-up handoff executes nothing.
  * `saved_login_fill_retry_succeeds_then_model_submits`: first fill returns tool error, retry
    succeeds, remaining password fill runs, Prepared returns, model submit click reaches dashboard.
  * `saved_login_login_error_returns_to_model_without_auto_card_not_handoff`: login error returns
    to model without auto card; sanitized update metadata remains; host does not keyword-handoff.
  * `saved_login_otp_captcha_or_invalid_url_after_submit_forces_structural_handoff_without_card`
    and `saved_login_submit_attempt_cap_forces_handoff_without_card_no_retry`: no card, takeover
    reason; fields-only metadata retained.
  * `saved_login_prepare_fills_once...`, mismatch, hidden/lost, navigation-timeout and unavailable
    saved-credential cases updated to assert no auto card; wrong-origin/incomplete cases as above.
  * `operator_session_with_credentials_structural_handoff_suppresses_card_and_keeps_metadata` and
    `operator_session_first_time_login_forced_handoff_still_attaches_sanitized_request`: saved vs
    unsaved session-level card matrix (first-time card sanitized, saved handoff card absent).
  * Native tests: `terminal_mapping_matrix_never_trusts_upstream_complete_alone` covers first-time
    card, saved+absent/false no card, saved+true metadata card, forced suppressed vs kept, done/
    blocked ignore; `native_flow_saved_credential_model_handoff_card_requires_request_credential_true`
    and `native_flow_failed_saved_credential_reuse_hands_off_keeps_tab_without_card` cover the flow;
    `native_flow_forced_handoff_before_tick...` and `native_flow_model_handoff_keeps_tab...` stay
    first-time card cases.
  * Schema/agent-markdown tests assert optional boolean `requestCredential`, unchanged required/
    enum/additionalProperties, and prompt instructions for no re-entry / `requestCredential:true`.
- `CARGO_TARGET_DIR=/Volumes/work/anvil-target-superbot cargo test --locked --offline -p anvil superbot::prompt_tests::`
  — **9 passed, 0 failed** (including new conditional-card/no-reentry assertions).
- `CARGO_TARGET_DIR=/Volumes/work/anvil-target-superbot cargo test --locked --offline -p anvil-session structured_result_reader_parses`
  — **1 passed, 0 failed** (incl. absent/true/false and non-bool/null fail-closed cases).
- Full workspace with `CARGO_TARGET_DIR=/Volumes/work/anvil-target-superbot`:
  `cargo test --locked --offline --workspace` — exit 0,
  **1456 passed, 0 failed, 52 ignored** (ignored are pre-existing live/Pi tests requiring external
  runtime).
- `git diff --check` — exit 0.

## E. Limitations / follow-up

- No GUI, agent-desktop, real desktop E2E or real site/account was exercised here (per task
  constraint); synthetic desktop E2E for the fixed pointer/auto-fill path follows separately.
- Wrong/expired-credential update is tested synthetically (model `requestCredential:true` matrix +
  sanitized attachment); it is not tested against a real site account.
- Legacy planner/runners (`runner.rs`) outside the native browser-operator path were not changed;
  the native path is the delivered Super Bot browser flow.
- `vendor/onnxruntime/lib/libonnxruntime.dylib` and `frontend/dist` are ignored local build inputs
  copied from sibling worktrees only to satisfy the Tauri build script for tests; they are not
  part of the commit/worktree diff.
