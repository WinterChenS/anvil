# SUPERBOT-PROMPT real-model acceptance (2026-12-26)

Worktree: `/Volumes/work/anvil-wt/superbot-isolated`, branch
`feature/superbot-isolated`, HEAD at start `06573bc` (`[SUPERBOT-PROMPT]`
coordinator prompt / prompt state / proactive wake refinement).
Dedicated cargo target: `CARGO_TARGET_DIR=/Volumes/work/anvil-target-superbot`.
All cargo commands used `--locked --offline`; no dependency, schema, technology
stack, frontend or UI change was made. No merge, push, tag or install was
performed. `.qa/` was pre-existing untracked local data and was neither edited
nor committed.

## 1. User requirement

"你写好完整的测试用例，anvil要对接真实的大模型deepseek-v4.1-flash去运行，全部都能跑通"
— complete test cases running through Anvil's actual Super Bot prompt and
coordinator against real `deepseek-v4.1-flash`, all passing.

## 2. What was added

New ignored test module `src-tauri/src/superbot/real_model_tests.rs` (declared
in `src-tauri/src/superbot/mod.rs`), four tests, each marked:

```text
#[ignore = "requires local magpie deepseek-v4.1-flash endpoint + staged bundle"]
```

1. `real_prompt_json_adherence_lists_models_via_structured_action`
2. `real_coordinator_end_to_end_list_models_with_real_reasoner`
3. `real_pending_decision_and_proactive_followup`
4. `isolated_models_json_loads_and_reports_real_provider_model`

See `docs/evidence/superbot-real-model/acceptance-plan.md` for the full
case/flow/assertion/isolation matrix.

Test isolation and preflight:

- Model endpoint: `http://127.0.0.1:3425/v1`, provider `magpie`, model
  `auto/deepseek-v4.1-flash`.
- Pi runtime: read-only staged Pi 1.11.0 bundle at
  `/Volumes/work/anvil-wt/pi-subagents-20261225/.tmp/pi-subagent-02/bundle-final`
  (node 24.16.0, `dist/bundle/cli.js`). The staged manifest is schema 2 while
  this worktree's `BundledPi::from_dir` accepts schema 1, so the test constructs
  `BundledPi` from verified entry points and manifest `piVersion`/`nodeVersion`
  without writing to or modifying the staged tree.
- Each test creates its own temp `PI_CODING_AGENT_DIR` under the git-ignored
  `.tmp/real-model/scratch/<test>-<pid>-<nanos>/agent` with isolated
  `models.json` (magpie provider/base URL, dummy local apiKey, deepseek model,
  reasoning true, contextWindow 1048576, maxTokens 384000) and `settings.json`
  (default provider/model + medium thinking). A `Drop` guard removes the whole
  scratch dir on success or panic.
- Every ignored test starts with an endpoint preflight (`/v1/models` must answer
  200 and list `auto/deepseek-v4.1-flash`) and verifies the staged bundle files
  exist. If bundle/endpoint/model is unavailable the test panics with a clear
  message; it never skips silently.
- Every model turn runs `pi::run` with the real `pi::SYSTEM_PROMPT` and the
  `pi::command` isolation flags (`--mode json -p -na -nc -ne -ns -np
  --no-themes --no-mcp --no-session --no-tools --system-prompt ...`,
  `PI_CODING_AGENT_DIR` temp, `ANVIL_WORKER_DIR` empty).
- No `~/.pi`, `~/.anvil`, `/Applications/Anvil.app`, PATH Pi/nvm/global npm,
  real bridge/connector/channel/credential or unowned process was touched. Pi
  runtime cache/auth files written inside the isolated temp agent dir are
  removed with the scratch dir; no real user profile was read or modified.
- Only sanitized metadata is printed/stored: provider, model, stop reason, token
  counts, JSON parse status, operation kinds, field lengths, timings, counts.
  Prompts, reply/completion text, thinking blocks and generated pending
  title/background/options/next text are never printed or written to logs or
  evidence (thinking blocks are only counted).

## 3. Results — real-model tests (all pass)

Command (same for every run):

```text
CARGO_TARGET_DIR=/Volumes/work/anvil-target-superbot \
  cargo test --locked --offline -p anvil --lib superbot::real_model_tests \
  -- --ignored --nocapture --test-threads=1
```

| Run | Exit | Result | Finished | Log |
|---|---|---|---|---|
| 1 | 0 | 4 passed, 0 failed, 0 ignored (499 filtered) | 15.41s | `.tmp/real-model/real-model-1.log` |
| 2 | 0 | 4 passed, 0 failed, 0 ignored | 15.74s | `.tmp/real-model/real-model-2.log` |
| 3 | 0 | 4 passed, 0 failed, 0 ignored | 15.52s | `.tmp/real-model/real-model-3.log` |
| 4 (final code) | 0 | 4 passed, 0 failed, 0 ignored | 13.58s | `.tmp/real-model/real-model-4.log` |

Runs 1–4 are four consecutive passes (16 test executions) with zero failures,
including repeated runs of the prompt, coordinator and pending/proactive cases.

Sanitized metadata from final run 4 (no content):

