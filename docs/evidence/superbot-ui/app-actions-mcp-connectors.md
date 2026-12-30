# APP-ACTIONS-BRIDGE-01 — MCP/connector creation + broad app actions for Superbot and ordinary Agent

Worktree: `/Volumes/work/anvil-wt/app-actions-bridge`
Branch: `feature/app-actions-bridge`
Base: `ae93184`
Implementation commit: `efd82a66b3b8ffb73492376d45c4cdc0b516e679`

User request: 「顺便查一下agent和超级bot是否可以创建mcp和连接等，需要有这个功能；以及超级bot能正常操作当前软件的所有功能」

## Before (audit of gaps)

- **MCP**: the UI had `catalog_add_mcp` / `catalog_remove_mcp` / `catalog_probe_mcp` /
  `catalog_test_mcp` and `anvil_catalog` service methods, but no Superbot tool
  and no ordinary-Agent command exposed list/add/test/probe/remove. Pi's
  `mcp.json` and the other runtime configs could not be changed by either agent.
- **Connectors**: UI had `connector_save/delete/toggle/probe/connectors_overview`,
  but Superbot legacy actions only listed (`list_connectors`) and called
  (`read_connector` / `write_connector`); ordinary Agent only had
  `GET /connectors` + `POST /connector/call` through `anvil-connector.mjs`.
  Neither could create, edit, toggle, probe or delete a connector.
- **Superbot main tool loop**: builtin catalog (29 tools after this change; 27 before)
  covered workspace/plan/task/browser/agent/schedule(create/list/cancel)/memory/ask/
  approval only. No MCP, connector CRUD, bots/skills/meetings/channels/library/
  sessions/preferences app surface. `【可用能力】` was the legacy action catalog,
  whose notes claimed MCP/connector config stayed in the settings page.
- **Ordinary Agent**: bridge routes were `/rpc`, `/schedule*`, `/memory*`,
  `/connectors`, `/connector/call`, `/channels`, `/channel/send`; there was no
  MCP/connector-creation CLI and `session.rs`'s appended prompt only documented
  browser/schedule/connector-call/memory/channel/skills.

## A. Shared app-action dispatcher

`src-tauri/src/app_actions.rs` is the single whitelist dispatcher used by the
Superbot tool loop (`app.read` / `app.write`), the loopback bridge
(`POST /app/read`, `POST /app/write`) and the generated `anvil-app.mjs` CLI.
It reuses the existing host services/stores (`CatalogState`/`CatalogService`,
`connectors` state helpers, `channels::commands`, `schedules`, `skills`,
`memory::overview_state`, `library`, `SessionState`, `MeetingService`,
`HostState`) instead of duplicating them. State-only helpers were extracted from
the Tauri commands so the dispatcher (worker/bridge thread) does not need to call
async Tauri commands.

### Action whitelist and risk table

Every action is listed once in `app_actions::ACTIONS` with its risk class and
argument hint; `app.capabilities` returns the same table as safe static JSON.
`AppActionMode::Read` only permits read actions; `AppActionMode::Write` only
permits write/sensitive actions. `connector.call` has dynamic risk: read tools
(`mail_list`, `mail_read`, `notion_search`, `notion_read_page`, `dingtalk_*`)
are Read; write/send tools (`mail_send`, `notion_create_page`, unknown names)
are SensitiveWrite.

Read (available through `app.read` / `POST /app/read`, no approval in Superbot):

| Action | Notes |
|---|---|
| `app.capabilities` | static whitelist/risk/arg-hint JSON |
| `preferences.status` | read-only `HostState::snapshot()` + app version |
| `mcp.list` | runtime/name/transport/command/args summary/url/state/tool count; env/header values never returned; query/userinfo URL secrets and sensitive `--key=value` args are redacted |
| `connector.types` | descriptors/fields/tools only; no values |
| `connector.list` | redacted overview (`public_config`, `secretsSet`, stats, activity) |
| `connector.call` (read tools only) | delegates to `connectors::call_tool_in`; result redacted/scrubbed |
| `bot.list`, `bot.get` | catalog agents; no provider keys exist on this surface |
| `skill.list`, `skill.detail` | catalog skills / `SKILL.md` detail inside the skill root |
| `schedule.overview`, `schedule.list`, `schedule.calendar` | reused `schedules` functions |
| `channel.overview`, `channel.list`, `channel.peers` | redacted `ChannelOverview` / peer list |
| `meeting.capabilities`, `meeting.list`, `meeting.detail` | `MeetingService` read methods |
| `memory.overview`, `memory.search` | session ledger memories/switches |
| `library.overview` | bounded asset list (first 200) + stats |
| `session.list`, `session.search`, `session.detail` | ledger query; detail bounded to last 200 messages / 100 runs |

