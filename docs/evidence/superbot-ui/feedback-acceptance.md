# Super Bot feedback acceptance — final regression and real-model acceptance

Date: 2026-12-27
Worktree: `/Volumes/work/anvil-wt/pi-superbot-integration`, branch
`integration/pi-superbot-candidate`, HEAD `18e4e40`
(`[SUPERBOT-BROWSER-FIX] Enable native browser operator by default and bridge handoff/failure back to the main Bot`).
Platform: macOS 15.4.1 (build 24E263), arm64; Rust 1.95.0; Node v22.19.0.
Task ID: `SUPERBOT-FEEDBACK-ACCEPT`.

Scope: verification only. No source, dependency, desktop session, external app,
credential or user data was changed or touched. No genuine regression was found;
no minimal fix was needed. Logs were written under git-ignored `.tmp/` and are not
committed. Prompt, completion, thinking and credential values were never printed
or recorded.

## User feedback items and implementation commits

| # | User feedback item | Implementation commit(s) | Final status |
|---|---|---|---|
| 1 | `/superbot` right sidebar should start hidden (toggle remains) | `5266410` `[SUPERBOT-UX]` | PASS |
| 2 | Chat column and right pane (utility sidebar + browser pane) should resize like the `/chat` rail, with persisted width and keyboard support | `5266410` `[SUPERBOT-UX]` | PASS |
| 3 | Task/browser cards show too much raw debug UI; hide detail/plan/progress/tab/steer behind a Settings preference | `5266410` `[SUPERBOT-UX]` | PASS |
| 4 | Super Bot should be enabled by default (explicit disable still respected) | `5266410` `[SUPERBOT-UX]` | PASS |
| 5 | Composer should support "+" file/folder attachments, pasted screenshots/images and drag/drop files/images, with the host carrying them into the model turn | `c40629b` `[SUPERBOT-ATTACH-CORE]`, `1cc3127` `[SUPERBOT-ATTACH-UI]` | PASS |
| 6 | Browser tasks feel disconnected/hang with no main-Bot explanation: enable native browser operator by default, bridge terminal `handoff`/`failed` results to the main Bot, and add bounded transient observation retry | `18e4e40` `[SUPERBOT-BROWSER-FIX]` | PASS |

Detailed implementation notes are in
`docs/evidence/superbot-ui/feedback-fixes.md` (items 1–4, plus the Task 2B
attachments UI section) and `docs/evidence/superbot-full-flow/browser-fix.md`
(item 6, including the root-cause analysis).

## Behavior notes confirmed by this acceptance run

### Native browser gate / platform matrix

From `crates/anvil-session/src/native_subagents.rs` (tested by
`native_subagents` / `native_lifecycle` / `superbot::browser::native_tests` and
the full workspace suite):

- `native_execution_enabled()` is `true`; `native_platform_supported()` is true
  only for macOS arm64.
- `default_runtime_mode()` is `Native` on the verified platform (macOS arm64)
  and `Legacy` everywhere else.
- `read_mode()` with missing `runtime-mode.json` returns the platform default;
  explicit persisted `{"schema":1,"mode":"legacy"}` is respected; unreadable,
  corrupt, wrong-schema or unknown values fail closed to `Legacy`.
- Browser backend selection (`browser.rs::browser_backend`) picks `Native` only
  when native execution is enabled, the platform is supported, and the mode is
  `Native`; otherwise it keeps the legacy planner fallback. If a native path is
  selected, preflight still validates platform, switch, policy,
  `lifecycle_gate`, `autoResume:false`, and bundle/catalog/model/thinking
  settings, and any native failure fails closed without silent legacy fallback.
- Unsupported platforms (Windows, Linux, macOS x64, etc.) keep the fail-closed
  platform policy (`native_platform_policy` / `NATIVE_PLATFORM_BLOCKED_REASON`;
  Windows has no Job Object implementation and Linux/others are unverified) and
  stay on the legacy browser planner. `autoResume:false`, approvals/TTLs, native
  role tool allowlists (`browser-operator` only gets `browser`), isolation and
  single-flight browser ownership were not weakened.

