# ANVI-ARCH-05 — Multi-agent, dynamic skills and schedules in the Anvi workspace

- Date: 2026-12-28
- Task: ANVI-ARCH-05 (plan: `docs/superpowers/plans/2026-12-28-anvi-collaborative-agent-plan.md`)
- Spec: `docs/superpowers/specs/2026-12-28-anvi-collaborative-agent-architecture.md` (§3.5, §3.6, §4, §5, §6)
- Worktree: `/Volumes/work/anvil-wt/anvi-multiagent`, branch `feature/anvi-multiagent`, base commit `2baedec`
- Commit: `[ANVI-ARCH-05] Wire multi-agent, skills and schedules into Anvi workspace` (hash recorded by coordinator/review; this file is committed with it).
- Scope: `src-tauri/src/superbot/**` (new `agent_service.rs`, `agents.rs`, `schedule_service.rs`, `skills.rs`; additive wiring in `mod.rs`, `host.rs`, `agent_loop.rs`, `work_tools.rs`, `subagent.rs`, `browser/native.rs`, `pi.rs`, tests), `crates/anvil-agent/src/{events.rs,tools.rs}` (additive `EventKind` variants and `agent.spawn.idempotencyKey`), `src-tauri/src/schedules.rs` (Anvi target route in `run_one`), this evidence file. No edits to `frontend/**`, `src-tauri/src/anvi/**`, `src-tauri/src/lib.rs`, `src-tauri/src/desktop.rs`, `src-tauri/capabilities/**`, `src-tauri/permissions/**`, `docs/handoffs/**`. No GUI/agent-desktop, real app/site/credential/meeting/mic or network checks were run; all tests use isolated temporary data directories and scripted seams.

## Deliverables / file map

| File | Purpose |
|---|---|
| `src-tauri/src/superbot/agent_service.rs` | `AgentService` host seam (`dispatch` / `tick` / `cancel`), fail-closed `UnavailableAgentService`, production `NativeAgentService` over `subagent::{dispatch_anvi,tick_anvi,cancel_anvi}` + `resolve_anvi_agent_model`, test-only `FakeAgentService`. |
| `src-tauri/src/superbot/agents.rs` | Bounded `AgentHub` (records, `agents.json` persistence, `MessageBus`, wait cursor), `AgentRole` host mapping/refusals, `agent.spawn/send/wait/stop` handlers, task-status/agent-message events, restart recovery, additive `workspace.agents` snapshot. |
| `src-tauri/src/superbot/schedule_service.rs` | `ScheduleService` host seam, fail-closed `UnavailableScheduleService`, production `SessionScheduleService` over the existing `anvil_session::schedule` ledger (`create_in_state`/`list_in_state`/`cancel_in_state`), validation (`parse_create_request`), `schedule.create/list/cancel` handlers, additive view, test-only `FakeScheduleService`. |
| `src-tauri/src/superbot/skills.rs` | Read-only bounded workspace skill scan (`files/skills/**/SKILL.md`), frontmatter/heading parsing with redaction, symlink/path/control-char/shebang/size rejection, local catalog installed-skill hints, `prompt_section` (`【可用技能】`), additive `workspace.skills` snapshot. |
| `src-tauri/src/superbot/subagent.rs` | New `DispatchScope::Anvi` + `ANVI_AGENT_OWNER_SESSION ("superbot:anvi")`, `ANVI_AGENT_ROLES ["scout","reviewer"]`, `dispatch_anvi` / `tick_anvi` / `cancel_anvi`; browser/generic scopes keep their exact existing behavior (`host_selected_model()` true only for Browser/Anvi). |
| `src-tauri/src/superbot/browser/native.rs` | `resolve_anvi_agent_model` reusing the existing host-selected Pi default resolution (`settings.json` → `models.json` → enabled catalog default) and thinking validation; no model output selects it; fail-closed. |
| `src-tauri/src/superbot/agent_loop.rs` | Removes the `agent.*`/`schedule.*` unsupported-phase early return; routes them to real handlers with `agent:<workspace>` / `schedule:<workspace>` host session grants and existing policy/audit; adds `AgentToolContext`, workspace-file keywords to `memory.search`, additive `skills`/`agents` in `workspace_summary`, prompt sections (`prompt_skills_section`, agents section); `ensure_agent_runtime`/`agent_lock` exposed crate-internally. |
| `src-tauri/src/superbot/work_tools.rs` | `memory.search` split into validated query/context + bounded, redacted workspace-file keyword search; removes `unsupported_phase_tool`. |
| `src-tauri/src/superbot/mod.rs` | `Superbot` fields/setters for agent service, schedule service, installed skill catalog path; `trigger_schedule` (bounded `schedule_triggered` event + internal queue wake); `【可用技能】` prompt section; `ScheduleTriggerResult`. |
| `src-tauri/src/superbot/host.rs` | Additive production injection in `start`: `NativeAgentService`, `SessionScheduleService`, `installed_skill_catalog = SessionState::catalog_database()` (Anvil `<dataDir>/catalog.sqlite`). Browser backend wiring unchanged. |
| `src-tauri/src/superbot/pi.rs` | Updated system-prompt tool guidance for `agent.*` / `schedule.*` (honest capabilities/limits); prompt tests updated in `prompt_tests.rs`. |
| `crates/anvil-agent/src/events.rs` | Additive `EventKind::{AgentMessage, ScheduleTriggered}` with label round-trip. |
| `crates/anvil-agent/src/tools.rs` | `agent.spawn` schema adds optional `idempotencyKey` (max 128); existing contract tests unchanged and passing. |
| `src-tauri/src/schedules.rs` | `run_one` routes rows whose `output_target` is `anvi` / `anvi-once` to `run_anvi_schedule`: calls `Superbot::trigger_schedule`, disables a successful one-shot row, writes the existing claim/finish occurrence ledger; every other target keeps the existing session path. |
| `src-tauri/src/superbot/agent_loop_tests.rs` | 8 new end-to-end tool-loop tests (spawn/wait, role limits/concurrency/idempotency, send/stop, restart interrupted, schedule CRUD + trigger event/wake, invalid schedule input, skills/memory/read, honest failure/cancel errors). |

