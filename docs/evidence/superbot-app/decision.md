# SUPERBOT-APP evidence (2026-12-26)

Worktree: `/Volumes/work/anvil-wt/superbot-isolated`, branch `feature/superbot-isolated`,
base `322bb08` (`[SUPERBOT-CORE] Deflake bounded Pi timeout test`).

Scope: `src-tauri/src/superbot/actions.rs`, `superbot/actions/{host,schema}.rs`, and the
new `superbot/actions/service_tests.rs` (declared `#[cfg(test)]` from `actions.rs`).
No CORE coordinator files, `session.rs`, frontend, dependencies, paths, permissions or
ACL files were changed. Existing tests were not modified. This is **not** a SUPERBOT-GATE
pass and does not claim desktop acceptance.

## Initial gaps found (RED evidence)

New tests were added first and run against the paused APP WIP:

```
CARGO_TARGET_DIR=/Volumes/work/anvil-target cargo test --locked --offline -p anvil --lib superbot::actions
```

Log: `.tmp/superbot-app/red-before-fixes.log` (git-ignored). Result: exit 101,
8 passed / 7 failed of 15 action tests. Failing cases exposed real gaps:

1. `redact_text` leaked values after an auth scheme: `Authorization: Bearer TOK...`
   became `Authorization:*** Bearer TOK...` in connector results, `read_session`
   messages and channel transport errors.
2. Connector write guard checked only `allowWrite == "false"`; it missed the service's
   own `allowSend` guard (mail) and the `0`/`no`/bool forms that `connectors::Config::flag`
   treats as disabled.
3. Connector `params` were redacted for execution as well as preview, so a body containing
   `token=...` was sent as `token=***`; secret-key fields were silently redacted instead of
   rejected.
4. `create_bot` slug collision handling was case-sensitive; an existing `Helper` slug could
   be shadowed by `helper`/`HELPER` (and a derived slug could collide case-insensitively).
5. `delegate_to_bot` did not refuse a target Bot whose model was disabled in the catalog.
6. `create_schedule` accepted malformed cron expressions at `prepare` and only failed at
   `execute`; `agentId` only accepted exact catalog ids instead of the same selector used by
   `create_session`.
7. `run_result` reported `ok: true` even when the dispatched turn failed, and `list_bots` /
   `list_models` reported the whole catalog total rather than the matched total.
8. Audit-only hardening also added: conservative write-tool classification, binding checks
   comparing prepared preconditions with stored args on every write, bounded SQL tail read
   for `read_session`, and redaction of channel names/peer names in listings.

## Implemented/fixed actions

All 16 catalogue actions have real prepare/execute paths; no action was added or removed.

| Area | Action(s) | Permission | Connected host service (credentials host-side) | Notes / limitations |
|---|---|---|---|---|
| Bots | `list_bots` | readonly | catalog SQLite (`agents`) | Redacted view; no system prompt, writable dirs or internal config; matched total. |
| Bots | `create_bot` | approval | catalog SQLite (`save_agent`) | Always `readonly`, `group_kind=main`, `delegation_policy=never`, `network=false`; rejects duplicate slug case-insensitively and never overwrites; validates model/skills/thinking; stale model config refused. |
| Bots | `delegate_to_bot` | approval | `SessionState::open_for_agent` + `SessionState::send` with `permission=Some("readonly")` | Independent new conversation; delegated tool cap is fixed `readonly` regardless of target Bot permission; model cannot pass a permission/tool override; disabled/sub/disabled-model targets refused; exact task preserved; real run status/error reported (`ok=false` if the turn failed). Real Pi execution not run in tests (fake non-executable bundle). |
| Models | `list_models` | readonly | catalog SQLite (`models`) | No endpoint/credential material; matched total. |
| History | `search_sessions`, `read_session` | readonly | session ledger reader (`sessions`, bounded SQL tail of `messages`) | Bounded rows/chars (50 max, 1500/msg, 12k total), redacted titles/previews/text. |
| Chat | `create_session` | approval | `SessionState::open_for_agent` / `open_for_task` | Opens a normal conversation only; does not send; rejects sub/disabled/unknown targets and stale model bindings. |
| Chat | `send_existing_session` | approval | `SessionState::dispatch_existing_guarded` (existing guarded helper; unchanged) | Binds `sessionId` + latest `seq`; revalidates archived/running/seq; in-flight claim + seq recheck inside `session.rs`; preserves exact prompt; no implicit text; refusal consumes token and requires fresh confirmation. |
| Memory | `search_memory` | readonly | ledger `memories` + `memory_settings` | Obeys `inject` switch, enabled flag and `scope=user` only; bounded count/redaction. `context()` similarly bounded by `PROMPT_BUDGET`. |
| Connectors | `list_connectors` | readonly | catalog (`connectors`) + `connector::descriptor` | No config/credential fields; marks write tools `requiresApproval=true`. |
| Connectors | `read_connector`, `write_connector` | readonly / approval | `External::call_connector` -> production `connectors::call_tool(app, ...)` | Classification enforced both ways; write tools require approval; `allowWrite`/mail `allowSend` false-like values fail closed; secret-key params rejected; raw params used for execution, redacted preview/public args; results/errors redacted; stale connector config refused. Real network services not called in tests. |
| Schedules | `list_schedules` | readonly | ledger `schedule::list` | Bounded to 100; prompt/output credentials not returned. |
| Schedules | `create_schedule` | approval | ledger `schedule::save` | Cron validated at prepare; agent selector (id/slug/name) resolved and bound; always `permission=readonly`, empty output/notify targets; rejects disabled/sub/disabled-model agents; stale agent/model state refused. |
| Channels | `list_channels` | readonly | catalog (`channels`, `channel_peers`) | No channel config/credentials; names/peer names redacted. |
| Channels | `send_channel` | approval | `External::push_channel` -> production `channels::push::push_text(app, ...)` | Only enabled, running DingTalk channels resolved by existing service; known peer or configured allow-list staff/group; binds channel id/updatedAt/peer/kind; transport errors redacted; approval required. Real DingTalk transport not called in tests. |

