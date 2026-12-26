# Super Bot secure login credential card + dynamic modal + host encrypted storage (2026-12-26)

Worktree: `/Volumes/work/anvil-wt/superbot-isolated`, branch `feature/superbot-isolated`.
No merge, push or tag; no new dependencies; `.qa/` untouched.

Code commits:

| Commit | Subject |
|---|---|
| `0c1cef5` | `[SUPERBOT-CORE] Hand off browser login credential requests and store submitted credentials encrypted` |
| `15a71ba` | `[SUPERBOT-UI] Render secure login credential card and dynamic credential modal` |
| (this file + captures) | `[SUPERBOT-EVIDENCE] Record secure credential card modal and encrypted storage evidence` |

## A. Host credential request from the real browser login handoff

- `src-tauri/src/superbot/browser/observation.rs` gained a deterministic
  `Observation::credential_request(request_id, created_at)` builder used only when
  `has_password` and the observed URL is a parseable `http`/`https` origin. It
  rejects file/javascript/relative URLs, userinfo, empty hosts and overlong
  origins. `site` is the canonical origin (`https://accounts.example.test`);
  `displaySite` is the host[:port] shown in the UI.
- Fields come from observed input metadata only: password/密码 → `password`
  (secret, required), email/邮箱 → `email`, account/账号 → `account`,
  username/用户名 → `username`, phone/手机/电话/tel → `phone` (`tel`),
  验证码/otp/verification/2fa → `otp`, code/pin → `code`, other labelled text
  inputs → `text`. Keys are deduplicated (`field`, `field-2`, …), at most 6
  fields are kept, labels/placeholders are sanitized and bounded, optional
  markers produce `required:false`, and a password field is always present.
  Empty/unlabelled refs fall back to `account + password`. No input value is
  read or emitted.
- `src-tauri/src/superbot/browser/runner.rs` carries `credentialRequest` only on
  login handoffs (other handoffs and non-handoff results carry none). Existing
  handoff fields/metrics/tab cleanup are unchanged.
- Coordinator `finish_browser_task` re-validates the request through
  `src-tauri/src/superbot/credential.rs`: stable `requestId = cred-<taskId>`,
  `createdAt` = host observation time, `resolvedAt` forced to `null`, only known
  `key/type/label/placeholder/required/secret` field keys kept (incoming
  `value`/extra keys dropped), unknown kind, bad site, empty/>6/duplicate fields,
  unknown field types or invalid labels fail closed with no attachment.
  `state.json` load re-validates credential attachments against their owning
  task and keeps only resolved metadata (`savedAt`/`savedFields`, never values).

## B. Trusted command `superbot_submit_credential` and encrypted storage

- New Tauri command `superbot_submit_credential` in
  `src-tauri/src/superbot/host.rs`, registered in `desktop.rs` and
  `APP_COMMANDS` (`src-tauri/src/lib.rs`), with minimal main-window-only
  permission `allow-superbot-submit-credential` in `permissions/anvil.toml` and
  `capabilities/main.json`; `tests/host_contract.rs` expected list updated. No
  other window/webview, HTTP path or browser-pane permission was widened.
- Args `{requestId, site, values:{key:string}, save:bool}`. The coordinator
  (`Superbot::submit_credential`) validates strictly: only those top-level keys,
  `save` must be `true`, `requestId` must be an unresolved credential attachment,
  `site` must match exactly, `values` keys must exactly match the request
  fields, required fields must be non-empty, optional fields may be empty,
  values must be strings, no NUL, per-field ≤ 4096 chars and total ≤ 16384
  chars. Errors mention only field keys/labels, never a submitted value.
- On success only: the payload JSON `{site, requestId, savedAt, fields}` is
  encrypted with the existing `anvil_catalog::secrets::protect(<catalog dir>)`
  and stored via `anvil_catalog::Store::store_credential("superbot-login:<origin>",
  ciphertext, nowRFC3339)` in the existing catalog secrets table (same pattern
  as `runtime/service.rs::add_custom_model`). The attachment is marked
  `resolvedAt`/`savedAt`/`savedFields` (keys only), persisted and the command
  returns only `{ok:true, requestId, site, savedFields, savedAt}`. Replay,
  wrong site, unknown/missing/extra fields, `save=false`, malformed payloads and
  store failures return `Err` with no store call, no state mutation and no event.
- `docs/superpowers/specs/2026-12-25-superbot-ipc.md` documents the attachment
  schema, command contract, bounds, encryption name and ACL.

## C. Frontend secure storage card + dynamic credential modal

- `client.ts` parses/validates the new `credential_request` attachment (field
  types, unique keys, password must be secret, resolved/saved metadata, stray
  values ignored) while unknown future attachment kinds remain skipped;
  `submitSuperbotCredential` invokes the real host command and validates the
  sanitized response.
- `CredentialCard.tsx` renders the Muse-style card inside the task/inline bubble:
  shield icon in a rounded square, 安全存储 title, 登录 <site> subtitle and a
  full-width rounded primary pill 添加. Saved/resolved state shows a check and
  已保存 with the button disabled.
