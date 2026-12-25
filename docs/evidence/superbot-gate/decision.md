# SUPERBOT-GATE integration review, regression and QA status (2026-12-26)

Worktree: `/Volumes/work/anvil-wt/superbot-isolated`, branch `feature/superbot-isolated`,
HEAD at gate start `897e113` (`[SUPERBOT-UI]`). Base for regression comparison: `1995baf`.
Dedicated cargo target: `CARGO_TARGET_DIR=/Volumes/work/anvil-target-superbot`.
All cargo/frontend runs used `--locked --offline` (frontend used the existing `frontend/node_modules`
and `node` v22.19.0 on this macOS host; `.nvmrc` is 24.16.0 but node 24 is not installed in the
available nvm prefix — recorded as an environment fact, no dependency was added).
`.qa/` was pre-existing local QA data and was neither edited nor committed; it is not evidence.
No merge, push, tag, install or `/Applications/Anvil.app` replacement was done.

> **Gate status: BLOCKED for full acceptance.** Automated regression, cross-module integration fixes,
> docs reconciliation and isolated non-GUI launch checks passed. Real desktop/window interaction,
> real bundled-Pi/model turns, real WebView/browser-panel execution, connector/channel/schedule real
> service calls, Windows and Linux remain unverified because the macOS GUI session is at the locked
> login window and no real accounts/model fixture are available in this isolation. This is **not** a
> claim that SUPERBOT-GATE, G4 or G5 passed.

---

## 1. Per-task review (against each task's diff, tests and evidence)

