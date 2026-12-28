# Super Bot inline login credential ingestion + auto-continue after credential card (2026-12-27)

Worktree: `/Volumes/work/anvil-wt/pi-superbot-integration` (base HEAD `323c87a`).
No new dependencies; no external service, real credential or user data touched.
All tests use synthetic values in isolated temp dirs.

Commit subject: `[SUPERBOT-INLINE-CRED] Use securely stored inline login credentials and auto-continue after credential card`

## A. Root cause

The user message already contained the target URL, account label and password
label (`打开… 账号：… 密码：…`), but `command_send` stored the raw text without
host-side credential extraction. The browser operator therefore found no saved
credential for the exact origin, handed off and rendered a credential card. The
user had to enter the same credentials again. Saving the card only wrote the
encrypted catalog row and marked the attachment resolved; it did not wake the
coordinator/model to continue or re-dispatch the interrupted browser goal. The
prompt also allowed two unhelpful behaviours seen in the screenshot flow:
claiming to inspect a kept manual-login tab (the operator owns a fresh isolated
tab and cannot see an old kept tab) and inventing a "masked placeholder" claim
without an actual host placeholder in the chat history.

## B. Host-side inline credential extraction

- New pure module `src-tauri/src/superbot/inline_credentials.rs`:
  `extract_inline_credential(text) -> Option<InlineCredential>` returns
  canonical `site` (origin via the shared `credential::canonical_origin`),
  `display_site`, `account`, `password` and `sanitized_text`.
- Detection requires all three parts: a valid `http://`/`https://` URL, a
  labelled account (`账号/帐号/账户/用户名/邮箱/account/username/email/login`,
  case-insensitive) and a labelled password (`密码/password/passwd/pwd`). Labels
  need `:`, `：`, `=` or a whitespace separator; labels inside URL spans are
  ignored; same-line spaces/Chinese punctuation, newlines, and quoted values
  (`"`, `'`, Chinese/Japanese quotes) are supported. Trailing sentence
  punctuation is trimmed. Bounds: account ≤ 512 chars, password ≤ 4096 chars,
  origin ≤ 200 chars, no NUL. Ambiguous multiple origins or multiple distinct
  account/password candidates fail closed and leave the text unchanged. Labels
  adjacent to ASCII credential values or hyphenated words do not split values.
- The sanitized text replaces every matched account/password value span with
  `[凭证已通过安全存储提供]` while preserving the URL and surrounding user
  text. Values equal to/containing the host marker are refused, so a later
  send of sanitized text is never re-processed as a new credential.
- `credential::canonical_origin` is now the single origin canonicalizer used by
  credential request validation, browser observation (`credential_site`) and
  inline extraction.
- `Backend` gained a default
  `store_inline_credential(site, account, password, now_ms) -> Result<(), String>`
  whose default is an unavailable error, so existing test backends compile
  unchanged. `HostBackend` implements it by encrypting through
  `superbot::host::store_inline_credential_payload` (`anvil_catalog::Store::open`
  + `anvil_catalog::secrets::protect` + `Store::store_credential`) under
  `superbot-login:<canonical-origin>`.
- The payload matches `SavedCredential::parse_saved_payload` exactly:
  `{site, requestId:"inline-<now_ms>", savedAt:now_ms, fields:{account, password}}`.
  Overwrite is allowed; no plaintext is returned, logged or included in errors.
- `Superbot::command_send` extracts before cleaning/queueing. On success it
  calls `store_inline_credential` first, then stores/queues only the sanitized
  text (Message, QueuedInput, prompt, `state.json`, snapshots all carry the
  marker, never the raw account/password). On store failure it returns a safe
  error and queues/persists nothing; without an inline pattern behavior is
  unchanged.

## C. Flexible saved-credential identity mapping

`browser/operator_credentials.rs::SavedCredential::fill_refs` still prioritises
exact observed keys, then maps one saved identity alias
(`account|username|email|phone`) onto the single observed identity slot that
has no exact saved key when an inline/other saved credential uses a different
identity key (for example saved `account` → observed `email`/`username`/`phone`,
saved `email` → observed `account`). Fill order, keys, field types, required and
secret flags and fresh observed ref ids remain observed-slot order; values stay
host-memory only (`SavedCredentialFill` is not `Debug`/`Serialize`).

Rejections remain fail-closed: wrong origin, non-login (no password), captcha,
OTP/verification, sensitive payment/authorization pages, missing required
fields, unmapped refs, unknown non-identity saved keys, more than one unmapped
saved identity alias, or more than one observed identity slot needing mapping
(`AmbiguousIdentity`). Existing exact-key C1/C2 behaviour is preserved.

## D. Auto-continue after credential card save

After a valid new `superbot_submit_credential` submission succeeds (encrypted
store call + attachment `resolvedAt`/`savedAt`/`savedFields` persisted), the
coordinator drops the state lock, emits the snapshot invalidation, then queues
the bounded/redacted host event via `queue_host_event` and wakes the worker:

> 【宿主事件】用户已通过凭证卡保存了站点 &lt;displaySite&gt; 的登录凭证（已加密存储）。如果最近有浏览器任务因该站点登录而交还用户，请根据最近对话中的原目标直接重新派发浏览器任务继续完成；宿主会在同源登录页自动使用已保存凭证，无需再向用户索要或复述密码。不要编造登录成功，等待真实任务结果；无法确定原目标时再简短询问。

No account/password values are in the event, no assistant text is hardcoded
(the model generates the acknowledgement/continuation), and replay, invalid
submissions, wrong-site/unknown-field attempts and store failures do not queue
an event or wake the worker.