### Default-enabled Super Bot semantics

- `store::Config::default().enabled` is `true` in `5266410`.
- Fresh install / absent state file starts enabled, but stays idle: proactive,
  content-driven proactive replies and the scheduler remain off; no Pi process
  starts until the first send; no state file is written until the first
  mutation.
- Explicit persisted `enabled:false` still blocks sends, scheduler ticks and
  storage-creating work, and survives restart.
- Disabled welcome copy and specs no longer claim the feature is off by default.

### Attachments real-model proof

The attachment pipeline (`c40629b` host core + `1cc3127` composer UI) was
verified end to end by the ignored real-model test
`superbot::real_model_tests::real_attachments_file_and_image_reach_model_end_to_end`
against the local endpoint `http://127.0.0.1:3425/v1` and model
`magpie/auto/deepseek-v4.1-flash` through the staged bundle
`/Volumes/work/anvil-wt/pi-subagents-20261225/.tmp/pi-subagent-02/bundle-final`.
Sanitized outcome: one reasoner call, `stop=stop`, `json_ok=true`,
`operations=none`, `attachment_count=1` (the synthetic image was passed to Pi as
a native `@<path>` image attachment; the text file was inlined in the prompt),
`attachment_section_present=true` (`attachment_section_len=387`),
`user_attachments=2`, `persisted_attachments=2` (metadata only, no file content),
`elapsed_ms=8818`, `input_tokens=4999`, `output_tokens=343`,
`reasoning_tokens=281`, `reply_len=112`, `prepare_calls=0`, `execute_calls=0`,
`browser_calls=0`, `logs=0`. The test asserts the reply contains the synthetic
text-file token and the red color word, a clean `user` + `assistant` timeline
with no system error, and persisted attachment objects with only
`kind/name/path/label/bytes` fields (no `content`/`text`). The values are not
reproduced here.

### Browser root cause / fix summary

`18e4e40` addressed three root causes: (1) production ran the legacy browser
planner because `native_execution_enabled()` was false and the default mode was
`Legacy`, so the already-wired native `browser-operator` was never used; (2) the
main Bot only received terminal `completed` results, while `handoff`/`failed`
ended silently and could later produce noisy system errors when the model
steered an ended task; (3) native observation failed handoff/error on the first
transient page-load/snapshot/timeout/channel-silence error with no grace. The
fix enables native default on the verified platform with fail-closed platform
policy elsewhere, queues bounded/redacted terminal results for
`completed`/`handoff`/`failed` (not user `stopped` or late results) and wakes
the main Bot, adds prompt/task-guidance constraints against steering/stopping
terminal tasks and for reporting actual outcomes, and adds a classifier with
bounded retry (max 2 extra `host.observe` attempts, 600 ms delay) for transient
observation failures only while safety/lost/hidden/tab-gate/host-block failures
remain immediate handoffs.

## Final validation commands and results

All commands ran in `/Volumes/work/anvil-wt/pi-superbot-integration`; `--offline`
and `--locked` were used for Rust; builds used the dedicated
`CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration`.

