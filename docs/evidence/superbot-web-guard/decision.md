# SUPERBOT-WEB-GUARD evidence (2026-12-26)

Worktree: `/Volumes/work/anvil-wt/superbot-isolated`, branch `feature/superbot-isolated`,
base `e99f3bf` (`[SUPERBOT-WEB] Implement dedicated browser sub-agent loop with bounded planning, control and cleanup`).
Dedicated cargo target: `CARGO_TARGET_DIR=/Volumes/work/anvil-target-superbot`.

Scope: `src-tauri/src/browser.rs`, `src-tauri/src/browser_runtime.js`,
`src-tauri/src/bridge.rs`, `src-tauri/src/superbot/browser.rs`,
`src-tauri/src/superbot/browser/{host,observation,plan,loop_tests}.rs`, new tests
`src-tauri/src/superbot/browser/{browser_guard_tests,guard_tests}.rs` and
`scripts/superbot-browser-guard-check.mjs`. No new HTTP endpoint, ACL entry,
dependency or frontend-stack change; ordinary browser calls, CLI risk
confirmation, permissions, audit and URLs are not widened; `.qa/` was left
untouched. This is **not** a SUPERBOT-GATE, desktop or real-WebView acceptance
pass.

## Observed failure scenarios (before this change)

1. **Ownership inferred from later `activeId`**: `AppHost::prepare` created a tab
   with `new_tab_with_profile` and used the later `tabs_payload()` + set diff
   (`select_created_tab`). A concurrent user/other task activation could race
   the creation; creation did not return an identity from the critical section.
2. **Generic bridge target fallback**: `browser.rs::call_with_timeout` always
   resolved the target from `active_tab()`. A supplied `tabId` was not enforced
   inside the wait/eval/error-post-state path, so a user switch between the
   loop's pre-check and the bridge call (or during a `wait`/`waitFor` poll)
   could direct a command to the substitute tab, and error post_state could show
   the active tab instead of the owned target.
3. **A/B same-named buttons**: both pages have a `查看` button. Switching A -> B
   or A -> B -> A had no monotonic activity generation; A's id becoming active
   again looked valid even though the old plan had been interrupted. Closing and
   recreating also needed a guaranteed new-id / no-active-state fallback.
4. **Snapshot/ref reuse and page changes**: `buildSnapshot` always reassigned
   `@1..` and cleared `refMap`, but no snapshot/document identity was exposed.
   A planner step referring to old `@1` could resolve to a newly substituted
   same-named control; new document, detached, hidden, disabled, covered or
   semantically changed targets had no dedicated pre-action rejection. Ref
   invalidation also churned on identical repeated snapshots.
5. **Fixed hint sleeps on dedicated path**: `click`/`fill`/`press` always slept
   180/120/90 ms before acting even when the target was already ready and
   stable; there was no bounded wait / explainable failure or re-validation
   immediately before side effects on a dedicated path.
6. **Host-injected guard forgery**: planner output could include arbitrary
   params (only a fixed forbidden-key list); there was no `__guard` key and no
   host-side stripping/injection boundary.

## Implemented fix

### Dedicated target + activity generation (no active-tab fallback)

- `TabTable` now carries a monotonic `active_generation`, bumped by
  `set_active` on activation, switch, close-active and close-all. Tab ids remain
  monotonic and are never reused.
- `Browser::new_dedicated_tab` / `create_tab_record` push the tab, make it
  active and return the exact `BrowserTarget { tab_id, active_generation,
  profile }` in the same critical section. `AppHost::prepare` uses this identity
  instead of snapshotting/diffing `activeId`; the legacy `select_created_tab`
  helper is retained only for its historical regression test.
- `BrowserTarget` binding is validated against the exact tab, profile, active
  tab id **and** captured generation. `check_target_binding`,
  `resolve_target_webview`, `navigate_bound` and `target_is_open` all validate in
  the same critical section that clones the exact `Webview` handle; locks are
  released before `eval`, sleep, page wait or channel receive.
- A -> B, B -> A and close/recreate therefore invalidate the old binding even
  when the same tab id is active again. The old plan is never resumed.