| Test | Provider / model | Stop | JSON | Operations | Time | Tokens (in/out/reasoning) | Fields |
|---|---|---|---|---|---|---|---|
| `real_prompt_json_adherence…` | magpie / auto/deepseek-v4.1-flash | stop | ok | `action:list_models` | 4167 ms | 304 / 169 / 135 | text blocks 1, thinking blocks 1, reply len 19 |
| `real_coordinator_end_to_end…` | magpie / auto/deepseek-v4.1-flash | stop | ok | `action:list_models` | 2369 ms | 278 / 68 / 34 | prepare calls 1, execute calls 1, task `action:completed:动作 list_models`, emits 6, reply len 19 |
| `real_pending_decision_and_proactive_followup` | magpie / auto/deepseek-v4.1-flash | stop | ok | `pending` | 4610 ms | 348 / 85 / 1 | pending title len 13, background len 35, options 2, next len 20, follow-up len 145, reasoner calls 1, prepare/execute 0 |
| `isolated_models_json…` | magpie / auto/deepseek-v4.1-flash | stop | ok | none | 2284 ms | 283 / 29 / 20 | text blocks 1, thinking blocks 1, reply len 0, bundle piVersion 1.11.0 |

Observed across all runs: assistant metadata always reported provider `magpie`
and model `auto/deepseek-v4.1-flash`, stop reason `stop`, valid JSON plan, no
prose-confirmation markers; token counts varied run-to-run with provider
usage/caching (asserted non-zero only, not exact). Per-test timings across
runs 1–3: prompt 2409/4025/3742 ms, coordinator 4124/3998/4191 ms, pending
6025/5363/4878 ms, catalog 2655/2214/2640 ms.

Log hygiene check: grep across all `.tmp/real-model/*.log` found 0 occurrences
of the test prompt marker, the dummy local key, or pending decision content;
logs contain only cargo output and sanitized `REAL-MODEL SUMMARY` lines.

## 4. Regression suites (normal, no real-model calls)

All commands used `CARGO_TARGET_DIR=/Volumes/work/anvil-target-superbot`,
`--locked --offline`.

| Command | Exit | Result | Log |
|---|---|---|---|
| `cargo test --locked --offline -p anvil --lib superbot` | 0 | 93 passed, 0 failed, 4 ignored (the 4 new real-model tests stay ignored), 406 filtered | `.tmp/real-model/normal-superbot.log` |
| `cargo test --locked --offline -p anvil --lib` | 0 | 492 passed, 0 failed, 11 ignored (7 pre-existing + 4 new real-model) | `.tmp/real-model/normal-lib.log` |
| `cargo test --locked --offline -p anvil --test host_contract` | 0 | 32 passed, 0 failed, 0 ignored | `.tmp/real-model/normal-host-contract.log` |
| `cargo check --locked --offline -p anvil` | 0 | ok; 13 pre-existing lib warnings, no errors | `.tmp/real-model/check.log` |

Normal suites never invoked the real endpoint or the bundled runtime: the new
tests are ignored by default; 492 passed matches the pre-change pass count, with
ignored count rising from 7 to 11.

## 5. Limitations / caveats

- The local magpie proxy endpoint `http://127.0.0.1:3425/v1` was used; no other
  provider, external network service or real user credential was used. The
  isolated `models.json` carries a dummy local apiKey only.
- These are automated real-model tests through the bundled Pi runtime and a fake
  host backend; no real desktop/GUI interaction, real Tauri host service,
  connector, channel, browser task or approval card was exercised on the real
  model. Existing `docs/evidence/superbot-gate/` desktop evidence is unaffected.
- Host is macOS arm64; Windows 10 22H2 and Linux were not run.
- The staged Pi runtime manifest is schema 2 while this worktree's
  `BundledPi::from_dir` accepts schema 1; the tests construct `BundledPi` fields
  directly after verifying entry points and reading `piVersion`/`nodeVersion`.
  Production loader behavior for schema 2 was not changed or validated here.
- Model output is not deterministic: assertions check structure, operation
  semantics, non-empty concrete fields and absence of prose confirmation
  markers, not exact wording. Four consecutive runs passed in this session;
  prompts were made explicit and bounded (120s per turn, 180s coordinator wait,
  50ms poll) with no unbounded retry.
- Only `action:list_models`, `pending`, proactive follow-up and model-catalog
  provider/model metadata are covered on the real model. Other coordinator
  paths remain covered by the existing fake-reasoner suites.
- `.tmp/real-model/*.log` are git-ignored local logs and are not committed;
  committed evidence contains only this summary and the acceptance plan.
- No residual test processes or temp scratch dirs were left; the only observed
  process using the staged bundle belonged to another worktree and was not
  touched.

## 6. Commit trail

Committed on `feature/superbot-isolated` with `[SUPERBOT-PROMPT]` including:
`src-tauri/src/superbot/real_model_tests.rs` (new),
`src-tauri/src/superbot/mod.rs` (mod declaration),
`docs/evidence/superbot-real-model/acceptance-plan.md` (new),
`docs/evidence/superbot-real-model/decision.md` (new). No staged files remain;
no merge, push, tag or install.
