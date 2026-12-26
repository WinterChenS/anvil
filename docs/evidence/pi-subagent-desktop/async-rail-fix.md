# PI-SUBAGENT-06 异步原生 rail 误封口/重复行修复（2026-12-26）

分支 `feature/pi-subagents`（基线 `5440e55`，含 `3431bf0`）· 本记录对应提交 `[PI-SUBAGENT-06] Fix async native rail sealing/duplication`（紧随 `5440e55` 之后的独立提交）· macOS arm64 本机单测/前端测试 · **本次未启动真实桌面、未触碰外部 Pi/用户环境、未改默认 `legacy` 或翻转 `native_execution_enabled()`（仍 `false`）、未合并/推送/tag。**

## 1 · 根因

`docs/evidence/pi-subagent-desktop/acceptance.md` §4.2/§5.2 记录的真实桌面缺陷由三处叠加造成：

1. **父 turn 结束时误封口**：`SessionService::send` 在父 turn 结束后调用 `Store::seal_open_subagents(Some(run_id), "the run ended before the agent reported back")`，把所有最后状态非终态的 `sub_agent` 观察一律追加 `interrupted` + 错误文本。真实 `pi-subagents 0.91` 异步运行在父 turn 结束时仍 `running`（分离 runner 负责后续完成/通知），却被注入伪造的 `interrupted`/错误文本。
2. **一次异步运行出现两个 rail/实时身份**：`tool_execution_start` 发射 started 行 `agentId=call_id#0`（有 `name`/`task`）；`tool_execution_end` 的异步收据发射 `agentId=runId`（UUID，无 `name`，`asyncReceipt=true`、`runId/toolCallId/asyncDir`）。`rail.rs::collect_subagents` 与 `useChatSession::buildTurnParts` 只按 `agentId` 归并，于是形成一行 `scout` + 一行匿名 `子 Bot`/`Sub-bot`；后续 `subagent-notify`（`agentId=runId`，可能在后续唤醒 turn）还会再开新行。
3. **`modeSource` 标签缺口**：新形状前景回执的 `modeSource=foreground_receipt`（`subagents::normalize_tool_outcome` 对非 legacy `tool_execution_end` 设置）未在 `SubAgents.tsx::KNOWN_SOURCES` 与 zh/en i18n catalogue 中映射，抽屉显示 `未知来源 (foreground_receipt)`。

## 2 · 修复（最小改动）

- `crates/anvil-session/src/store.rs::seal_open_subagents`：
  - 仍按 `(session, ledger run, agentId)` 取最后状态，但对**异步拥有的行**不再追加 `interrupted` 封口观察。异步拥有由观察自带的稳定标记判定：`mode == "async"`、`asyncReceipt == true` 或 `notification == true`。
  - 同一 `session`/`run` 内按观察携带的 `toolCallId` / `runId` / `asyncId` / `asyncDir` 做链接传播：若 started 行（可能 `mode=unspecified`，因请求省略 `async`）与异步收据共享工具调用 id，则 started 行同属该异步运行，也不封口。
  - legacy/sync 行（无这些异步字段，例如 `recovery_closes_the_child_agents_of_an_interrupted_run` 中只有 `agentId/status/phase` 的观察）继续在 turn 结束或进程恢复时封为 `interrupted` 并保留原因；已终态 `completed|failed|interrupted` 仍跳过。未改调用方或其他 API。
- `crates/anvil-session/src/rail.rs::collect_subagents` + 新 `async_alias_position`：
  - 仅对 `asyncReceipt == true` / `notification == true` 的异步观察做身份别名归并：先按 payload `runId`（`native_run_id` 或行 `id`）唯一匹配，再按 `toolCallId` 唯一匹配；合并进已存在的启动行（`call_id#0` 保持规范 `id`，保留 `name/task/turn/run_id`），并登记该 `(run_id, agentId)` 索引键，重复/跨 turn 通知幂等。
  - 同一 `toolCallId` 下已存在多个已宣布 child（parallel/chain）时不猜测归属：不折叠这些各有名字的 child 行；无唯一候选时维持原行为（独立行）。legacy 行、已终态/封口行不受影响。
- `crates/anvil-session/src/service.rs`：无生产逻辑改动（`seal_open_subagents` 调用点不变）；新增端到端测试（见 §3）。
- 前端：
  - `frontend/src/pages/chat/SubAgents.tsx`：`KNOWN_SOURCES` 增加 `foreground_receipt`；`mergeSubAgents` 在 live 行 `id` 未命中时，若 `nativeRunId` 与已合并行（含 rail 行）相同则并入该行并登记 live `id`，避免迟到的通知再生成匿名重复行。
  - `frontend/src/chat/useChatSession.ts`：`buildTurnParts` 对 `sub_agent` 事件先按精确 `agentId` 查找，再对 `asyncReceipt`/`notification` 观察按相同别名规则（`runId`→已有 `nativeRunId`，或唯一 `toolCallId`→已有 child）归并到同一 live agent part；重复收据/通知幂等；parallel/chain child 保持独立。
  - `frontend/src/i18n/catalogue.ts`：zh-CN `chat.subagent.source.foreground_receipt = "前景回执"`，en-US = `"Foreground receipt"`。未知来源回退仍保持 `未知来源 (raw)` / `Unknown source (raw)`（未改）。