- `call_in_scope`/`call_on_target_with_timeout` pin every read/write to the
  validated target. `wait` validates before and after sleeping without holding
  the tab lock (a concurrent switch is observed, not blocked). `waitFor` /
  `waitForFunction` polling resolves target URL/title, probes and metrics from
  the target only; every timeout/error post_state falls back to
  `target_post_state` (which returns `None` for a closed target and never falls
  back to active_tab). A valid target with no WebView returns `browser_closed`
  pinned to that target. Generic `call_with_timeout`/`call`/`wait_for`/
  `wait_for_function` keep the old active-tab semantics and response shapes.
- `bridge::dispatch_for_target` reuses the same preflight, risk confirmation,
  URL policy, trusted-input and audit chain as `dispatch`; it allows only bound
  page methods, rejects tab management/screenshot/paste/upload/download/cookies/
  storage/dialog/history methods, rejects foreign `tabId`, `newTab`, profile
  changes, trusted desktop input and audit screenshot requests on the bound path
  (all pinned to target post_state), and routes each allowed method to the
  target-pinned Browser implementation. Bound navigate returns pinned target
  post_state so the loop's URL-change abort/replan path works.
  `bridge::dispatch` (ordinary path) is unchanged in checks/audit/URL policy;
  `normalize_dispatch_params` strips `__guard` so ordinary requests keep the old
  protocol. No new HTTP route is added (`/rpc` still calls ordinary `dispatch`).
- `plan::classify_failure` maps `target_lost` to immediate handoff (never
  reobserve/replay). Ambiguous writes (`maybe_delivered` / `unsafe`) already
  hand off without retry and are not replayed.

### Document/snapshot binding and ref safety

- The page runtime generates a per-document `documentId` (fresh runtime per
  document) and monotonic `snapshotId`; every `post_state` reports both.
  `Observation` parses them (`documentId`, numeric/string `snapshotId`) and
  includes them in its fingerprint; `page_guard()` requires both.
- `buildSnapshot` dedupes identical observations (same container/rows/visible
  state/rects/focused/value/metadata): it returns the previous rows without
  bumping `snapshotId` or reassigning refs. Any DOM/layout change rebuilds
  `refMap`, bumps `snapshotId`, and stamps each ref with its document/snapshot
  and semantic signature (`tag|role|name|text|type|input name|href`; password
  labels/values excluded).
- `AppHost::observe` stores the page guard from the latest observation; only
  `click/fill/press/hover/scroll/navigate` receive the host-injected
  `__guard { documentId, snapshotId, fast:true, waitMs:250 }`; reads/snapshot/
  waitFor do not bind document so waits may legitimately cross navigation.
  `step_params_for_target` always strips any caller `__guard` and pins
  `tabId`; `plan::parse_plan_output` rejects model-supplied `__guard`.
- On guarded actions the runtime validates the document id, current snapshot id,
  ref membership in the current snapshot, connectedness/attached frames and
  semantic signature **before** showing/acting, and rejects:
  - new document or reassigned snapshot/ref (`stale_ref`, `not_delivered`/`safe`);
  - detached target, hidden target, disabled target, target covered by another
    non-Anvil element at its center (`stale_ref` / `target_not_ready`, safe);
  - semantic change (text/role/name/tag/input type/name/href) before click/fill/
    press/hover (`stale_ref`, safe).
  Guard failures are `not_delivered`/`safe` so the loop may only re-observe when
  no side effect could have happened; ambiguous writes still hand off and never
  replay. Login/submit/sensitive-step handoff rules are
  unchanged (`plan::step_handoff_reason` and observation flags).

### Dedicated speed path and visible feedback

- Guarded `click`/`fill`/`press`/`hover` wait boundedly (`waitMs` default 250,
  clamped 0..1000) for interactability and a stable rectangle across one
  animation frame, revalidate immediately before the synchronous side effect,
  then execute without the old fixed 180/120/90 ms hint sleeps. Hidden/disabled/
  covered targets wait up to the bound then fail explainably (`target_not_ready`);
  continuously moving targets fail (`target_unstable`); ready/stable targets
  execute after one frame. `scroll` revalidates document before scrolling;
  guarded `navigate` checks guard before visible feedback and again in its
  timer callback. Action bubbles/hints remain visible. Ordinary unguarded
  actions preserve the exact old 180/120/90/60/380 ms timing and protocol.