## E. Prompt truthfulness and handoff wording

- `pi.rs::SYSTEM_PROMPT` now says: never repeat/echo/write credential values
  from chat; the host replaces them with a safe placeholder and stores them
  encrypted; only mention a placeholder when one actually appears in current
  input/history and never fabricate claims such as “聊天里我能看到的只有脱敏后的密码占位符”;
  wait for real task results rather than asking the user to resend credentials.
- Browser login handoff guidance tells the user to fill and save the credential
  card once; saving automatically continues/retries via the host event. It
  forbids claiming the operator will inspect a kept manual-login tab: the
  browser sub-agent uses a fresh isolated tab and cannot see manual login in an
  old kept tab; if the user logged in manually they can view that kept tab, or
  save the card so a new isolated task can auto-login.
- `TASK_PROMPT_GUIDANCE` in `superbot/mod.rs` carries the same concise rules
  for the per-turn task section. Prompt tests assert the new phrases while all
  prior prompt assertions remain intact.

## F. Automated verification

Rust commands run in the worktree with
`CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration` and `--offline`:

| Command | Result |
|---|---|
| `cargo test --locked --offline -p anvil --lib superbot::inline_credentials` | 8 passed; 0 failed |
| `cargo test --locked --offline -p anvil --lib superbot::credential_tests` | 9 passed; 0 failed (repeated 3×, stable) |
| `cargo test --locked --offline -p anvil --lib superbot::browser::operator_credentials_tests` | 10 passed; 0 failed |
| `cargo test --locked --offline -p anvil --lib superbot::browser::operator_tests::saved_account_credential_reuses_observed_email_login_fixture` | 1 passed; 0 failed |
| `cargo test --locked --offline -p anvil --lib superbot::prompt_tests` | 7 passed; 0 failed |
| `cargo test --locked --offline -p anvil --lib superbot::` | 329 passed; 0 failed; 17 ignored |
| `cargo test --locked --offline --workspace` | 1412 passed; 0 failed; 52 ignored across 28 targets; anvil lib 749 passed; 24 ignored |
| `git diff --check` | clean |

Log for the full workspace run: ignored
`.tmp/inline-credential-workspace.log`.

New/updated tests:

- `inline_credentials.rs` (8): exact user URL+#/path+账号+密码; same-line
  spaces/`=`/newline; all account/password aliases and case-insensitivity;
  canonical origin/display port; quotes/trailing punctuation; missing pieces
  and false positives (`账号密码` prose, labels inside URL query, `file:` URL,
  marker text, multiple distinct credential candidates); bounds/NUL/overlong
  origin vs long path; ambiguous multi-URL handling; payload schema and
  value-free errors; redacting `Debug`; sanitized text not re-processed.
- `credential_tests.rs` (+4 new, 5 existing updated): `command_send` FakeBackend
  store capture with canonical site/account/password (sanitized marker only in
  snapshot, prompt, `state.json`, logs; resending sanitized text does not call
  the store again); store failure rejects send with no queue/state/prompt leak;
  no-pattern send unchanged and no store call; credential-card submit queues
  the host event, exposes it to a captured `Reasoner` request with no values,
  and a scripted model ack re-dispatches a browser task to completion (generated
  replies, not hardcoded); existing valid/invalid/replay/restart tests updated
  to wait for the event request and prove replay/failure/restart never wake the
  model or mutate state, with zero plaintext in snapshot/state/catalog/logs.
- `operator_credentials_tests.rs` (+3, 7 existing): `{account,password}` →
  observed email/username/phone and saved `email` → observed `account` mapping,
  observed order/keys/refs preserved, exact-key priority preserved; ambiguous
  observed multi-identity, multiple unmapped saved identity aliases, no
  observed identity slot, unknown non-identity key, missing required field,
  wrong origin, captcha, sensitive page and non-login rejections; inline
  `HostBackend` storage payload encrypted in a temp catalog, row
  `superbot-login:<origin>`, values load back through
  `SavedCredential::load_for_origin`, ciphertext/catalog bytes contain zero
  plaintext, overwrite allowed, no other-origin row.
- `operator_tests.rs` (+1): full `OperatorCore` fake-host saved-login flow with
  stored `{account,password}` against an observed email+password form (two
  fresh fills, one controlled login control, dashboard transition, no sentinel
  leaks).
- `prompt_tests.rs` (updated assertions): new truthfulness/handoff phrases are
  present in `SYSTEM_PROMPT` and the per-turn task guidance.

## G. Security boundaries and limits

- Plaintext credentials only exist in host memory during extraction, the
  encrypted payload construction and the catalog `secrets::protect` call. Only
  ciphertext reaches `catalog.sqlite`; sanitized marker text reaches
  `superbot/state.json`, snapshots, prompts and logs. Error paths never echo
  account/password values.
- Extraction is intentionally conservative: only the listed labels and
  separators are recognized; ambiguous URLs/credentials fail closed (which
  means an unusual message can still fall through unchanged — a later iteration
  could broaden explicit labels or offer inline credential gestures instead).
- Unquoted values stop at common prose separators/whitespace; quoted values
  support spaces and punctuation. Passwords ending in sentence punctuation
  cannot be distinguished from sentence punctuation when unquoted, so users
  should quote such values.
- `store_inline_credential` remains unavailable by default for non-host test
  backends; production uses the real catalog encrypted store.
- No external login site, real account or real desktop/model E2E was run in
  this round; the browser operator flow is covered by fake-host unit tests and
  the coordinator event/continuation by scripted-reasoner tests. A later
  real-model/desktop follow-up can replay the screenshot flow end-to-end with
  an isolated synthetic page.
