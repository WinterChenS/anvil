# Anvi Pi-native desktop acceptance report

- Date: 2027-01-02
- OS: Windows 10 Pro 22H2 build 19045 x64 (win-x64)
- App: debug build of current workspace (`anvil.exe`, 576 MB, see `app-sha256.txt`), staged on D: with isolated data dir `D:\anvil-pi-accept\data` and isolated WebView2 dir.
- Runtime: bundled Pi 1.11.0 + `pi-subagents` 0.91.0 (manifest schema 2, node 24.16.0), staged at `D:\anvil-package-verify\runtime\pi`.
- Model: local magpie `http://127.0.0.1:3425/v1`, model `magpie/auto/deepseek-v4.1-flash`; isolated `models.json` with dummy key; no user `~/.anvil` or `~/.pi` data touched.
- UI automation: `agent-desktop` 1.0.2 / protocol 2.5, native Windows UIA. `AGENT_DESKTOP_HOME=D:\anvil-desktop-state` was used because the default C: state root has a pre-existing untrusted-principal DACL check failure in this environment.
- Commands/results: `commands.log` (UIA commands) plus shell/data checks summarized below. Screenshots `01-*.png` … `41-*.png` in this directory.

## Verdict summary

| Capability / scenario | Result | Evidence |
|---|---|---|
| Plain chat (human greeting, no JSON error) | PASS | 01-greeting.png; assistant replied naturally |
| Pi built-in tools read/write/bash in workspace | PASS | 02-builtins.png; `accept-note.txt` read, `copy-result.txt` written, `pwd` returned workspace files path |
| App capabilities discovery (69 actions) | PASS | 03-capabilities.png |
| App read actions tour (preferences.status, bot.list, skill.list, mcp.list, connector.list, schedule.overview, channel.overview, meeting.list, memory.overview, library.overview, session.list) | PASS | 04-app-read-tour.png; all 11 `ok:true` |
| Trusted approval card approve + write execution (memory.save) | PASS after fix | 26-memory-approval-fixed.png; approval history approved; DB memory row saved; model reported real success |
| Trusted approval card reject + no side effect | PASS | 39-approval-reject.png; approval rejected; DB contains no rejected marker |
| Browser open/observe/click/text on local fixture | PASS after fix | 23-browser-fixed-first-open.png; click result `点击成功 42` in one turn on fresh app after pane fix |
| Browser open second page / html / close | PASS | 36-browser-html-close.png; HTML contained `ANVI_PAGE_TWO`, close returned closed=true |
| Persistent plan get/update | PASS | 09-plan.png, 30-plan-task-goal-update.png; `plan.json` has 3 steps |
| Task list + goal create/update | PASS | 11-goal.png, 30-plan-task-goal-update.png; goal steps updated to 2/3 |
| ask_user card + choose option | PASS | 10-ask-user.png, 10c-ask-user-chosen.png; choice B sent as user message, pending cleared, assistant acknowledged |
| pending create/clear (anvil_pending_*) | PASS | 35-pending-meeting.png; pending list empty after clear |
| Official pi-subagents sync (`async:false`) | PASS after fix | 24-sync-subagent-fixed.png; reply `ANVI_SYNC_FIXED_OK`; task status completed |
| Official pi-subagents async (`async:true`) + idle host wake | PASS after fix | 13/25-async-subagent-fixed-wake.png; immediate `已安排`; later automatic assistant reply `ANVI_ASYNC_FIXED_OK`; task completed without new user send |
| Subagent sidebar projection (Task 5 UI) | PASS | 29-subagents-sidebar.png; sidebar 子代理 shows completed sync/async Pi tasks and counts |
| Schedule save via approval, overview/list, delete | PASS | 16/16b-schedule-saved.png, 33-cleanup.png; DB schedule created then deleted |
| Connector save/probe/call read tool/toggle/delete | PASS | 17-connector.png, 17b-connector-call.png, 33-cleanup.png; HTTP 200 ping marker `ANVI_CONNECTOR_PING_OK`, deleted cleanly |
| MCP add/probe/list/remove (local stdio fixture) | PASS | 18-mcp.png, 33-cleanup.png; connected, 1 tool `echo`, removed |
| Skill create/list/detail/remove | PASS | 19-skill.png, 33-cleanup.png; valid skill, removed |
| Library import/overview/export | PASS | 31-library.png; file imported and exported to exports dir |
| Bot save/list/get/delete | PASS | 32-bot.png; created/deleted `Anvi验收Bot`, default agent preserved |
| Channel save(disabled fake)/list/peers/toggle(false)/delete | PASS | 34-channel.png; disabled DingTalk test channel only, no enable/send |
| Ordinary chat regression | PASS | 20/21/21b ordinary chat page + `ORDINARY_CHAT_OK`; session idle in ledger |
| Session list/search/detail/rename/pin/archive/unarchive/fork/delete | PASS | 22-session-actions.png, 41-session-actions.png; original session retained pinned, fork deleted |
| Stop/abort + follow-up turn | PASS | 37/37b; stopped `sleep 25` quietly, next chat replied `STOP_FOLLOWUP_OK`, no stale turn |
| Steering while running | PASS | 38-steer.png; user follow-up during `sleep 12` produced `STEER_OK` |
| Meeting capabilities/start/stop/list/delete (mic) | PASS for recording lifecycle; transcription FAIL/BLOCKED | 35/40; recording created/stopped audio ready/list/delete; log: TinyASR language pack not installed so live transcription model unavailable |
| Restart persistence | PASS | 15-restart.png; timeline/plan/goals/approval history persisted; fixed-build relaunch retained data |
| External channel send (DingTalk) | NOT_RUN / BLOCKED | requires real DingTalk credentials/service; no real account used |
| Browser login credential card flow | NOT_RUN | not re-run in this pass; covered by existing runtime tests/prior acceptance |

