# Superbot MUSE-GAP acceptance — real-model tests, full regression and evidence

Date: 2026-12-27 (UTC+8)
Worktree: `/Volumes/work/anvil-wt/pi-superbot-integration` (branch `integration/pi-superbot-candidate`)
Scope: MUSE-GAP Tasks 1–4 (context compaction, memory loop, proactive content reply, persistent goals + bounded concurrency) and Task 9A acceptance.
Local real endpoint: `http://127.0.0.1:3425/v1`, provider `magpie`, model `auto/deepseek-v4.1-flash`
Staged bundle: `/Volumes/work/anvil-wt/pi-subagents-20261225/.tmp/pi-subagent-02/bundle-final`
Isolated scratch: ignored `.tmp/real-model/scratch/` directories only; cleaned on test exit. No real app, `~/.pi`, `~/.anvil`, credentials, connector, channel or external account touched; no desktop GUI automation in this task.

This record is cumulative for Task 9A; the real-model tests are committed in `29a0cde` and this evidence is recorded by the follow-up `[MUSE-GAP-ACCEPT]` commit.

## 1. Implemented scope and commits

| Task | Commit | Summary |
|---|---|---|
| Plan | `2b2bbf0` | `[MUSE-GAP-PLAN]` design and task plan for Superbot context, memory, proactive reply, goals |
| 1 | `644df84` | `[MUSE-GAP-CONTEXT]` host-side Superbot context compaction and full timeline retention |
| 1-UI | `0fcbafd` | `[MUSE-GAP-CONTEXT-UI]` context status bar, compact control and timeline markers |
| 2 | `d596085` | `[MUSE-GAP-MEMORY-CORE]` hybrid memory recall, approved saves and session conclusions |
| 2-UI | `6f914b1` | `[MUSE-GAP-MEMORY-UI]` sidebar inline memory edit, delete and promote actions |
| 3 | `d49e623` | `[MUSE-GAP-PROACTIVE]` opt-in content-driven proactive replies and toggle |
| 4 | `7f0c9d6` | `[MUSE-GAP-GOALS]` persist Superbot goals, plans and goal updates |
| 4-UI | `8529fae` | `[MUSE-GAP-GOALS-UI]` goals sidebar with progress and controls |
| 4-concurrency | `bf369a1` | `[MUSE-GAP-CONCURRENCY]` two bounded readonly Superbot subagents, reject overflow |
| 9A tests | `29a0cde` | `[MUSE-GAP-ACCEPT]` add real-model tests for context, goals, memory save and proactive reply |

No product behavior change or bug fix was needed by Task 9A; no genuine product bug was found. Defaults are unchanged: Super Bot `enabled=false`, `proactive=false`, `proactiveAutoReply=false`; native execution gate remains `false` and default runtime mode remains `legacy`. No new dependencies, schema migrations or external-service integrations were added in this task.

Changed files in Task 9A:
- `src-tauri/src/superbot/real_model_tests.rs` (commit `29a0cde`) — four new `#[ignore = "requires local magpie deepseek-v4.1-flash endpoint + staged bundle"]` tests, sanitized turn metadata helpers and a recording/normalizing test backend for `save_memory`.
- `docs/evidence/superbot-muse-gap/decision.md` (this document, follow-up `[MUSE-GAP-ACCEPT]` commit).

## 2. Per-capability status

| Capability | Status | Evidence |
|---|---|---|
| 1. Context auto-compaction end-to-end (real model) | **PASS** | `real_context_auto_compaction_end_to_end`: 2 real model calls (compaction, then main turn), `COMPACTION_SYSTEM_PROMPT`, strict `parse_summary`, auto compaction marker, full original timeline retained, main prompt summary section equals summary, daily/main turn completed; details §3 |
| 2. Memory save intent (real model, no real write) | **PASS** | `real_save_memory_intent_records_approval_without_write`: one `action:save_memory`, normalized `{text,kind:"preference",pinned:true}`, host approval card created with `requiresApproval`, no execute, no memory/session/catalog store created; details §3 |
| 3. Proactive content reply end-to-end (real model) | **PASS** | `real_proactive_content_reply_end_to_end`: `PROACTIVE_SYSTEM_PROMPT`, strict `parse_proactive_reply`, non-empty followup appended, daily dedupe, no prepare/execute/tasks/browser/log errors; details §3 |
| 4. Goal create/update adherence (real model) | **PASS** | `real_goal_create_and_update_adherence_end_to_end`: `goal` then `goal_update`, host id `goal-3`, 3 steps, progress 0/3→1/3 (33%), persisted and restarted state carries real status/timestamps; details §3 |
| Full Rust/frontend regression | **PASS** | 28 Rust suites / 1352 passed / 0 failed / 51 ignored exit 0; 142 frontend files / 1351 tests passed exit 0; build exit 0; runtime check exit 0; details §4 |
| Desktop GUI acceptance | **NOT_RUN** | Out of scope for Task 9A (no desktop GUI automation in this task; tracked separately per Task 9 item 4) |

