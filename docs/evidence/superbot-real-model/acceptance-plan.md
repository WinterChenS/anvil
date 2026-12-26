# Super Bot real-model acceptance plan (2026-12-26)

Scope: prove that Anvil's actual Super Bot coordinator, `SYSTEM_PROMPT` and
structured-operation path work against the real `deepseek-v4.1-flash` model
(`magpie/auto/deepseek-v4.1-flash`) through Anvil's bundled Pi runtime, not a
loopback fixture. These are automated, model-backed acceptance tests; real
desktop interaction is a separate check and is not claimed here.

## Environment and isolation

- Worktree: `/Volumes/work/anvil-wt/superbot-isolated`, branch
  `feature/superbot-isolated`.
- Dedicated cargo target: `CARGO_TARGET_DIR=/Volumes/work/anvil-target-superbot`,
  all cargo commands `--locked --offline`.
- Model endpoint: `http://127.0.0.1:3425/v1`, provider `magpie`, model
  `auto/deepseek-v4.1-flash`.
- Pi runtime: read-only staged Pi 1.11.0 bundle at
  `/Volumes/work/anvil-wt/pi-subagents-20261225/.tmp/pi-subagent-02/bundle-final`
  (node 24.16.0, `dist/bundle/cli.js`). Tests construct a test `BundledPi` from
  the verified entry points because the staged manifest is schema 2 while this
  worktree's `BundledPi::from_dir` accepts schema 1; no production loader was
  changed.
- Per-test temp `PI_CODING_AGENT_DIR`: `.tmp/real-model/scratch/<test>-<pid>-<nanos>/agent`
  (git-ignored, removed by a `Drop` guard even on panic), with isolated
  `models.json` (provider `magpie`, base URL above, local dummy apiKey, model
  `auto/deepseek-v4.1-flash`, `reasoning: true`, `contextWindow: 1048576`,
  `maxTokens: 384000`) and `settings.json` (`defaultProvider: magpie`,
  `defaultModel: auto/deepseek-v4.1-flash`, `defaultThinkingLevel: medium`).
- Every turn uses `pi::run` / `pi::command`: `--mode json -p -na -nc -ne -ns
  -np --no-themes --no-mcp --no-session --no-tools --system-prompt <SYSTEM_PROMPT>`,
  `PI_CODING_AGENT_DIR` pinned to the temp agent dir, `ANVIL_WORKER_DIR` empty.
- No `~/.pi`, `~/.anvil`, `/Applications/Anvil.app`, PATH Pi/nvm/global npm,
  real bridge/connector/channel/credential or unowned process is touched. No
  model response text is stored to disk or printed; only sanitized metadata
  (provider/model/stop reason/token counts/JSON status/operation kinds/field
  lengths/timings).
- Preflight: each ignored test first checks that the local endpoint answers
  `/v1/models` and lists `auto/deepseek-v4.1-flash`; it also verifies every
  staged bundle entry point exists. Missing bundle/endpoint/model makes the test
  panic clearly, never skip silently.

## Test cases

All four tests live in `src-tauri/src/superbot/real_model_tests.rs` and carry
`#[ignore = "requires local magpie deepseek-v4.1-flash endpoint + staged bundle"]`.
They are skipped in normal suites and run with `--ignored`.

### 1. Real prompt JSON adherence: structured `list_models` action

- Flow: call `pi::run` with the real `pi::SYSTEM_PROMPT` and a strict test user
  prompt that asks for one JSON object with a concise `reply` and a single
  `{"op":"action","name":"list_models","args":{}}` operation, without prose
  confirmation questions. Parse the final assistant text with `pi::parse_plan`.
- Assertions:
  - Pi JSON stream is valid, exactly one assistant `message_end`, provider
    metadata `magpie`, model metadata `auto/deepseek-v4.1-flash`, stop reason
    `stop`, no assistant error, non-zero input/output token metadata.
  - Parsed plan contains `Operation::Action { name: "list_models", .. }` with a
    JSON-object `args`, and no non-action operations.
  - `reply` is non-empty/concise (<= 200 chars) and contains no prose
    confirmation markers (`要不要我`, `请确认`, `是否要`, `请告诉我`, `？`, `?`).
- Purpose: proves the actual system prompt yields valid structured JSON from the
  real model instead of a prose confirmation question.

### 2. Real coordinator end-to-end with real reasoner