| Command | Exit | Result |
|---|---|---|
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration cargo test --locked --offline --workspace` | 0 | **PASS**: 28 result suites (23 compiled test targets + 5 doc-test targets), **1361 passed; 0 failed; 52 ignored**. `anvil` lib `698 passed; 24 ignored`; `anvil-session` lib `359 passed`; `anvil-catalog` lib `126 passed`; `anvil-devtools` lib `55 passed`; `host_contract` `32 passed`; `session_contract` `24 passed`; `catalog_contract` `42 passed`; `fixtures` `12 passed`; `bundled_pi_status` `6 passed`; `catalog_report` example `3 passed`; `native_advanced_capabilities` `2 passed`; `bundled_pi` `1 passed`; `damaged_pi` `1 passed`; `anvil` main `0`; `anvil-devtools` main `0`; `anvil-paths` lib `0`; `anvil-paths` contract `0`; `native_subagent_lifecycle` `23 ignored`; `native_subagents_load` `1 ignored`; `persona_live` `1 ignored`; `refused_prompt_live` `1 ignored`; `steer_live` `1 ignored`; `subagent_live` `1 ignored`; 5 doc-test suites `0`. |
| `npm --prefix frontend test -- --run` | 0 | **PASS**: `144 passed (144)` test files, `1368 passed (1368)` tests, duration 126.28s. |
| `npm --prefix frontend run build` | 0 | **PASS**: `tsc -b && vite build`; `SuperbotPage-*.js` (106.46 kB) and `SuperbotPage-*.css` (54.87 kB) chunks emitted; built in 211ms (existing >500 kB chunk-size warning only). |
| `node scripts/browser-runtime-check.mjs` | 0 | **PASS**: `{"ok":true,...}` with fill, local-storage, dialog and redaction checks passing. |
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline -p anvil --lib superbot::real_model_tests:: -- --ignored --nocapture --test-threads=1` | 0 | **PASS**: `9 passed; 0 failed; 0 ignored; 0 measured; 713 filtered out` in 70.53s — all ignored real-model tests passed. |

### Real-model test results (9/9 PASS, sanitized metadata only)

Provider `magpie`, model `auto/deepseek-v4.1-flash`, local endpoint
`http://127.0.0.1:3425/v1`, staged Pi bundle version 1.11.0. Each test used a
temporary isolated `PI_CODING_AGENT_DIR` under `.tmp/real-model/`; no `~/.pi`,
`~/.anvil`, real credential, connector, channel or unowned process was touched.

| Test | Result / sanitized summary |
|---|---|
| `isolated_models_json_loads_and_reports_real_provider_model` | PASS — `stop=stop`, `json_ok=true`, `operations=none`, `elapsed_ms=4365`, `input_tokens=1758`, `output_tokens=57`, `reasoning_tokens=42`, `reply_len=8`, `bundle_pi_version=1.11.0` |
| `real_attachments_file_and_image_reach_model_end_to_end` | PASS — `stop=stop`, `json_ok=true`, `operations=none`, `elapsed_ms=8818`, `input_tokens=4999`, `output_tokens=343`, `reasoning_tokens=281`, `attachment_count=1`, `attachment_section_present=true`, `attachment_section_len=387`, `user_attachments=2`, `persisted_attachments=2`, `reply_len=112`, `prepare/execute/browser_calls=0`, `logs=0` |
| `real_context_auto_compaction_end_to_end` | PASS — `stop=stop`, `calls=2`, `trigger="auto"`, `compaction_elapsed_ms=5714`, `compaction_input_tokens=2761`, `compaction_output_tokens=95`, `summary_len=145`, `covered_messages=5`, `before_chars=7090`, `after_chars=145`, `timeline_lines=4`, `main_elapsed_ms=5618`, `main_output_tokens=75`, `main_reply_len=8` |
| `real_coordinator_end_to_end_list_models_with_real_reasoner` | PASS — `stop=stop`, `json_ok=true`, `operations=action:list_models`, `elapsed_ms=7740`, `input_tokens=4400`, `output_tokens=52`, `prepare_calls=1`, `execute_calls=1`, `tasks=action:completed`, `emits=6` |
| `real_goal_create_and_update_adherence_end_to_end` | PASS — `stop=stop`, `calls=2`, `create_ops=goal`, `update_ops=goal_update`, `goal_status="active"`, `steps=3`, `progress_completed=1`, `progress_total=3`, `progress_percent=33`, `goal_section_present=true`, `create_elapsed_ms=5848`, `update_elapsed_ms=9795` |
| `real_pending_decision_and_proactive_followup` | PASS — `stop=stop`, `json_ok=true`, `operations=pending`, `elapsed_ms=7729`, `pending_options=2`, `pending_title_len=18`, `pending_background_len=52`, `pending_next_len=32`, `followup_len=234`, `prepare_calls=0`, `execute_calls=0` |
| `real_proactive_content_reply_end_to_end` | PASS — `stop=stop`, `calls=1`, `elapsed_ms=3669`, `input_tokens=524`, `output_tokens=72`, `system_kind=proactive`, `goal_section_present=true`, `reply_len=53`, `followup_len=53`, `max_reply_chars=4000`, `dedupe_second_tick_calls=1`, `browser_calls=0`, `logs=0`, `emits=2` |
| `real_prompt_json_adherence_lists_models_via_structured_action` | PASS — `stop=stop`, `json_ok=true`, `operations=action:list_models`, `elapsed_ms=5581`, `input_tokens=1779`, `output_tokens=78`, `text_len=96`, `reply_len=22` |
| `real_save_memory_intent_records_approval_without_write` | PASS — `stop=stop`, `calls=1`, `elapsed_ms=5168`, `ops=action:save_memory`, `prepare_calls=1`, `execute_calls=0`, `approvals=1`, `tasks=1`, `raw_text_len=13`, `normalized_text_len=13`, `kind=preference`, `pinned=true`, `preview_len=63`, `data_entries=superbot` |