## 1. Multi-agent (`agent.spawn/send/wait/stop`)

Real wiring vs fake seam:
- **Production**: `host::start` registers `NativeAgentService`; each `dispatch` lazily resolves the managed `SessionState`, resolves the host-selected Pi default model/thinking via `resolve_anvi_agent_model` (real `ANVIL_*`/bundled Pi gate + platform + lifecycle gate, fail-closed `superbot: ...` errors), then calls the existing Pi native subagent pipeline `subagent::dispatch_anvi` (async, host label `"anvi:agent"`, isolated owner session `superbot:anvi`, read-only native role allowlist). `tick` calls `subagent::tick_anvi` (real lifecycle observer + delivery/binding state); `cancel` calls `subagent::cancel_anvi` (real stop/interrupt of owned bindings only; refuses bindings owned by other owner sessions; never signals an unowned pid).
- **Tests**: only `FakeAgentService` (compiled `#[cfg(test)]`) is injected via `Superbot::set_agent_service`; the default until injection is `UnavailableAgentService`, which fails closed with a structured error and mutates nothing.

Role and capability boundaries (host-enforced):
- `researcher` → native read-only `scout`.
- `worker` → native read-only `reviewer`; result carries `writesEnabled:false` and the capability note says native worker write tools are disabled because no Anvi-workspace-only filesystem sandbox exists. The model is told to use `workspace.write` for writes instead of pretending a worker can write.
- `browser` → refused with explicit guidance to use `browser.operator.start` / `browser.observe`, so generic spawn never bypasses browser single-flight/isolation or touches `active_tab`.
- `tools` is a closed validation against the mapped native role's read-only tool ceiling (`bash/find/grep/ls/read`, ≤ 32 items ≤ 64 chars, dedup); the native dispatcher binds the role's own tools, the result records the requested subset honestly.
- `timeoutMs` defaults to 120 000 ms and is bounded to `1000..=600000`. `goal` is bounded to 4 096 chars; the native brief is bounded to 4 000 chars with the workspace `files/` path as the only legal file boundary.