Write / sensitive (only through `app.write` / `POST /app/write`; Superbot requires
one-shot host approval):

| Action | Risk | Notes |
|---|---|---|
| `mcp.add` | Write | validates runtime/name/transport/command/args/url/env/headers; writes the runtime's own config (headers supported for codex `http_headers`, opencode/claude/pi `headers`) and rescans MCP inventory |
| `mcp.test` | SensitiveWrite | draft probe without saving (`transport,command,args,url`) |
| `mcp.probe` | SensitiveWrite | probe a declared server, record state/tools |
| `mcp.remove` | Write | edits the runtime config and rescans |
| `connector.save` | Write | create/update draft `{id?,kind,name,config}`; existing `ConnectorType::validate/normalize`; unknown config keys rejected |
| `connector.toggle` | Write | enable/disable |
| `connector.probe` | SensitiveWrite | real probe (network/credentials stay host-side) |
| `connector.delete` | SensitiveWrite | removes connector row and call rows |
| `connector.call` (write/send tools) | SensitiveWrite | delegated call, write flagged, result scrubbed of stored secret values |
| `bot.save`, `bot.delete` | Write / SensitiveWrite | `AgentDraft` validation via catalog store + pi sub-agent sync when host app present; default agent cannot be deleted |
| `skill.create`, `skill.save_file`, `skill.import`, `skill.remove` | Write / SensitiveWrite | only inside the runtime skill root |
| `schedule.save`, `schedule.toggle`, `schedule.delete` | Write | reused `ScheduleDraft`/validation/ledger |
| `schedule.run_now` | SensitiveWrite | existing run-now path, host app required |
| `channel.save`, `channel.toggle`, `channel.restart`, `channel.delete` | Write / SensitiveWrite | redacted config validation + runtime reload/stop when host app present |
| `channel.send` | SensitiveWrite | existing `channels::push::push_text` |
| `meeting.start`, `meeting.stop`, `meeting.pause`, `meeting.resume` | SensitiveWrite | `MeetingService`; permission/device failures are honest errors |
| `meeting.rename`, `meeting.delete` | Write / SensitiveWrite | `MeetingService` |
| `memory.save`, `memory.update`, `memory.delete`, `memory.switches` | Write | session ledger memory tables |
| `library.import`, `library.export` | Write | copy files; path traversal rejected |
| `session.rename`, `session.archive`, `session.pin`, `session.fork`, `session.set_model` | Write | ledger service |
| `session.delete`, `session.compact` | SensitiveWrite | ledger service |

### Validation and bounds

- Strict action whitelist; unknown actions return `{ok:false, action, code:"unknown_action", error}`.
- Mode mismatch is rejected before execution (`write_action_requires_approval` /
  `read_only_action`).
- `params` must be an object (or null/absent) ≤ 32 KiB, depth ≤ 12, nodes ≤ 2 000,
  strings ≤ 16 000 chars; dangerous keys (`__proto__`, `prototype`, `constructor`,
  any `__*`) are rejected.
- Path-bearing arguments (`skill.import`, `skill.remove`, `library.import/export`,
  channel send paths) reject empty, control chars, UNC/network paths and `..`
  traversal; skill paths additionally canonicalize inside the skill root.
- MCP transport is restricted to `stdio` / `http` / `websocket`; stdio requires a
  command and forbids URL/headers; remote requires an http(s)/ws(s) URL and forbids
  command/args/env; env/header keys must be valid names; header values stay in the
  runtime config file.
- Outputs are bounded (`MAX_OUTPUT_STRING_CHARS = 8 000`), secret-key fields are
  replaced with `[redacted]` (except `secretsSet`, which is metadata), and any
  secret values found in `params` (`env`/`headers`/sensitive keys/connector
  `appKey`/stored connector secret fields) are scrubbed from every output string.
  Error strings go through the same scrub pass.

## B. Superbot tool-loop surface

- `crates/anvil-agent/src/tools.rs`: added builtin `app.read` (`RiskClass::Read`)
  and `app.write` (`RiskClass::SensitiveWrite`, requires approval), both with
  `{action: string, params?: object}` schemas, plus `BUILTIN_TOOL_NAMES` and
  schema/risk tests. `app.write` is the one builtin SensitiveWrite tool.
