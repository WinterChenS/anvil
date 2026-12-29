# SITE-FIELDS-01 — Ignore hidden snapshot inputs in credential field planning

- Date: 2026-12-29
- Task ID: `SITE-FIELDS-01`
- Worktree: `/Volumes/work/anvil-wt/anvi-site-fields` (branch `feature/anvi-site-fields`, base `641f21a`)
- Commit message: `[SITE-FIELDS-01] Ignore hidden snapshot inputs in credential field planning`
  (hash recorded by coordinator/review; this file is committed with it)
- Status: PASS for focused and full Rust workspace tests. No real site, real account, real credential,
  Tauri app, WebView, Pi process or GUI was used by this worker. No frontend files changed. No merge/push/tag.

## 1. Problem observed on the user-authorized login site (coordinator reproduction)

A user-provided inline credential was already encrypted and stored under the exact login origin, and the
page showed the visible login form (`账号 / 手机号`, `登录密码`, `登 录`). The browser operator still reported
`auth_required(credentials_missing)` with four credential fields:

1. `phone` / `tel` / `账号 / 手机号`
2. `password` / `password` / `登录密码`
3. `field` / `text` / `command...`
4. `field-2` / `text` / `filter...`

Fields 3 and 4 are hidden/offscreen DOM inputs (`visible:false` in the runtime snapshot) such as command
palette or filter boxes. The page report `refsSummary` only listed the visible controls. Auto-injection then
failed because the saved payload carries `account` + `password`: `account` maps onto the visible `phone`
alias, but the required `field` / `field-2` slots have no saved value, so `SavedCredential::fill_refs`
returned `MissingRequiredField` → host `credential_unavailable` → supervisor decision / blocked page. No
credential card existed (the saved credential already existed), so the user was left blocked.

## 2. Root cause

`Observation::set_flags` already ignores hidden snapshot rows for `has_password` / `has_captcha`, but the
credential field planning seam did not:

- `credential_field_from_ref(entry)` (shared by `credential_field_slots`, `has_verification_field` and
  `is_login_input_ref`) never checked `entry.visible`. Hidden text inputs with a label/placeholder therefore
  generated required `field`/`text` credential slots, entered `credential_request().fields` and the
  collaboration `credential_fields_meta`, and broke saved-credential fill plans.
- `has_verification_field()` therefore counted hidden OTP/code inputs as a visible verification takeover.
- `is_login_input_ref(entry)` accepted hidden login inputs (so a press Enter structural check could act on a
  hidden field).
- `observation_text()` in `operator_credentials.rs` scanned all refs including hidden ones, so a hidden OTP
  or sensitive label could trigger the verification/sensitive-page pre-fill rejection even after slot
  filtering.

## 3. Fix (structural visibility filtering only)

No site keyword blacklist was added: `command...` / `filter...` are not special-cased; any snapshot row with
`visible:false` is ignored structurally.

| File | Change |
|---|---|
| `src-tauri/src/superbot/browser/observation.rs` | `credential_field_from_ref` returns `None` for `!entry.visible` (one structural guard covering slot planning, verification detection and login-input validation). `credential_field_slots` skips hidden refs before slot/key accounting; `has_verification_field` filters to visible refs; doc comments note visible-only semantics. Existing fallback (`account` + `password` slots when no visible input exists) and `from_snapshot_items` default (`visible` missing ⇒ visible, conservative for older runtimes) are unchanged. |
| `src-tauri/src/superbot/browser/operator_credentials.rs` | `observation_text` skips hidden/offscreen ref rows, keeping title/summary/focused and visible ref names only for the verification/sensitive login-page guards. |
| `src-tauri/src/superbot/browser/observation.rs` tests | New `hidden_command_and_filter_snapshot_inputs_do_not_become_credential_fields`: real-site-shaped snapshot (`from_reply`) with visible `tel` `账号 / 手机号`, visible `password` `登录密码`, visible submit `登 录`, plus `visible:false` `command...`, `filter...`, confirm `password` and OTP fields. Asserts `credential_field_slots` yields only `phone` + `password` (`@1`/`@2`), `credential_request` fields exclude the hidden rows, `has_verification_field` is false, and `is_login_input_ref` rejects every hidden row (while still accepting the visible phone/password inputs). |
| `src-tauri/src/superbot/browser/operator_credentials_tests.rs` tests | New `hidden_command_and_filter_snapshot_inputs_do_not_block_saved_account_phone_fill`: encrypted temp catalog seeded with synthetic inline-shaped `account` + `password`; the same snapshot shape maps through `SavedCredential::fill_refs_for_observation` to exactly two fills (`phone` ← `account` alias, `password` ← `password`, refs `@1`/`@2`, values only in memory) with no hidden ref targets, no verification rejection, no `command`/`filter` in request metadata; pressing Enter on the hidden password ref `@6` is rejected structurally. |
| `src-tauri/src/superbot/browser/operator_tests.rs` tests | New `saved_login_prepare_ignores_hidden_command_and_filter_snapshot_inputs`: `OperatorCore` over `FakeHost` with the hidden-input login snapshot prepares saved login successfully (no handoff), executes only two `fill` steps (`@1` account value, `@2` password value), never targets hidden refs `@4`–`@7`, returns the prepared notice, keeps `credential_request` absent, and leaks no synthetic sentinel. This exercises the same hidden-slot failure that previously produced `credential_unavailable`. |