State, events, bus, bounds:
- `AgentHub` keeps ≤ 32 records, persists a bounded `agents.json` (≤ 256 KiB, atomic tmp+rename) at the workspace root (never inside model-visible `files/`), and uses `anvil_agent::messages::MessageBus`.
- `agent.spawn` creates a stable `anvi-agent-N` id (counter restored from persisted max suffix), writes `task_status` (`starting` → `running` → terminal) workspace events, sends a `notify`/`reply` bus message and writes a bounded `agent_message` event. Same `idempotencyKey` (explicit or `turn_key:call_id`) never dispatches twice (`idempotentReplay:true`).
- Concurrency is capped at 2 active agents (`MAX_ACTIVE_AGENTS`, matching native generic dispatch); a third concurrent spawn returns a structured error so the model can replan. Stale terminal records are pruned before reserving a slot.
- `agent.wait` polls the injected `tick` every 100 ms up to a host-capped `timeoutMs` (≤ 60 000 ms, schema and handler bounds; `0` = immediate), returns bounded `{agentId|agents, state, runId, cursor, latestSeq, messages(≤8 previews ≤400 chars), messageCount, result, error, timedOut, ticks}`; `afterSeq` is the bus cursor; terminal results stay in the record and repeated `wait` can read history; a delivery is claimed once by the real observer tick.
- `agent.send`: `kind=stop` maps to the real cancel chain (`agent.stop`); `request`/`reply`/`notify`/`steer`/`handoff` are written to the shared `MessageBus` plus a bounded `agent_message` event, and the result reports `delivered:"queued_in_bus"`, `appliedToRunningSubagent:false` with an explicit note — no claim that a running native child received it, because the native pipeline has no live context-injection channel.
- `agent.stop` calls the real `cancel`; returns `stopped:true` only on success, `alreadyTerminal:true` without cancelling twice, and returns a structured failure on cancel error (the record is not faked to `stopped`). A `stop`/`notify` pair is also recorded on the bus/events.
- Restart: `AgentRuntime::open` calls `AgentHub::restore`, which marks every persisted `starting`/`running` record `interrupted` with `interrupted by restart`, writes a `task_status` event (`source:"restart"`), rewrites `agents.json`, and never re-dispatches or ticks the old runs.
- Redaction: goal summaries in records/events/prompts are `clean_text` + `redact_output`; result/error strings are bounded and redacted; event payloads use `anvil_agent::redact::sanitize_*`; prompt transcript uses existing redaction. Tool-call argument summaries now redact every string argument via `actions::redact_output` (plus free-text keys replaced by character counts). Tests assert a synthetic credential sentinel never appears in prompts, `events.jsonl`, `audit.jsonl` or backend logs.

## 2. Schedules (`schedule.create/list/cancel` + fire/wake)

