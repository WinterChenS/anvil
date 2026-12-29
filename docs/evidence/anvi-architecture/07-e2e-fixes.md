# ANVI-ARCH-07C — Desktop E2E follow-up fixes: plan tool usability, operator event flood, timeline noise

- Date: 2026-12-29
- Task: ANVI-ARCH-07C (brief `.tmp/anvi-e2e-fixes-brief.md`; spec
  `docs/superpowers/specs/2026-12-28-anvi-collaborative-agent-architecture.md`
  §3.3/§3.4/§3.7/§4/§6)
- Worktree: `/Volumes/work/anvil-wt/anvi-e2e-fixes`, branch `feature/anvi-e2e-fixes`, base `f23508f`
- Commit message: `[ANVI-ARCH-07C] Fix plan tool usability and operator event flood found in desktop E2E`
  (hash recorded by coordinator/review; this file is committed with it)
- Status: PASS for focused Rust unit/integration tests, full workspace Rust tests, frontend
  tests and frontend build. No GUI, `agent-desktop`, real app, real browser site, real account or
  credential, connector, meeting, microphone or network install was used. No merge/push/tag.

## 1. Real desktop E2E findings addressed (first-round evidence summary)

The first real-desktop E2E round (local synthetic fixture + real local model; no credential values or
account values are recorded here) reproduced four product issues after the shared credential card and
same-tab continuation already worked:

1. **`plan.update` arguments were too strict for real-model output.** The model tried
   `{"status":"completed","steps":[{"status":"completed","text":"..."}]}`, then
   `{"status":"complete",...}`, then `{"status":"done","steps":[{"id":"s1","title":"背景：...",
   "status":"completed"},...]}`. Every attempt was rejected because the top-level enum only accepted
   `active|done|blocked|paused`, steps required both `id` and `title`, step status did not accept
   `completed`, and `text` was not accepted as a title. The model burned turns guessing and the turn
   reached the old 16 model-call cap with no assistant reply.
2. **The operator event stream flooded the main tool loop and chat timeline.** A single same-page
   follow-up (18 operator steps) emitted a `progress` event on every step and repeatedly mirrored the
   same page into `page_report`/workspace `browser_observation` events. `operator_wait` returned on the
   first new event (including progress), so the main model repeatedly waited/observed/planned. The chat
   timeline rendered many identical "页面观察 / 页面变化" cards; the second message never reached a final
   reply under the old limits.
3. **Main-loop limits were tight** for multi-step browser + workspace work: 16 model calls / 32 tool
   calls per user turn.
4. **Early turn termination left background noise running.** When the main tool loop stopped at the
   cap (or on user stop/disable/model error), an operator activation started earlier in the turn kept
   running and writing events. The persistent page is supposed to survive, so cleanup must stop the
   activation without closing the tab.

## 2. Changes by area

