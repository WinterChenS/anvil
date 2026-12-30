# ANVI-AGENT-WAKE-01 — 宿主侧 Anvi 子代理观察者/完成失败唤醒 + 右侧栏实时刷新与全面排查

日期：2026-12-30
工作树：`/Volumes/work/anvil-wt/anvi-agent-wake`，分支 `feature/anvi-agent-wake`，base `f9a7052`。
未合并/推送/打标签/安装；未触碰真实 app、真实 PID、`~/.anvil`、`~/.pi`、账号或凭证；未新增依赖；未全局运行 `cargo fmt`。

## 用户反馈与根因

1. 「还有就是子代理明明都失败退出了，超级bot没有任何的回应，按照pi-agent的逻辑，subagent结束主agent肯定是能感知到的」
2. 「然后就是右侧栏的子代理里面好像不是实时更新的」
3. 「顺便全面排查一下右侧栏的所有功能是否都有对应的逻辑并且有效」

根因（已核对代码）：

- Anvi 子代理中枢（`superbot/agents.rs` + `agent_service.rs`）用异步 native run 派发（owner session `superbot:anvi`），但宿主没有后台线程 tick 它们：`session.rs::native_lifecycle_tick` 明确跳过所有 `superbot:` owner binding，Anvi hub 自己也没有观察循环。只有模型主动调用 `agent.wait` 时才会 `AgentService::tick` / `tick_anvi`。模型回复“已安排”结束回合后，没有代码再观察运行：`agents.json` 长期停留在 `running`，native binding/status 未推进，工作区事件与右侧栏子代理页不更新，子代理完成/失败时也没有宿主事件唤醒主模型生成真实回复。
- 右侧栏 `useAnviUi` 只在挂载、`anvil://anvi-changed`、`SuperbotPage` 的 `refresh()` 时读 `anvi_ui_snapshot`；没有后台 tick 就没有事件，也没有活动期间轮询，所以子代理进度/终态不会实时刷新。
- 右侧栏 8 个页签（goals / schedules / approvals / persona / memory / workspace / agents / audit）逐个核对后，除上述实时性缺口外，没有发现死按钮或未接线控件；`agents` 页签仍是只读展示（见下方审计表与限制）。

## 实现

### A. 宿主侧 Anvi 子代理观察者 + 完成/失败唤醒（Rust）

1. **`Superbot::tick_agents(now)` / `agents::poll_active`（`agents.rs`）**
   - 关闭/禁用（`shutdown` 或 `config.enabled=false`）时直接返回，不 tick、不唤醒。
   - 只在已有 agent runtime 内收集 `starting`/`running` 且带 `run_id` 的记录；没有 runtime/没有活动记录时立即返回，**绝不创建 Anvi 工作区**（新鲜安装轮询保持无副作用）。
   - 在协调器锁与 agent 锁之外调用注入的 `AgentService::tick(agent_id, run_id)`，不阻塞 UI 命令。
   - `tick` 返回错误时只记录有界脱敏日志（`superbot: agent observer tick failed for ...`），不伪造终态，记录保持活动，下一轮继续观察。
   - 非终态成功 tick 表示 native binding/进度可能已推进：只发 `anvil://anvi-changed` 失效事件（不写 `state.json`/`agents.json`），供右侧栏刷新实时进度。
2. **终态只转换一次**
   - `apply_terminal_tick` 改为返回 `Option<AgentRecord>`，只有从活动态真正转换到终态的那一次才返回记录；`agent.wait` 与后台观察者共用同一转换逻辑，并在 `task_status` 事件里分别记录来源 `agent.wait` / `agent.observe`。
   - completed 存有界脱敏结果；failed/interrupted/stopped 存有界脱敏错误；持久化 `agents.json`，追加 `task_status` 事件和终态 `agent_message`（reply）事件，并写入共享 MessageBus（沿用既有 helper）。