## Bugs found during human-like desktop testing and fixed (Task 7)

1. **Approval wait >5 min broke host bridge client**: `anvil-host/index.js` used Node `fetch` (undici default ~5 min headers timeout). After a slow approval, tool returned "Anvil host bridge request failed", model retried (second approval card), then the first approved write executed while model reported failure (memory row in DB contradicted reply). Fixed by replacing `fetch` with `node:http` request + explicit content-length and no default timeout, preserving AbortSignal and 4 MiB response cap. Verified by JS harness (normal/abort/oversize) and quick approve/reject desktop flows; full >5min wait not replayed live.
2. **Idle async subagent wake not projected**: Pi completed async child and generated assistant completion reply in session JSONL, but host only read transport during active `run_turn`, so UI/state never showed it until another user turn. Fixed with worker idle polling/spontaneous turn + custom completion message task settlement. Verified live: auto reply without new send and task became completed.
3. **Sync subagent task stuck `running`**: async heuristic treated `details.runId` as async even for sync `mode:"single"`. Fixed to require async markers (`asyncId`/`asyncDir`/`mode:"async"`/`async:true`). Verified live: sync task completed.
4. **First `browser.open` then observe/act/text race**: with browser pane closed, immediate follow-up calls returned panel-not-ready; next turn worked. Fixed with bounded 2 s retry on `Unavailable` for real host app only; verified live first turn open+observe+click+text PASS.

## Automated regression after fixes

- `env -u PI_CODING_AGENT_DIR cargo test --locked -p anvil --lib superbot::` -> **550 passed; 0 failed; 17 ignored** (Task 7 report)
- `cargo test --locked -p anvil --lib anvi::` -> **56 passed; 0 failed** (Task 7 report)
- `superbot::pi_runtime::tests` 3 passed, `superbot::pi_native_tests` 29 passed, `superbot::pi_transport::tests` 5 passed, `anvi::tool_backend::tests` 2 passed, `anvi::runtime_tests` 22 passed.
- Node 24 `--check` + JS host-client harness passed.

## Honest gaps / limitations

- This was a developer debug build, not a rebuilt NSIS release; no installer/update check in this pass.
- Meeting audio recording/start/stop/list/delete worked, but transcript generation is unavailable because the TinyASR language pack is not installed in this isolated test app (`model_missing`); therefore transcription/transcript-dependent meeting abilities are BLOCKED.
- External channel send, real DingTalk connectivity, real MCP OAuth/accounts, real login credential cards and external browser sites are NOT_RUN/BLOCKED because no real accounts/services were used; local fixture server/connector/MCP were used for deterministic coverage.
- Some secondary app-action variants (`connector.import_openapi`, `skill.save_file/import`, `mcp.test`, `session.compact/set_model`, `schedule.run_now`, `channel.send`) were not individually exercised in the desktop UI pass; they share the same bridge/approval path covered above and existing Rust tests remain green.
- Two old pre-fix subagent tasks show failed/interrupted by restart in the isolated data; new fixed sync/async tasks are completed.