| File | Purpose |
|---|---|
| `crates/anvil-agent/src/tools.rs` | `plan.update` schema now accepts model-friendly optional fields: top-level `goal`/`status` and step `id`/`title`/`text`/`status`/`note` are nullable optional strings; steps remain bounded `maxItems: 50`; step `title`/`text`/`status` are no longer required by schema; unknown additional properties and wrong JSON types are still rejected. Handler remains the authoritative strict validator. |
| `src-tauri/src/superbot/work_tools.rs` | `plan.update` handler: strict but alias-tolerant plan/step status normalization (case-insensitive trim), canonical output; `title` or `text` (non-empty) accepted; `id` optional with deterministic collision-free `s1, s2, ...` generation that never overwrites explicit ids; empty steps array, missing/empty titles, duplicate/invalid ids, >50 steps, unknown statuses and wrong types fail closed with static bounded errors; `steps: null` keeps current steps; omitted fields keep current values. |
| `src-tauri/src/superbot/agent_loop.rs` | Raised hard loop bounds to `MAX_AGENT_ITERATIONS = 24` / `MAX_TOOL_CALLS_PER_TURN = 48`; added fixed `PLAN_UPDATE_PROMPT_GUIDE` (canonical values, aliases, optional fields, one concrete JSON example); added `stop_background_operators` on every early turn termination (loop caps, user stop, disable/shutdown, model/parse errors) while keeping a normal final reply's async operator alive. |
| `src-tauri/src/superbot/mod.rs` | Injects `PLAN_UPDATE_PROMPT_GUIDE` at the top of the `【工作区与计划】` prompt section (fixed size, before the bounded dynamic summary). |
| `src-tauri/src/superbot/pi.rs` / `prompt_tests.rs` | System prompt caps updated to 24/48 with a test reading the constants; prompt tests assert the plan.update example plus canonical/alias strings; empty-state prompt stays below its 4,000-char budget. |
| `src-tauri/src/anvi/mod.rs` | Structural event dedupe in `AnviBrowserRuntime::apply_operator_event`: per session + activation, identical consecutive sanitized `page_report` (bounded url/title/textSummary/refsSummary/auth) and identical progress updates are dropped before the machine/workspace mirror; any content change or new activation emits again. First page report is still non-terminal and emitted. |
| `src-tauri/src/anvi/tool_backend.rs` | `browser.operator.wait` new semantics: drains operator/workspace events, advances the operator cursor and workspace cursor across progress/noise, never returns early for progress-only events, and keeps long-polling up to timeout/terminal. Returns only meaningful operator events (`page_report`, `question`, `auth_required`, `approval_needed`, `done`, `blocked`, `failed`), meaningful workspace events (operator/auth/question/approval/terminal/supervisor-action events; excludes `browser_observation` progress mirrors, main-agent tool/plan/workspace events and delivery audits), plus a bounded `progress: { count, latest }` summary when progress was seen. Cursor semantics preserved: after returning `cursor`, repeat waits do not re-read old progress/events. Also implements `stop_active_operators` (drains active handles, sends stop control, calls `runtime.stop_operator` with a bounded reason, keeps the persistent page). |
| `src-tauri/src/superbot/tool_backend.rs` | `BrowserToolBackend::stop_active_operators()` host seam with fail-closed default `0`. |
| `src-tauri/src/superbot/browser/operator.rs` | `MAX_OPERATOR_STEPS = 60` hard step bound for one operator run; reaching it fails closed to a handoff on the same persistent page (no infinite model loop; deadline remains 10 min). |
| `src-tauri/src/superbot/browser/operator_extension.rs` | General convergence guidance in the browser-operator prompt (rule 11): once the goal is achieved and the latest real observation already contains the result, call `structured_output` `done` immediately; avoid repeated `waitFor`/`snapshot`/`text`/clicks only to reconfirm; do the minimum step; keep dynamic planning and safety checks. No site keywords or hardcoded flows. |
| `frontend/src/pages/superbot/timeline.ts` | Removed `browser_observation` (high-frequency progress mirror) from the main chat timeline card kinds; meaningful page reports/auth/questions/approvals/terminal/plan/task/workspace/audit/tool cards remain. The raw event remains visible in the audit/events panel. |
| `frontend/src/pages/superbot/__tests__/anviTrustedUi.test.tsx` | Added regression test: `browser_observation` progress card is filtered from the chat timeline while still listed in the audit tab; page report still renders inline. |
| `src-tauri/src/superbot/agent_loop_tests.rs` | Updated cap test to the new 24/48 limits; added plan alias/optional-field success + canonical persistence/event tests; invalid-plan fail-closed matrix; real-model E2E shape tool-loop test; long turn (23 model calls) with plan alias + `workspace.write` + 17 progress-only waits + page_report/auth + terminal + final reply; early-termination cleanup tests for loop cap/user stop vs normal reply. |
| `src-tauri/src/anvi/runtime_tests.rs` | Added real-runtime tests: consecutive page-report/progress dedupe and re-emission on change/new activation; `operator_wait` skips progress-only flood (waits to timeout, returns bounded progress summary, advances cursor, no replay); meaningful page_report returns before timeout after skipping a progress flood; `stop_active_operators` keeps page/no new tab/no post-stop event flood and later `operator_start` reuses the same tab. |
| `src-tauri/src/superbot/browser/collab_tests.rs` | Added operator step-cap test: 60 steps succeed, next call hands off on the same page with no action/cleanup/blocked event. |
| `src-tauri/src/superbot/browser/operator_tests.rs` | Prompt assertions cover the convergence guidance. |

## 3. `plan.update` accepted inputs and canonical normalization

- Top-level `status` aliases (trimmed, case-insensitive):
  `active/in_progress/in-progress/running/ongoing/started/pending/planned/not_started/not-started -> active`;
  `done/complete/completed/finished/succeeded/success/resolved/cancelled/canceled/stopped/aborted -> done`;
  `blocked/stuck/waiting/error/errored/failed -> blocked`;
  `paused/on_hold/on-hold/hold/suspended -> paused`.