- `CredentialModal.tsx` renders the centered rounded modal: shield header,
  安全凭证存储 title, dynamic 登录 <site> subtitle, close X, grouped light panel
  with readonly 网站 row and fields generated from the host schema (text/email/
  tel/password/numeric input modes, required markers, host labels and
  placeholders, autocomplete off / spellCheck false), show/hide eye toggle for
  secret fields, 保存到安全凭证存储 checkbox checked by default, footer 取消/输入.
  Unchecking disables submit and shows the honest hint (no fake save/autofill).
  Required validation is inline and focuses the first invalid field. Escape,
  backdrop, X and 取消 cancel without sending; focus is trapped in the dialog,
  the first field is focused and focus returns to the trigger on close. Submitting
  shows a busy state, calls the real host command, closes on success and updates
  the card to 已保存 (optimistic from the sanitized response + snapshot refresh);
  host errors stay inline with the form preserved. Values are never logged,
  echoed in errors, or written to state/storage.
- `superbot.css` adds semantic-token-only styles (no raw colors). `catalogue.ts`
  has full zh/en copy for the card, modal, labels, hints and errors.

## Automated verification (final)

Frontend run in `frontend/`; logs under ignored `.tmp/superbot-credential/`.

| Command | Exit | Result | Log |
|---|---|---|---|
| `./node_modules/.bin/tsc -b` | 0 | ok | `tsc-3.log` |
| `./node_modules/.bin/vitest run src/pages/superbot/__tests__ --maxWorkers=2` | 0 | 7 files, 77 tests passed | `focused-superbot-1.log` |
| `./node_modules/.bin/vitest run --maxWorkers=4` | 0 | **134 files, 1246 tests passed** (baseline 133/1239; +1 file / +7 tests, no deletions or weakening) | `vitest-full.log` |
| `./node_modules/.bin/vite build` | 0 | built (existing chunk-size warning only) | `vite-build.log` |

Rust run with `CARGO_TARGET_DIR=/Volumes/work/anvil-target-superbot` in the worktree root:

| Command | Exit | Result | Log |
|---|---|---|---|
| `cargo test --locked --offline -p anvil --lib superbot` | 0 | **116 passed; 0 failed; 4 ignored** (+11 vs prior 105: 5 observation builder, 1 runner non-login handoff, 5 credential coordinator/storage) | `cargo-superbot.log` |
| `cargo test --locked --offline -p anvil --lib` | 0 | **515 passed; 0 failed; 11 ignored** (baseline 504; +11 new) | `cargo-lib-2.log` |
| `cargo test --locked --offline -p anvil --test host_contract` | 0 | **32 passed; 0 failed** | `cargo-host-contract.log` |
| `cargo check --locked --offline -p anvil` | 0 | ok (existing warnings only) | `cargo-check.log` |
| `cargo build --locked --offline -p anvil` | 0 | desktop binary built for the isolated app wrapper | `cargo-build-desktop.log` |

Note: one earlier full `cargo test -p anvil --lib` run hit the pre-existing
timing-sensitive `superbot::pending_choice_tests::choose_pending_rejects_disabled_and_full_queue_without_touching_pending`
assertion before the worker poll raced the synthetic queue (`cargo-lib.log`);
the immediate rerun passed all 515 (`cargo-lib-2.log`) and the focused superbot
suite passed repeatedly. No product change was made for that flake.

New/updated tests:
- `browser/observation.rs` (5 tests): email+password origin/fields, phone+password+otp
  mapping, password-only and blank-ref fallback, invalid URL/non-login fail
  closed, key dedupe/6-field bound/label sanitization.
- `browser/loop_tests.rs` (1 new test + login handoff assertions): login handoff
  includes the site-bound `credentialRequest` with no value; non-login handoffs
  carry none.
- `superbot/credential_tests.rs` (5 tests): browser handoff sanitized/persisted
  with local-task requestId and restored; malformed requests dropped fail closed;
  valid submit encrypts via catalog (roundtrip unprotect, no plaintext in
  `state.json`/`catalog.sqlite`/snapshot), replay rejected before/after restart;
  invalid submissions (`save=false`, wrong site, missing request, empty required,
  extra/unknown/non-string/NUL/oversized values, unknown top-level keys, store
  failure) leave state untouched and error messages value-free; optional empty
  field excluded from payload and store helper error sanitized.
- `superbot/boundary_tests.rs` + `tests/host_contract.rs`: expected SUPERBOT
  command/permission lists include `superbot_submit_credential`.
- `frontend/.../__tests__/credential.test.tsx` (7 tests): card/modal/eye toggle/
  real command args/saved card and no value logging; dynamic phone+password+otp+
  optional fields with inline validation and focus; unchecked-save honesty;
  inline host error preserving form; Escape/backdrop/X/cancel focus restore and
  Tab trap; strict parser/forward-compatible unknown kind/value drop; English
  copy + semantic-only CSS.

## Real desktop verification (agent-desktop)

