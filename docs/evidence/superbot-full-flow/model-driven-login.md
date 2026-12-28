# Model-driven saved login planning + flexible Super Bot prompts (MODEL-DRIVEN-LOGIN)

Worktree: `/Volumes/work/anvil-wt/model-driven-login`, branch `feature/model-driven-login`,
base `1fe623b` (includes prior heuristic hotfixes `26c3d92` + `1fe623b`).
No new dependencies, no `Cargo.lock`/capability/permission/frontend change.
No GUI, agent-desktop, real site, real account, credential, meeting or microphone
was used; all tests use synthetic refs/sentinel values and isolated temp catalog DBs.

Commit subject: `[SUPERBOT-BROWSER] Let browser-operator plan saved-login submit and results`

User directive (2026-12-28): do not hardcode step logic; both Super Bot (Anvi) and
browser-operator should plan dynamically from the user goal, current context and
available capabilities; the Super Bot should plan flexibly from context + capabilities.

## A. Architecture before / after

### Before (host-heuristic saved-login flow)

`operator_credentials.rs`:

- `choose_login_submit` matched positive login label keyword lists
  (`LOGIN_SUBMIT_KEYWORDS` / `LOGIN_SUBMIT_EXACT` / disqualifiers,
  `登 录` → `登录` normalization and a site-adjacent third-party brand list) and
  scored a single host-chosen submit click (or Enter fallback).
- `classify_post_login` / `post_login_handoff_reason` keyword-classified the
  post-submit page (`登录失败`/`密码错误`, verification/payment/risk vocabulary)
  into `Succeeded` / `Waiting` / `Failed(reason)`.

`operator.rs` (`try_saved_login`):

- On a password-bearing login observation with an exact-origin saved credential,
  the host loaded/decrypted the credential, filled observed fields, chose and
  executed the submit control itself, then polled/classified the result
  host-side. A login error or a different login page label meant a host handoff;
  a dashboard whose menus mentioned `权限`/`授权`/`支付` was a past keyword bug
  (`1fe623b` patched that symptom only).
- The browser-operator model only saw the final success or forced handoff; it
  could not choose the real submit control or judge page content/errors itself.

### After (model-planned saved login, host structural safety only)

`operator.rs` (`OperatorCore` saved-login phases):

- `SavedLoginPhase::{Prepared, Submitted, Done}` (stored as
  `Option<SavedLoginPhase>`).
- `accept_observation` on a login page with an exact-origin saved credential:
  host still loads/decrypts the credential in host memory and fills observed
  fields via the existing verified host `fill` steps (field remapping, fresh
  pre-fill observation, document/origin/guard/captcha/verification checks,
  one fill attempt per task/page, secret never enters the model/tool/log).
  The host **stops after filling** (including the existing fresh pre-submit
  verification observation) and returns the filled observation with a bounded
  notice (`SAVED_LOGIN_PREPARED_NOTICE`: saved credential auto-filled, inspect
  snapshot and choose submit via `browser click` or `browser press Enter`, then
  observe/wait and decide next steps). Phase becomes `Prepared`.
- While phase is `Prepared`/`Submitted`, the model drives:
  * read-only methods (`snapshot`/`text`/`title`/`url`/`metrics`/`waitFor`) pass
    through; no handoff merely because a password field is present;
  * `click`/`press` on the login page are validated structurally by
    `operator_credentials::validate_model_login_action`; a valid action bypasses
    the generic `step_handoff_reason`/`fill_sensitive_reason` only for this
    allowed submit action;
  * `fill` and other act methods are rejected as normal tool errors (no bridge
    call, no automatic handoff, credential values never exposed);
  * rejected/unsafe clicks return a normal tool error `login_action_blocked`
    (no automatic handoff) so the model re-observes and replans.