- Step `status` aliases:
  `todo/pending/not_started/not-started/to_do/to-do/planned/queued/open/new -> todo`;
  `doing/in_progress/in-progress/running/active/started/current/working -> doing`;
  `done/complete/completed/finished/succeeded/success/resolved/ok -> done`;
  `blocked/stuck/waiting/error/errored/failed -> blocked`;
  `skipped/skip/cancelled/canceled/not_applicable/not-applicable/n/a/na/dropped -> skipped`.
- Steps: `id` may be omitted or empty (host assigns `s1, s2, ...` skipping explicit ids); `title` or
  `text` must provide a non-empty string; `note` is optional; step objects reject unknown keys.
- Output JSON and `plan_updated` events carry canonical values only.
- Prompt example injected into `【工作区与计划】`:

```text
plan.update 示例：{"goal":"目标","status":"active|done|blocked|paused","steps":[{"id":"s1","title":"步骤","status":"todo|doing|done|blocked|skipped"}]}。字段可省略（保持原值；steps 不能为空）；id 可省略（宿主生成 s1、s2…），title/text 至少一个非空；别名 completed/complete→done、in_progress/running→doing、pending→todo、cancelled→skipped 会规范化；拒绝未知状态或空标题。
```

## 4. Event noise before / after

| Concern | Before | After |
|---|---|---|
| Repeated identical `page_report` in one activation | Machine event + workspace `browser_page_report` + UI card on every operator tool observation | Dropped structurally at runtime ingress after the first; a content change emits/mirrors again; first report of a new activation emits |
| Identical consecutive `progress` | Machine + workspace `browser_observation` + wait wakeup + UI card per step | Deduped at runtime ingress; `operator_wait` never wakes on progress-only; UI chat filters `browser_observation`; audit panel still lists persisted events |
| `operator_wait` return | Returned on first new operator/workspace event (usually progress) | Long-polls across progress/noise until timeout/terminal or meaningful event; returns meaningful events + bounded `progress: {count, latest}`; cursors advance over skipped noise |
| Logged-out model loop | 16 model calls / 32 tool calls; early stop left operator running | 24 / 48 hard caps; early stop sends operator stop + stops activation while keeping the persistent tab; normal final reply leaves async operator for a later wait |
| Operator convergence | No explicit instruction to stop once the result is obvious; no explicit step cap (only 10 min deadline) | Rule 11 prompt guidance + `MAX_OPERATOR_STEPS = 60` fail-closed handoff on the same page |

## 5. Tests, commands and actual results

Environment: macOS host, pinned toolchain (`rust-toolchain.toml`),
`CARGO_TARGET_DIR=/Volumes/work/anvil-target-e2e-fixes`, `RUSTUP_AUTO_INSTALL=0`, `--locked --offline`.
All tests use isolated temp directories, scripted reasoners, fake broker/launcher/browser seams and
synthetic sentinels only; no Tauri app/WebView/Pi/model/real site/credential is created.

| Command | Exit | Result |
|---|---|---|
| `cargo test --locked --offline -p anvil-agent` | 0 | 86 lib unit tests + 5 contract tests = 91 passed, 0 failed |
| `cargo test --locked --offline -p anvil --lib superbot::agent_loop_tests` | 0 | 35 passed, 0 failed (30 existing/updated + 6 new; includes long-turn/cap/cleanup) |
| `cargo test --locked --offline -p anvil --lib superbot::prompt_tests` | 0 | 9 passed, 0 failed |
| `cargo test --locked --offline -p anvil --lib anvi::runtime_tests` | 0 | 19 passed, 0 failed (15 existing + 4 new) |
| `cargo test --locked --offline -p anvil --lib superbot::browser::collab` | 0 | 13 passed, 0 failed (collab module + collab_tests, incl. new step cap) |
| `cargo test --locked --offline -p anvil --lib superbot::browser::operator_tests` | 0 | 62 passed, 0 failed |
| `cargo test --locked --offline -p anvil --lib superbot::credential_tests` | 0 | 20 passed, 0 failed |
| `cargo test --locked --offline --workspace --no-fail-fast` | 0 | 37 test suites: **1714 passed, 0 failed, 52 ignored** (doc-tests 0) |
| `npm --prefix frontend test -- --run` | 0 | 149 test files passed; **1431 tests passed** |
| `npm --prefix frontend run build` | 0 | `tsc -b && vite build` succeeded (ignored `frontend/dist` only) |
| `git diff --check` | 0 | No whitespace errors |