- `src-tauri/src/superbot/mod.rs`: `Backend` gained `app_action(action, params,
  write)` with a fail-closed default; `HostBackend` dispatches through
  `crate::app_actions::dispatch`. `scope_key_for_tool` maps `app.*` to
  `app:<workspace>`. Turn policy still grants nothing for `app:` scope, so every
  `app.write` call produces a policy `RequireApproval` ticket and executes once
  after trusted-UI approval; `app.read` is allowed and audited as read.
- `src-tauri/src/superbot/agent_loop.rs`: before policy authorization, unknown
  actions and read/write mode mismatches are denied and audited (so a read call
  cannot get an `allow` audit for a write action); `run_handler` calls the backend
  seam and returns the real structured result or a bounded failure error. Approval
  cards for `app.write` use the friendly title `允许 Anvi 操作应用/连接器` with a
  bounded redacted preview (no secret values).
- Prompt: `app.read`/`app.write` appear in the `【Anvi 工具】` section; a new
  concise `【应用操作】` section lists key read/write actions, says MCP/connector
  creation must be done directly through `mcp.*`/`connector.*` rather than asking
  the user to click settings, requires natural questions for missing fields and
  forbids requesting/echoing secrets. Legacy `superbot/actions/schema.rs`
  capability notes were corrected for MCP/connectors/channels/meetings/skills so
  `【可用能力】` no longer contradicts the new surface.
- Tests added in `superbot/agent_loop_tests.rs` (2): `app.read`/`app.write`
  routing with one-shot approval, mode-mismatch/unknown-action denial, audit
  action/risk/scope, no secret in approval card/snapshot/events/audit/prompt; and
  secret redaction + structured failure handling. `superbot/prompt_tests.rs`
  updated for the new tool/catalog/prompt section; `agent_loop_tests.rs`'
  `LoopBackend` now records `app_action` calls and can script responses.

## C. Ordinary Agent bridge + CLI + prompt

- `src-tauri/src/bridge.rs`: added `POST /app/read` and `POST /app/write`; body
  is `{action, params}` (≤ 32 KiB + overhead), malformed/non-object/missing action
  rejected with `{ok:false, code}`; both routes call the shared dispatcher with
  `&AppHandle`. Existing routes untouched.
- `write_render` now writes `anvil-app.mjs` into `~/.anvil/bin` next to the other
  CLIs. Usage:
  - `node ~/.anvil/bin/anvil-app.mjs capabilities`
  - `node ~/.anvil/bin/anvil-app.mjs read '{"action":"mcp.list"}'`
  - `node ~/.anvil/bin/anvil-app.mjs write '{"action":"mcp.add","params":{...}}'`
  - `node ~/.anvil/bin/anvil-app.mjs write '{"action":"connector.save","params":{...}}'`
  - exit codes: 0 success, 1 bridge/action failure, 2 bad arguments; port from
    `~/.anvil/bridge.json` (fallback `browser.json`).
- `anvil-connector.mjs` comments/usage now point to `anvil-app.mjs write` for
  `connector.save` / `toggle` / `probe` / `delete`; old `GET /connectors` and
  `POST /connector/call` routes and `list`/`call` subcommands stay.
- `src-tauri/src/session.rs` `PANE_TOOLS` prompt adds a `## 应用操作（MCP / 连接器 /
  其它应用功能）` section documenting `anvil-app.mjs` and explicitly stating the
  ordinary Agent **can create/test/probe/remove MCP servers and create/toggle/
  probe/delete connectors** plus other app functions via capabilities; it asks for
  confirmation before creating/changing configs, requires natural questions for
  missing fields, forbids echoing secrets, and points to capabilities as the
  source of truth. Existing schedule/connector-call/memory/channel/browser/skills
  guidance is preserved.
- Bridge tests added (2): request parsing/bounds and CLI content/exit codes.

## D. Tests and evidence

Command (full workspace, exact):

```text
CARGO_TARGET_DIR=/Volumes/work/anvil-target-app-actions RUSTUP_AUTO_INSTALL=0 \
  cargo test --locked --offline --workspace --no-fail-fast
```

Result (exit 0):

- workspace total: **1875 passed; 0 failed; 56 ignored** (the 56 ignored are the
  pre-existing real-runtime/live/native tests).
