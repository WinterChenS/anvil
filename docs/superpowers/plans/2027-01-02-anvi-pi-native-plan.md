# Anvi Pi-native Runtime Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace Anvi's production one-shot JSON-envelope agent with a persistent bundled Pi RPC agent session, projecting Pi events into the existing Anvi UI and exposing all Anvil capabilities through a host extension + loopback bridge.

**Architecture:** Pi 1.11 owns the loop, tools, extensions, skills, MCP, sessions, compaction and official `pi-subagents`. A Rust Pi RPC runtime translates events into the existing Anvi snapshot/stream/tasks and keeps steering/stop/approval semantics. A host-owned JS extension registers `anvil_*` tools that call a token-authenticated loopback bridge, which reuses the existing validated policy/audit/tool backend.

**Tech Stack:** Rust (`src-tauri`, `anvil-agent`), Tauri, bundled Pi 1.11.0 + `pi-subagents` 0.91.0, plain JS Pi extension (Node 24), React/TS Anvi UI.

## Global Constraints

- Do not change `Cargo.toml` dependencies, app version, or commit/tag git.
- Do not touch real user `~/.anvil` / `~/.pi`; tests and smoke runs use isolated D: temp data dirs (`env -u PI_CODING_AGENT_DIR` for Rust tests).
- Keep existing safety invariants: fail-closed policy/approval, credentials never leave host, untrusted browser output fenced/redacted, bounded prompt/args/results, no deleting/weakening tests.
- Official `pi-subagents` only; no custom `background_worker` or `agent.spawn` alternative in the new path.
- Production `host::start` must use the new native path; old `Superbot::new` path stays for existing tests/rollback only.
- All new comments in English explaining why.

---

### Task 1: Host extension asset (`anvil-host`)

