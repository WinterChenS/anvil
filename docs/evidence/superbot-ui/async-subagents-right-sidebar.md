# Async subagent delegation rule + right-sidebar subagent process view (ANVI-SUBAGENT-ROLE-01)

Worktree: `/Volumes/work/anvil-wt/anvi-subagent-role`, branch `feature/anvi-subagent-role`,
base `ae93184` (`[TINYASR-PR-1][HISTORY-SESSIONS-01] Record merge, query speedups and final DMG`).

No merge/push/tag, no install, no new dependency, no Cargo.lock change, no capability/ACL change.
All tests run on isolated scratch directories; no real app, PID, `~/.anvil`, `~/.pi`, account or
credential was touched.

## Problem

1. `agent.spawn` already dispatched **async** native Pi subagents (`DispatchMode::Async`, roles
   `researcher`→native `scout`, `worker`→read-only `reviewer`, `browser` refused, concurrency 2),
   but neither `TASK_PROMPT_GUIDANCE` (`src-tauri/src/superbot/mod.rs`), `SYSTEM_PROMPT`
   (`src-tauri/src/superbot/pi.rs`) nor the `agent.spawn` tool description told the main bot to
   delegate substantive user tasks to async subagents, nor that spawn is non-blocking.
2. The right sidebar (`SuperbotSidebar.tsx`) had tabs goals / schedules / approvals / persona /
   memory / workspace / audit but no subagent process view. `anvi_ui_snapshot` did not expose the
   persisted subagent metadata (`agents.json`) or live native lifecycle status/progress, so the
   user could not watch what a subagent was doing while it ran.

## Prompt rule (async delegation)

`TASK_PROMPT_GUIDANCE` now carries one `异步子代理规则：…` block and `SYSTEM_PROMPT` carries the
matching `异步子代理默认用于实质性任务：…` bullet plus an async note on the existing `agent.spawn`
tool-loop sentence. Both state:

- substantive user tasks (调研、检索、资料分析、整理、多步处理等) default to `tool_calls` calling
  `agent.spawn` (`role` = `researcher` or `worker`) so the subagent runs asynchronously;
- `agent.spawn` is async and returns `running` immediately; do not block the same turn with a long
  `agent.wait`; tell the user briefly that the work is arranged, progress shows live in the
  right-sidebar subagents page, and report back after host events / real results;
- concurrency cap 2 — when full, say so or wait for one to finish;
- only very simple chat / confirmation / single-sentence replies stay with the main bot; never
  invent subagent progress or results;
- the main agent still owns direct browser tools, workspace writes, app/connector actions and may
  delegate only the parallel research/analysis part; subagent roles stay read-only
  (`researcher`=native `scout`, `worker`=native `reviewer`) and the permission boundary cannot be
  widened.

`crates/anvil-agent/src/tools.rs` `agent.spawn` description now reads: async subagent in the bounded
read-only roles (`browser` refused), returns immediately with `state=running` while the subagent
works in the background, live progress shown in the right sidebar Subagents tab, do not block the
same turn with a long `agent.wait`. The schema itself is unchanged.

The pre-existing small-prompt sanity bound in `prompt_tests.rs`
(`empty_state_prompt_stays_clear_and_small`) moved from `< 4_300` to `< 4_750` with the reason
recorded in the comment (the required rule is ~420 chars); `MAX_PROMPT_CHARS` (36 000) is
unchanged and all other prompt/safety/credential/JSON constraints are untouched.

## Host data: additive `subagents` in `anvi_ui_snapshot`

`src-tauri/src/anvi/ui.rs` adds a bounded, additive `subagents` array to the existing snapshot
(existing fields and cursors unchanged):

- source 1: `<workspace>/agents.json` (`AgentRecord`: `agentId`, `role`, `nativeRole`,
  `goalSummary`, `state`, `runId`, `createdAt`, `updatedAt`, `resultSummary`, `error`), read
  bounded to `MAX_AGENTS_FILE_BYTES`, symlinks rejected, newest `ANVI_UI_MAX_SUBAGENTS = 16` kept
  (older rows set `truncated: true`);
- source 2: `anvil_session::native_lifecycle::session_run_statuses(data_dir, "superbot:anvi")`
  (owner-session constant shared from `superbot::subagent::ANVI_AGENT_OWNER_SESSION`), matched by
  `runId`. The status contributes `nativeState`, `model` (effective → resolved → requested, never
  invented), `nativeObserved: true`, and bounded `progress` from
  `modelEvidence.children[].progress` (`toolCount`, `turnCount`, `currentTool`, `activityState`,
  `recentTools` capped at 8, `observedAt`); no prompt, child output or thinking text crosses the
  boundary;
- a native read failure (legacy switch, missing/corrupt policy, platform gate) or a
  missing/symlinked/malformed `agents.json` degrades to the persisted records with no native
  progress and no snapshot error (`unwrap_or_default` / empty rows);
- every text field is redacted (`superbot::actions::redact_output`) and clipped (goal 256 B, result
  600 B, error 400 B, tool 64 B, model 128 B), and `fit_response` shrinks `subagents` (oldest first)
  when the 64 KiB response budget is exceeded.

Process rows in the UI are derived from the same snapshot's bounded `events` page: `task_status`
events whose payload has `kind: "anvi_agent"` and a matching `payload.agentId` (written by
`agents.rs::append_task_status_event` on spawn/terminal/restart), showing only the bounded status
label plus `resultSummary` / `error` / `goalSummary` and the event time. `agent_message` bodies are
intentionally not rendered (they embed internal `agentId`/`runId` text).

