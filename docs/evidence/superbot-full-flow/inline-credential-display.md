# Super Bot inline credential display vs model context separation (2026-12-28)

Worktree: `/Volumes/work/anvil-wt/preserve-user-display` (branch
`fix/preserve-user-message-display`, base HEAD `289c6e8`).
No new dependencies; no external service, real credential, real desktop or GUI
run touched. Every test value is synthetic in isolated temp dirs.

Commit subject: `[SUPERBOT-INLINE-CRED] Keep user-typed message visible while redacting model context`

## A. User feedback and root cause

After the previous round (`d798e66`) the user sent
`打开http://… 账号：admin 密码：…` and saw their own bubble changed to
`账号：[凭证已通过安全存储提供] 密码：[凭证已通过安全存储提供]`. Feedback:

> 输入的密码为什么会自动变成这个…如果用户直接提供了，那么直接使用不就好了？为什么要替换掉？

Root cause: `command_send` stored one `store::Message.text` that was both the
visible timeline text and the model-context text. It replaced that single field
with `inline_credentials::sanitized_text`, so the trusted UI, `state.json`
display and the prompt all lost the user's original typed message. The
encrypted credential store and model-context redaction were correct; conflating
the two used one field for two different audiences.

## B. Display text vs model context

- `store::Message` (camelCase serde) gains an optional `model_text: Option<String>`
  serialized as `modelText` with `#[serde(default, skip_serializing_if =
  "Option::is_none")]`. Old saved states without it load with `None` unchanged;
  non-credential messages never carry it.
- `store::message_model_text(&Message) -> &str` prefers a non-empty `model_text`,
  otherwise falls back to the visible `text`.
- `store::bound_message(&mut Message)` bounds both fields to `MAX_TEXT_CHARS`
  (`bound_input_attachments` moved behind it) and drops a `model_text` that is
  empty or identical to the visible text. `Persisted::bound` and
  `Inner::bound` both call it, so load and every write enforce the same bounds.
- `Superbot::command_send` with an inline credential still calls
  `backend.store_inline_credential(site, account, password, now)`
  first (fail closed on storage failure with the same safe error, no queue and
  no state side effects). On success:
  - `Message.text = clean_text(&raw_text, MAX_TEXT_CHARS)` — the user's own
    typed message, exactly as sent;
  - `Message.model_text = Some(clean_text(&credential.sanitized_text, MAX_TEXT_CHARS))`
    when it differs — the existing `[凭证已通过安全存储提供]` marker copy;
  - `QueuedInput.text = sanitized` — the model input, memory query and
    context fold use only that copy.
  Without an inline credential the path is unchanged (`model_text: None`).
- Every model-facing site reads `store::message_model_text`:
  `build_prompt_and_images` recent timeline, `compaction_prompt` candidates,
  `compact_context` `beforeChars`, `active_context_chars`, snapshot
  `contextChars`, `build_proactive_prompt` / `proactive_history_lines`,
  `proactive_memory_query`, and current input (`QueuedInput.text`).
- The trusted UI snapshot filters messages to the existing
  `id`/`role`/`text`/`at`/`attachments` shape (`message_snapshot_values`), so
  `modelText` never leaves the host through `superbot_snapshot` and the
  frontend IPC shape is unchanged; no frontend change was needed.
  `state.json` keeps both `text` and `modelText`.
- Prompt truthfulness (`pi.rs::SYSTEM_PROMPT`, `TASK_PROMPT_GUIDANCE`): the
  user's own message stays visible unchanged; only the model-context copy is
  redacted with the safe placeholder and stored encrypted; the model never
  sees raw values. It must not tell the user their message was replaced or
  claim “聊天里我只能看到脱敏占位符”; prior handoff/card auto-continue/kept-tab
  rules are kept verbatim.

## C. Security boundaries

- Because the user explicitly requires their own typed message to stay
  visible, the trusted-UI snapshot and `superbot/state.json` `messages[].text`
  now contain the user's original message (including an inline credential the
  user typed). That is the same boundary as ordinary chat input: local
  trusted UI storage, never logs, notifications, error strings or the model.