- No per-step Node spawn, no new global high-frequency listener, no extra
  background poller; ordinary path performance is untouched (only `__guard`
  stripping and same preflight logic).

## Tests: RED -> GREEN

Tests execute the real JS runtime (`scripts/superbot-browser-guard-check.mjs`
in a Node `vm` fake DOM, `window.__anvilBrowser.run(...)`) and the real Rust tab
table / binding / bridge preflight / loop state machine, not source-string
assertions. All tests are macOS-only unit evidence with fakes; no real Tauri
`AppHandle`, WebView, desktop or bundled Pi model was started.

- **RED baseline (before fix)**
  - `.tmp/superbot-web-guard/js-red.log` (exit 1): real JS snapshot post_state
    did not expose `documentId` (first guard assertion failed; old runtime had no
    document/snapshot identity or guard rejection).
  - `.tmp/superbot-web-guard/rust-red.log` (exit 101, 0 passed / 2 failed):
    `planner_rejects_host_guard_injection_fields` accepted a forged `__guard`
    param; `observation_tracks_document_and_snapshot_identity` produced equal
    fingerprints for different documents/snapshots.
- **New tests**
  - `scripts/superbot-browser-guard-check.mjs`: same-named A/B buttons, dedicated
    click/fill/press fast path, feedback bubble, identical-snapshot dedupe,
    snapshot reuse after remove (`@1` reassigned to same-named sibling is not
    clicked), semantic change rejection, detached/hidden/disabled/covered
    rejection with zero target events, bounded recovery when hidden target
    becomes visible, moving-target `target_unstable`, new-document guard
    rejection, ordinary/guarded snapshot-action interleaving, ordinary click
    timing (`>=160 ms`) and no stale `__guard` effects.
  - `src-tauri/src/superbot/browser/browser_guard_tests.rs`: dedicated creation
    returns exact id/generation; A -> B invalidates and error post_state stays on
    A; A -> B -> A does not revive old generation; close+recreate gets a new id
    and old target yields no post_state (never active fallback); valid target
    without WebView errors pinned to target; wait validates target without
    holding the tab lock across sleep; lost `waitFor` refuses active fallback;
    ordinary vs bound bridge preflight preserves confirmation/URL policy and pins
    target post_state, rejects bound tab management/screenshot/paste/foreign
    tabId/newTab/trusted input/audit shots; ordinary `normalize_dispatch_params`
    strips `__guard`.
  - `src-tauri/src/superbot/browser/guard_tests.rs`: planner rejects forged
    `__guard`; observation captures/requires document+snapshot and keeps guard
    internal; `step_params_for_target` pins tab and binds guard only for actions;
    A -> B -> A switch-back handoff executes only A's first step, zero actions on
    other tab, no replan resuming old plan; stop mid-batch executes only first A
    action; ambiguous write never replayed; `target_lost` reply hands off
    instead of reobserving/substituting.
- **Final focused/green** (logs under git-ignored `.tmp/superbot-web-guard/`):
  - `cargo test --locked --offline -p anvil --lib browser`: exit 0,
    **93 passed, 0 failed** (394 filtered), `.tmp/superbot-web-guard/browser.log`
  - `cargo test --locked --offline -p anvil --lib bridge`: exit 0,
    **19 passed, 0 failed** (468 filtered), `.tmp/superbot-web-guard/bridge.log`
  - `cargo test --locked --offline -p anvil --lib superbot::browser`: exit 0,
    **46 passed, 0 failed** (441 filtered),
    `.tmp/superbot-web-guard/superbot-browser.log`
  - `cargo test --locked --offline -p anvil --lib superbot`: exit 0,
    **82 passed, 0 failed** (405 filtered), `.tmp/superbot-web-guard/superbot.log`
  - `cargo test --locked --offline -p anvil --lib`: exit 0,
    **480 passed, 0 failed, 7 ignored** (0 filtered),
    `.tmp/superbot-web-guard/lib.log`
  - `cargo check --locked --offline -p anvil`: exit 0,
    `.tmp/superbot-web-guard/check.log` (only pre-existing warnings; no errors)
  - `node scripts/superbot-browser-guard-check.mjs`: exit 0,
    `.tmp/superbot-web-guard/js-green.log`
  - `node scripts/browser-runtime-check.mjs`: exit 0 (old fill/storage/dialog/
    redaction compatibility), `.tmp/superbot-web-guard/existing-js.log`
  - `node --check src-tauri/src/browser_runtime.js`: exit 0,
    `.tmp/superbot-web-guard/js-syntax.log`