- After an allowed submit `click`/`press`: host executes it, keeps the existing
  `wait_for_navigation_commit` wait, then runs a bounded **structural settle
  wait only** (`MAX_LOGIN_SETTLE_OBSERVATIONS = 12` observations, first
  immediate, `LOGIN_SETTLE_POLL_DELAY_MS = 500` ms between polls via
  `Host::wait_between_login_polls`, fake hosts keep an event-only no-op). It
  stops early on page leaving login (`!has_password`), host block, observation
  error, captcha, verification field or invalid URL. There is **no**
  post-login keyword classification.
  * Still-login page: model receives the latest observation with a bounded note
    (judge error/verification/handoff from page content; may retry a submit
    control with remaining attempts `MAX_SAVED_LOGIN_SUBMIT_ATTEMPTS - attempts`
    or call `structured_output` handoff). Credential request from the latest
    login form stays attached.
  * `!has_password`: phase `Done`, `credential_request` cleared, observation
    returned normally; the model continues reading the target page. A dashboard
    with `权限管理`/`授权管理`/`支付设置`/`订单管理` menus passes through as an
    ordinary observation.
- Bounded submit attempts: `MAX_SAVED_LOGIN_SUBMIT_ATTEMPTS = 3` clicks/presses
  per login page/task. At the cap with a still-login page (including a bridge
  tool error after the capped attempt), host forces handoff
  (`SAVED_LOGIN_SUBMIT_CAP_REASON`) with a fresh unresolved credential request;
  subsequent calls are refused without executing/observing again.
- `credential_request` is refreshed from every password-bearing observation
  (and preserved from `last_login_observation` when a later verification/captcha
  page has no password field), so a model `structured_output` handoff or a host
  structural handoff attaches the card. It is cleared only when the login page is
  left (success) or the observation no longer shows a password field.
- `force_structured_login_handoff` replaces the old saved-login failure
  keyword path; `prepare_saved_login` replaces `try_saved_login` (fills only,
  no submit step, no `choose_login_submit`).

`operator_credentials.rs`:

- Removed `choose_login_submit`, all positive login-submit label keyword/exact/
  disqualifier lists, label scoring, third-party brand list, `PostLoginOutcome`,
  `classify_post_login`, `post_login_handoff_reason`, `STILL_LOGIN_HANDOFF_REASON`
  and the post-login `looks_like_login_error` text heuristic.
- Added structural/model-driven helpers:
  * `validate_model_login_action(step, observation) -> Result<(), String>`:
    - `click`: requires a current-observation `ref` (no `selector`/`text`);
      target must be button-like (`tag=button`, `input` with kind
      `submit|button`, or `role=button`); excludes links (`a`/`link`),
      tabs/menus/options/checkables/switches/text inputs, `kind` checkbox/radio/
      hidden/link/file/image/reset/range/color/password, disabled controls
      (`RefEntry.disabled` from snapshot `disabled`/`aria-disabled`), and empty
      accessible name unless explicit `submit` kind.
    - `press`: only `Enter`/`Return` on a current-observation ref that maps to a
      password or identity login input (`observation::is_login_input_ref`:
      password/email/tel/username/account slots; excludes OTP/code/buttons/
      plain text).
    - Negative safety guard only (`LOGIN_ACTION_UNSAFE_LABEL_KEYWORDS`, bounded
      to register/sign-up, sign-out, forgot/reset, cancel, delete/remove,
      payment/order/transfer, authorization/grant, send): rejects those
      secondary/destructive controls (also spaced/zero-width obfuscated labels)
      and **never** requires a positive login label (no `登录`/`登 录`/`账号登录`/
      `钉钉` matching). A custom `继续` button or `登 录` button is allowed
      structurally. The guard is centralized here; prompt guidance tells the
      model to avoid method tabs, third-party/one-click login, forgot/register,
      checkboxes/links.
- Kept credential load/decrypt/decryption bounds, exact-origin matching,
  deterministic field-slot mapping + identity aliases, ciphertext/payload
  validation and the pre-fill guard (`fill_refs_for_observation`: captcha,
  verification text, sensitive login page, unmapped/unknown/ambiguous fields).
  Old pre-fill helpers no longer classify any post-login outcome.

`observation.rs`:

- `RefEntry.disabled: bool` is parsed from the snapshot row
  `disabled`/`aria-disabled` metadata, participates in the observation
  fingerprint, and is exposed in compact observation JSON only when true
  (`"disabled":true`, additive and omitted for enabled controls). It is consumed
  by the structural click/press guard.
- `is_login_input_ref` shares the deterministic credential field mapper for the
  bounded press-Enter check.

`host.rs`:

- Renamed the fake-friendly poll hook to `Host::wait_between_login_polls`
  (`AppHost` sleeps `LOGIN_SETTLE_POLL_DELAY_MS` = 500 ms); it is a structural
  settle delay, not a classification loop.

## B. Safety boundaries: host decides vs model decides

Host still decides structurally and never yields security/credential control:

- credential storage/decryption/exact-origin lookup, field-slot mapping,
  document/origin/guard verification before each fill, no plaintext in
  model/tool/log/output/errors/progress, one host fill attempt per task/page;
- bridge allow-list/param validation, owned-tab pinning, `__guard` injection,
  navigation-commit wait, host block/hidden/lost/tab-gate, confirmation/
  authorization/headed/ambiguous failure handling;
- structural submit-control validation (button-like, ref-bound, enabled, no
  link/tab/option/checkable/switch/text, limited negative secondary-flow
  guard), press-Enter only on login identity/password inputs;
- structural handoff triggers: host block, captcha, verification/OTP fields,
  invalid URL, observation failure, navigation-commit timeout, fill failure,
  bounded submit-attempt cap, and one saved-login attempt per task/page;
- credential card attachment (fresh unresolved request, metadata only).

The model decides semantically from page observations:

- whether/how to submit (`click` the actual submit ref or `press Enter` on the
  credential input), including custom/generic labels and after a wrong control
  leaves the page unchanged;
- whether a still-login page after submit means wrong password/error/loading/
  verification and whether to retry a submit control (within the host cap),
  keep observing, or call `structured_output` handoff with a reason;
- whether a non-login page satisfies the user goal and how to continue on it.

Super Bot (main coordinator) remains model-planned: it receives current
input/goals/tasks/approvals/timeline/capabilities/memory and chooses operations
dynamically; the host only validates/executes them. No hardcoded site flow or
fixed action sequence was added. `pi.rs::SYSTEM_PROMPT`,
`mod.rs::TASK_PROMPT_GUIDANCE`, and `operator_extension.rs::AGENT_PROMPT` now
explicitly reinforce dynamic replanning from real observations/results, avoiding
fixed site templates/selectors and repeated failures, and model-planned
saved-login submit/result handling (never typing/echoing credentials).

## C. Tests (fake hosts only, synthetic sentinels; no GUI/real site)

Updated/removed heuristic tests in `operator_credentials_tests.rs`:

- Removed `choose_login_submit_*` label-list tests and `classify_post_login*`/
  `post_login_handoff_*` keyword tests.
- Added `validate_model_login_action_accepts_button_like_submit_controls_without_label_keywords`
  (`登 录`, generic `继续`, custom `进入控制台`, role=button div, empty explicit
  submit; Enter/Return on password/email refs).
- Added `validate_model_login_action_rejects_links_tabs_checkables_disabled_and_text_controls`
  (links, tab/menuitem/option/checkbox/radio/switch, text inputs, disabled,
  non-button div, unnamed non-submit button, selector-only, unknown ref,
  non-Enter press, press on OTP/button, fill).
- Added `validate_model_login_action_negative_guard_blocks_secondary_flows_only`
  (register/forgot/sign-out/reset/payment/order/transfer/delete/authorize/send/
  cancel, spaced + zero-width obfuscations blocked; login/`账号登录`/`Sign in`/
  `继续` allowed without positive label requirement).
- Kept credential load/mapping/ciphertext/sentinel tests; sentinel debug test
  now exercises `validate_model_login_action`.

Updated operator tests in `operator_tests.rs`:

- `saved_login_prepare_fills_once_returns_observation_with_notice_and_no_click`:
  exact-origin saved login only fills 2 fields (no click/press), returns filled
  fresh observation + bounded notice, card set, read-only snapshot allowed.
- `saved_login_model_click_any_submit_label_executes_once_and_dashboard_menus_succeed`:
  both `登 录` and custom `继续` labels execute exactly one model click; settled
  dashboard containing `权限管理`/`授权管理`/`支付设置` succeeds; card cleared;
  navigation-commit wait precedes the settle observation.
- `saved_login_model_press_enter_on_password_ref_executes_one_press`: login page
  without a button; model `press Enter` on the password ref executes once (no
  click) and settles to dashboard.