## Frontend

- `anviClient.ts`: strict `AnviUiSubagent` / `AnviUiSubagentProgress` parser, bounded to 32 rows
  and 16 recent tools, rejects malformed present fields, falls back to `subagents: []` when an
  older host omits the field; `subagentsAvailable` records whether the host sent the field so the
  UI can be honest instead of pretending "no subagents".
- `AnviPanels.tsx`: new `AnviAgentsPanel` (sidebar tab `子代理` / “Subagents”, icon `bot`,
  inserted before `audit`). Rows are active-first then newest-first; each shows goal title, status
  badge (starting/running/pending/completed/failed/stopped/interrupted/cancelled/timed_out/
  unknown), role + native role, model when known, updated time, live progress lines or an honest
  pending line (“等待子代理返回进展…”) while running without evidence, result, error, and the bounded
  process rows. Older hosts / not-yet-loaded states render loading, error-with-retry or
  “当前宿主还没有提供子代理进程数据” without crashing.
- Effective status prefers a terminal persisted state, then a terminal native state, then the
  persisted state, so a stale `running` record cannot mask a finished native run.
- `SuperbotSidebar.tsx`: eight tabs (`goals, schedules, approvals, persona, memory, workspace,
  agents, audit`), keyboard order updated, active-subagent count badge on the `agents` tab
  (`superbot-side-tab-agents-count` only when a count is active).
- `SuperbotPage.tsx` auto-open: when a snapshot contains an active subagent
  (`starting`/`running`/`pending`) whose `agentId` was not auto-opened before, the page sets
  `sidebarTab = 'agents'` and `sidebarOpen = true` once. Repeated snapshots/refreshes for the same
  agent id never re-open after a manual tab change or collapse; terminal-only rows never auto-open;
  an open browser pane is left untouched (`sidebarOpen`/tab are only set, the browser pane is not
  closed) and the sidebar shows the agents tab as soon as the browser pane closes.
- i18n: zh-CN/en-US keys under `superbot.side.tab.agents` and `superbot.agents.*`, plus
  `frontend/src/i18n/CATALOGUE.md` rows.

## Tests

Rust (`CARGO_TARGET_DIR=/Volumes/work/anvil-target-subagent-role RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline --workspace --no-fail-fast`):

- `anvil::anvi::ui::tests::snapshot_reports_bounded_redacted_subagents_from_agents_json` — 20
  persisted records → newest 16 returned, truncated flag, secret-like tokens redacted (`***`),
  oversized result clipped, malformed `agents.json` degrades to no subagents;
- `anvil::anvi::ui::tests::snapshot_merges_native_status_progress_and_degrades_when_native_read_fails`
  — real native fixture (`write_mode(native)` + `prepare_native_state` + `create_binding` for owner
  `superbot:anvi` + `save_model_evidence`) → `nativeState`, `model`, `progress` merged by `runId`,
  unmatched record stays `nativeObserved: false`, corrupt native config degrades without error;
- `anvil::superbot::prompt_tests::prompts_require_async_subagent_delegation_for_substantive_tasks`
  — asserts the new rule phrases in both `TASK_PROMPT_GUIDANCE` and `SYSTEM_PROMPT`; existing
  prompt safety tests still pass;
- `anvil_agent::tools::tests::agent_spawn_spec_describes_async_dispatch_and_sidebar_progress` —
  tool description states async, `state=running`, right sidebar visibility and non-blocking wait.

Frontend (`npm --prefix frontend test`, `npm --prefix frontend run build`):

- `anviClient.test.ts`: full parse of `subagents` + progress, minimal rows / null progress,
  missing-field backward compatibility (`subagentsAvailable === false`), malformed field rejection;
- `anviTrustedUi.test.tsx`: agents panel renders running/completed/failed rows with progress,
  process rows, result and error without raw `agentId=` text; auto-open fires once per new active
  subagent, ignores terminal-only history, respects a manual tab change and collapse, re-opens only
  when a second agent becomes active; an open browser pane is not closed and the agents tab appears
  after it closes; arrow-key tab order now includes `agents`;
- `sidebar.test.tsx`: eight tabs in order with `子代理` / `Subagents`, no active badge when idle,
  English unavailable state on an older/absent host.

Observed results:

- `cargo test --locked --offline --workspace --no-fail-fast`: 42 targets, 1865 passed, 0 failed,
  56 ignored. (One earlier run failed only in the pre-existing timing-sensitive
  `agent_loop_tests::busy_operation_shows_approval_while_waiting_then_restores_tool_category`; it
  passed in isolation and in the clean full rerun.)
- `npm --prefix frontend test`: 154 files, 1504 tests passed.
- `npm --prefix frontend run build`: `tsc -b && vite build` succeeded.

## Limitations

- No real-desktop / real-Pi end-to-end run is included here; the coordinator performs real desktop
  verification and DMG packaging. Evidence above is unit/component + isolated native-lifecycle
  fixture level.
- Process rows only cover the bounded `events` page (newest 100 events), so very long runs show
  only the most recent subagent status rows; live tool/turn progress still comes from native model
  evidence while the native status is readable.
- The `agents` tab is read-only (status/progress/result); starting/stopping subagents remains with
  the main agent's `agent.spawn`/`agent.stop` tools and the existing Anvi send/stop path.
- If native lifecycle status is unavailable (legacy switch, corrupt policy, unsupported platform),
  rows show the persisted state/result without live progress rather than guessing.