- adapter `adapters/pi.rs`、`native_lifecycle.rs` 与 `src-tauri` 未改动；门禁/默认值未改。

## 3 · 失败前基线（RED，先写测试）

日志目录：`.tmp/fix-async-rail/`（忽略目录，仅含测试输出/计数，无凭据、任务正文、输出或 thinking）。

| 命令（`CARGO_TARGET_DIR=/Volumes/work/anvil-target-pi`，`--locked --offline`） | 退出码 | 结果 / 日志 |
|---|---|---|
| `cargo test -p anvil-session --lib subagent_seal_tests` | 101 | 1 failed / 1 passed：`only the legacy foreground child is sealed` 断言 `left: 5 right: 1`（`red-store.log`） |
| `cargo test -p anvil-session --lib rail::tests` | 101 | 1 failed / 14 passed：`async_receipt_and_late_notify_fold_into_the_launched_child_row` 得到 **4 行**（启动行 + 匿名收据行 + 两条 notify 行）而非 1 行（`red-rail.log`） |
| `cargo test -p anvil-session --lib service::tests::an_async` | 101 | 1 failed：`parent turn end must not invent an interrupted observation`（`red-service.log`）；legacy 封口 guard 测试当时即通过（`guard-service-legacy.log`） |
| `frontend: vitest run src/pages/chat/__tests__/subagentNative.test.tsx src/pages/chat/__tests__/subagent.test.tsx --maxWorkers=4` | 1 | 3 failed / 42 passed（45）：`foreground_receipt` 显示 `未知来源 (foreground_receipt)`；live async receipt 得到 2 个 agent part；`mergeSubAgents` 得到 2 行而非 1（`red-frontend.log`）。未知来源诚实回退测试此时已通过 |

## 4 · 修复后验证（GREEN）与命令/退出码

| 命令 | 退出码 | 结果 / 日志 |
|---|---|---|
| `cargo test -p anvil-session --lib adapters::pi` | 0 | **48 passed, 0 failed**（297 filtered；未改适配器，保证无回退）`final_adapters_pi.log` |
| `cargo test -p anvil-session --lib subagents` | 0 | **39 passed, 0 failed**（306 filtered；含 `native_subagents`）`final_subagents.log` |
| `cargo test -p anvil-session --lib native_lifecycle` | 0 | **28 passed, 0 failed**（317 filtered）`final_native_lifecycle.log` |
| `cargo test -p anvil-session --lib rail` | 0 | **15 passed, 0 failed**（330 filtered；+3 新测试）`final_rail.log` |
| `cargo test -p anvil-session --lib subagent_seal_tests` | 0 | **2 passed, 0 failed**（343 filtered）`final_store_seal.log` |
| `cargo test -p anvil-session --lib service::tests::an_async` / `a_foreground_child` | 0 | 各 **1 passed, 0 failed**（344 filtered）`final_service_async.log` / `final_service_foreground.log` |
| `cargo test -p anvil-session --lib` | 0 | **345 passed, 0 failed**（0 ignored；含全部上述新测试）`final_session_lib.log` |
| `cargo check --locked --offline --workspace` | 0 | 通过（dev 编译；仅既有 warning）`cargo_check_workspace.log` |
| `frontend: ./node_modules/.bin/tsc -b` | 0 | 通过 `tsc.log` |
| `frontend: ./node_modules/.bin/vitest run --maxWorkers=4` | 0 | **130 files passed (130)，1197 tests passed (1197)**；基线 130 files / 1192 tests，本次 +5 新测试，无删除/放宽（`vitest_full.log`） |
| `frontend: ./node_modules/.bin/vite build` | 0 | 通过（dist 生成）`vite_build.log` |
| `git diff --check` | 0 | 无空白/冲突错误 |

## 5 · 新增/更新测试（无删除、无放宽）

后端（全部在既有测试模块内新增）：