Real wiring vs fake seam:
- **Production**: `host::start` registers `SessionScheduleService`; `create`/`list`/`cancel` delegate to `schedule::save/list/remove` on the live `SessionState` SQLite ledger (no in-memory store). Rows use `agent_id="anvi"`, `agent_name="Anvi"`, `runtime_id="anvi"`, `permission="readonly"`, and Anvi-only output targets `anvi` (recurring) / `anvi-once` (one-shot `at`). `list` returns only Anvi-target rows (≤ 20); `cancel` refuses non-Anvi rows and reports a missing id explicitly; the existing ledger API removes row + occurrences.
- **Tests**: `FakeScheduleService` (compiled `#[cfg(test)]`) is injected via `Superbot::set_schedule_service`; default is fail-closed `UnavailableScheduleService`. Module tests additionally exercise the real ledger through a temporary `SessionState` SQLite file and assert a normal non-Anvi row keeps its target, is not listed, and cannot be cancelled through the Anvi tool path.
- **Fire/wake**: `schedules.rs::run_one` checks `is_anvi_target(record)` first and calls `run_anvi_schedule`, which invokes `Superbot::trigger_schedule(id, title, prompt, now_ms)` on the managed coordinator. `trigger_schedule` validates non-empty id/prompt, appends a bounded `schedule_triggered` workspace event `{scheduleId, title, promptSummary(redacted ≤240), at}`, enqueues an internal turn (explicitly labelled `【定时触发】` with the real schedule config instruction, bounded 6 000 chars) into the existing worker queue, persists, notifies the worker and emits change. The host never composes the user-visible reply; the test asserts exactly one assistant message equal to the scripted model output for the wake turn. A successful `anvi-once` fire disables the row (`schedule::set_enabled(false)`) after its event+wake; claim/finish occurrence rows keep the existing ledger semantics. Other targets follow the unchanged `run_one` session path.
- Validation (`parse_create_request`): `title` required non-empty ≤ 256 chars; `prompt` optional (defaults to title) ≤ 4 096 chars; exactly one of `cron` or `at`; `cron` ≤ 128 chars, no control characters, parsed by `anvil_session::schedule::Cron` and must have a next fire within the 366-day scan horizon; `at` is Unix milliseconds with ≥ 60 s lead, ≤ 365 days ahead (inside `Cron`'s scan horizon) and must map to a real minute (`cron_for_at` derives `minute hour day month *` and verifies `Cron::next_after`). No shell/network/command fields exist or execute.
- Summary/result views: `promptSummary` is `clean_text(≤240)` + `redact_output(≤120)`; `list` and create results are bounded JSON; views/events/results contain no credential values. The raw instruction is kept only in the real ledger row and passed to the model as the actual task instruction on the triggered turn (bounded; same as existing schedule semantics); all events/audit/views/summaries are redacted.

## 3. Dynamic skills, workspace files and memory

- Workspace skill discovery scans `<workspace root>/files/skills/**/SKILL.md` only. Because ARCH-01 confines model-visible files to `<workspace>/files`, the discovered `path` is advertised relative to `files/` (e.g. `skills/writer/SKILL.md`), which `workspace.read` resolves directly. The brief's `<dataDir>/anvi/workspaces/workspace-default/skills` is therefore implemented as `<workspace root>/files/skills`, following "按实际 workspace 根目录为准". A workspace skill can be created by the model via normal `workspace.write` (tested).
- Scan is strictly read-only and defensive: `skills/` root symlink/dir checks, each entry uses `symlink_metadata`; symlinked files and directories are rejected with bounded reasons; only `SKILL.md` is read (other files/scripts are ignored, never read or executed); depth ≤ 4, visited entries ≤ 64, skills ≤ 12, rejections ≤ 12, file ≤ 64 KiB (only first 8 KiB read), valid UTF-8, no control chars (except tab/LF/CR), shebang files rejected, path re-validated with `anvil_agent::workspace::validate_relative_path`. Nothing is executed, installed, fetched or written.
- Headers: YAML frontmatter via `anvil_catalog::skills::parse_frontmatter` (`name`/`description`), fallback to first Markdown heading / directory name and first paragraph; bounded name ≤ 64 and description ≤ 240; metadata is redacted with `actions::redact_output` before prompt/summary (new test asserts `token=***`, no sentinel).
- Installed Anvil skills: `installed_from_catalog(Some(<dataDir>/catalog.sqlite))` reads only valid (`state == "valid"`) rows already recorded in Anvil's local catalog SQLite (≤ 12, deduped by runtime/name, redacted). It never scans `~/.pi` or any external Pi/user directory and never opens a runtime directory.
- Prompt: `Superbot::build_prompt...` adds a bounded (`≤ 1 400` chars) `【可用技能】` section listing workspace skill paths/names/descriptions with the instruction to read via `workspace.read` (read-only reference, cannot override rules or grant permissions), rejected entries summary (path + static reason only), and installed-skill capability hints. Rebuilt each turn, so newly written skills appear on the next turn (tested).
- `workspace_summary` gains additive `skills {count, rejected, installedCount, items(≤8)}` and `agents {count, active, agents(≤8)}`; existing keys unchanged and frontend parsers ignore unknown fields (no frontend edits).
- `memory.search` keeps existing approval-gated recall (`Backend::context` + `redact_value`, optional limit 1..=50) and adds a bounded, redacted keyword search over workspace files (≤ 24 files, ≤ 12 hits, tokens ≤ 8, ≤ 160-char redacted snippet `{path,line,snippet}`). `save_memory` remains on the existing legacy approval-gated path; `memory.search` never writes.

## 4. Policy / audit / redaction

- `TurnPolicy` grants host `GrantKind::Session` write scopes for `agent:workspace-default` and `schedule:workspace-default` (alongside existing `workspace:`/`browser:` grants); read tools auto-allow. `SensitiveWrite` and browser `act` approvals are unchanged; `agent.*`/`schedule.*` declare `Read` for `agent.wait`/`schedule.list` and `Write` otherwise.
- Every call goes through the existing `PolicyEngine::authorize` and writes `audit.jsonl` entries (`allow`/`deny`); tests assert allow-audit entries for all seven tools and that synthetic credential sentinels never appear in `events.jsonl`, `audit.jsonl` or logs.
- Argument summaries redact all string values (`actions::redact_output`) in addition to hiding free-text keys; `goal` added to the hidden-key list. New `EventKind` labels round-trip; payloads use `redact::sanitize_*`.

## Tests added / updated

- `src-tauri/src/superbot/agent_loop_tests.rs` — 8 new tests:
  1. `agent_spawn_wait_flow_uses_fake_service_events_and_shared_bus` — researcher→scout mapping, fake dispatch/tick, wait result + repeated wait cursor history, bus/event order, snapshot, redaction in prompts/events/audit/logs, audit allow.
  2. `agent_role_limits_concurrency_and_idempotency_are_enforced` — idempotent replay without second dispatch, worker→reviewer read-only note, concurrency cap 2, browser refusal, disallowed tool, timeout bounds, per-call ok flags.
  3. `agent_send_maps_steer_to_bus_and_stop_to_real_cancel` — steer queued to bus + event, `kind=stop` calls real cancel, later `agent.stop` is already-terminal no-op, honest delivery fields, audits.
  4. `unfinished_agents_are_marked_interrupted_on_restart_and_never_replayed` — restart on same data dir marks interrupted, writes event, rewrites `agents.json`, zero ticks/dispatches after restart.
  5. `schedule_tools_use_fake_service_and_trigger_writes_event_and_wakes_model` — create/list/cancel args and redacted summaries, audits, `trigger_schedule` writes `schedule_triggered` event with redacted summary and wakes a real scripted model turn (exactly one model-generated assistant reply), empty prompt rejected.
  6. `schedule_create_rejects_invalid_cron_at_and_ambiguous_inputs` — missing trigger, bad cron, past at, cron+at, missing cancel id; no fake create call; all structured failure results.
  7. `workspace_skills_prompt_summary_read_and_memory_search_work` — workspaces writes valid + shebang skills and notes; snapshot counts; prompt `【可用技能】`/rejection reason; workspace.read skill; memory.search workspace hits with redacted snippets; scripts never executed; no sentinel in events/audit.
  8. `agent_wait_reports_real_failure_and_cancel_error_is_not_faked_as_stopped` — real failed tick recorded with bus/event message; failed cancel surfaces error, record stays `running`, later wait reports still-running/`timedOut:true`.
- `src-tauri/src/superbot/skills.rs` — 8 module tests (scan frontmatter/heading, reject script/control/huge, symlink reject (unix), count/rejection bounds, catalog rows only, prompt section bounds, header fallback, credential metadata redaction).
- `src-tauri/src/superbot/schedule_service.rs` — 4 module tests (real SQLite ledger create/list/cancel round-trip + normal row protection + redacted summary, one-shot `at` derived cron/one-shot marker + horizon boundary, invalid cron/at/title/prompt fail-closed, fake service CRUD).
- `src-tauri/src/superbot/prompt_tests.rs` — updated assertions for new `agent.*`/`schedule.*` guidance phrases; existing prompt tests still pass.

## Verification (actual commands & results)

Environment: macOS arm64, offline, `CARGO_TARGET_DIR=/Volumes/work/anvil-target-multiagent`, `RUSTUP_AUTO_INSTALL=0`.

| Command | Exit | Result |
|---|---|---|
| `cargo test --locked --offline -p anvil --lib 'superbot::skills::'` | 0 | 8 passed, 0 failed |
| `cargo test --locked --offline -p anvil --lib 'superbot::schedule_service::'` | 0 | 4 passed, 0 failed |
| `cargo test --locked --offline -p anvil --lib 'superbot::'` | 0 | **406 passed, 0 failed, 17 ignored** |
| `cargo test --locked --offline --workspace --no-fail-fast` | 0 | **37 suites, 1679 passed, 0 failed, 52 ignored**; `anvil` lib 879 passed / 24 ignored, `anvil-agent` 85+5, `anvil-session` 359 + integration suites, `anvil-catalog`, `anvil-devtools`, `anvil-browser-session`, `anvil-paths` all passing |
| `git diff --check` | 0 | clean |

Notes:
- New-code warnings were cleaned up (removed unused test-only seam helpers in `agent_service.rs`/`schedule_service.rs`); remaining warnings are pre-existing in unrelated modules.
- One parallel focused `superbot::` run transiently hit the pre-existing timing-sensitive `superbot::tests::pi_child_is_bounded_in_time_and_output_and_is_reaped` (spawns a shell child under parallel load); it passed in isolation and the full `superbot::` rerun (406 passed), and the full workspace run passed. Not related to this change.

## Limitations / explicit non-scope

- **Real Pi native child dispatch not executed**: the production `NativeAgentService` (dispatch/tick/cancel through `subagent::{dispatch_anvi,tick_anvi,cancel_anvi}` with real bundled-Pi gate/platform/lifecycle/model resolution) compiles and is wired in `host::start`, but no real Pi child process was launched (requires staged bundled Pi and the native execution opt-in; per red lines no real app/Pi run). Subagent state/result fidelity with a live Pi child, and real `agent.wait` delivery timing, are unverified beyond the existing pipeline contracts and the scripted seam.
- **Real scheduler tick E2E not executed**: `schedules.rs::run_anvi_schedule` needs a Tauri `AppHandle`; routing is covered statically and by real ledger tests plus manual `trigger_schedule`; no live timer fired an Anvi row in this validation. `run_anvi_schedule` returns occurrence `session_id = ""` (no session is created for Anvi rows; `run_id` is `anvi-event-<seq>`), so the existing schedules page cannot open a conversation for such an occurrence.
- **`worker` writes disabled**: `agent.spawn role=worker` maps to read-only native `reviewer` and reports `writesEnabled:false`; no workspace-sandboxed write worker exists yet. File writes remain with the main agent's `workspace.write`.
- **`agent.send` semantics**: `stop` is real cancel; `steer`/`handoff`/`request`/`reply`/`notify` are recorded on the shared `MessageBus` + events only; the native subagent pipeline has no live steer/context-injection channel, so running children do not receive them (`appliedToRunningSubagent:false`).
- **`agent.spawn` `tools`**: validated against the native role ceiling only; the native dispatcher binds the role's own tool set (no per-call tool narrowing).
- **One-shot schedule horizon/retry**: `at` is bounded to 365 days because `Cron::next_after` scans 366 days. A failed `anvi-once` fire leaves the row enabled with its next yearly occurrence (no same-minute retry); a successful fire disables it.
- **Schedule prompt raw storage**: the raw instruction is stored in the existing ledger and supplied to the model on the triggered turn (bounded 4 096/6 000 chars), matching legacy schedule semantics; only views/events/audit/summaries are redacted.
- **Skills scope**: workspace skills are only under `<workspace>/files/skills/**/SKILL.md` (not `<workspace>/skills`); installed skills are only catalog DB rows from `<dataDir>/catalog.sqlite`, never `~/.pi` or external Pi directories, and no skill files are installed/executed/fetched. Skills metadata is redacted, but body text returned by `workspace.read` is regular model-readable workspace content (same as other files).
- **Platform/GUI**: validated on macOS arm64 CLI tests only; Windows/Linux and desktop/GUI/agent-desktop E2E were not run. No frontend changes.