Capability matrix in `catalog()` remains honest: `readonly` vs `approval` matches the schema;
areas not exposed as actions (browser, workbench, library, meetings, skills, MCP, settings)
remain `guide` with no action names. No generic invoke, shell, arbitrary path, URL fetch or
approval/decide action exists. Host approval TTL remains the single 5-minute
`ACTION_TTL_MS`; the IPC draft's 10-minute wording is still pending the separate doc fix.

## Test coverage added (`superbot/actions/service_tests.rs`)

Isolated temp dirs under ignored `.tmp/test`; unavailable Pi refuses all processes; a fake
non-executable bundle only lets `open` succeed so delegation/creation paths can be exercised
without spawning; connector/channel services use recorders via the `External` trait.

Covered:
- forged authorization / prepared payload / token / precondition redirect / token swap / expiry;
- unknown actions, non-object args, unknown keys, limits and lengths;
- user preemption (stale seq), running/archived session refusal, exact prompt preservation;
- cross-session target tampering;
- high-privilege delegation attempt rejected (permission/tools override keys) and fixed
  readonly cap even for a `full` target; disabled/sub/disabled-model targets;
- Bot creation without overwriting existing slug/custom Bot (case-insensitive), stale model;
- session creation and bounded/redacted history reads and search;
- connector read/write classification, `allowSend`/`allowWrite` truth table, secret-key
  params rejection, param bounds, raw-vs-public params, redaction of results/errors;
- schedule cron validation, readonly fixed permission, target selection, approval gating and
  stale agent/model revalidation;
- channel running/target resolution, allowlisted peers, approval gating, stale channel/peer,
  error redaction, listing redaction;
- memory switches (`inject`), enabled/scope filtering and count/prompt-budget bounds;
- capability catalogue completeness/permission consistency.

## Validation commands and results

All run from `/Volumes/work/anvil-wt/superbot-isolated` with
`CARGO_TARGET_DIR=/Volumes/work/anvil-target`, `--locked --offline`.

| # | Command | Exit | Result | Log |
|---|---|---|---|---|
| 0 (RED) | `cargo test --locked --offline -p anvil --lib superbot::actions` (before fixes) | 101 | 8 passed, 7 failed | `.tmp/superbot-app/red-before-fixes.log` |
| 1 | `cargo test --locked --offline -p anvil --lib superbot::actions` | 0 | 15 passed, 0 failed (425 filtered) | `.tmp/superbot-app/1-actions.log` |
| 2 | `cargo test --locked --offline -p anvil --lib superbot` | 0 | 43 passed, 0 failed (397 filtered) | `.tmp/superbot-app/2-superbot-all.log` |
| 3 | `cargo test --locked --offline -p anvil --lib` | 0 | 433 passed, 0 failed, 7 ignored | `.tmp/superbot-app/3-anvil-lib.log` |
| 4 | `cargo test --locked --offline -p anvil --test host_contract` | 0 | 32 passed, 0 failed | `.tmp/superbot-app/4-host-contract.log` |
| 5 | `cargo check --locked --offline -p anvil` | 0 | ok | `.tmp/superbot-app/5-check.log` |

Note: shared `CARGO_TARGET_DIR` briefly reused an `anvil-catalog` artifact from another
worktree with a newer `BundledPi` shape; `crates/anvil-catalog` source was touched (mtime
only, no content change) to force a rebuild from this worktree before validation.

## Unverified / real-service items

- No real desktop app, Tauri `AppHandle`, UI approval card or gateway/window flow was run.
- No real `pi`/Node process was started (fake bundle node is non-executable, so spawn fails
  before creating a process); actual model output/tool enforcement at runtime is unverified.
- Connector (`mail`/`Notion`/DingTalk) and channel DingTalk network paths were not called;
  `AppExternal` production wiring (`connectors::call_tool`, `channels::push::push_text`)
  compiled but is unverified against real accounts/credentials.
- Sessions created through `create_session`/`delegate_to_bot` use the real `SessionState`
  open/send path but only up to the runtime-open/spawn-failure boundary.
- Real-service behavior remains a SUPERBOT-GATE/desktop acceptance item; this evidence does
  not claim that gate passed.