- Existing tests were not deleted or weakened. `loop_tests.rs` only added the
  two new empty document/snapshot fields to its fake `Observation` helper.

## Speed measurement (honest scope)

- **Node fake-DOM unit fixture** (same runtime source, `vm` DOM, real timers),
  `.tmp/superbot-web-guard/js-green.log`:
  - dedicated guarded `click` 2 ms vs ordinary unguarded `click` 183 ms (old
    180 ms hint sleep preserved for ordinary path);
  - dedicated guarded `fill` 2 ms;
  - hidden target bounded wait 36 ms then explainable `target_not_ready`;
  - hidden target becomes visible after 25 ms -> recovered click 41 ms;
  - identical snapshot dedupe kept `snapshotId` 1 and same rows; changed DOM
    bumped to 3 (reassigning `@1` to the same-named sibling).
- This is a **unit-fixture methodology/results**, not a desktop or WebView
  measurement. Real desktop/WebView speed comparison (normal vs enhanced flow,
  5+ runs each, success rate, latency distribution, model round trips, child
  process starts, target page effect) is **NOT_RUN** per TC-SB-SPEED; no desktop
  speedup is claimed.

## Residual risks and gaps (NOT claimed complete)

1. **Real desktop/WebView/bridge/Pi model**: NOT_RUN. No Tauri `AppHandle`,
   actual `Webview` handle, dedicated tab spawn/close, real `capture`/audit
   screenshot, bundled Pi planner, steering UI or desktop interaction was run.
   macOS-only unit tests with fakes are the only evidence.
2. **Real DOM edge coverage**: guard checks were exercised in a minimal fake DOM
   (covered/hidden/disabled/detached/moving/new document). Shadow DOM iframe
   coordinate/coverage behavior was reasoned about (`entry.doc.elementFromPoint`)
   but not verified in a real WebKit/WebView2 page; `elementFromPoint` can also
   differ for pointer-events/overlays in real browsers.
3. **Race window after pre-check**: a side effect validated immediately before
   synchronous dispatch can still race a user switch within the microsecond
   before `eval` reaches the page. The exact handle was acquired for the owned
   target in the same critical section as validation; a switch after that can
   only execute on the already-owned target (never a substitute), and the loop's
   post-step `host.check` (generation + active + visibility) hands off. This
   does not undo an already-submitted action and does not replay unknown writes.
4. **Navigate guard race**: guarded `navigate` keeps the existing 380 ms visible
   hint timer; the guard is checked before scheduling and again in the timer
   callback. If the document changed during that window, navigation is skipped
   silently (reply was already ok); the loop's next check/observation and JS
   guard invalidation prevent further old-plan actions, but a desktop test
   should verify UX/messaging around this edge.
5. **Audit screenshots on bound path**: rejected with `param_error` (pinned
   target post_state) because `take_audit_screenshot`/`screenshot` still operates
   on active_tab; the superbot planner already forbids audit params. Ordinary
   audit screenshot behavior is unchanged (not re-verified on desktop).
6. **Frontend/UI**: no UI/steering integration or frontend test was added or
   run; this task only touched the allowed browser/bridge/superbot-browser files.
   Desktop/QA fixtures TC-SB-TAB/REF/COMPAT/SPEED and SUPERBOT-GATE remain
   NOT_RUN; no gate PASS is claimed.