No capability was marked BLOCKED for the real-model scope: the local endpoint was reachable (HTTP 200) and all eight `real_model_tests` passed.

## 3. Real-model tests (ignored, local endpoint, no fixture/mock provider)

Endpoint preflight: `curl -s -o /tmp/muse-models.json -w '%{http_code}\n' http://127.0.0.1:3425/v1/models` → exit 0, `200`; the preflight inside each test also requires HTTP 200 and model `auto/deepseek-v4.1-flash`.

All tests use `preflight_endpoint()`, `Scratch` (isolated `PI_CODING_AGENT_DIR` + data dir under ignored `.tmp/real-model/scratch/`, removed on drop), `staged_bundle`, `RealModelBackend` (test-side recording backend; no external service, memory or credential write) and `RealReasoner` (real bundled Pi via `pi::run`). Only sanitized metadata is printed (provider, model, stop reason, timings, token counts, lengths, counts, parse status, operation kinds, booleans); prompt, completion and thinking text are never printed or stored in evidence.

Command (focused runs, all exit 0):
- `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline -p anvil --lib superbot::real_model_tests::real_context_auto_compaction_end_to_end -- --ignored --nocapture --test-threads=1` → 1 passed; summary: provider=magpie, model=auto/deepseek-v4.1-flash, stop=stop, calls=2, compaction elapsed_ms=7546 input_tokens=2761 output_tokens=284 reasoning_tokens=203, summary_len=117, summary_section_len=117, timeline_lines=4, main elapsed_ms=6866 input_tokens=5618 output_tokens=38 reasoning_tokens=25, reply_len=8, covered=5, before_chars=7090, after_chars=117, total_messages=10, uncompacted_messages=5, context_chars=4460, estimated_tokens=2230, trigger=auto.
- `... cargo test --locked --offline -p anvil --lib superbot::real_model_tests::real_goal_create_and_update_adherence_end_to_end -- --ignored --nocapture --test-threads=1` → 1 passed; provider=magpie, model=auto/deepseek-v4.1-flash, stop=stop, calls=2, create_elapsed_ms=4999 input_tokens=4231 output_tokens=91 reasoning_tokens=30 reply_len=26 ops=goal; update_elapsed_ms=5510 input_tokens=4476 output_tokens=110 reasoning_tokens=27 reply_len=40 ops=goal_update; goal_id=goal-3, status=active, steps=3, progress=1/3=33%, goal_section_present=true.
- `... cargo test --locked --offline -p anvil --lib superbot::real_model_tests::real_save_memory_intent_records_approval_without_write -- --ignored --nocapture --test-threads=1` → 1 passed; elapsed_ms=5556 input_tokens=4229 output_tokens=92 reasoning_tokens=31 reply_len=27, ops=action:save_memory, prepare_calls=1, execute_calls=0, approvals=1, tasks=1, raw_text_len=13, normalized_text_len=13, kind=preference, pinned=true, preview_len=63, data_entries=superbot.
- `... cargo test --locked --offline -p anvil --lib superbot::real_model_tests::real_proactive_content_reply_end_to_end -- --ignored --nocapture --test-threads=1` → 1 passed; elapsed_ms=7887 input_tokens=524 output_tokens=186 reasoning_tokens=125, system_kind=proactive, prompt_len=375, timeline_lines=1, goal_section_present=true, summary_section_present=false, reply_len=86, followup_len=86, max_reply_chars=4000, dedupe_second_tick_calls=1, prepare=0, execute=0, tasks=0, approvals=0, browser=0, logs=0, emits=2.