3. **完成/失败/中断唤醒主模型**
   - 仅 `completed` / `failed` / `interrupted` 唤醒；`stopped`（用户/宿主停止）不唤醒。
   - 通过既有 `Superbot::queue_host_event` 入队有界、脱敏的宿主事件并唤醒 worker，由真实模型生成用户可见回复（宿主不伪造助手文本）。事件按行携带：子代理角色 + 原生角色、目标摘要、终态、真实结果或失败原因，以及如实回复/不重复派发的指令。例：
     - completed：`【宿主事件】子代理（researcher，原生角色 scout）已完成任务：{goal}` / `真实结果：{result}` / `请根据真实结果用自然语言简短告诉用户；不要编造未返回内容，也不要重复派发。`
     - failed/interrupted：`【宿主事件】子代理（…）未能完成任务：{goal}` / `失败原因：{error}` / `请如实简短告诉用户失败原因和可行下一步；不要声称成功，也不要重复派发相同任务。`
   - 使用换行分隔动态字段与指令，避免 `queue_host_event` 的二次脱敏在遇到 `token=***` 等 `key=value` 词时把同一行后续文本（失败原因/指令）吞掉。
   - 每个终态 run 最多一次唤醒：记录已终态时 `apply_terminal_tick` 返回 `None`，后续观察者/`agent.wait` 都不会再产生宿主事件；`agent.wait` 已先转换终态后，观察者不 tick 也不唤醒；观察者先转换后，`agent.wait` 仍返回终态记录/结果，但不会再次 tick 或唤醒。
   - 并发保护：`agent.wait` 在轮询期间把正在等待的 agent id 登记到 `Superbot::agent_waits`（RAII guard 保证错误/退出时清理）；观察者仍记录并发到达的终态，但把唤醒留给当前 `agent.wait` 已返回给模型的结果，避免同一终态在同一回合既走 wait 结果又触发额外宿主事件回合。
4. **宿主后台线程（`host.rs::start`）**
   - 新增独立线程 `anvil-superbot-agent-observer`，每 750ms 调一次 `superbot.tick_agents(now)`；无活动 run 时只是一次锁检查，不触碰工作区/Pi。
   - `SuperbotState::shutdown` 通过独立 stop condvar 唤醒并 2s 有界 join，随后再 `superbot.shutdown()`；不会重复启动线程，退出有界。
   - `HostBackend::emit_anvi_changed` 发 `anvil://anvi-changed`（`{sessionId:"default",kind:"agents"}`）；`Backend` trait 新增默认空实现，既有测试 backend 无需改动。
5. **提示词**
   - `TASK_PROMPT_GUIDANCE` 与 `pi::SYSTEM_PROMPT` 的异步子代理规则补充：子代理完成或失败时宿主会以【宿主事件】唤醒主模型，必须按真实结果或失败原因如实简短回复用户，不编造未返回内容、不声称成功、不重复派发同一任务。`prompt_tests.rs` 的小提示词上界从 `< 6_100` 调整为 `< 6_200` 并记录原因（新增必需规则约 30 字）。

### B. 右侧栏实时刷新

- `useAnviUi`：当 `snapshot.subagents` 中存在活动子代理（`starting`/`running`/`pending`，且未被终态 persisted/native 状态覆盖）时，每 `ACTIVE_SUBAGENT_POLL_MS = 1200ms` 轮询 `anvi_ui_snapshot`；全部进入终态、无活动子代理或卸载时清除 interval。
- 轮询使用 `inFlightRef` 跳过在途请求，避免重叠读；事件/手动刷新仍可并发进入既有 `seq/appliedSeq` 防旧响应覆盖逻辑。失败保留最后一次成功快照并继续保留错误状态，后续成功轮询清除错误。
- `anviSubagentStatus/anviSubagentActive/anviSubagentActiveCount` 从 `AnviPanels.tsx` 移到 `anviClient.ts` 并从 `AnviPanels` 重新导出，保持现有调用方与测试不变，供 hook 复用同一套“终态优先”判定。
- 宿主观察者在活动 tick 和终态转换时发 `anvil://anvi-changed`，`useAnviUi` 订阅后立即刷新；`SuperbotPage` 的 `anvil://superbot-changed` 刷新路径继续调用 `anviRefresh()`（既有测试已覆盖）。右侧栏 `agents` 页签可实时看到进度、终态失败/结果与活动数量徽标，无需手动刷新；自动打开逻辑仍按新活动 agent id 只触发一次，不重复打开。

### C. 右侧栏全面审计表

