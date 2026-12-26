# PI-SUBAGENT real-model acceptance decision record

Date: 2026-12-26 (UTC+8) · Worktree: `/Volumes/work/anvil-wt/pi-superbot-integration` · Branch: `integration/pi-superbot-candidate` · Base HEAD before this task: `6293bc9` · Commit tag: `[PI-SUBAGENT-REAL-MODEL]`

## 0 · Conclusion

- **PASS (macOS arm64, real model `deepseek-v4.1-flash` via local magpie `http://127.0.0.1:3425/v1`, bundled Pi 1.11.0 + pi-subagents 0.91.0, isolated temp roots)**: all new real-model real-process/service tests and the existing real-process fixture suites actually ran and passed together.
- Native pi-subagents real-model suite: **3/3 PASS** (RM-NATIVE-01..03); full ignored native real-process binary: **23 passed, 0 failed** (151.50s), existing 21 fixture tests untouched and green.
- Super Bot `dispatch_subagent` real-model suite: **3/3 PASS** (RM-SUPERBOT-01..03); full ignored dispatch binary: **8 passed, 0 failed** (34.27s), existing 5 fixture tests untouched and green.
- Non-ignored suites remain green: `anvil-session --lib` 337 passed; `anvil --lib` 502 passed/15 ignored; focused `native_lifecycle` 28, `subagents` 38, `adapters::pi` 47, `superbot` 98/8 ignored, `host_contract` 32, `native_advanced_capabilities` 2; `cargo check --locked --offline --workspace` exit 0.
- Real-model precheck now **fails closed** (panics with `REAL_MAGPIE_UNAVAILABLE` / `REAL_MAGPIE_MODEL_UNAVAILABLE`, no silent skip) in all real-model tests, including the previously silent-return `real_magpie_model_evidence_layers_without_content`.
- No model substitution; no real credentials; no prompts/completions/thinking text printed or stored; no user `~/.pi`, `~/.anvil`, PATH Pi/nvm/npm, `/Applications/Anvil.app`, real bridge/connector/channel/credential, or unowned process touched/stopped.

## 1 · Environment and model endpoint

| Fact | Value |
|---|---|
| Host | macOS arm64 |
| Worktree / branch | `/Volumes/work/anvil-wt/pi-superbot-integration` / `integration/pi-superbot-candidate` (base `6293bc9`) |
| Dedicated target dir | `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration` |
| Staged bundle (read-only) | `/Volumes/work/anvil-wt/pi-subagents-20261225/.tmp/pi-subagent-02/bundle-final` (manifest target `mac-arm64`, Node `24.16.0`, Pi `1.11.0`, pi-subagents `0.91.0`) |
| Real model endpoint | `http://127.0.0.1:3425/v1` (already-running local magpie proxy; tests are read-only HTTP clients; not started/stopped/touched otherwise) |
| Model | provider `magpie`, id `auto/deepseek-v4.1-flash`, full id `magpie/auto/deepseek-v4.1-flash` |
| Endpoint precheck | `GET /v1/models HTTP/1.0` → HTTP 200; JSON model list advertises `auto/deepseek-v4.1-flash` (`reasoning: true`, `reasoning_levels: ["none","low","high","max"]`, `tool_call: true`); reasoning/tool use enabled |
| Credentials | isolated `models.json` only: literal local dummy apiKey (not a real credential; literal value not recorded in evidence/logs); no real user credential or auth state |
| Isolation | per-scenario temp data root/HOME/TMP/agent/workspace under ignored `.tmp/test/pi-subagent-04/...` (native) or `.tmp/test/pi-subagent-08/...` (superbot); provider state mounted only into isolated agent dir |
| Logs (ignored, sanitized metadata only) | `.tmp/real-model/` |

## 2 · Real-model test results (sanitized metadata)

