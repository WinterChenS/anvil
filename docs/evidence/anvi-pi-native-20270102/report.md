# Anvi Pi-native migration — implementation and verification report

- Date: 2027-01-02
- Plan: `docs/superpowers/plans/2027-01-02-anvi-pi-native-plan.md`
- Design: `docs/superpowers/specs/2027-01-02-anvi-pi-native-design.md`
- Implementation subagents: `anvi-pi-implementer` (model `magpie/auto/deepseek-v4.1-flash`), reviews by `anvi-pi-reviewer`.

## Result

| Task | Status | Key evidence |
|---|---|---|
| 1 Host extension asset | PASS (review clean) | `src-tauri/assets/anvil-host/index.js` registers 17 bridge tools; `pi_native_tests` 24 passed after cross-task `/tool` path fix |
| 2 Host bridge + validated execution | PASS (review clean) | `host_bridge.rs` loopback HTTP/auth/bounds; maps to existing tool/policy/approval/audit pipeline; 7 bridge tests |
| 3 Persistent Pi RPC transport | PASS (review clean) | lazy `pi --mode rpc --session-id anvi-main`; full Pi flags/extensions; LF-only framing; bounded shutdown; 5 transport tests |
| 4 Native turn integration + wiring | PASS (review clean after fix round 1) | `pi_runtime.rs` event projection; production `host::start` uses `Superbot::new_native` + host bridge; plain text works, no JSON envelope parser; 23 native tests |
| 5 Pi subagent sidebar projection | PASS (review clean) | `AnviPanels`/`SuperbotSidebar` merge `snapshot.tasks` kind=subagent; new test 3 passed, focused set 62 passed, `tsc` exit 0 |
| 6 Verification | PASS (real Pi smoke) | below |

## Final checks actually run

1. `/d/anvil-anvi-sync.sh` then from `/d/anvil-anvi-build` with isolated test env:
   `env -u PI_CODING_AGENT_DIR cargo test --locked -p anvil --lib superbot::`
   - **OUTCOME: 545 passed; 0 failed; 17 ignored; exit 0**
   - Includes legacy `superbot::` tests, Task 1–4 native tests, 17 ignored real-model legacy tests.
2. `"/d/Program Files/nodejs/node.exe" --check src-tauri/assets/anvil-host/index.js`
   - **exit 0**
3. Task 5 frontend (from `/d/anvil-anvi-build/frontend`, Node 24):
   - `piSubagents.test.tsx`: 3 passed; focused trio (`piSubagents`, `sidebar`, `anviTrustedUi`): 62 passed; `tsc -b --pretty false`: exit 0.
   - Known pre-existing wall-clock flake: `superbot.test.tsx` approvals countdown (passes in isolation; unrelated).
4. Real Pi 1.11 RPC smoke in isolated `D:\anvil-anvi-smoke` (deleted after evidence copy):
   - Bundle: `D:/anvil-package-verify/runtime/pi` (manifest piVersion 1.11.0, subagentsVersion 0.91.0, node 24.16.0).
   - Model: local magpie endpoint `http://127.0.0.1:3425/v1`, model `magpie/auto/deepseek-v4.1-flash`; isolated `models.json` with dummy key; no user `~/.anvil`/`~/.pi` data read or changed.
   - Launched same RPC shape as production: `--mode rpc --session-id anvi-main --session-dir ... --no-approve --exclude-tools ask_question --append-system-prompt ... --extension <pi-subagents/bundle/index.js> --extension <anvil-host/index.js>` with loopback fake host bridge.
   - Results (see `real-pi-rpc-smoke.json`, no raw model text stored):
     - plain text "你好" turn: settled=true, error=null, assistant_text_len=16, no tool call, no JSON error.
     - `anvil_app_capabilities` turn: tool_execution_start/end `anvil_app_capabilities`, isError=false, result_len=141, bridge received 1 authenticated `/tool` request with tool `anvil_app_capabilities`; final assistant_text_len=68; settled=true.
     - `subagent_agents` turn: official `pi-subagents` tool discovered and returned isError=false (result_len=3140); settled=true.
     - `subagent` sync turn (agent=scout, async=false): official tool executed and returned isError=false (result_len=1563); settled=true.
     - Pi process exit code 0; stderr empty.
   - Cross-task issue caught and fixed during smoke: host extension posted to bare base URL while Rust server required `POST /tool`; fixed extension endpoint join and added Rust asset assertion, then re-ran smoke successfully.

## Known limitations / not run

- Real desktop GUI acceptance (`agent-desktop`), NSIS rebuild/install, and real browser credential-card flows were **NOT_RUN** in this session; the change is verified by Rust tests, frontend component tests/tsc, and real Pi RPC smoke.
- Legacy JSON-envelope `Superbot::new`/`agent_loop` code remains for existing tests/rollback; production `host::start` uses `new_native` and does not build/send the old ~10k prompt or JSON envelope.
- Pi extension interactive dialogs (`confirm/select/input/editor`) are answered fail-closed `cancelled:true`; Anvi host tools use trusted approval cards instead.
- Official Pi async subagent long-running completion/wake in the persistent RPC session was not re-run in this smoke (sync `subagent` and `subagent_agents` passed; prior official plugin async acceptance evidence remains separate).
