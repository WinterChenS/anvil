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
> docs reconciliation and isolated non-GUI launch checks passed. After the user unlocked the macOS
> GUI session and explicitly authorized agent-desktop testing, real desktop acceptance was performed
> in the isolated worktree (see `docs/evidence/superbot-gate/desktop-acceptance.md`): navigation,
> zh/en labels, tools menu -> `/agents`, fallback nav, default-disabled isolation, enable/disable,
> proactive/idle validation, state persistence across restart, legacy pages and window resize were
> exercised with AX snapshots/screenshots, and 3 of the 10 previously blocked desktop cases moved to
> PARTIAL. Real bundled-Pi/model turns, real WebView/browser-panel execution, approval cards from a
> model action, connector/channel/schedule real service calls, `/chat` interactive/draft regression
> (composer disabled without a runtime), the isolated-launch 会议 route (main-thread CoreAudio hang),
> Windows and Linux remain unverified in this isolation. This is **not** a claim that SUPERBOT-GATE,
> G4 or G5 passed.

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

> **Update 2026-12-26 (unlocked desktop):** the user unlocked the macOS GUI session and authorized
> agent-desktop. A second, real desktop acceptance pass was run in the same isolated environment and
> is recorded in `docs/evidence/superbot-gate/desktop-acceptance.md` (with window-only screenshots
> under `docs/evidence/superbot-gate/desktop/`). The locked-screen findings below are preserved as
> the earlier point-in-time probe; desktop AX/snapshot/screenshot/window automation is no longer
> blocked. Items still unverified are listed in §6 and §7.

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
| TC-SB-BASE | Candidate keeps existing coverage/passing (旧版兼容) | **PASS (automated; desktop smoke added)** | §4 table: tsc/vitest 129/1198, vite build, cargo workspace 1049/11 ignored, check; baseline diff and no removed tests verified. Desktop smoke (`desktop-acceptance.md` §1/§2/§5/§4): isolated build renders routes at 1180x820 and 900x640 with `overflow=false`, no error log lines. Windows/Linux not tested. |
| TC-SB-COLD | Disabled old operations/history unaffected (启停隔离) | **PARTIAL** | Desktop (`desktop-acceptance.md` §1/§3/§4): fresh isolated dir starts disabled with disabled banner/controls, no `data/superbot` storage, no Pi/node children, no auto work; `/chat` loads. Remaining: seed legacy synthetic virtual-session DB and start with it; send a real ordinary message (`/chat` composer disabled without runtime, see §7); verify notifications/schedules stay quiet. |
| TC-SB-CHAT | Ordinary chat parallel while Superbot runs (对话回归) | **BLOCKED** | jsdom navigation/draft tests and full legacy suite pass; real desktop `/chat` load + `/chat -> /superbot -> /chat` roundtrip verified (`desktop-acceptance.md` §4). Remaining: streaming/queue/steer/stop/new-session shortcut while a real Pi Superbot runs — `/chat` composer is disabled without a runtime and no bundled Pi/model fixture is staged. |
| TC-SB-NAV | Old Bot settings reachable, Superbot independent (导航) | **PARTIAL** | Desktop (`desktop-acceptance.md` §2): zh/en sidebar labels, 工作台/对话/超级 Bot routes, Tools menu -> `Bot 设置` opens original `/agents` page usable, fallback nav toggle both directions, lazy `/superbot` separate chunk, single timeline, no wrong-language copy. Remaining: `/chat` composer disabled without runtime, so ordinary-chat draft preservation across navigation and composer model/thinking menus are unverified; 会议 route click hung the isolated app (see §7). |
| TC-SB-MEM | Persistent independent chat obeys memory switch (记忆) | **BLOCKED** | Rust tests cover `search_memory` inject/enabled/scope bounds, restart persistence and redaction. Desktop (`desktop-acceptance.md` §4): settings 记忆 section renders in real WebView with isolated DB. Remaining: synthetic memory + disable/delete/restart injection checks require bundled Pi/model. |
| TC-SB-DELEGATE | Authorized create bot/session/history/delegate (应用操作) | **BLOCKED** | APP fake-service tests cover duplicates, readonly cap, stale model, exact prompt; real local Pi execution/bundled runtime unavailable by isolation rule; no real account/data touched. Desktop could not create a model-backed request. |
| TC-SB-RACE | Expired/changed target refusal (应用操作) | **PASS (automated)** | `actions::service_tests::send_existing_session_binds_seq_refuses_preemption_and_preserves_exact_text`, `forged_payloads_tokens_and_host_preconditions_cannot_be_overridden`, `session::tests::guarded_dispatch_*`, coordinator `approvals_are_host_bound_ui_only_one_time_and_expire`, `gate_tests::approval_expiry_prefers_host_issued_prepared_expiry`, browser target/stop tests. Uses isolated temp dirs; no real desktop needed. |
| TC-SB-WEB | Browser sub-agent plan + mid-task steering (浏览器) | **BLOCKED** | Rust loop fakes cover steering/plan/cleanup and gate wired pane. Desktop (`desktop-acceptance.md` §3): real `/superbot` page loads, browser pane stays hidden (`浏览器面板` absent) in enabled/disabled states with no browser task. Remaining: trigger a browser task (needs bundled Pi/model), verify visible right-side pane, plan update and steering in real WebView. |
| TC-SB-TAB | Tab switch/stop/takeover no wrong page ops (浏览器) | **BLOCKED** | Automated guard tests cover A/B/A, close/recreate, stop/ambiguous; real desktop two-tab fixture and real WebView evidence not run (no bundled Pi/model to start a browser task). |
| TC-SB-POLICY | Page/task results cannot authorize actions (权限) | **PASS (automated)** | `browser::loop_tests::observation_is_compact_sanitized_and_page_injection_does_not_alter_goal`, `guard_tests::planner_rejects_host_guard_injection_fields`, coordinator forged `decide`/`approve` operations rejected (`tests.rs::approvals_are_host_bound_ui_only_one_time_and_expire`), APP forged payload/token/expired tests, capability no shell/invoke; redaction tests. No real external send performed. |
| TC-SB-IDLE | Proactive reminder timely and not duplicated (主动跟进) | **PASS (automated; desktop settings UI added)** | `tests.rs::proactive_followups_respect_switches_idle_dnd_dedupe_and_restart` (default off/no pending/idle threshold/22:00-08:00/ordinary busy/clock rollback/restart dedupe/no model/no external write) + `gate_tests::cleared_pending_is_not_followed_even_after_restart`; controlled clock. Desktop (`desktop-acceptance.md` §3): proactive defaults off, independent on/off toggle persisted, idleMinutes 0/1441 rejected with visible error and state unchanged, 30 saved/persisted and survives restart. Real scheduled reminder delivery still only automated. |
| TC-SB-FAIL | New module failure doesn't break old features (异常恢复) | **PASS (automated; desktop Pi-unavailable path added)** | `tests.rs::errors_recover_and_corrupt_or_unwritable_storage_never_breaks_the_host`, `pi_child_is_bounded_in_time_and_output_and_is_reaped`, `browser::loop_tests` fail/handoff/timeout/cleanup, `disabling_cancels_browser_work_and_keeps_records`, APP unavailable-Pi tests. Desktop (`desktop-acceptance.md` §3/§4/§5): enabled send with empty bundle renders visible `bundled Pi is unavailable` system error, app stays responsive, disable + restart preserve records without replay, legacy pages load after failure, no child process leak, own PID closes cleanly. Other simulated failure modes remain automated-only. Separate pre-existing 会议 hang recorded in §7. |
| TC-SB-SPEED | Real browser performance comparison (浏览器性能) | **BLOCKED** | No bundled Pi/browser fixture in this isolation; guard JS fake-DOM timings are unit only and do not satisfy ≥5 real runs. Not claimed speedup; needs bundled Pi/model + same fixture ≥5 runs each. |
| TC-SB-TOOLS | Existing tools/automation remain usable (现有功能) | **PARTIAL** | Desktop (`desktop-acceptance.md` §4): real WebView loads 资源库, Skill, MCP, 连接器, 定时任务, 渠道, Bot 设置 (`/agents`), 设置 and settings 记忆 section with isolated data, no errors and no accounts touched; `/chat` loads. Remaining: save/cancel/create/run operations with isolated fixtures on those pages, real connector/channel/schedule behavior, and 会议 page (click hung the isolated app, §7). |
| TC-SB-COVER | Capability matrix matches executable range (应用控制) | **PASS (automated)** | `actions::schema` capability audit + `boundary_tests::action_catalogue_is_honest_about_permissions_and_has_no_privileged_surface` + service tests per 16 actions + `capability_catalog_lists_every_action_and_no_privileged_surface`; unimplemented areas (browser/workbench/library/meetings/skills/MCP/settings) are `guide` with no actions. Real connector/channel/schedule accounts not called. |
| TC-SB-REF | Snapshot ref reassignment/reload safety (浏览器目标校验) | **PASS (automated, fake DOM)** | `scripts/superbot-browser-guard-check.mjs` executes real `browser_runtime.js` in Node `vm` fake DOM (A/B same-name controls, snapshot dedupe/reuse, new-document/detached/hidden/disabled/covered rejection, semantic change, ordinary interleave) + Rust guard tests. **Not a real WebView acceptance**; real desktop ref scenario remains part of TC-SB-COMPAT/TAB blockers. |
| TC-SB-COMPAT | Ordinary vs dedicated browser mode comparison (浏览器兼容性) | **BLOCKED** | Guard script verifies ordinary timing/protocol compatibility and dedicated fast path in fake DOM; real desktop forms with delayed mount/layout shifts/overlays/invalid targets, old CLI replies and risk refusal not run (no bundled Pi/model; browser task could not be started). |