Combined ignored suite (all 8 `real_model_tests`, including the four pre-existing real-model tests; exit 0, 56.64s):
`CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline -p anvil --lib superbot::real_model_tests:: -- --ignored --nocapture --test-threads=1`
Result: **8 passed; 0 failed; 0 ignored** (704 filtered out). Sanitized per-test summaries from this run:

| Test | Provider / model / stop | Elapsed ms | Input / output / reasoning tokens | Sanitized result |
|---|---|---|---:|---|
| `isolated_models_json_loads_and_reports_real_provider_model` | magpie / auto/deepseek-v4.1-flash / stop | 5423 | 1590 / 68 / 59 | json_ok=true, operations=none, reply_len=0, pi_version=1.11.0 |
| `real_prompt_json_adherence_lists_models_via_structured_action` | magpie / auto/deepseek-v4.1-flash / stop | 6420 | 1611 / 205 / 162 | json_ok=true, operations=action:list_models, reply_len=32 |
| `real_coordinator_end_to_end_list_models_with_real_reasoner` | magpie / auto/deepseek-v4.1-flash / stop | 5593 | 4135 / 148 / 108 | json_ok=true, operations=action:list_models, reply_len=34, prepare=1, execute=1, tasks=`action:completed:动作 list_models`, emits=6 |
| `real_pending_decision_and_proactive_followup` | magpie / auto/deepseek-v4.1-flash / stop | 6697 | 4205 / 140 / 41 | json_ok=true, operations=pending, reply_len=21, pending title/bg/options/next lengths 13/47/2/30, followup_len=184, reasoner_calls=1, prepare=0, execute=0 |
| `real_save_memory_intent_records_approval_without_write` | magpie / auto/deepseek-v4.1-flash / stop | 5469 | 133 / 72 / 20 | ops=action:save_memory, reply_len=14, prepare=1, execute=0, approvals=1, tasks=1, kind=preference, pinned=true, raw/normalized text len 13/13, data_entries=superbot |
| `real_goal_create_and_update_adherence_end_to_end` | magpie / auto/deepseek-v4.1-flash / stop | create 5268; update 5264 | 135 / 72 / 1; 4486 / 97 / 17 | ops=goal→goal_update, reply_len=41/38, goal_id=goal-3, status=active, steps=3, progress=1/3=33%, goal_section_present=true |
| `real_context_auto_compaction_end_to_end` | magpie / auto/deepseek-v4.1-flash / stop | compaction 6602; main 4327 | 201 / 209 / 80; 5666 / 34 / 21 | calls=2, summary_len=197, summary_section_len=197, timeline_lines=4, reply_len=8, covered=5, before_chars=7090, after_chars=197, total_messages=10, uncompacted=5, context_chars=4540, estimated_tokens=2270, trigger=auto |
| `real_proactive_content_reply_end_to_end` | magpie / auto/deepseek-v4.1-flash / stop | 5306 | 524 / 219 / 180 | system_kind=proactive, prompt_len=375, timeline_lines=1, goal_section_present=true, reply_len=53, followup_len=53, max=4000, dedupe_second_tick_calls=1, prepare/execute/tasks/approvals/browser/logs=0, emits=2 |