New/changed regression tests (11 net new Rust tests + 1 frontend test):
`superbot::agent_loop_tests::{plan_update_accepts_model_aliases_and_optional_step_fields,
plan_update_rejects_invalid_shapes_and_unknown_statuses_fail_closed,
plan_update_real_model_shape_completes_tool_loop_with_canonical_plan,
long_turn_with_progress_only_waits_plan_alias_and_workspace_completes_within_cap,
early_turn_termination_stops_background_operators}`,
`anvi::runtime_tests::{runtime_dedupes_consecutive_identical_page_reports_and_progress_per_activation,
tool_backend_operator_wait_skips_progress_only_floods_and_advances_cursor,
tool_backend_operator_wait_returns_on_meaningful_event_after_skipping_progress,
tool_backend_stop_active_operators_keeps_page_and_allows_same_tab_restart}`,
`superbot::browser::collab_tests::collab_operator_step_cap_fails_closed_to_handoff_on_same_page`,
`crates/anvil-agent/src/tools.rs` unit test
`plan_update_schema_accepts_aliases_and_optional_fields`, plus
`frontend/src/pages/superbot/__tests__/anviTrustedUi.test.tsx` timeline-filter test.

## 6. Real wiring vs fake test seams

- **Real wiring exercised in tests**: `crates/anvil-agent` `ToolRegistry` schema validation and
  `WorkspaceStore` plan/event persistence; `Superbot::run_turn` tool loop with
  `AnviActionGate`/policy/audit (fake browser backend seam); real `AnviBrowserRuntime<FakeBrowserBroker>`
  state machine + workspace event mirror + `AnviRuntimeBrowserToolBackend` operator wait/stop/cursor
  logic with a fake collaborative launcher; real `OperatorCore` collaboration sink with fake host/tab
  state.
- **Not exercised in this task**: real Tauri WebView/`TauriBrowserBroker`, real Pi child process,
  real local model, real desktop UI, real network/site. Those remain for the coordinator's unified
  desktop E2E re-run after this commit.
- `scripts/browser-runtime-check.mjs` was not run/modified because `browser_runtime.js` and the
  ordinary Agent browser path were not changed; only collaborative Anvi runtime/tool/UI timeline code
  was touched.

## 7. Limitations / unfinished (honest scope)

- **No real desktop/GUI/real-model re-verification in this task.** Per brief, the coordinator will
  rebuild/relaunch the isolated desktop app and re-run the real-model E2E. Whether the real model uses
  the new `plan.update` example and converges without needing the step cap remains subject to that
  desktop evidence.
- **Page-report dedupe is per activation and compares sanitized bounded fields.** A visually identical
  report whose change lies beyond the mirrored bounds (e.g. beyond the 300/120/600-char truncation) is
  treated as unchanged; a report change then returning to the previous content emits again because it
  differs from the last emitted report. First report of every activation emits.
- **Progress is still recorded in the machine event log (bounded 512) and workspace event log as
  `browser_observation` for distinct updates.** It no longer wakes `operator_wait` or appears in the
  main chat timeline; the audit/events panel still shows persisted events. The model only sees a
  bounded `{count, latest}` summary from `operator_wait`.
- **Operator cleanup on early turn termination stops the activation, not the session/page.** The
  persistent tab stays open and a later `browser.operator.start` reuses it (tested). On a normal final
  reply the async operator is intentionally left running for a later `operator_wait`; the
  operator-side `MAX_OPERATOR_STEPS = 60` and 10-minute native deadline bound that run. `stop_active_operators`
  relies on the launcher's control channel stop plus `runtime.stop_operator`; a launcher that ignores
  the stop control would still be bounded by its own native timeout (not simulated in this task).
- **No new GUI approval/credential-card visual changes**: frontend change is limited to the timeline
  kind filter; existing card rendering/i18n is unchanged.
- **No merge/push/tag**, no global formatting pass, no changes to `docs/handoffs/**`, package
  manifests/lockfiles, `scripts/**` or the ordinary Agent browser path. The untracked
  `frontend/node_modules` symlink (to the integration worktree) is intentionally not staged.