Summary after the unlocked-desktop pass (`desktop-acceptance.md`): 7 contract/integration cases PASS
on automated evidence (BASE/IDLE/FAIL also include isolated desktop smoke), 3 desktop cases are
**PARTIAL** (COLD, NAV, TOOLS — exact remaining subclauses in the table above), 7 desktop/browser
cases remain **BLOCKED** (CHAT, MEM, DELEGATE, WEB, TAB, SPEED, COMPAT), 0 FAIL, 0 real-desktop
NOT_RUN entries hidden. Remaining steps require a staged local bundled Pi/model fixture (without
touching personal login), synthetic local accounts/fixtures, a real Windows/Linux/test device, and
fixing or separately investigating the isolated-launch 会议 CoreAudio hang; TC-SB-SPEED additionally
requires ≥5 real runs per mode.

## 7. Remaining blockers and residual risks

- **Desktop/real-device acceptance partially completed**: the unlocked session pass
  (`desktop-acceptance.md`) covered AX snapshots, window-only screenshots, navigation, zh/en,
  `/agents` via Tools menu, fallback nav, default-disabled isolation, enable/disable, proactive/idle
  validation, persistence across restart, legacy tool pages, resize and clean shutdown. Still
  unverified: real desktop interactions requiring a runtime/model (see below), physical pointer
  gestures (agent-desktop `CGClick`/`mouse-click` delivered no effect in this session), and the
  会议 route. Windows 10 22H2 and Linux were not run; Windows remains the primary acceptance
  platform per AGENTS/ADR 0005.