All real-model tests are `#[ignore = "requires local magpie deepseek-v4.1-flash endpoint + staged bundle"]`, run with `--ignored --nocapture --test-threads=1`. Failure assertion messages contain only metadata/status/counts/categories; response bodies, prompts, child task text, completions and thinking text are never printed.

| Test | Result | Final log evidence (metadata only) |
|---|---|---|
| `real_magpie_model_evidence_layers_without_content` (RM-NATIVE-01) | **PASS** | `run_id=a9f2a328-e173-4b33-ae07-7c1c3b0c4793 settle_ms=34264 provider=magpie model=auto/deepseek-v4.1-flash effective_thinking=Some("low") requested_thinking=None resolved_model=None observed_assistant=5 stderr_bytes=0 conflicts=0`; parent exit 0; residual 0; raw evidence has no task text/`"content"`. 1 passed, 34.66s. |
| `real_model_native_sync_explicit_child_model_and_thinking` (RM-NATIVE-02) | **PASS** | `run_id=245a35a9-356d-4c45-a5d1-6921bad09f87 settle_ms=15024 provider=magpie model=auto/deepseek-v4.1-flash requested_source=explicit_tool_arg thinking_source=explicit_model_suffix effective_thinking=Some("low") thinking_vs_requested=match observed_assistant=1 conflicts=0 residual=0`; binding sync/completed; requested model/thinking exact; effective model/thinking exact; observed rows all real model; raw evidence no prompt/task/`content`; parent exit 0; residual 0. |
| `real_model_native_async_parent_exit_wakes_once` (RM-NATIVE-03) | **PASS** | `run_id=c68be3a2-0862-495d-929a-d3eb7f34a7fc parent_pid=6861 first_settle_ms=8357 parent_exit_ms=8617 terminal_obs_ms=13735 binding_state=completed wakes=1 channel=host_wake ledger_entries=1 provider=magpie model=auto/deepseek-v4.1-flash effective_thinking=Some("low") thinking_vs_requested=match observed_assistant=1 tick_count=33 conflicts=0 residual=0`; parent exit precedes child terminal observation; duplicate tick yields no wake; one ledger file with no content; evidence no task/prompt/`content`; runner/residual 0. 2 passed together with RM-NATIVE-02, 29.23s. |
| `superbot::actions::dispatch_real_tests::real_model_dispatch_subagent_sync` (RM-SUPERBOT-01) | **PASS** | `run_id=675914f1-3470-4a36-ad78-5298ad8c25a1 binding_state=completed requested_source=explicit_tool_arg thinking_source=explicit_model_suffix effective_thinking=Some("low") thinking_vs_requested=match observed_assistant=1 child_count=1 deliveries=0 elapsed_ms=12600 residual=0`; action `ok=true/state=completed`; evidence requested/effective/observed all real model; child cwd isolated workspace; no delivery ledger; temp policy cleaned; raw evidence no brief/prompt/`content`; residual 0. |
| `superbot::actions::dispatch_real_tests::real_model_dispatch_subagent_async_wake_once` (RM-SUPERBOT-02) | **PASS** | `run_id=dfe25cd9-aaa8-4336-aec7-6e3720c331c6 binding_state=completed deliveries=1 channel=host_wake requested_source=explicit_tool_arg thinking_source=explicit_model_suffix effective_thinking=Some("low") thinking_vs_requested=match observed_assistant=1 tick_count=29 child_count=1 elapsed_ms=8999 residual=0`; execute state `started`; parent+runner bound; second tick not delivered; one ledger file (no brief/text); evidence requested/effective/observed all real model; temp policy cleaned; residual 0. 3 passed together with RM-SUPERBOT-03, 21.85s. |
| `superbot::actions::dispatch_real_tests::real_model_dispatch_prepare_rejects_unsupported_thinking_before_spawn` (RM-SUPERBOT-03) | **PASS** | `error_class=unsupported_thinking valid_prepare=ok bindings=0 child_spawn=0 residual=0`; real magpie catalog/config refused unsupported thinking `xhigh` at prepare before spawn; valid `low` prepare issued approval/token; no binding/evidence/child; no model call. |