- `anvil` lib unit tests: **1020 passed; 0 failed; 25 ignored**.
- New/updated tests:
  - `src-tauri/src/app_actions/tests.rs` (8): capabilities/whitelist/modes/
    dangerous-key/oversize validation; MCP add (headers + env + redacted list/test/
    probe-missing/remove/config edit); connector types/save/list/secret
    redaction/toggle/disabled-call/unknown-tool/local probe/delete; bot
    list/save/get/delete/unknown-field/bad-model/bad-permission/default-protected;
    memory save/overview/search/update/switches/delete + library import/overview/
    export/traversal; schedule save/list/overview/calendar/toggle/bad-cron/delete;
    session/meeting read/unknown/honest-unavailable states; redaction helper.
  - `superbot/agent_loop_tests.rs` (2 new): app tool routing + one-shot approval +
    audit/redaction; app tool output redaction + structured failure.
  - `bridge.rs` tests (2 new): `parse_app_action_request` bounds; `anvil-app.mjs`
    and connector CLI docs.
  - `session.rs` prompt test (1 new): Agent is told it can create MCP/connectors.
  - `anvil-agent` tools tests: builtin names, schema validation, one SensitiveWrite
    tool (`app.write`).
- `git diff --check`: clean.
- No frontend files changed; frontend tests/build not run.

## Limitations / exclusions

- **Not exposed**: provider key/credential management (`pi_provider_*`,
  `catalog_add_model` / model verification / default model), runtime
  install/update, app update/install, workspace/file read/write (already covered
  by `workspace.*` tools), session open/send/export/audit/rail/context,
  meeting import/transcription/model install/playback/overlay, library
  preview/reveal, channel rename-peer, memory clear, `skill.read_file`. These
  return standard `unknown_action` if requested and are documented in
  `app.capabilities` notes/prompt.
- `mcp.test` accepts draft transport/command/args/url only (no draft headers/env,
  matching existing `test_mcp_server`); `mcp.add` is the path that persists
  headers/env. MCP transport is limited to `stdio`/`http`/`websocket` (the UI's
  set); SSE-only strings are normalized/rejected.
- `schedule.run_now`, `channel.send`, `channel.restart` and runtime reloads need
  the live host `AppHandle`; state-only invocation returns an honest
  `application host is not available` error.
- Ordinary Agent bridge writes use the existing local-agent authority model (no
  per-call approval card, same as `anvil-schedule`/`anvil-connector` bridge); the
  prompt tells the Agent to confirm configuration changes with the user first.
  Superbot writes always go through the one-shot host approval card.
- Tests do not connect to any real MCP server, connector service, channel,
  meeting device or external site. `mcp.test` only exercises the failing
  unresolvable-command path; connector probe uses a closed localhost port. Real
  MCP server CRUD end-to-end (with a live stdio/HTTP server) and real connector
  probe/call success remain unverified on this macOS host.
- Windows 10 22H2 (primary acceptance platform) and Linux were not re-verified
  in this run; the implementation is platform-neutral Rust and uses existing
  host modules.

## Follow-up: HTTP-CONNECTOR-01 (declarative HTTP connector + OpenAPI import)

The connector action surface now also includes the declarative `HTTP` kind:

- `connector.import_openapi` (Write): converts an OpenAPI 3 subset document
  (object or JSON string, bounded to 512 KiB) into an HTTP connector config and
  persists it through the same `connector_save` validation/store/overview path.
  The bridge body envelope allows the larger import document (and a 64 KiB
  envelope for `connector.save` so HTTP `tools` JSON survives outer JSON
  escaping) while every other action keeps the 32 KiB limit.
- `connector.presets` (Read): lists the built-in `notion-http` template (a
  declarative HTTP copy of the static Notion connector's three tools; the
  static `NOTION` kind is untouched).
- `connector.call` risk classification for HTTP connectors now follows each
  declared tool's `readOnly` flag (resolved against the catalog row in
  `app_actions::resolve_risk_for` and forwarded from `Backend::app_action_risk`
  in the Superbot loop); unknown HTTP tools fail closed.
- `connector.types` exposes the `HTTP` type and its `textarea` `tools` field;
  `connectors_overview`, `connector.list`, `/connectors`, `/connector/call` and
  `connector.call` all expose/use the dynamic tools without credentials.

See `docs/evidence/http-connector/http-connectors.md` for the full schema,
security boundaries, OpenAPI subset, Notion HTTP copy test and validation
results.