- **Pre-existing 会议 route hang in isolated launch**: clicking sidebar 会议 froze the app main
  thread in `anvil::meetings::commands::meeting_devices -> cpal::HostTrait::input_devices ->
  CoreAudio AudioUnitSetProperty -> mach_msg` (sample excerpt in
  `desktop-acceptance.md` §2/§6); AX became `APP_UNRESPONSIVE`, stayed frozen >5 min. Not Super Bot
  code; out of gate scope and not fixed. Needs separate investigation and 会议 desktop verification.
- **`/chat` composer disabled without a runtime**: in this isolation no bundled Pi/catalog runtime
  is available, so `/chat` renders `尚未启用模型` with a disabled composer. Real desktop ordinary-chat
  draft preservation, composer model/thinking menus, streaming/queue/steer/stop could not be
  exercised; needs a staged local bundled Pi/model fixture (or approved synthetic runtime fixture).
- **Real bundled Pi / model turns** were not run (no bundled runtime staged in the worktree; PATH
  Pi 1.4.0 is below minimum and restricted; ~/.pi/real login forbidden). Model output validation,
  tool enforcement and real sub-agent model reporting remain unverified on desktop.
- **Real services** (connectors/mail/Notion, DingTalk channels, scheduled fires, session ledger with
  real Pi) were exercised only through fake `External`/session-state boundaries; real network
  accounts/recipients were not used.
- **Real WebView/browser panel** behavior (child webview placement on macOS/Windows, real
  `elementFromPoint` overlay/iframe/shadow DOM, navigate guard race, bound audit screenshots
  rejected) remains unverified; gate added pane wiring and 3 s attach wait but only unit/jsdom
  coverage exists, and the real desktop pass confirmed the pane stays hidden without a browser task
  (no model to start one). Linux embedded pane is fail-closed by existing platform limitation.
- **approval cards were not exercised on real desktop**: without a bundled Pi/model no host action
  could be prepared, so the real UI only verified that the approvals panel is absent when the host
  reports none (`待确认操作` 0 matches) and that disabling clears/keeps state as tested; model-driven
  approval card presentation/approve/reject remains unverified on desktop (automated contract tests
  cover forged/expired/one-time approval).
- **SQLite/state bounded timeline**: `store.rs` trims at 200 messages / 100 tasks without separate
  long-term archive/pagination; the design's open question about silently dropping user history
  is still an explicit product decision, not solved here.
- **Approval expiry fallback**: production `actions::prepare` supplies `expiresAt` (5 min from
  preparation) and CORE now prefers it; a backend that omits `expiresAt` falls back to input time +
  5 min as before (test-only path).
- **Frontend chunk/layout**: `LiveBrowser` reuse pulled existing chat help into the lazy Superbot
  chunk (21.92 kB) and `chat.css` is already loaded globally via eager ChatPage; no new dependency
  added. Desktop verified the disabled/enabled 2-column /superbot layout at 1180x820 and 900x640
  (`overflow=false`); the 3-column browser-pane layout and overlays were not visually verified
  because no browser task could be started.

## 8. Commit trail / isolation

Gate work is committed only on `feature/superbot-isolated` with `[SUPERBOT-GATE]` in separate
commits: `ae5f438` backend cross-module fixes + tests, `b8ef60c` frontend right-side browser pane
+ tests/i18n/CSS, the IPC contract doc commit, this decision evidence commit (`a02069a`), and a
follow-up `[SUPERBOT-GATE]` evidence commit adding the unlocked-desktop acceptance record
(`docs/evidence/superbot-gate/desktop-acceptance.md`, `desktop/` screenshots, updated §6 statuses).
No staged files remain, `.qa/` untouched, no merge/push/tag/install. Full acceptance remains
**BLOCKED** until bundled-Pi/model, real browser pane, real service accounts, 会议 route and
real-device desktop acceptance complete.