- Flow: build a test-only `Reasoner` that calls the same `pi::run` with
  `SYSTEM_PROMPT` and the isolated bundle (production host code is unchanged),
  plus a minimal fake `Backend` exposing the real action catalogue (`catalog()`),
  context, a read-only `list_models` prepare/execute recorder returning bounded
  models JSON, `emit_changed`, `bundled_pi`, `any_chat_running() == false` and
  log. Create `Superbot::new(temp data dir, fake backend, real reasoner, start)`,
  enable it, send the strict list-models user message, and wait (poll 50 ms,
  bound 180 s) until an action task completes.
- Assertions:
  - Exactly one reasoner invocation; turn metadata provider/model/stop/JSON
    parse are correct and operations include `action:list_models`; reply is
    concise and has no prose confirmation markers.
  - Fake backend received one `list_models` `prepare` with object args and one
    `execute` with `approved = false`; no browser call; no coordinator log
    warnings.
  - Timeline has the action task `动作 list_models` in `completed` state, no
    approval card, and messages are exactly `user` followed by `assistant`; the
    original user input text is preserved (user input priority), reply is
    concise without confirmation questions.
- Purpose: proves the whole Anvil coordinator + prompt + real deepseek path
  performs a structured host operation and returns a completed result instead of
  prose confirmation.

### 3. Real pending decision + proactive structured follow-up

- Flow: real reasoner via the coordinator receives a strict prompt asking for a
  single `pending` operation about choosing option A or B with concrete
  `title`/`background`/`options`/`next`, no prose question and no other
  operation. After the pending item is recorded, drive `tick` with a controlled
  clock one idle interval later inside the 08:00-22:00 local window.
- Assertions:
  - Parsed plan has exactly one `pending` operation with non-empty
    title/background/next and at least two options; reply has no confirmation
    markers.
  - Coordinator stores one concrete pending item; no action prepare/execute and
    no browser call occurred; messages before tick are `user` + `assistant`.
  - `tick` returns exactly one `followup` message containing the decision
    framing, background/options/next labels, the recorded pending title,
    background, each option and next step, and the unresolved closing line,
    without prose confirmation questions.
  - `tick` makes no extra model call (reasoner call count stays 1), no backend
    prepare/execute/browser call, no external write; the pending item remains
    recorded, `followed` has exactly one matching key, a second same-day tick
    returns `None`, and messages are `user`, `assistant`, `followup`.
- Purpose: proves the real model records a concrete pending decision and that
  proactive follow-up is host-generated once, offline from any extra model call.

### 4. Isolated model catalog loads via real Pi response

- Flow: verify the isolated `models.json` under the temp agent dir declares the
  `magpie` endpoint, deepseek model, reasoning/context/output limits; run
  `pi::run` with `SYSTEM_PROMPT` and a no-operation self-check prompt.
- Assertions:
  - Bundle `agent_dir` is the isolated scratch dir, `cli` ends with
    `dist/bundle/cli.js`, staged manifest `piVersion` is `1.11.0`.
  - Pi assistant metadata reports provider `magpie` and model
    `auto/deepseek-v4.1-flash`, stop reason `stop`, no error, non-zero tokens;
    parsed plan has no operations and no prose confirmation markers.
- Purpose: proves the isolated `models.json` loaded through Pi's real response
  and the Anvil command path selected the real deepseek provider/model rather
  than a mock or global profile.

## Commands

```text
# real-model ignored tests (must all pass)
CARGO_TARGET_DIR=/Volumes/work/anvil-target-superbot \
  cargo test --locked --offline -p anvil --lib superbot::real_model_tests \
  -- --ignored --nocapture --test-threads=1

# normal regression suites (must stay green; real-model tests stay ignored)
CARGO_TARGET_DIR=/Volumes/work/anvil-target-superbot \
  cargo test --locked --offline -p anvil --lib superbot
CARGO_TARGET_DIR=/Volumes/work/anvil-target-superbot \
  cargo test --locked --offline -p anvil --lib
CARGO_TARGET_DIR=/Volumes/work/anvil-target-superbot \
  cargo test --locked --offline -p anvil --test host_contract
CARGO_TARGET_DIR=/Volumes/work/anvil-target-superbot \
  cargo check --locked --offline -p anvil
```

## Pass criteria and limitations

- Pass: all four ignored tests pass against the live local
  `auto/deepseek-v4.1-flash` endpoint using the staged Pi bundle, repeated runs
  stay green, normal suites remain green, and logs/evidence contain only
  sanitized metadata (no prompt/completion/thinking content, no credentials).
- Limits: local magpie proxy only; no GUI/desktop session; no real user
  credentials (dummy local key in temp `models.json`); macOS arm64 host only;
  only structured `action:list_models`, `pending` and proactive follow-up paths
  are exercised on the real model. Browser tasks, approval cards, steer/stop,
  connectors/channels and Windows/Linux targets are outside this automated
  real-model acceptance.