Implementation-grounded assertions per new test:
- Context auto-compaction: isolated `state.json` seeded with 8 synthetic messages (11,344 total chars; seed assertion requires >10,000) before coordinator start. The turn recorded two calls: the first had exact `COMPACTION_SYSTEM_PROMPT` and parsed summary length 197; the second had exact `SYSTEM_PROMPT`, a non-empty `【早期上下文摘要】` section of the same length, and a `【最近时间线】` of 4 lines (only uncompacted messages + current input). Snapshot retained all 10 messages in original order, auto marker `coveredMessages=5` / `throughMessageId=seed-msg-4`, persisted state retained all original messages and summary/marker, `windowTokens=null`, estimated tokens = `contextChars.div_ceil(2)`, no system error, no action prepared/executed/browsed, no coordinator logs.
- Goal create/update: first prompt produced exactly one `goal` operation; host assigned `goal-3`, active, 3 pending steps, progress 0/3=0%, anchored to assistant message, persisted and reflected in snapshot; no tasks/approvals/actions/browser/logs. Second prompt produced exactly one `goal_update` referencing the real `goal-3`; first step became `completed`, other two `pending`, progress 1/3=33%, `created_at` unchanged (`start`), `updated_at=start+1000`; persisted state and second prompt `【长期目标】` section reflected the real goal.
- Memory save intent: exactly one `action:save_memory`; coordinator called test backend `prepare("save_memory", ...)` once; test backend mirrored production validation/redaction/normalization and returned an approval-required prepared payload; normalized args were `kind="preference"`, `pinned=true`, text non-empty (raw/normalized 13 chars), approval card title `确认动作：save_memory`, task `动作 save_memory` `awaiting_approval`, execute_calls=0; `data_dir` contained only `superbot` (no session/catalog/credential store touched). Production approval/execution/redaction remains covered by existing action service unit tests; the test deliberately does not approve or write real memory.
- Proactive content reply: seeded synthetic user message + active goal, configured `enabled/proactive/proactiveAutoReply=true`, idle threshold 60 min at local 10:00. One synchronous tick called the real reasoner with exact `PROACTIVE_SYSTEM_PROMPT` (system length matched constant), strict `parse_proactive_reply` produced 53 chars; one `followup` appended and persisted, daily dedupe made a second same-day tick `None` with no extra model call; no prepare/execute/tasks/approvals/browser/log errors; persisted `lastFollowupDay=2026-01-05` and `proactiveAutoReply=true`.

## 4. Full regression and commands

| Command | Exit | Result |
|---|---:|---|
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline --workspace` | 0 | **28 suites: 1352 passed / 0 failed / 51 ignored**; doc-tests 0 |
| `npm --prefix frontend test` | 0 | **142 files / 1351 tests passed**, 0 failed (128.35s) |
| `npm --prefix frontend run build` | 0 | `tsc -b && vite build` clean; built in 208ms (chunk-size warning only, pre-existing) |
| `node scripts/browser-runtime-check.mjs` | 0 | `{"ok":true,...}` runtime check passed |
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline -p anvil --lib superbot::real_model_tests:: -- --ignored --nocapture --test-threads=1` | 0 | **8 passed / 0 failed / 0 ignored** (704 filtered out, 56.64s) |
| Focused new real-model tests (4 separate commands, `--ignored --nocapture --test-threads=1`) | 0 | each 1 passed (details §3) |
| `curl -s -o /tmp/muse-models.json -w '%{http_code}\n' http://127.0.0.1:3425/v1/models` | 0 | `200` real local endpoint |

The workspace run's 51 ignored tests include the 8 `real_model_tests` (ignored by default) plus pre-existing ignored live tests; the 8 real-model tests were executed separately above. No unrelated timing flake occurred; no rerun was required.

## 5. Limitations

- **Desktop acceptance is separate/NOT_RUN here**: no `agent-desktop` or GUI automation was performed in Task 9A (explicitly excluded from this task). Goals tab, context status bar/compact button, memory inline edit/delete/promote and proactive toggle real-desktop verification remain a separate Task 9 item; this document makes no desktop-UI claim.
- **No real external app/cloud/connectors/channels/OAuth/MCP writes** were exercised, per the MUSE-GAP scope. The real-model tests use a test-side recording backend; no real memory, credential, connector, channel or session database is written. Production `save_memory` approval/redaction/execution and the host action surface are covered by the existing Rust unit/service tests, not by this real-model run.
- **Model behavior varies between runs**: e.g. the compaction summary length was 117 chars in the focused run and 197 chars in the combined run; assertions verify strict parsing, host state and prompt structure, not any fixed wording. No prompt/completion/thinking text is recorded.
- **macOS arm64 host only** in this run; Windows/Linux/cross-platform desktop acceptance is not covered here. Production native execution gate remains `false` and default runtime mode remains `legacy`; Super Bot defaults remain disabled (`enabled=false`, `proactive=false`, `proactiveAutoReply=false`).
- Ignored local `.tmp/real-model` logs and scratch parent directories are not committed; per-test scratch directories were removed on drop. Real app, `~/.pi`, `~/.anvil` and credentials were untouched; working tree was clean after the acceptance commits; no push/merge/tag was performed.
