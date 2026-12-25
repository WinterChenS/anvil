# SUPERBOT-WEB evidence (2026-12-26)

Worktree: `/Volumes/work/anvil-wt/superbot-isolated`, branch `feature/superbot-isolated`,
base `ba44fad` (`[SUPERBOT-APP] Complete guarded application actions with service tests and evidence`).
Dedicated cargo target: `CARGO_TARGET_DIR=/Volumes/work/anvil-target-superbot`.

Scope: `src-tauri/src/superbot/browser.rs`, `superbot/browser/{host,observation,pi,runner}.rs`
and the new `superbot/browser/loop_tests.rs` (`#[cfg(test)]`, declared from `browser.rs`).
No CORE/actions/frontend/bridge/commands/permissions/ACL files, dependencies or lock files were
changed; `.qa/` was left untouched. This is **not** a SUPERBOT-WEB-GUARD, SUPERBOT-GATE or
desktop acceptance pass.

## Implemented

- **Dedicated browser sub-agent loop (`runner::run_agent`, called by `browser::run`)**:
  opens one dedicated `isolated` tab through `host::AppHost::prepare` (created-tab identity is
  proven by before/after tab-set difference, profile and active id), starts one long-lived
  bundled Pi planner (`pi::PiPlanner`, via `SessionState::bundled_pi`; `--mode rpc` with
  `--no-tools`, `--no-session`, `-na -nc -ne -ns -np`, `--no-themes`, `--no-mcp` and a
  browser-only system prompt; no external/PATH Pi), and drives a bounded loop. The runner
  itself spawns no threads and contains no `sleep`.
- **Single-flight guard**: module-level `BrowserTaskGuard` rejects a second concurrent browser
  sub-agent fail-closed; released on every exit via `Drop`.
- **Per-round sequence**: consume control -> time/decision budget -> `host.check` (owned tab +
  active/foreground + window visible/minimized, reads fail-closed) -> bounded compact
  observation (`host.observe`, refs/text bounded, sanitized, re-sanitized in `compact_json`)
  -> consume control -> planner decision with control polling -> parse/bound plan output ->
  handoff/done or validated batch. Page text is fenced as untrusted data and never changes
  the goal; unknown/injected keys and foreign `tabId`s are rejected by `plan::parse_plan_output`.
- **Per-step safety**: control drained before and after each step; `host.check` before and
  after each step; `preflight_step` + exact owned `tabId` pinning in params; observation
  handoff for password/captcha; `step_handoff_reason` for login/submit/payment/send/delete/
  sensitive-form/ref-unknown; post_state applied only after the post-step target check;
  URL change mid-batch aborts remaining steps and replans from a fresh observation.
- **Control semantics**: `{type:'steer',text}` is queued/reported as received and consumed
  before the next step/plan request (mid-batch or mid-decision output is discarded; remaining
  old steps never run), effective inclusion in the next `PlanRequest` is reported separately;
  `{type:'stop'}` and channel disconnect stop the planner and return `Err` without executing
  remaining steps; `{type:'handoff',reason?}` and explicit hidden/visibility stop return
  `{handoff:true,summary,...}`; model- or observation-triggered handoff does the same.
- **Failure handling**: ambiguous writes (`maybe_delivered` / `retry:"unsafe"`) hand off
  immediately and are never retried; policy/confirmation/host failures hand off; safe
  `Reobserve` failures abort the batch, refresh observation and replan, bounded by
  same-fingerprint retries; invalid planner outputs and no-op outputs are retried only up to
  `max_plan_retries`; total step, decision and wall-clock budgets stop with a safe handoff.
- **Progress / result honesty**: progress events only contain
  `{status, detail, plan?, step?, tabId?}`; completed results are
  `{summary, metrics, plan, tabId}`; handoffs are `{handoff:true, summary, metrics, plan, tabId}`.
  Metrics report decisions, executed steps, browser calls, observations, failures, handoffs,
  steers, `processStarts` (sampled before planner shutdown) and elapsed ms. Pi/setup failures
  return `Err`, never synthetic success.
- **Cleanup / ownership**: every `run_agent` path samples `process_starts`, calls
  `planner.shutdown()` (Pi `terminate`: drop stdin, wait/reap child or `kill_tree`, bounded
  300 ms join of finished stdout/stderr reader threads, reaping the child) and
  `host.cleanup(owned_tab_id, keep_open)` where only user handoff keeps the owned tab open;
  completion/stop/failure close only the owned tab. Pi start failure in `run` closes the
  newly created owned tab and removes the task temp dir. Cleanup is on the owned tab only.

## Tests (RED -> GREEN)

New `loop_tests.rs` uses only fakes for `Host` and `Planner`, an in-memory control channel and
recorded progress/cleanup; no Tauri `AppHandle`, browser runtime, tab, WebView or Pi process.

- RED baseline (tests added before the loop, against a fail-returning runner stub):
  `.tmp/superbot-web/red.log`, exit 101, `10 passed; 28 failed` of 38 browser tests. The 31 new
  loop tests contain 28 that exercise `run_agent` (all failed against the stub) plus 3 pure
  guard/validation/prompt tests; the 7 pre-existing browser tests passed.
- During green iterations the injection test caught that a directly constructed observation
  could retain unsanitized `<untrusted_page_data>` text because only `from_reply` sanitized
  fields; `Observation::compact_json`/`summary_line` now re-sanitize every field as defense in
  depth (log `.tmp/superbot-web/green3.log` shows the 1 remaining failure fixed in
  `.tmp/superbot-web/green4.log`).