| 页签 | 控件/数据源 | 真实宿主命令/事件 | 状态 | 说明 |
|---|---|---|---|---|
| goals | 目标列表、进度条、步骤切换、暂停/继续、完成、删除 | `superbot_snapshot.goals`；`superbot_command` 的 `goal_update` / `goal_delete`；命令返回新快照 | 有效 | 每个按钮都有真实命令与错误/在途禁用；步骤切换发送完整 steps 数组；终态只允许删除。 |
| schedules | 启用任务列表、下次运行时间、加载/错误/空态、重试、查看全部 | `schedule_overview {utcOffsetMinutes}`；`anvil://schedules-changed`；`superbot-changed` + `revision` + taskSignature 触发重读；`/schedules` 路由 | 有效 | 只读摘要；禁用的计划不列出但“查看全部”可进入完整管理页；失败可重试。 |
| approvals | 批准历史（批准/拒绝/过期）、标题/预览/时间、超出数量、空态 | `superbot_snapshot.approvalHistory`；决策仍由主时间线真实审批卡上的 `superbot_command decide` 完成 | 有效（只读历史） | 待处理审批的实体卡片在主时间线；右侧栏 audit 页签的“查看审批记录（待处理 N）”显示待处理数量并切到本页签。 |
| persona | 状态/主动跟进/空闲/连接/浏览器模式、Pi 运行时、默认模型、能力计数、重试、模型设置/运行时设置链接 | `superbot_snapshot`；`pi_runtime_status`；`catalog_snapshot`；`/settings#models`、`/settings#runtime` | 有效（只读） | 无伪造编辑控件；错误时显示重试；链接为真实设置路由。 |
| memory | 开关展示、计数、列表、行内编辑（文本/kind）、删除、会话提升、错误、管理链接 | `memory_overview`；`memory_update`；`memory_delete`；`memory_save`（提升）+ `memory_delete`；每次返回完整 overview；`/settings#memory` | 有效 | 失败保留真实状态并显示脱敏错误；在途禁用；提升先保存再删除，删除失败保留已保存状态。 |
| workspace | 工作区头、计划/进度/步骤、文件列表、文件读取/编辑/保存、截断提示、技能、浏览器只读状态与打开浏览器面板、刷新/错误/重试 | `anvi_ui_snapshot`；`anvi_ui_command` 的 `workspace.read` / `workspace.write`；打开浏览器复用现有 `SuperbotPage` 浏览器面板 | 有效 | 截断预览禁止保存；保存失败保留草稿并显示静态错误；不触碰 `active_tab`。 |
| agents | 子代理列表、状态徽标、角色/原生角色/模型/更新时间、实时进度、结果/错误、过程事件、活动数量徽标、刷新、空态/不可用/错误重试 | `anvi_ui_snapshot.subagents`（`agents.json` + native lifecycle 合并）+ `events`；`anvil://anvi-changed` + 活动轮询；本任务新增宿主观察者写入终态/事件并唤醒 | 有效（只读展示；本任务修复实时性/唤醒） | 无停止按钮：可信 UI 目前没有 `agent.stop` 命令，停止仍由主模型 `agent.stop` 工具完成（见限制）；audit 页签的全局“停止当前任务”走既有 `superbot_command stop`（主 Agent/legacy 任务与工具循环取消，不取消 Anvi native run）。 |
| audit | 协作事件（最新优先、不可信标记、详情展开）、supervisor actions、审计条目（工具/风险/决策/授权/摘要）、跳过行数、截断提示、刷新、继续、停止、查看审批记录（待处理数） | `anvi_ui_snapshot` 的 `events`/`audit`/`supervisorActions`；`superbot_command send`（继续）；`superbot_command stop`（停止）；切到 approvals 页签 | 有效 | 错误显示在面板内；禁用时继续/停止按钮禁用；事件/审计仅纯文本渲染，不注入 HTML。 |

审计结论：8 个页签的数据读取、刷新、错误态与按钮接线均对应真实宿主命令；未发现死按钮。实际缺口是子代理实时性/完成失败唤醒（本任务修复）与 `agents` 页签没有停止控件（如实记录为只读限制）。

## 测试与结果

新增/更新测试（全部脚本化 fake，无真实 Pi/模型/桌面/账号/用户数据）：