## Limitations and remaining work

- **No desktop GUI acceptance in this task.** Real isolated desktop acceptance
  (the actual Anvil app/WebView/WKWebView, default native browser agent,
  handoff/failed main-Bot auto-reply, transient loading retry, sidebar drag,
  task-debug setting and attachment picker/paste/drag gesture on a real desktop
  session) remains a separate follow-up task (`agent-desktop`), as instructed.
  This acceptance is limited to isolated unit/integration tests, the full
  regression suite, Vitest DOM tests, the production frontend build, the browser
  runtime check and the local real-model tests.
- **Windows/Linux limitations.** This machine is macOS arm64 only. Windows 10
  22H2 / win-x64, win-arm64, linux-x64, linux-arm64 and macos-x64 were not
  verified here (per ADR 0005 those non-win-x64 targets are deferred). On
  Windows/Linux/other platforms the native execution gate stays fail-closed
  (Windows has no Job Object implementation; Linux/other platforms are
  unverified) and browser tasks remain on the legacy planner fallback. The
  native browser default is therefore proven only on the verified macOS arm64
  platform; do not claim other-platform native support from this run.
- **Residual ignored tests.** The workspace test run still reports 52 ignored
  tests: 9 ignored `superbot::real_model_tests` (all 9 were explicitly run and
  passed above), plus ignored live-Pi/native-fixture integration tests (23 in
  `native_subagent_lifecycle`, 1 each in `native_subagents_load`, `persona_live`,
  `refused_prompt_live`, `steer_live`, `subagent_live`, and 15 other ignored
  `anvil` lib tests such as live/local-endpoint cases). The task's real-model
  acceptance scope was the `superbot::real_model_tests` subset; the remaining
  ignored tests stay opt-in by design.
- **Real-model dependencies.** The real-model run relied on the local magpie
  endpoint at `127.0.0.1:3425/v1` and the staged bundle at the temporary path
  above; these are local test fixtures, not part of the repository or release
  artifacts. Existing browser terminology/snapshot behavior and real WebView
  page interactions were not exercised against real websites or authenticated
  accounts; no external service or real credential was used.

## Acceptance decision

All requested local verification gates (full Rust workspace, full frontend
tests, frontend build, browser runtime check, and all 9 ignored real-model
tests) passed with exit 0 and no source changes. Implementation commits
`5266410`, `c40629b`, `1cc3127`, `18e4e40` cover the feedback items; the
remaining desktop GUI acceptance is tracked as a separate follow-up task.
