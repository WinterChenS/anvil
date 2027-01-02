# ADR 0013: Anvi as a Pi-native agent with a host capability bridge

- Date: 2027-01-02
- Status: Accepted for implementation
- Related: `docs/adr/0009-bundle-pi-with-anvil.md`, `docs/adr/0011-anvi-collaborative-persistent-agent.md`, `docs/adr/0012-anvi-live-streaming.md`

## Context

Anvi currently drives Pi as a stateless one-shot text generator (`pi --mode json -p --no-tools --no-extensions --no-mcp --no-skills --no-session`) and asks the model to emit one hand-written JSON envelope (`reply` / `tool_calls` / `operations`). The Rust host then re-implements the agent loop, retries, prompt history, compaction, tool catalog, policy and tool handlers. The main system prompt alone is ~10,600 characters and every new capability must be edited in prompt + schema + host dispatcher + UI tests. A plain-text model answer (for example “你好！”) fails with `superbot: 模型输出无效：expected value at line 1 column 1` even though the user only wanted a reply.

At the same time, Anvil already has a complete Pi 1.11.0 runtime, official `pi-subagents` 0.91.0, built-in Pi tools (`read/write/edit/bash/grep/find/ls`), extensions, skills, MCP support, sessions, compaction, retries and RPC streaming. The Anvil application features are already centralized in `app_actions.rs` (`app.read` / `app.write`) and the existing Anvi browser/workspace/plan/task services.

## Decision

Anvi becomes a **Pi-native session** with only its **presentation and host authority** in Rust:

1. **Pi owns the agent loop.** Anvi starts one long-lived bundled Pi RPC process per Anvi session:
   - `bundle.command()`, `--mode rpc`, `--session-id anvi-main`, `--session-dir <data_dir>/anvi/pi/sessions`, working directory `<data_dir>/anvi/workspaces/workspace-default/files`.
   - Full Pi capabilities stay enabled: built-in tools, extensions, skills, prompt templates, MCP, context files, sessions, retries, compaction and streaming. `ask_question` is excluded so the trusted Anvi question tool handles user questions.
   - Explicit extensions: bundled official `pi-subagents` entry (`bundle.subagents_entry`) and host-owned `anvil-host` extension (`<data_dir>/anvi/extensions/anvil-host/index.js`).
   - No 10k Chinese JSON-envelope prompt is passed; Pi's system prompt + concise tool descriptions guide the model. A very short Anvi persona append (optional, <= 1k chars) only sets the user-facing name/tone, not tool rules.
   - The Pi process is started lazily on first Anvi send and is shut down on app disable/exit. `agent_settled` marks the end of an Anvi turn (including retries/steering/compaction recovery).

2. **Conversation display stays Anvil's Anvi UI.** A Rust event translator maps Pi RPC events to the existing trusted Anvi snapshot/stream contract:
   - `message_update` `text_delta` -> existing `anvil://superbot-stream` cumulative text events (no JSON extraction); `message_end` assistant role -> one persisted `assistant` timeline message (notifications/conclusion as before).
   - Plain text answers are committed as-is; there is no JSON envelope parser on the main path.
   - `message_end` provider error / `auto_retry_end` failure -> bounded `system` timeline message; `compaction_start/end` -> context/compaction snapshot fields.
   - `tool_execution_start/update/end` -> busy-operation family, and subagent tool calls (`subagent`, `subagent_*`) become real `subagent` tasks persisted in the Anvi snapshot (and are visible in the Anvi subagents sidebar).
   - `agent_settled` -> clears busy/streaming and returns the worker to idle; `abort` on user stop/disable/shutdown; user messages sent while busy become Pi `steer` commands.
   - `extension_ui_request` `notify/setStatus` are logged/ignored; unsupported interactive dialogs receive a fail-closed `cancelled: true` response (documented limitation; Anvi host tools use trusted approval cards instead).

3. **All Anvil capabilities are exposed to Pi through one host extension + loopback bridge.**
   - Host-owned JS extension `src-tauri/assets/anvil-host/index.js` registers native Pi tools: `anvil_app_capabilities`, `anvil_app_read`, `anvil_app_write`, `anvil_browser_open/observe/text/html/act/close`, `anvil_plan_get/update`, `anvil_task_list`, `anvil_ask_user`, `anvil_goal_create/update`, `anvil_pending_create/clear`.
   - Each tool POSTs `{requestId, tool, arguments}` to a Rust loopback HTTP bridge (`127.0.0.1:0`, OS-entropy bearer token, 1 MiB body bound, `Connection: close`) using env `ANVIL_HOST_BRIDGE_URL` / `ANVIL_HOST_BRIDGE_TOKEN`.
   - Rust `host_bridge` maps tools into the existing validated execution pipeline (`agent_loop::execute_host_tool`, reusing `ToolRegistry` validation, policy/audit, `HostApprovalGate` trusted approval cards, `BrowserToolBackend`, `Backend::app_action`) so every `app_actions::ACTIONS` entry and every existing browser/plan/task/ask/goal/pending capability is reachable without duplicating handlers.
   - Read actions run automatically; write/sensitive actions continue to create trusted host approval cards (one-shot) and are audited. Browser tools keep the existing owned isolated tab, credential card and safety guards.
   - Official `pi-subagents` remains the only subagent implementation and is used directly by Pi (sync/async, full built-in agent roles); no host `agent.spawn`/`background_worker` path is added.

4. **Legacy path is isolated, not on the production path.**
   - `Superbot::new_native` selects the Pi-native runtime for the desktop host (`host::start`); the old `Superbot::new` + `agent_loop` JSON path stays temporarily for existing tests and rollback only. No legacy JSON prompt is built or sent in native mode.
   - Existing `state.json` timeline/messages/goals/pending/approvals remain readable; Pi's own session is persisted separately under `<data_dir>/anvi/pi/sessions`. Old timeline messages remain visible; new turns use the Pi session context.

## Security and bounds

- Pi subprocess inherits only the Anvil data root as `PI_CODING_AGENT_DIR`; never reads/writes `~/.pi` or user project `.pi` resources (`--no-approve`).
- Bridge binds loopback only, requires bearer token compare in constant time, rejects missing/invalid token, non-POST, unknown path, invalid JSON and oversized bodies; errors are bounded and never echo secrets.
- Bridge calls validate tool arguments against the existing schemas/wrappers: app action risk comes from `app_actions::resolve_risk_for`, browser/plan/task/ask_user go through the existing registry validation and policy. Credentials never traverse the bridge; browser tool results remain untrusted and value-free.
- Approval cards are trusted-UI only; the model/extension cannot approve itself. Shutdown closes the bridge listener, aborts the Pi child and closes stdin before bounded kill/wait.

## Consequences

- Positive: plain-text chat works; model/tool loop, context history, compaction, retries, session persistence, skills/MCP/extensions, built-in tools and official subagents come from Pi; Anvi custom code shrinks to projection + host capability bridge; adding Anvil features happens once in `app_actions` and is immediately reachable through `anvil_app_capabilities` / `anvil_app_read|write`.
- Tradeoff: the user sees Anvil's chat layout while Pi owns message/tool semantics; intermediate assistant text and tool tasks are projected as timeline messages/tasks. Some Pi extension dialog types that need custom TUI remain fail-closed.
- Existing legacy superbot tests continue to cover the old path; new tests cover launch args, bridge auth/dispatch/approval, event translation (plain text, streaming, subagent tasks, error, compaction, steering, abort), and frontend subagent sidebar projection.