- `crates/anvil-session/src/store.rs` `subagent_seal_tests::async_children_are_not_sealed_at_turn_end_while_legacy_children_still_are`：显式 `mode=async` 启动/收据、`mode=unspecified` 启动但与异步收据共享 `toolCallId` 的隐式启动均不被 turn-end 或 `recover` 全域扫描封口；同一 run 中未报告结束的 foreground child 仍被封为 `interrupted` 且带原因。`a_completed_or_failed_observation_is_left_alone`：已终态观察保持不动。
- `crates/anvil-session/src/rail.rs` `tests::async_receipt_and_late_notify_fold_into_the_launched_child_row`：parent turn 的 started + 异步收据 + 跨 turn 的 `subagent-notify`（重复一次）折叠为 1 行 `call_1#0`（`name=scout`、`task`、`status=completed`、无 `error`、`native_run_id`/`tool_call_id`/`mode=async`/`mode_source`/`async_receipt`/`notification`，`turn=1`、`run_id` 为启动 turn）。`parallel_children_keep_their_own_rows_under_async_receipts`：共享 `toolCallId` 的两个已宣布 child 保持各自名称/行，不合并。`a_sealed_foreground_child_keeps_its_interrupted_reason`：legacy 封口行仍显示 `interrupted` 与原因，不伪造 mode。
- `crates/anvil-session/src/service.rs` `tests::an_async_native_child_is_not_sealed_when_its_parent_turn_ends`：经 `SessionService::send` 走真实 turn-end 封口流程——断言事件流无 `interrupted` 观察、rail 为 1 行且 `running`/无错误/`native_run_id`/`async_receipt`；随后在唤醒 run 追加两次相同 `subagent-notify`，断言仍 1 行、`completed`、无错误、`mode_source=subagent_notify`、`notification=true`、`turn=1`。`tests::a_foreground_child_without_a_report_is_still_sealed_at_turn_end`：无报告 foreground child 在 turn 结束仍 `interrupted` + `the run ended before the agent reported back`。

前端：

- `frontend/src/pages/chat/__tests__/subagentNative.test.tsx`：`labels the real foreground receipt mode source in both languages`（zh `前景回执`/en `Foreground receipt`，无 `未知来源 (foreground_receipt)`）；`keeps the unknown source fallback honest for a source the UI does not know`（zh `未知来源 (future_mode_source)`/en `Unknown source (future_mode_source)`）；`folds a late async notify into the launched row instead of adding an anonymous one`（`mergeSubAgents` 将 live `run-1` 通知行并入 rail `call_1#0`，重复通知仍 1 行、`turn`/`name`/`task` 保留、状态 `completed`、`modeSource` 更新）。
- `frontend/src/pages/chat/__tests__/subagent.test.tsx`：`folds an async receipt into the launched child card instead of an anonymous row`（`buildTurnParts`：started + 重复异步收据 → 1 个 agent part `call_1#0`，带 `nativeRunId/toolCallId/asyncReceipt`）；`keeps parallel children apart when an async receipt shares their tool call`（两个已宣布 child 保持独立名称/行）。

## 6 · 残余风险与未测项

- **本次未复跑真实桌面**：遵循本次红线（不启动 `agent-desktop`，避免与可能运行中的其它 GUI 会话冲突）；本 Task 是提交代码/单测/前端测试修复证据。真实桌面复验（用临时 gate-open 测试构建跑 `ASYNC_ONE` 确认面板仅 1 行、无 `the run ended before the agent reported back`、同步 `foreground_receipt` 显示前景回执）仍 **NOT_RUN**，建议在用户允许的桌面窗口期由后续验收补跑。
- **未跑真实 bundled Pi/pi-subagents 进程**（本机 `.tmp` 既有 bundle 未用于本次真实进程用例；`--lib` 内含 07 高级能力/真实进程以外的既有测试全部通过）。真实异步通知到达与跨 turn 合并由 store/rail/service 模拟 RPC 事件与前端测试覆盖。
- **异步行不再被进程恢复扫封**：`Store::seal_open_subagents(None)`（`recover`）同样跳过异步行；若异步 runner 在应用关闭期间静默死亡且无通知/宿主绑定，旧式无 binding 的异步行会保持 `running` 而非伪造 `interrupted`。native 模式下宿主重启对账会把 binding 标为 `interrupted` 并覆盖显示；默认 `legacy` 模式不会产生新异步事件。建议 09 全回归时观察此语义。
- **composite async（parallel/chain/workflow）**：同一 `toolCallId` 有多个 child 时收据行不猜测归属，不折叠已命名 child；异步 composite 绑定当前仍被 04 原生策略拒绝（不在本次缺陷范围）。
- **旧 ledger 历史不回写**：修复前已写入的 `interrupted` 封口观察保持为历史，不删除/迁移旧事件；新运行不再产生伪造封口。宿主 binding 的终态仍由 UI `effectiveView` 覆盖 rail 状态（既有设计），未把 binding 状态另写入 rail 事件。
- **未测平台/范围**：Windows 10 22H2/19045、Linux、macOS x64、真实模型/凭据 NOT_RUN；PI-SUBAGENT-08 待用户决定。生产 `native_execution_enabled()` 仍 `false`，默认 `legacy` 不变；未合并/推送/tag。