- `saved_login_wrong_tab_role_is_a_tool_error_then_model_chooses_actual_submit`:
  method tab role is rejected as normal tool error (`login_action_blocked`, no
  handoff, no bridge call); model re-snapshots and clicks actual submit -> success.
- `saved_login_plain_wrong_button_allowed_page_unchanged_then_submit_succeeds`:
  plain non-risky method button structurally allowed, page unchanged, bounded
  still-login notice (`剩余 2 次`), model re-snapshots and picks actual submit ->
  success (proves no positive label matching).
- `saved_login_submit_attempt_cap_forces_handoff_with_fresh_request_no_retry`:
  3 attempts still login -> forced cap handoff with fresh unresolved card; no
  4th click/fill/observe.
- `saved_login_login_error_returns_to_model_with_card_not_handoff`: still-login
  `密码错误` page is returned to model with card and notice, no keyword handoff.
- `saved_login_otp_captcha_or_invalid_url_after_submit_forces_structural_handoff_with_card`:
  OTP/verification field, captcha, and invalid URL force structural handoff with
  fresh card; no retry after handoff.
- `saved_login_settles_bounded_async_spa_observations_then_dashboard`: two
  still-login settle observations then dashboard -> success with 2 bounded
  settle delays and one click.
- `saved_login_fill_failure_forces_handoff_fresh_request_no_retry_or_secret`.
- `saved_login_prepare_during_pre_act_grounding_returns_filled_observation_not_stale_action`.
- Preserved/adapted: origin/document/guard mismatch abort, hidden/lost target
  abort, captcha/OTP/incomplete/wrong-origin fallback untouched (pre-fill
  sensitive-login guard still rejects `确认支付`), session end-to-end prepare ->
  model click -> dashboard, session structural handoff with sanitized card,
  account->email alias fixture, navigation-commit timeout handoff, no sentinel
  leakage in tool/progress/status/card outputs.
- Generated operator prompt assertions extended in
  `generated_agent_extension_and_binding_are_isolated_private_and_exact` for the
  dynamic planning + auto-filled saved-login submit/result/normal-tool-error
  guidance; `prompt_tests.rs` extended for `SYSTEM_PROMPT` and new
  `task_prompt_guidance_reinforces_dynamic_planning_and_model_planned_login`.
- `observation.rs` snapshot test now covers raw/compact `disabled` metadata and
  fingerprint participation.

Commands run in the worktree (macOS host, `CARGO_TARGET_DIR=.tmp/cargo-target`
ignored in-worktree dir; existing `TAURI_CONFIG='{"bundle":{"resources":[]}}'`
test-build override for the absent ignored vendor dylib; `--locked --offline`):

| Command | Result |
|---|---|
| `cargo test --locked --offline -p anvil --lib superbot::browser::operator` | **75 passed; 0 failed; 0 ignored** |
| `cargo test --locked --offline -p anvil --lib superbot::browser::operator_credentials_tests` | **11 passed; 0 failed** |
| `cargo test --locked --offline -p anvil --lib superbot::browser::operator_tests` | **59 passed; 0 failed** |
| `cargo test --locked --offline -p anvil --lib superbot::` | **345 passed; 0 failed; 17 ignored** |
| `cargo test --locked --offline --workspace` | exit 0; 28 suites; **1446 passed; 0 failed; 52 ignored** |
| `git diff --check` | clean |

## D. Limitations / next acceptance

- Per task constraints, no GUI, agent-desktop, real browser session, real
  site/account/credential, meeting or microphone was launched or accessed.
  Synthetic observations/fakes prove the host state machine and structural
  guards; real-model synthetic desktop acceptance of the model-driven saved-login
  flow follows separately.
- The structural negative safety guard is intentionally a small bounded list, not
  a site-specific vocabulary; model prompt guidance plus structural control
  exclusions cover method tabs/third-party/one-click buttons when they are
  structurally identifiable (tabs/links/checkables are excluded; a plain
  role=button third-party control is left to model semantic choice as designed).
- `AppHost::wait_between_login_polls` sleeps a real bounded 500 ms only between
  structural settle observations; fake hosts keep the immediate event-only
  no-op so tests stay fast.