- `state.json` additionally stores the redacted `modelText`; the model-facing
  copy of every message is always the sanitized one (current input, recent
  timeline, compaction prompt/summary input, proactive prompt, proactive
  memory query and all context char accounting). Raw typed values never reach
  a `ReasonRequest`, `QueuedInput`, host event, snapshot `modelText` or log.
- The credential still lands only in the catalog encrypted store through
  `backend.store_inline_credential` (`superbot-login:<canonical-origin>`);
  browser auto-login, account→observed email/username mapping and the
  navigation-wait fix are untouched.
- A store failure still rejects the send with the safe error; nothing is
  queued, persisted or sent to the model.

## D. Limitations

- Messages already persisted before this change whose visible `text` was
  rewritten to the marker cannot be recovered automatically: the original
  typed values were never stored for display in that version. New messages
  keep the original text and all model context stays redacted.
- `state.json` now necessarily carries the user-visible typed text for
  credential messages (see §C); this is the requested behavior, not a
  regression of the model redaction boundary.
- Real desktop/model verification of the screenshot flow is left to the
  coordinator's follow-up run (this round intentionally launched no GUI or
  `agent-desktop`; another E2E may be active).

## E. Automated verification

Rust commands run in the worktree with
`CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration` and `--offline`:

| Command | Result |
|---|---|
| `cargo test --locked --offline -p anvil --lib superbot::credential_tests` | 13 passed; 0 failed |
| `cargo test --locked --offline -p anvil --lib superbot::store` | 5 passed; 0 failed |
| `cargo test --locked --offline -p anvil --lib superbot::prompt_tests` | 7 passed; 0 failed |
| `cargo test --locked --offline -p anvil --lib superbot::` | 335 passed; 0 failed; 17 ignored |
| `cargo test --locked --offline --workspace` | 28 targets; 1418 passed; 0 failed; 52 ignored (anvil lib 755 passed; 24 ignored) |
| `git diff --check` | clean |

New/updated tests:

- `store.rs` (2 new): `modelText` round-trips only when present and legacy JSON
  without it loads as `None` (serializes without `modelText`);
  `bound_message` bounds both fields and drops redundant/empty `model_text`.
- `credential_tests.rs` (4 new + 1 rewritten + 2 extended):
  - `command_send_keeps_user_typed_text_visible_and_redacts_only_model_context`:
    store receives canonical site/account/password once; snapshot
    user `text` is the typed original with no marker and no `modelText` key and
    unchanged message shape; prompt has marker/url and never the typed
    account/password; `state.json` keeps display text plus redacted
    `modelText`; resending the marker text does not call the store again;
    resending the typed text stores the same credential again and still keeps
    both views separated; logs never contain the values.
  - `inline_credential_model_context_stays_sanitized_in_history_context_chars_and_after_restart`:
    a later normal turn feeds the earlier message to the model timeline via the
    marker; snapshot `contextChars` counts the sanitized chars; a restart
    restores the visible original text while the next prompt still uses the
    marker.
  - `inline_credential_model_context_drives_compaction_prompt_and_before_chars`:
    auto compaction request carries the sanitized message text and marker, never
    the typed values; `coveredMessages`/`beforeChars` count the model text.
  - `inline_credential_model_context_drives_proactive_prompt_and_memory_query`:
    proactive prompt timeline and proactive memory query use the marker copy;
    snapshot still shows the typed original.
  - `legacy_state_without_model_text_loads_unchanged_and_stays_without_it`:
    a legacy state without `modelText` loads and prompts with its text, and
    stays without `modelText` after a new turn.
  - store failure test now also asserts the persisted state has no message and
    no marker; no-inline-pattern test asserts neither snapshot nor `state.json`
    carries `modelText`.
- `prompt_tests.rs`: `SYSTEM_PROMPT` asserts the display/model separation and
  no-rewrite truthfulness phrases; all prior phrases stay asserted.
- Existing credential-card tests are unchanged in behavior (no marker in state
  or snapshot before/after card submission; no raw values in snapshot, state,
  catalog or logs).

## F. Next steps

Coordinator: run the real desktop flow (send the screenshot-style message with
a synthetic account/password for an isolated page, observe the bubble
keeps the typed text, browser auto-login uses the stored credential) when the
single GUI slot is free; no product changes expected beyond this commit.