**Files:**
- Create: `src-tauri/assets/anvil-host/index.js`
- Modify: `src-tauri/src/superbot/mod.rs` (add `#[cfg(test)] mod pi_native_tests;` only if needed by later tasks; Task 1 adds asset test in `src-tauri/src/superbot/pi_native_tests.rs` if that file does not exist yet, otherwise put asset checks in Task 2's module).

**Interfaces:**
- Default export `function anvilHostExtension(pi)` that registers tools with JSON Schema parameters:
  - `anvil_app_capabilities` `{}` -> bridge tool `anvil_app_capabilities`
  - `anvil_app_read` `{action:string, params?:object}` -> bridge
  - `anvil_app_write` `{action:string, params?:object}` -> bridge
  - `anvil_browser_open` `{url:string, sessionId?:string}`
  - `anvil_browser_observe` `{sessionId?:string, includeRefs?:boolean, maxElements?:number}`
  - `anvil_browser_text` `{sessionId?:string, selector?:string, maxChars?:number}`
  - `anvil_browser_html` `{sessionId?:string, selector?:string, maxChars?:number}`
  - `anvil_browser_act` `{action:string, sessionId?:string, ref?:string, selector?:string, text?:string, url?:string, key?:string, option?:string, checked?:boolean, condition?:string, direction?:string, amount?:number, x?:number, y?:number, timeoutMs?:number}`
  - `anvil_browser_close` `{sessionId?:string}`
  - `anvil_plan_get` `{}`
  - `anvil_plan_update` `{goal?:string, status?:string, steps?:array}`
  - `anvil_task_list` `{status?:string}`
  - `anvil_ask_user` `{question:string, choices?:string[]}`
  - `anvil_goal_create` `{title:string, description?:string, steps?:array}`
  - `anvil_goal_update` `{id:string, title?:string, description?:string, status?:string, steps?:array}`
  - `anvil_pending_create` `{title:string, background:string, options:string[], next:string}`
  - `anvil_pending_clear` `{id:string}`
- `callHost(tool, params, signal)`: reads `ANVIL_HOST_BRIDGE_URL` + `ANVIL_HOST_BRIDGE_TOKEN`, POSTs JSON `{requestId: toolCallId, tool, arguments}` to the URL with `Authorization: Bearer <token>`, parses response `{ok, result?, error?}`; returns Pi tool result `{content:[{type:'text', text: JSON.stringify(result)}], details: {result}, isError:false}` or throws on error/HTTP non-200/abort; if env missing, throws a clear "host bridge is not configured" error (fail closed).
- Keep descriptions/prompt snippets concise; no huge prompt, no JSON envelope instructions. Mention app capabilities discovery and browser owned isolated page.

**Steps:**
- [ ] Write the JS extension asset with all tool registrations and a single shared bridge caller.
- [ ] Add a Rust `include_str!` asset contract test (in `src-tauri/src/superbot/pi_native_tests.rs`) asserting every listed tool name appears with a `registerTool` call and no legacy `background_worker`/`agent.spawn`/JSON-envelope prompt text is present.
- [ ] Run `node --check src-tauri/assets/anvil-host/index.js` and `env -u PI_CODING_AGENT_DIR cargo test --locked -p anvil --lib pi_native_tests::host_extension_asset -- --nocapture`.
- [ ] Commit/stage not required; report changes and test output.

---

### Task 2: Host bridge server and validated tool execution

**Files:**
- Create: `src-tauri/src/superbot/host_bridge.rs`
- Modify: `src-tauri/src/superbot/mod.rs` (`mod host_bridge; pub(crate) use ...` as needed, `pub(super)` wrappers for goal/pending creation/clearing if needed)
- Modify: `src-tauri/src/superbot/agent_loop.rs` (expose `pub(crate) fn execute_host_tool(superbot: &Arc<Superbot>, tool: &str, arguments: &Value, call_id: &str, at: i64) -> anvil_agent::tools::ToolResult` reusing the existing validated/policy/audit/approval pipeline; no behavior change to old loop)
- Modify: `src-tauri/src/superbot/browser/operator_server.rs` (widen `random_token` visibility to `pub(crate)` instead of duplicating CSPRNG code)
- Modify: `src-tauri/src/superbot/mod.rs` or `work_tools.rs` for host wrappers: `pub(super) fn host_goal_create(&Arc<Self>, &Value, i64) -> Result<Value,String>`, `host_goal_update`, `host_pending_create`, `host_pending_clear`, all reusing existing goal/pending validation/bounds/persistence/emit.
- Test: `src-tauri/src/superbot/host_bridge_tests.rs` or `#[cfg(test)] mod tests` in `host_bridge.rs` + extend `pi_native_tests.rs`.

**Interfaces:**
- `pub(crate) struct HostBridgeHandle { pub(crate) url: String, pub(crate) token: String, shutdown: Arc<AtomicBool>, thread: Mutex<Option<JoinHandle<()>>> }`
  - `HostBridgeHandle::start(superbot: Weak<Superbot>) -> Result<Self, String>`
  - `HostBridgeHandle::shutdown(&self)` idempotent, joins accept loop with bounded wait.
- HTTP: `POST /tool`, `Authorization: Bearer <token>` constant-time compare, `Content-Length` required and `<= 1_048_576`, JSON body object `{requestId?:string, tool:string, arguments?:object}`, response `200 {"ok":true,"result":...}` or `200 {"ok":false,"error":"..."}`; `401` unauthorized, `404` path, `405` method, `413` body, `400` malformed. Always `Connection: close`. Read timeout bounded (2s header / 10s body) so a stuck client cannot hang the listener; spawn per-connection thread or serial handle with bounded threads.
- Tool mapping:
  - `anvil_app_capabilities` -> `app.read` `{action:"app.capabilities", params:{}}`
  - `anvil_app_read` -> `app.read` `{action, params}`
  - `anvil_app_write` -> `app.write` `{action, params}`
  - `anvil_browser_*` -> `browser.*` matching suffix
  - `anvil_plan_get/update`, `anvil_task_list`, `anvil_ask_user` -> same builtin tool names
  - `anvil_goal_create/update`, `anvil_pending_create/clear` -> host wrappers (validate args, bounded, persisted, emit changed)
  - unknown tool -> `ok:false, error:"unknown host tool ..."` (no panic).
- Reuse `agent_loop::execute_host_tool`: creates/opens `AgentRuntime`, creates a fresh `TurnPolicy` with workspace audit, builds `ToolCall` (`callId`, mapped name, arguments), runs existing `execute_tool_call`, returns `ToolResult`. Ensure it works without an active turn and does not leave `busy_operation` stuck (restore `Thinking`/None appropriately) and returns structured `approvalRequired` rather than hanging. Existing old loop must still compile/pass.
- For `app.read`/`app.write`, `app_actions` already validates mode/risk and returns `{ok:false,...}`; bridge should map `ToolResult.ok` to `{ok:true,result}` or `{ok:false,error}` and include `approvalRequired`.

**Tests (real no-socket-hang):**
- `wrong_or_missing_token_is_rejected_without_dispatch`
- `malformed_oversized_and_unknown_requests_fail_closed`
- `app_capabilities_lists_all_app_actions` (uses real `app_actions::ACTIONS` count/name; can assert dispatcher output via backend? Test with fake/real Superbot host backend? `execute_host_tool` needs `Backend::app_action`; use existing scripted test backend pattern or test server wiring with a test Superbot from `superbot::tests` helpers; if backend unavailable, assert route error is bounded). Prefer direct `host_bridge::map_tool` + fake backend tests for read/write and `execute_host_tool` path.
- `browser_and_plan_tools_route_through_existing_executor`
- `write_action_returns_approval_required_and_does_not_execute` (scripted gate Pending or fake backend; verify no side effect)
- `goal_pending_wrappers_validate_persist_and_clear`
- `bridge_shutdown_is_idempotent_and_stops_listening`

---

### Task 3: Persistent Pi RPC transport and launch shape

**Files:**
- Create: `src-tauri/src/superbot/pi_transport.rs`
- Modify: `src-tauri/src/superbot/mod.rs` (`mod pi_transport;` + minimal hooks/types)
- Test: `src-tauri/src/superbot/pi_transport_tests.rs` or co-located `#[cfg(test)]`.

**Interfaces:**
- `pub(crate) struct PiLaunchConfig { pub(crate) bundle: Arc<BundledPi>, pub(crate) data_dir: PathBuf, pub(crate) bridge_url: String, pub(crate) bridge_token: String }`
- `pub(crate) fn install_host_extension(data_dir: &Path) -> Result<PathBuf, String>` writes `include_str!("../../assets/anvil-host/index.js")` atomically to `<data_dir>/anvi/extensions/anvil-host/index.js`; idempotent; refuses symlink parent escape.
- `pub(crate) fn build_command(config: &PiLaunchConfig) -> Result<Command, String>`:
  - `bundle.command()` with `current_dir` = `<data_dir>/anvi/workspaces/workspace-default/files` (create dir on launch), env `PI_CODING_AGENT_DIR` = data_dir (already from bundle), `PI_SUBAGENTS_PI_CODING_AGENT_PACKAGE_ROOT`/`PI_PACKAGE_DIR` = bundle.package_dir, `ANVIL_HOST_BRIDGE_URL/TOKEN`, `PI_SUBAGENTS_TEMP_ROOT` = `<data_dir>/anvi/pi/tmp`;
  - args `--mode rpc --session-id anvi-main --session-dir <data_dir>/anvi/pi/sessions --no-approve --exclude-tools ask_question -e <bundle.subagents_entry> -e <host extension>`;
  - must NOT contain `--no-tools`, `--no-extensions`, `--no-skills`, `--no-mcp`, `--no-session`, `--no-context-files`, `--system-prompt` (full Pi capability; no huge prompt).
- `pub(crate) trait PiTransport: Send + Sync { fn prompt(&self, message:&str, images:&[Value]) -> Result<(),String>; fn steer(&self, message:&str, images:&[Value]) -> Result<(),String>; fn abort(&self) -> Result<(),String>; fn recv_timeout(&self, timeout: Duration) -> Option<Value>; fn shutdown(&self); }`
- `pub(crate) struct PiProcessTransport` implements `PiTransport`:
  - lazy child spawn in `Mutex<Option<Running>>`; reader thread splits stdout only on LF (`Read::read_until(b'\n')` or byte loop), ignores malformed JSON lines, forwards parsed `Value` through `mpsc::SyncSender<Value>`; stderr thread keeps bounded tail and logs via `eprintln!`/callback; writer `Mutex<ChildStdin>` sends one JSON line + flush.
  - `prompt` sends `{"id":..., "type":"prompt","message":...,"images":[...]}`; `steer` sends `{"id":...,"type":"steer",...}`; `abort` sends `{"id":...,"type":"abort"}`.
  - `shutdown`: set stopped, drop/close stdin, wait bounded 2s, kill+wait if still alive, join reader/writer threads bounded; idempotent.
  - All errors include bounded context; never log prompt text/secrets.

**Tests:**
- `launch_command_uses_full_pi_rpc_capabilities_and_anvi_session` (assert all flags/env/extension paths/cwd; assert forbidden flags absent).
- `install_host_extension_writes_asset_inside_anvi_dir_and_is_idempotent` (temp dir only).
- `rpc_framing_splits_only_on_lf_and_ignores_malformed_lines` (pure framing helper test with U+2028 inside JSON string + malformed line).
- `shutdown_is_idempotent_and_reaps_child` (test with a tiny Node child script under temp dir that reads JSONL and exits on stdin EOF? Use bundled node if available in test fixture or skip if no node; better abstract spawn command for test with `std::env::current_exe`? Simpler use a node fixture only when node exists; tests in CI may have no staged bundle. Use `PiProcessTransport::from_command` constructor for tests with system node? Node 24 expected; but tests shouldn't depend on node. Use a fake reader/writer test through `framing` helper + `shutdown` with `cmd /c ...`? Windows-only bad. Make `Running` testable via trait/channel; test idempotent shutdown of an in-memory transport stub. Real process smoke in Task 4/verification.)
- `send_json_command_writes_one_lf_terminated_line_with_bounded_errors`.

---

### Task 4: Native Anvi turn integration and production wiring

**Files:**
- Create: `src-tauri/src/superbot/pi_runtime.rs` (event translator + run_turn)
- Modify: `src-tauri/src/superbot/mod.rs` (fields `native_agent: AtomicBool`, `pi_config: Mutex<Option<PiLaunchConfig>>`, `pi_transport: RwLock<Option<Arc<dyn PiTransport>>>`; `new_native` constructor; `set_pi_launch_config`; `ensure_pi_transport`; branch `run_turn` & `maybe_auto_compact`; `record_pi_task` helpers; `context` compaction update helper)
- Modify: `src-tauri/src/superbot/host.rs` (`start` builds native Superbot, starts `HostBridgeHandle::start(Arc::downgrade(&superbot))`, sets `PiLaunchConfig`, stores bridge handle in `SuperbotState`, shuts it down in `shutdown`; log bridge/Pi runtime readiness without token)
- Modify: `src-tauri/src/superbot/tool_backend.rs` if needed for model approval gate reuse (no behavior change)
- Test: `src-tauri/src/superbot/pi_native_tests.rs` (event translation, scripted transport run_turn, snapshot tasks/compaction/error/steer/abort; plus static launch/asset tests from Task 1/3 if not elsewhere)

**Interfaces:**
- `Superbot::new_native(data_dir, backend, reasoner, now) -> Arc<Self>` same as old but `native_agent=true`, no old prompt built. Add `pub(crate) fn set_pi_launch_config(&self, config: PiLaunchConfig) -> Result<(),String>`.
- `Superbot::pi_transport(&self) -> Result<Arc<dyn PiTransport>, String>`: returns injected test transport if set; otherwise lazily installs extension/builds command/spawns `PiProcessTransport` using config. Add `#[cfg(test)] set_pi_transport_for_test`.
- `pi_runtime::run_turn(superbot: &Arc<Superbot>, input: &QueuedInput)`:
  - reset `agent_cancel`, set BusyOperation::Thinking; build prompt = input.text (model-safe text) + attachments section from `attachments::prepare_turn_attachments(&input.attachments)` (paths/notes only; images converted to Pi `images` `{type:"image", data:<base64>, mimeType}` blocks; implement local base64 encoder or reuse available helper; bound attachments <= existing bounds).
  - ensure transport; `prompt`; loop `recv_timeout(25ms)`:
    - process each `Value` via `apply_event`; if `agent_cancel` true -> send `abort` once; if pending_steer -> drain and send `steer` with model text/images; if `agent_settled` -> finish and return (clear busy/stream); if transport died or timeout with no child? `PiProcessTransport` must signal process exit as a synthetic error event/`agent_settled` or `recv_timeout` returns `PiEvent` enum with `Closed`; design enum `PiTransportEvent { Record(Value), Closed(String) }` or return `Option<Value>` where `None` only timeout; add `fn is_closed(&self)->bool` or send sentinel `{"type":"_anvi_transport_closed","error":...}` on reader thread exit. Use sentinel internal event.
  - `apply_event` projections:
    - `message_update` assistant `text_delta`: append cumulative; emit `superbot-stream` payload `{streamId, turnId, messageId, text, delta, done:false}` with existing `MAX_STREAM_*` bounds; set busy Replying once. On `message_end` assistant: clear stream (`done:true`); if `stopReason=="error"` or errorMessage -> append system `superbot: 模型推理失败：<bounded>`; else extract text blocks (non-empty) -> commit assistant reply via a pub(super) wrapper around existing `commit_assistant_reply` (without steering gate in native mode) once per message (dedupe identical consecutive? use event message timestamp/index key); don't append empty messages.
    - `tool_execution_start`: map name -> BusyOperation; for `subagent`/`subagent_*` create/update a Task (kind `subagent`, title from args agent/label/task bounded redacted, status running, anchor latest assistant or none, detail bounded); also store mapping callId->taskId in turn state; `tool_execution_update`: update detail bounded; `tool_execution_end`: mark task completed/failed with bounded result text/error; emit. For other tools update busy only; for `anvil_ask_user` etc existing pending cards are created by bridge.
    - `turn_end`/`agent_end`: allow multi-message; `agent_settled`: clear stream/busy; if `aborted` do not append error; update compaction if pending.
    - `compaction_start/end`: if success update inner.context_summary/compactions? Simplest add one `Compaction` record with summary from result.summary bounded and trigger "auto"; update `context` snapshot fields; don't call old model. Keep bounded.
    - `auto_retry_start/end`: log; on final failure append bounded system error once.
    - `extension_ui_request`: `notify` -> backend.log bounded; `setStatus`/`setWidget` -> ignore/log; `confirm/select/input/editor` -> send `extension_ui_response {id, cancelled:true}` via transport `respond_ui` method (add to trait) so Pi does not hang; log fail-closed.
    - `extension_error` -> log bounded.
  - On transport closed/error -> append bounded system message "superbot: Pi 会话已断开：..." and clear busy/stream, stop background operators? (no old browser run); return.
  - `Superbot::run_turn`: if native_agent `pi_runtime::run_turn(self, input)` else old path (skip `maybe_auto_compact` in native).
  - `command_stop` global/agent_cancel: existing sets flag; runtime sees and sends abort; also clear pending steer. `command_configure` disable: set cancel/abort and shutdown Pi transport; bridge remains? shut down Pi only.
  - `SuperbotState::shutdown`: call superbot.shutdown (shuts Pi transport) and bridge.shutdown.
  - Pi persona: pass `--append-system-prompt` short <= 700 chars in `build_command`? Task 3 launch currently forbids `--system-prompt`; allow `--append-system-prompt` short constant in `pi_transport::ANVI_PERSONA` describing name Anvi/Anvil app tools; no tool rules. (Update Task 3 tests accordingly.)

**Tests:**
- `plain_text_reply_commits_without_json_parse_error_and_streams` (scripted events: message_update "你好！", message_end assistant, agent_settled; snapshot has assistant "你好！", no system error, stream done).
- `provider_error_appends_bounded_system_message_and_settles`.
- `steering_sends_pi_steer_and_preserves_user_message_order` (scripted transport records `steer`).
- `stop_sends_abort_and_agent_settled_finishes_quietly`.
- `subagent_tool_events_create_and_complete_task_with_bounded_detail`.
- `compaction_end_updates_context_compaction_snapshot`.
- `extension_dialog_request_is_cancelled_fail_closed`.
- `native_superbot_does_not_call_old_json_reasoner` (fake reasoner panics/records; native run succeeds).
- `host_extension_and_launch_wiring_uses_bridge_env_without_leaking_token_logs`.
- Existing old `superbot::` tests still pass.

---

### Task 5: Anvi subagent sidebar projection + frontend verification

**Files:**
- Modify: `frontend/src/pages/superbot/SuperbotSidebar.tsx`
- Modify: `frontend/src/pages/superbot/AnviPanels.tsx`
- Modify: `frontend/src/pages/superbot/__tests__/` (add/extend focused test e.g. `piSubagents.test.tsx`)
- Optional Rust snapshot if new field needed: avoid new backend field; derive from existing `snapshot.tasks` where `kind==='subagent'`.

**Behavior:**
- `SuperbotSidebar` passes `snapshot.tasks.filter(task => task.kind === 'subagent')` to `AnviAgentsPanel` as `piTasks`.
- `AnviAgentsPanel` shows existing `anviUi.subagents` rows plus Pi-native subagent tasks not already represented (dedupe by task id; `status` mapped running->running, completed->completed, failed/stopped->failed/stopped, awaiting_approval->pending; `title`/`detail` from task; role label from title or `pi` fallback maybe use existing `AGENT_ROLE_KEYS.other`), and sidebar tab active count includes active pi tasks.
- Keep existing tests passing; add test that a running `subagent` task from superbot snapshot appears in agents sidebar with active count and completed state updates.

---

### Task 6: Verification and evidence

**Files:**
- `docs/evidence/anvi-pi-native-20270102/report.md` (new, untracked evidence if changes made)

**Steps:**
- Run focused Rust tests for `superbot::pi_native_tests`, `superbot::host_bridge`, `superbot::pi_transport`, `superbot::` full library; `cargo check --locked -p anvil` if feasible.
- Run `node --check src-tauri/assets/anvil-host/index.js`.
- Run frontend focused tests + `tsc -b --pretty false` with Node 24.
- If practical, run a real Pi RPC smoke with staged bundle `D:/anvil-package-verify/runtime/pi` and isolated `D:/anvil-anvi-smoke` (local magpie model) verifying: plain text "你好" streams/commits without JSON error; an `anvil_app_capabilities` / `anvil_app_read` call works through bridge; official `subagent` tool is discoverable via `get_state`/tool events. Record commands/results; clean D: smoke temp directly. If model endpoint/bundle unavailable, record BLOCKED with exact reason, no fake evidence.