## 3 · Commands, exit codes, counts and timings

All commands run from `/Volumes/work/anvil-wt/pi-superbot-integration` with `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration`, `--locked --offline`, and for real-process suites `ANVIL_NATIVE_BUNDLE_DIR=/Volumes/work/anvil-wt/pi-subagents-20261225/.tmp/pi-subagent-02/bundle-final`.

| Command | Exit | Result / log |
|---|---|---|
| `ANVIL_NATIVE_BUNDLE_DIR=... cargo test --locked --offline -p anvil-session --test native_subagent_lifecycle real_magpie -- --ignored --nocapture --test-threads=1` | 0 | 1 passed, 0 failed (34.66s); `.tmp/real-model/final-native-magpie.log` |
| `ANVIL_NATIVE_BUNDLE_DIR=... cargo test --locked --offline -p anvil-session --test native_subagent_lifecycle real_model -- --ignored --nocapture --test-threads=1` | 0 | 2 passed, 0 failed (29.23s); `.tmp/real-model/final-native-real-model.log` |
| `ANVIL_NATIVE_BUNDLE_DIR=... cargo test --locked --offline -p anvil --lib superbot::actions::dispatch_real_tests::real_model -- --ignored --nocapture --test-threads=1` | 0 | 3 passed, 0 failed (21.85s); `.tmp/real-model/final-superbot-real-model.log` |
| `ANVIL_NATIVE_BUNDLE_DIR=... cargo test --locked --offline -p anvil-session --test native_subagent_lifecycle -- --ignored --nocapture --test-threads=1` | 0 | 23 passed, 0 failed (151.50s; 21 existing fixture + 3 real-model); `.tmp/real-model/native-lifecycle-ignored-full.log` |
| `ANVIL_NATIVE_BUNDLE_DIR=... cargo test --locked --offline -p anvil --lib superbot::actions::dispatch_real_tests -- --ignored --nocapture --test-threads=1` | 0 | 8 passed, 0 failed (34.27s; 5 existing fixture + 3 real-model); `.tmp/real-model/superbot-dispatch-ignored-full.log` |
| `cargo test --locked --offline -p anvil-session --lib native_lifecycle` | 0 | 28 passed, 0 failed (309 filtered); `.tmp/real-model/normal-native-lifecycle.log` |
| `cargo test --locked --offline -p anvil-session --lib subagents` | 0 | 38 passed, 0 failed (299 filtered); `.tmp/real-model/normal-subagents.log` |
| `cargo test --locked --offline -p anvil-session --lib adapters::pi` | 0 | 47 passed, 0 failed (290 filtered); `.tmp/real-model/normal-adapters-pi.log` |
| `cargo test --locked --offline -p anvil --lib superbot` | 0 | 98 passed, 0 failed, 8 ignored (411 filtered); `.tmp/real-model/normal-superbot.log` |
| `cargo test --locked --offline -p anvil --test host_contract` | 0 | 32 passed, 0 failed; `.tmp/real-model/normal-host-contract.log` |
| `cargo check --locked --offline --workspace` | 0 | Finished; `.tmp/real-model/normal-check.log` |
| `cargo test --locked --offline -p anvil-session --lib` | 0 | 337 passed, 0 failed; `.tmp/real-model/full-anvil-session-lib.log` |
| `cargo test --locked --offline -p anvil --lib` | 0 | 502 passed, 0 failed, 15 ignored; `.tmp/real-model/full-anvil-lib.log` |
| `cargo test --locked --offline -p anvil-session --test native_advanced_capabilities` | 0 | 2 passed, 0 failed; `.tmp/real-model/full-native-advanced.log` |
| `git diff --check` | 0 | no whitespace/conflict errors |