| Task | Commits reviewed | Evidence / tests read | Gate review result |
|---|---|---|---|
| SUPERBOT-CORE | `362f6e0`, `45cb058`, `322bb08` | No `docs/evidence/superbot-core/decision.md` exists (gap recorded). Reviewed `superbot/{mod,store,pi,host,tests,boundary_tests}.rs`, `lib.rs`, `desktop.rs`, `permissions/anvil.toml`, `capabilities/main.json`, `tests/host_contract.rs`. | Coordinator state machine, bounded storage, structured Pi runner, IPC commands, minimal main-window ACL and exit shutdown are present. Two integration defects fixed in gate (§2 #1/#2); stale comments and IPC doc reconciled. |
| SUPERBOT-APP | `ba44fad` | `docs/evidence/superbot-app/decision.md`, `actions.rs`, `actions/{host,schema,pending,service_tests,tests}.rs`, `session.rs` diff. | 16 real prepare/execute actions, readonly/approval split, host-held one-time tokens, stale-seq/in-flight guard, redaction, memory switches and capability matrix verified by tests. No regression to existing send semantics. Gate fixed approval expiry anchoring through `prepared.expiresAt` (§2 #2). |
| SUPERBOT-WEB | `e99f3bf` | `docs/evidence/superbot-web/decision.md`, `browser.rs`, `browser/{runner,plan,observation,pi,host,loop_tests}.rs`. | Dedicated isolated tab, one-flight guard, bounded planning/observation/steps/time, steering/stop/handoff, sensitive-step handoff, cleanup and metrics verified by 38+ fake loop/host tests. Real WebView/desktop path had no visible right-side pane on `/superbot` and a startup attach race; fixed in gate (§2 #3/#4/#5). |
| SUPERBOT-WEB-GUARD | `22a1ae7` | `docs/evidence/superbot-web-guard/decision.md`, `bridge.rs`, `browser.rs`, `browser_runtime.js`, `scripts/superbot-browser-guard-check.mjs`, `guard_tests.rs`, `browser_guard_tests.rs`. | Dedicated `BrowserTarget` generation pinning, target-bound dispatch/preflight/audit, document/snapshot/ref guards, bounded fast path and ordinary-path preservation verified by real JS runtime + Rust state tests. Gate hardened `target_is_open` so a parked/unplaced view is not treated as an open target (§2 #4); all 95 `browser` lib tests pass. |
| SUPERBOT-UI | `897e113` | `docs/evidence/superbot-ui/decision.md`, `SuperbotPage.tsx`, `client.ts`, `routes.ts`, `Sidebar.tsx`, `ToolsMenu.tsx`, i18n, `superbot.test.tsx`, `navigation.test.tsx`. | Lazy `/superbot`, explicit disabled state, read/command validation, approvals/steer/handoff/stop/stop-all, visibility/activity throttling, `/agents` in tools menu, navigation fallback, draft preservation and 26 UI tests verified. The evidence's known gap "no right-side browser panel on `/superbot`" was real: added pane wiring and 3 focused tests (§2 #3). |

No task evidence claimed a GATE pass; all prior claims of unverified desktop/real-service items are
preserved below rather than upgraded.

## 2. Cross-module integration fixes made in SUPERBOT-GATE

| # | Defect found | Fix | Files | Focused tests |
|---|---|---|---|---|
| 1 | `Superbot::shutdown()` persisted state even when the feature had never been enabled, creating `<dataDir>/superbot/state.json` on app exit (violates disabled-by-default/no-side-effects). | `shutdown()` now persists only when `cancel_all_work`/`cancel_browser_tasks` actually changed state. | `src-tauri/src/superbot/mod.rs` | `superbot::gate_tests::shutdown_while_disabled_creates_no_storage`, `superbot::gate_tests::shutdown_still_persists_cancelled_live_work` |
| 2 | CORE anchored approval expiry at the originating input timestamp + TTL, while `actions::prepare` anchored the actual host prepared token at preparation time. A queued turn/result could shorten or instantly expire the presented approval; CORE and APP clocks could disagree. | Coordinator now uses host-issued `prepared.expiresAt` when present, falling back to `at + APPROVAL_TTL_MS` only for backends/tests that omit it (both TTLs stay 5 min). Comments/docs reconciled. | `src-tauri/src/superbot/mod.rs`, `actions/pending.rs` | `superbot::gate_tests::approval_expiry_prefers_host_issued_prepared_expiry` (expired at host boundary, approved just before with `approved=true`); existing coordinator approval tests unchanged |
| 3 | `/superbot` never opened the host-owned right-side browser pane. `browser-show`/`browser-tabs` were only handled in `ChatPage`, and no page reported `browser_bounds` on `/superbot`, so `new_dedicated_tab` had a 0x0 rect, no child webview was spawned, and a dedicated browser task would always see a closed/absent target. | Exported existing `LiveBrowser` from `ChatRail` and mounted it in a new right-side panel on `SuperbotPane` when enabled: subscribes to `browser-show`/`browser-tabs`, reports `browser_bounds`, reuses tab strip/address/back-forward/reload/scroll controls, hides pane when no task, pins pane open while a browser task is queued/running, allows collapse after handoff. Disabled pages register no browser listener and issue no browser command. Added bilingual copy + CSS. | `frontend/src/pages/chat/ChatRail.tsx`, `frontend/src/pages/superbot/SuperbotPage.tsx`, `superbot.css`, `catalogue.ts`, `CATALOGUE.md` | `superbot.test.tsx`: `opens on browser-show, reports the pane rect and closes when no browser task is active`, `stays visible and cannot be collapsed while a browser task is live or handed off`, `registers no browser listener and shows no pane while disabled` (3 new; 29 superbot tests total) |
| 4 | `Browser::target_is_open` only checked `tab.webview.is_some()`. Closing the pane parks the child view at 0x0 while the WebView still exists, so a dedicated runner could keep acting on a parked/invisible view. | Added `view_placed` predicate (rect must exceed 1x1) and required it in `target_is_open`; parked/unplaced views are no longer "open". | `src-tauri/src/browser.rs` | `browser::browser_guard_tests::parked_or_unplaced_view_is_not_an_open_dedicated_target` |
| 5 | Startup race between `AppHost::prepare` emitting `browser-show` and the page mounting the pane/reporting its rect: the runner's first `host.check` could see the new target as not open and hand off before the frontend roundtrip completed. | `AppHost::prepare` now performs one bounded 3 s attach wait (`25 ms` poll, no per-step sleep) for `target_is_open`, and closes only its owned tab + returns an honest error if the pane never attaches. Pure wait helper unit-tested. | `src-tauri/src/superbot/browser/host.rs` | `superbot::browser::host::tests::panel_attach_wait_is_bounded_and_returns_early_when_open`; all 87 `superbot` lib tests pass |
| 6 | `superbot/pi.rs`/`mod.rs` and `docs/.../ipc.md` carried stale停工 statements (10-minute draft TTL, commands "not registered", frontend "not written", missing `awaiting_approval`, draft `clear_pending`/`capabilities` shape, proactive details not matching implementation). | Reconciled IPC contract to implementation; updated stale code comments and boundary test header; added cleared-pending/restart idle test. | `docs/superpowers/specs/2026-12-25-superbot-ipc.md`, comments in `actions/pending.rs`, `superbot/mod.rs`, `boundary_tests.rs` | `superbot::gate_tests::cleared_pending_is_not_followed_even_after_restart`; docs reviewed against source |

## 3. Docs reconciliation (committed separately)

`docs/superpowers/specs/2026-12-25-superbot-ipc.md` updated from "draft" to implementation-matched contract:

- Approval lifetime is **5 minutes** for both `APPROVAL_TTL_MS` (CORE) and `ACTION_TTL_MS`
  (`actions/pending.rs`), `expiresAt` Unix ms; CORE prefers host-issued `prepared.expiresAt`;
  one-time host token; UI/模型 cannot forge approval.
- `superbot_snapshot` and `superbot_command` **are registered** in `desktop.rs`/`APP_COMMANDS`,
  minimal permissions `allow-superbot-snapshot`/`allow-superbot-command` in `permissions/anvil.toml`,
  granted only to `capabilities/main.json` `main` webview; `host_contract` asserts all three lists.
- Frontend exists (`frontend/src/pages/superbot/`, lazy `/superbot`) and uses only those commands,
  snapshot validation, invalidations, `visible`/`activity`, no hardcoded TTL, and the new right-side
  browser pane (`browser-show`/`browser-tabs` + `browser_bounds`, pinned while running).
- Snapshot task status includes `awaiting_approval`; `capabilities` documented with actual
  `actions::catalog()` shape (`version/scope/actions/capabilities` with `read/confirm/guide` rows).
- Command semantics (`configure`/`send`/`steer`/`stop`/`handoff`/`decide`/`activity`/`visible`),
  restart `failed` + `interrupted by restart`, proactive DND/idle/dedupe/restart/clock-rollback and
  known limits (200-message trim, desktop dependency, Linux fail-closed) match source.
- Other evidence files remain point-in-time records; gate decisions are recorded here.

## 4. Full regression results (final code, dedicated target)

Logs under git-ignored `.tmp/superbot-gate/` (retained locally for inspection):

| Command | Exit | Result |
|---|---|---|
| `cd frontend && ./node_modules/.bin/tsc -b` | 0 | ok |
| `cd frontend && ./node_modules/.bin/vitest run --maxWorkers=4` | 0 | **129 files, 1198 tests passed, 0 failed** |
| `cd frontend && ./node_modules/.bin/vite build` | 0 | built; separate `SuperbotPage-D1_iCw4x.js` (21.92 kB) + `SuperbotPage-*.css`, chunk warning pre-existing only |
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-superbot cargo test --locked --offline --workspace` | 0 | **1049 passed, 0 failed, 11 ignored** across 25 test results |
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-superbot cargo check --locked --offline` | 0 | ok (13 pre-existing/unused warnings, no errors) |
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-superbot cargo build --locked --offline -p anvil` | 0 | debug binary built for isolated desktop launch |
| focused `cargo test --locked --offline -p anvil --lib superbot` | 0 | 87 passed, 0 failed |
| focused `cargo test --locked --offline -p anvil --lib superbot::gate_tests` | 0 | 4 passed, 0 failed |
| focused `cargo test --locked --offline -p anvil --lib browser` | 0 | 95 passed, 0 failed |
| focused `cargo test --locked --offline -p anvil --test host_contract` | 0 | 32 passed, 0 failed |

### Baseline comparison (`1995baf` claim -> final)

| Suite | Baseline (1995baf, handoff §2) | Gate candidate | Delta / notes |
|---|---|---|---|
| Frontend `tsc -b` | 0 | 0 | unchanged |
| Frontend `vitest` files/tests | 127 files / 1169 tests | **129 files / 1198 tests** | +2 files, +29 tests (UI task had 129/1195; gate added 3). No test file or case was deleted; 2 existing nav tests were renamed/updated expectations for the new Super Bot/Bot-settings grouping, other edits preserved assertions. |
| Frontend `vite build` | 0 | 0 | separate lazy `SuperbotPage` chunk retained |
| Rust workspace | 950 passed / 0 failed / 11 ignored | **1049 passed / 0 failed / 11 ignored** | +99 passed; ignored count unchanged (11); all 25 test results ok |
| Rust `cargo check` | (not separately claimed) | 0 | ok |

Existing `superbot/tests.rs` semantics were not modified; all prior tests remain green. Per-test
diff inspection: 0 removed `#[test]`/`it(` cases in existing test files (the 2 UI lines above are
renames); 121 new test declarations across Rust/frontend test files plus guard script. No test was
weakened or skipped (`#[ignore]`/`skip` count unchanged).

## 5. Isolated desktop QA (launch + probe evidence)

Full probe record: `docs/evidence/superbot-gate/launch-and-desktop-probe.md`.

- **Isolation setup**: launched the freshly built debug binary with `env -i` and fresh temp
  `HOME`, `TMPDIR`, `ANVIL_DATA_DIR`, `ANVIL_WEBVIEW_DATA_DIR`, `ANVIL_FRONTEND_DIST`, an **empty**
  `ANVIL_BUNDLED_PI_DIR` (so no PATH `~/.pi`/nvm Pi could be discovered), with
  `ANVIL_INITIAL_URL=/superbot`, `/chat`, `/agents`. No real `~/.anvil`, `~/.pi`,
  `/Applications/Anvil.app`, user database, bridge/connectors/channels/recipients were touched.
  Only the PID written to each temp launch dir was terminated after verification.
- **Verified from isolated runs**:
  - windows created and shell rendered for all three routes (`layout-probe: viewport=1180x820
    scrollWidth=1180 clientWidth=1180 overflow=false`), correct title probes (`超级 Bot · Anvil`,
    `对话 · Anvil`, `Bot · Anvil`) — `/chat`, `/agents` still load and `/superbot` lazy route loads;
  - no `node`/Pi child process started, no `<dataDir>/superbot` storage created while disabled;
  - bridge listened on OS-assigned loopback ports (`61788`, `63467`, `63469`, `63472`); no port
    collision; startup `pi: bundled runtime unavailable` honest with empty bundle dir;
  - temp HOME received its own `.anvil`/`.pi` files (shell extension installed only there), not the
    user's real home.
- **Blocked desktop interaction**: `agent-desktop status` reports accessibility/screen_recording
  granted, but the macOS session is at the locked login screen (`Display Asleep: Yes` before
  `caffeinate -u`; screenshot after wake shows the login window with password field, kept only in
  ignored `.tmp/` and not used as app evidence). `agent-desktop snapshot --app anvil` returns
  `ACTION_NOT_SUPPORTED window_without_accessibility_element`; global `list-windows`/`focus-window`
  time out `global_window_inventory_unstable`; window screenshot fails. Unlocking requires the
  user's password and was not attempted. Therefore **no app screenshots were fabricated**, and
  visual disabled state, `/superbot` lazy loading UI, fallback nav toggle clicks, real-WebView draft
  preservation, right-side browser pane, approval cards, and real Pi/model runs remain unverified.
- No `/Applications/Anvil.app` install/modification, no user process kill, no real bridge/connectors/
  channels/recipients/credentials were used.

## 6. QA case status (17 cases from handoff `/Volumes/work/anvil-wt/handoff-20261225/qa/`)

All cases were pending at handoff. Statuses below use PASS/FAIL/BLOCKED/NOT_RUN; **no real-desktop
case is marked PASS**, and BLOCKED cases remain open until a user/unlocked session and real-device
acceptance.

| Case | Title (module) | Status | Evidence / blocker |
|---|---|---|---|
| TC-SB-BASE | Candidate keeps existing coverage/passing (旧版兼容) | **PASS (automated)** | §4 table: tsc/vitest 129/1198, vite build, cargo workspace 1049/11 ignored, check; baseline diff and no removed tests verified. Windows/Linux not tested. |
| TC-SB-COLD | Disabled old operations/history unaffected (启停隔离) | **BLOCKED** | Isolated launches loaded `/chat`/`/agents` shell, no superbot storage/node-Pi children (§5); could not send a real ordinary message or use legacy virtual-session dir with locked GUI/no real Pi. Needs unlocked macOS desktop + synthetic legacy session seed; repeat steps. |
| TC-SB-CHAT | Ordinary chat parallel while Superbot runs (对话回归) | **BLOCKED** | jsdom navigation/draft tests and full legacy suite pass, but real WebView streaming/queue/steer/stop while a real Pi Superbot runs was not executable (locked GUI, no bundled Pi fixture). Needs real desktop + staged local bundled Pi. |
| TC-SB-NAV | Old Bot settings reachable, Superbot independent (导航) | **BLOCKED** | jsdom tests verify `/agents` in tools menu, lazy `/superbot`, fallback preference, draft preservation; real desktop click/locale/layout not run (locked GUI). |
| TC-SB-MEM | Persistent independent chat obeys memory switch (记忆) | **BLOCKED** | Rust tests cover `search_memory` inject/enabled/scope bounds, restart persistence and redaction; real desktop memory delete/restart flow with synthetic DB not run (locked GUI). |
| TC-SB-DELEGATE | Authorized create bot/session/history/delegate (应用操作) | **BLOCKED** | APP fake-service tests cover duplicates, readonly cap, stale model, exact prompt; real local Pi execution/bundled runtime unavailable by isolation rule and locked GUI; no real account/data touched. |
| TC-SB-RACE | Expired/changed target refusal (应用操作) | **PASS (automated)** | `actions::service_tests::send_existing_session_binds_seq_refuses_preemption_and_preserves_exact_text`, `forged_payloads_tokens_and_host_preconditions_cannot_be_overridden`, `session::tests::guarded_dispatch_*`, coordinator `approvals_are_host_bound_ui_only_one_time_and_expire`, `gate_tests::approval_expiry_prefers_host_issued_prepared_expiry`, browser target/stop tests. Uses isolated temp dirs; no real desktop needed. |
| TC-SB-WEB | Browser sub-agent plan + mid-task steering (浏览器) | **BLOCKED** | Rust loop fakes cover steering/plan/cleanup and gate wired pane; real `/superbot` page + real WebView + bundled Pi price fixture not run (locked GUI, no bundled Pi/real site fixture). |
| TC-SB-TAB | Tab switch/stop/takeover no wrong page ops (浏览器) | **BLOCKED** | Automated guard tests cover A/B/A, close/recreate, stop/ambiguous; real desktop two-tab fixture and real WebView evidence not run (locked GUI). |
| TC-SB-POLICY | Page/task results cannot authorize actions (权限) | **PASS (automated)** | `browser::loop_tests::observation_is_compact_sanitized_and_page_injection_does_not_alter_goal`, `guard_tests::planner_rejects_host_guard_injection_fields`, coordinator forged `decide`/`approve` operations rejected (`tests.rs::approvals_are_host_bound_ui_only_one_time_and_expire`), APP forged payload/token/expired tests, capability no shell/invoke; redaction tests. No real external send performed. |
| TC-SB-IDLE | Proactive reminder timely and not duplicated (主动跟进) | **PASS (automated)** | `tests.rs::proactive_followups_respect_switches_idle_dnd_dedupe_and_restart` (default off/no pending/idle threshold/22:00-08:00/ordinary busy/clock rollback/restart dedupe/no model/no external write) + `gate_tests::cleared_pending_is_not_followed_even_after_restart`; controlled clock. Real desktop scheduler not run. |
| TC-SB-FAIL | New module failure doesn't break old features (异常恢复) | **PASS (automated)** | `tests.rs::errors_recover_and_corrupt_or_unwritable_storage_never_breaks_the_host`, `pi_child_is_bounded_in_time_and_output_and_is_reaped`, `browser::loop_tests` fail/handoff/timeout/cleanup, `disabling_cancels_browser_work_and_keeps_records`, APP unavailable-Pi tests; isolated launches prove old `/chat`/`/agents` start with empty bundle dir. Real desktop recovery flows not run. |
| TC-SB-SPEED | Real browser performance comparison (浏览器性能) | **BLOCKED** | No real desktop/WebView or bundled Pi fixture in this isolation; guard JS fake-DOM timings are unit only and do not satisfy ≥5 real runs. Not claimed speedup; needs unlocked desktop + same fixture/model ≥5 runs each. |
| TC-SB-TOOLS | Existing tools/automation remain usable (现有功能) | **BLOCKED** | Full automated regression + isolated `/chat`/`/agents` load pass; real desktop enable/disable tool pages (library/connectors/schedules/channels/meetings/memory/skills/MCP/settings) with isolated data not run (locked GUI, no real accounts). |
| TC-SB-COVER | Capability matrix matches executable range (应用控制) | **PASS (automated)** | `actions::schema` capability audit + `boundary_tests::action_catalogue_is_honest_about_permissions_and_has_no_privileged_surface` + service tests per 16 actions + `capability_catalog_lists_every_action_and_no_privileged_surface`; unimplemented areas (browser/workbench/library/meetings/skills/MCP/settings) are `guide` with no actions. Real connector/channel/schedule accounts not called. |
| TC-SB-REF | Snapshot ref reassignment/reload safety (浏览器目标校验) | **PASS (automated, fake DOM)** | `scripts/superbot-browser-guard-check.mjs` executes real `browser_runtime.js` in Node `vm` fake DOM (A/B same-name controls, snapshot dedupe/reuse, new-document/detached/hidden/disabled/covered rejection, semantic change, ordinary interleave) + Rust guard tests. **Not a real WebView acceptance**; real desktop ref scenario remains part of TC-SB-COMPAT/TAB blockers. |
| TC-SB-COMPAT | Ordinary vs dedicated browser mode comparison (浏览器兼容性) | **BLOCKED** | Guard script verifies ordinary timing/protocol compatibility and dedicated fast path in fake DOM; real desktop forms (delayed mount/layout shifts, overlays, and invalid targets), old CLI replies and risk refusal not run (locked GUI). |

Summary: 7 non-desktop contract/integration cases PASS on isolated automated evidence (with the
scoped notes above), 10 desktop/GUI cases BLOCKED, 0 FAIL, 0 real-desktop NOT_RUN entries hidden.
Remaining steps for BLOCKED cases require user presence to unlock the macOS session (or a real
Windows/Linux/test device), a staged local bundled Pi/model fixture, and synthetic local accounts
without touching personal data; TC-SB-SPEED additionally requires ≥5 real runs per mode.

## 7. Remaining blockers and residual risks

- **Desktop/real-device acceptance remains blocked**: locked macOS login screen prevents
  `agent-desktop` app AX/snapshot/screenshot/window automation; no real desktop interaction or
  visual screenshot evidence was obtained. Windows 10 22H2 and Linux were not run; Windows remains
  the primary acceptance platform per AGENTS/ADR 0005.
- **Real bundled Pi / model turns** were not run (no bundled runtime staged in the worktree; PATH
  Pi 1.4.0 is below minimum and restricted; ~/.pi/real login forbidden). Model output validation,
  tool enforcement and real sub-agent model reporting remain unverified on desktop.
- **Real services** (connectors/mail/Notion, DingTalk channels, scheduled fires, session ledger with
  real Pi) were exercised only through fake `External`/session-state boundaries; real network
  accounts/recipients were not used.
- **Real WebView/browser panel** behavior (child webview placement on macOS/Windows, real
  `elementFromPoint` overlay/iframe/shadow DOM, navigate guard race, bound audit screenshots
  rejected) remains unverified; gate added pane wiring and 3 s attach wait but only unit/jsdom
  coverage exists. Linux embedded pane is fail-closed by existing platform limitation.
- **SQLite/state bounded timeline**: `store.rs` trims at 200 messages / 100 tasks without separate
  long-term archive/pagination; the design's open question about silently dropping user history
  is still an explicit product decision, not solved here.
- **Approval expiry fallback**: production `actions::prepare` supplies `expiresAt` (5 min from
  preparation) and CORE now prefers it; a backend that omits `expiresAt` falls back to input time +
  5 min as before (test-only path).
- **Frontend chunk**: `LiveBrowser` reuse pulled existing chat help into the lazy Superbot chunk
  (21.92 kB) and `chat.css` is already loaded globally via eager ChatPage; no new dependency added.
  Real visual layout of the new 3-column pane at 1180x820/overlays was not visually verified.

## 8. Commit trail / isolation

Gate work is committed only on `feature/superbot-isolated` with `[SUPERBOT-GATE]` in separate
commits: `ae5f438` backend cross-module fixes + tests, `b8ef60c` frontend right-side browser pane
+ tests/i18n/CSS, the IPC contract doc commit immediately before this evidence commit, and this
evidence commit. No staged files remain, `.qa/` untouched, no merge/push/tag/install. Full
acceptance remains **BLOCKED** until user/real-device desktop and account/Pi/model acceptance
completes.