- Rust `agent_loop_tests.rs`：
  - `agent_observer_tick_without_runtime_creates_nothing_and_does_not_emit`：无 runtime 时观察者不创建 Anvi 工作区、不发事件。
  - `agent_observer_wakes_main_model_when_subagent_fails_and_never_duplicates`：spawn running → 观察者 tick 终态 failed → 记录/`agents.json`/`task_status`(source `agent.observe`)/`agent_message`/共享总线落盘，宿主事件入队并唤醒模型生成真实回复，goal secret 脱敏，`build_ui_snapshot` 显示 failed/error，二次 tick 不重复 tick/事件/唤醒。
  - `agent_observer_wakes_main_model_with_real_completed_result`：completed 路径带真实结果摘要，模型生成回复，snapshot 显示 completed/resultSummary。
  - `agent_observer_wakes_on_interrupted_terminal_state`：interrupted 也唤醒并如实报告。
  - `agent_wait_terminal_before_observer_never_duplicates_wake`：`agent.wait` 先观察终态后，观察者不再 tick/唤醒。
  - `agent_wait_after_observer_terminal_returns_result_without_second_tick_or_wake`：观察者先处理终态后，唤醒回合里的 `agent.wait` 仍返回终态结果，不再次 tick/唤醒。
  - `agent_observer_leaves_terminal_wake_to_an_active_wait`：在途 wait 已登记时，观察者记录终态但不重复唤醒。
  - `agent_observer_tick_error_keeps_record_active_and_never_wakes`：tick 错误只记有界日志，记录保持 `running`，不伪造终态/不唤醒。
  - `agent_observer_never_wakes_stopped_disabled_or_shutdown_runs`：禁用/停止/shutdown 后不 tick/不唤醒；`stopped` 终态只记录。
  - `agent_observer_terminal_frees_concurrency_slot_for_next_spawn`：观察者终态释放并发槽（2），唤醒回合可再 spawn 第三个。
- Rust `prompt_tests.rs`：异步子代理规则新增宿主事件唤醒/如实回复/不重复派发短语断言（`TASK_PROMPT_GUIDANCE` 与 `SYSTEM_PROMPT`）；小提示词上界记录原因调整为 `< 6_200`。
- Rust `agent_service.rs`：`FakeAgentService::push_tick_error` 支持脚本化 tick 错误。
- Frontend `__tests__/useAnviUi.test.tsx`（新增，fake timers）：活动子代理期间轮询实时进度→终态失败→停止轮询；无活动子代理不轮询/卸载清理；失败保留最后好快照、在途不重叠、后续成功恢复并停止轮询。
- Frontend `anviTrustedUi.test.tsx`：活动子代理经 `anvil://anvi-changed` 实时更新为 failed + error，活动徽标消失；同一 agent id 不再自动切页签/重开。

命令与结果（工作树根目录执行）：

```text
CARGO_TARGET_DIR=/Volumes/work/anvil-target-agent-wake RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline --workspace --no-fail-fast
# exit 0；42 个 test result；合计 1917 passed, 0 failed, 56 ignored
# anvil lib: 1055 passed, 0 failed, 25 ignored；anvil-agent lib: 91 passed, 0 failed
# doc-tests: tinyasr 2 passed；其余 0 failed

npm --prefix frontend test -- --run
# exit 0；155 files, 1511 tests passed

npm --prefix frontend run build
# exit 0；tsc -b && vite build 成功

git diff --check
# exit 0（无空白/冲突标记问题）
```

## 限制与后续

- 本工作树为 macOS 环境；未运行真实桌面窗口、真实 Pi 模型端到端或真实安装包验收，由协调者按真机流程验证并重建 DMG。
- `agents` 页签仍是只读展示（状态/进度/结果/错误/过程 + 刷新）；可信 UI 尚无 `agent.stop` 命令，停止子代理仍由主模型 `agent.stop` 工具完成。若后续需要 UI 停止按钮，应新增受控的 `agent_stop` 命令并沿用 owner/角色边界校验。
- 观察者在活动期间每 750ms 发一次 `anvil://anvi-changed` 失效事件（无状态落盘）；前端同时每 1200ms 轮询一次，二者都有界且在没有活动子代理时停止。
- 实时进度仍依赖 native lifecycle 产物（binding/model evidence）；若 native 状态不可读，右侧栏只显示持久化状态/结果，不猜测进度。
- `agent.wait` 已登记在途等待时，观察者并发发现的终态不额外发宿主事件，结果由该 wait 工具返回；若 wait 超时退出后子代理才终态，观察者仍会正常唤醒。