## 4 · Flake / retry / model-behavior observations (honest record)

- **No retries and no prompt-shaping iteration were needed**: each new real-model test passed on its first execution against the real `deepseek-v4.1-flash` model with the strict exact-JSON prompt; all subsequent full-suite/final runs also passed (0 failures, 0 skipped, 0 ignored-as-pass).
- **Natural real-model variance observed** (not flakes; assertions target metadata invariants, not exact counts/latency):
  - `real_magpie_model_evidence_layers_without_content` (loose prompt) observed `3`→`5` assistant metadata rows and `25.3s`→`34.3s` settle across runs; all rows remained `magpie` / `auto/deepseek-v4.1-flash`, conflicts 0. This is expected because the real parent chooses its own tool args and may emit more than one assistant message.
  - Sync explicit native settle varied `13.9s`→`16.2s`; superbot sync dispatch elapsed `12.5s`→`16.3s`; superbot async elapsed `9.0s`→`16.2s` and observed assistant rows varied `1`↔`2` (real endpoint latency/model steps). All runs passed all assertions.
  - Async native timing varied `parent_exit≈7.8–8.6s < terminal_obs≈11.6–13.7s`; wake count stayed exactly 1 with 1 ledger entry and residual 0 each run.
- **Endpoint-unavailable failure path**: because the local magpie endpoint is an unowned already-running process, the test run did **not** stop it to exercise the unreachable path live. The precheck code path was verified by inspection and is identical across native/superbot real-model tests: connect timeout → panic `REAL_MAGPIE_UNAVAILABLE ... connect_failed`; non-200 / invalid models JSON / missing `auto/deepseek-v4.1-flash` / `tool_call:false` → panic with sanitized status/counts. No silent `return`/`println`-and-pass remains in real-model tests.
- Logs scan (`grep -RIl` over `.tmp/real-model`) confirmed no prompt strings, task sentence, dummy key string or standalone `OK` output token appears in logs.

## 5 · Changed files

- `crates/anvil-session/tests/native_subagent_lifecycle.rs`: replaced silent-return magpie precheck with fail-closed `require_real_magpie_model`; added `prompt_with_timeout` helper; added `real_model_native_sync_explicit_child_model_and_thinking` and `real_model_native_async_parent_exit_wakes_once`; marked existing real magpie test ignored for real endpoint + bundle.
- `src-tauri/src/superbot/actions/dispatch_real_tests.rs`: added `require_real_magpie_model`, real magpie catalog row + `Scenario::prepare_real_model` (fixture providers/tests unchanged); added `real_model_dispatch_subagent_sync`, `real_model_dispatch_subagent_async_wake_once`, `real_model_dispatch_prepare_rejects_unsupported_thinking_before_spawn`.
- `docs/evidence/pi-superbot-real-model/acceptance-plan.md`: full real-model test-case plan (IDs, flow, model/thinking, assertions, isolation).
- `docs/evidence/pi-superbot-real-model/decision.md`: this record.

No production code, default gates, policy, schema, dependencies, frontend or existing fixture test assertions were changed.

## 6 · Limitations / not run (not claimed as passed)

- **Real isolated desktop UI acceptance**: separate/not run in this task (requires GUI session/desktop harness); these are real-model process/service tests, not desktop UI acceptance.
- **Real user credentials**: not used; only isolated dummy local key against the already-running local magpie endpoint.
- **Local magpie proxy**: environment-provided proxy to real `deepseek-v4.1-flash`; latency and assistant message count vary; tests never start/stop/own it.
- **Windows 10 22H2 / Linux real-machine**: not tested (macOS arm64 only); native execution remains fail-closed on unverified platforms.
- **Production native execution gate**: remains closed (`native_execution_enabled()==false`, default runtime `legacy`); native tests drive the bundled runtime under isolated roots; superbot tests use the existing gate-open test seam with full platform/switch/policy validation.