- FINAL focused: `.tmp/superbot-web/focused.log`, exit 0, `38 passed; 0 failed` (31 loop tests,
  5 existing host tests including created-tab ownership/tab-gate/visibility fail-closed/cleanup
  boundary, 2 parent fail-closed tests). Existing tests were not deleted or weakened.

Covered cases include: planning + bounded steps + metrics/cleanup/result shape; plan-only turn
then steps; compact/sanitized observation and page prompt-injection not altering the goal;
steer mid-batch and steer during planner turn; stop/control disconnect; handoff control keeps
owned tab; tab switch and visibility hidden mid-batch abort remaining steps; tab close before
first step; foreign `tabId` rejected without actions; ambiguous write not retried; login
password/captcha observation handoff; submit/payment/login/sensitive-form handoff before
execution; model attempting to override goal rejected; URL change replans from fresh snapshot;
step/decision/time/retry/same-state budgets; reobserve success path; observation failure and
planner failure honest errors; progress shape; single-flight guard; goal validation; Pi
isolation flags and prompt fencing.

## Validation commands and results

All commands from `/Volumes/work/anvil-wt/superbot-isolated` with
`CARGO_TARGET_DIR=/Volumes/work/anvil-target-superbot` and `--locked --offline`.
Logs are git-ignored under `.tmp/superbot-web/`.

| # | Command | Exit | Result | Log |
|---|---|---|---|---|
| 0 (RED) | `cargo test --locked --offline -p anvil --lib superbot::browser` (stub runner) | 101 | 10 passed, 28 failed (38 total) | `.tmp/superbot-web/red.log` |
| 1 | `cargo test --locked --offline -p anvil --lib superbot::browser` | 0 | 38 passed, 0 failed (433 filtered) | `.tmp/superbot-web/focused.log` |
| 2 | `cargo test --locked --offline -p anvil --lib superbot` | 0 | 74 passed, 0 failed (397 filtered) | `.tmp/superbot-web/superbot.log` |
| 3 | `cargo test --locked --offline -p anvil --lib browser` | 0 | 77 passed, 0 failed (394 filtered) | `.tmp/superbot-web/browser.log` |
| 4 | `cargo test --locked --offline -p anvil --lib bridge` | 0 | 18 passed, 0 failed (453 filtered) | `.tmp/superbot-web/bridge.log` |
| 5 | `cargo test --locked --offline -p anvil --lib` | 0 | 464 passed, 0 failed, 7 ignored (471 total) | `.tmp/superbot-web/lib.log` |
| 6 | `cargo check --locked --offline -p anvil` | 0 | ok | `.tmp/superbot-web/check.log` |

Existing bridge dispatch visibility (`pub(crate)`) and validation/audit/risk chain in
`bridge.rs` were not modified by this task. `cargo check` emits only pre-existing/unused
warnings; no new errors.

## Cleanup / ownership notes

- `run_agent` always calls `planner.shutdown()` then `host.cleanup(owned_tab, keep_open)` after
  the loop, including stop/handoff/failure paths. `keep_open` is true only for `Handoff`;
  completed/stopped/failed tasks close the owned tab. `host::should_close_tab` refuses to close
  any tab that is not the owned id.
- Pi child cleanup drops stdin, tries `try_wait` with an 800 ms bound, then `kill_tree` (kills
  descendants and waits/reaps), then waits up to 300 ms for already-finished stdout/stderr
  reader threads and joins them (late stragglers are detached rather than risking a hang).
- `run` removes its per-task directory under the host data dir (or temp fallback) on all paths
  after shutdown; `BrowserTaskGuard` is RAII. No runner-owned threads remain.

## Known gaps for SUPERBOT-WEB-GUARD / QA (not claimed complete)

1. **Generic bridge target pinning**: `browser.rs::call_with_timeout` still resolves the target
   from `active_tab()` and ignores a supplied `tabId`; the same applies to wait polling
   (`wait_for`/`waitFor`/`waitForFunction`) and error `post_state` (`current_post_state()`
   from active tab). `AppHost::execute` pins
   params and the loop checks the owned tab immediately before and after, and aborts/hands off
   on any lost/hidden target, but a race inside the bridge call/error post_state remains for
   WEB-GUARD to fix with a dedicated per-target WebView handle/claim.
2. **Ref reuse / document binding and timing**: within one batch, refs are updated only from
   snapshot replies; a same-URL SPA/document change or stale `@n` reuse between steps is not
   fully detected (only URL changes abort and force re-observation). Existing per-method
   hint waits in `browser_runtime.js` remain untouched; no accelerated path or reduced-wait
   behavior is implemented or measured.
3. **Observation cost**: one bounded snapshot per planning round (plus post_state updates) is
   used; no snapshot deduplication/conditional wait optimization beyond existing `waitFor`.
   `waitFor` timeout is parser-bounded to 60 s but a single bridge call can still block until
   its own timeout; overall deadline is checked between calls/decisions.
4. **Model/desktop evidence**: no real WebView, dedicated tab, bridge dispatch, bundled Pi
   model turn, steering UI, or desktop interaction was run. All 38 focused tests are
   macOS-only isolated unit evidence with fakes. Real desktop/QA/TC-SB-* fixtures, speed
   comparison and WEB-GUARD behavior remain NOT_RUN; UI and CORE integration are untouched.

## Real desktop / gates

- Real WebView / desktop / real bundled Pi model acceptance: **NOT_RUN** (macOS-only unit
  evidence; no Tauri `AppHandle`, tab or process created).
- SUPERBOT-WEB-GUARD: **NOT RUN** (only anticipatory risks documented above; no WEB-GUARD
  claims).
- SUPERBOT-GATE / full workspace / frontend / desktop acceptance: **NOT RUN**; this evidence
  does not claim any gate PASS.