## 4. Identity alias mapping confirmed

Visible slots are `phone` (`type=tel`, `账号 / 手机号`) + `password` (`type=password`, `登录密码`). Saved
inline payload is `account` + `password`. `SavedCredential::fill_refs` maps the single saved identity alias
`account` onto the single observed identity slot `phone` and keeps exact `password`; the resulting plan has
two fills pointing only at visible refs (`@1`, `@2`). `fill_refs_for_observation` no longer fails because
of filtered hidden fields.

## 5. Validation (commands and actual numbers)

Environment: macOS host, pinned toolchain, dedicated target dir and offline locked Cargo:

```text
CARGO_TARGET_DIR=/Volumes/work/anvil-target-site-fields RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline -p anvil --lib 'superbot::browser::observation'
  -> 8 passed; 0 failed; 0 ignored (941 filtered out)

CARGO_TARGET_DIR=/Volumes/work/anvil-target-site-fields RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline -p anvil --lib 'superbot::browser::operator_credentials'
  -> 12 passed; 0 failed; 0 ignored (929 filtered out)

CARGO_TARGET_DIR=/Volumes/work/anvil-target-site-fields RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline -p anvil --lib 'superbot::browser::operator_tests'
  -> 63 passed; 0 failed; 0 ignored (878 filtered out)

CARGO_TARGET_DIR=/Volumes/work/anvil-target-site-fields RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline -p anvil --lib 'anvi::'
  -> 48 passed; 0 failed; 0 ignored (893 filtered out)

CARGO_TARGET_DIR=/Volumes/work/anvil-target-site-fields RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline --workspace --no-fail-fast
  -> 37 suites: 1718 passed; 0 failed; 52 ignored (base was 1715 passed; +3 new regression tests)

git diff --check
  -> clean
```

Existing hidden SPA/login-field tests (`hidden_login_form_left_in_spa_dom_is_not_a_sensitive_login_observation`),
saved credential identity-alias/bridge tests, operator tests and collaboration tests all remain passing in
the full workspace run. One intermediate full-workspace parallel run hit the pre-existing timing-sensitive
`anvi::runtime_tests::tool_backend_stop_active_operators_keeps_page_and_allows_same_tab_restart` flake
(`stop_active_operators()` returned 0 under CPU contention; this task does not touch that code); the test
passed focused and in the final clean full-workspace run recorded above.

## 6. Limitations / follow-up

- No real-site or real-credential access was performed by this worker. End-to-end retest on the user-authorized
  site (isolated app, user-authorized isolated data) remains for the coordinator.
- No UI/credential-card flow changes: when a saved credential exists and fill is still unavailable for other
  reasons, the existing supervisor action / workspace events remain the model's source of truth; wording that
  suggests a card is not changed in this task.
- Snapshot rows that omit the `visible` field remain treated as visible (existing conservative convention);
  the runtime reports `visible:false` for hidden inputs.
- Real desktop / Windows / Linux E2E not run; only Rust unit/integration tests with synthetic snapshots,
  temporary catalog DBs and synthetic sentinels.