Environment: isolated temp wrapper
`.tmp/superbot-credential/AnvilDeskCredential.app` (bundle id
`app.anvil.superbotcredential`, freshly built `anvil` binary + copied
`libonnxruntime.dylib`), isolated `HOME/TMPDIR/ANVIL_DATA_DIR/ANVIL_WEBVIEW_DATA_DIR`
under ignored `.tmp/superbot-credential/run/`, `ANVIL_FRONTEND_DIST` at the
freshly built `frontend/dist`, schema-1 staged bundle
`.tmp/superbot-full-flow/bundle`, isolated synthetic config copied from the prior
rich-cards run, `/superbot` initial URL. No real `~/.anvil`, `~/.pi`,
`/Applications/Anvil.app`, accounts, connectors or credentials were touched.
Exactly one app instance at a time; closed with `agent-desktop close-app
AnvilDeskCredential` (`process_instance_exited`) and `pgrep`/`list-windows`
confirmed no own processes or windows remained.

Isolated synthetic seed: `state.json` with two browser `handoff` tasks carrying
host-shaped `credential_request` attachments — `task-cred-1` (accounts.google.com,
email + password) and `task-cred-2` (login.example.test, phone + password +
otp + optional note) — plus two short synthetic messages. All displayed text is
synthetic; no prompt, completion, thinking, credential data or real user data is
included in committed captures.

Verified interactions on the running app:

1. **Secure storage cards** (`01…`, `ax-01`): both seeded tasks rendered their
   shield card with 安全存储, 登录 <site> and a full-width blue pill 添加.
2. **Dynamic modal** (`02…`, `ax-02`): 添加 opened the centered rounded dialog
   安全凭证存储 with 登录 accounts.google.com, readonly 网站 row, required email
   field, required secure password field with 显示密码 switch, checked
   保存到安全凭证存储 checkbox and 取消/输入 buttons; the first field was focused.
3. **Honest unchecked behavior** (`03…`, `ax-03`): unchecking 保存到安全凭证存储
   set checkbox value 0, displayed the unchecked hint and disabled 输入; checking
   it again re-enabled submission. No host command ran.
4. **Password visibility + real submission**: typed synthetic email and password
   into the real WebView inputs via `agent-desktop type --headed` (the semantic
   `type`/`set-value` paths did not apply to this WebKit input and were
   confirmed empty), toggled 显示密码 (password textfield lost `secure` and
   became `隐藏密码`/checked) and toggled it back (`secure` restored). Clicked
   输入: the modal closed, the accounts.google.com card became ✓ 已保存 with a
   disabled button, and the second card stayed 添加 (`04…`, `ax-04`).
5. **Real encrypted storage**: after submit `state.json` showed the attachment
   `resolvedAt`/`savedAt`/`savedFields ["email","password"]` with no `values` key
   and no plaintext; the isolated `catalog.sqlite` had exactly one `secrets` row
   named `superbot-login:https://accounts.google.com` (210-byte ciphertext,
   `created_at` 2026-12-26T07:50:21Z), `credential.key` was 32 bytes mode 0600.
   Independent verification recomputed the nonce/tag keystream: tag matched,
   decrypted JSON had keys `fields/requestId/savedAt/site`, `requestId` was
   `cred-task-cred-1`, `fields` had `email`/`password`, and both synthetic values
   matched. Raw bytes of `catalog.sqlite`, `state.json` and `anvil.log` contained
   neither synthetic value.
6. **Second schema** (`05…`, `ax-05`): opening the login.example.test card showed
   dynamic 手机号 (tel, required), 密码 (secure, required), 验证码 (otp, required)
   and optional 备注（可选） fields; 取消 closed without sending or changing state.
7. **Restart restoration** (`06…`, `ax-06`): quitting and relaunching the same
   isolated data restored the accounts.google.com card as ✓ 已保存 (disabled),
   left the unresolved card offering 添加, and kept the persisted ciphertext. The
   one transient real-model reply that appeared during the session (triggered
   outside the credential flow) was removed from the isolated state before the
   final clean captures; no prompt/completion text is committed.

Committed evidence: `docs/evidence/superbot-full-flow/credential-storage/*.png`
(window-only captures) and `docs/evidence/superbot-full-flow/credential-storage/ax/*.json`
(sanitized interactive AX controls only; text-field/static values omitted, no
credentials, prompts, completions or thinking).

## Limitations and follow-up

- Real external login pages and real accounts were not touched; automated real
  browser login detection/field derivation is covered by Rust observation/loop
  tests and the desktop run used a seeded host-shaped credential request (same
  pattern as the prior rich-cards evidence). A live external site E2E remains a
  follow-up requiring explicit user-provided test accounts.
- The credential is stored for later use in the host's encrypted catalog store;
  automatic filling of the still-open browser tab after saving is not implemented
  (the saved card confirms storage; the user can return to handoff/login manually).
- macOS `agent-desktop type --headed` was required for WebKit text entry because
  semantic `type`/`set-value` did not apply to the React-controlled inputs; the
  final typed values were verified through the secure toggle, real submit and
  encrypted roundtrip, never in committed evidence.
- Dark theme tokens are covered by the CSS token tests but the desktop captures
  were taken in the isolated light preference.
