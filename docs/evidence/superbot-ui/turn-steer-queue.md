# TURN-STEER-01 — 处理进行中用户补充按 Steering 交给当前回合

日期：2026-12-29
工作树：`/Volumes/work/anvil-wt/anvi-turn-steer`，分支 `feature/anvi-turn-steer`，base `b1ffa07`（已包含 `BROWSER-DIRECT-01` 与 `LOADING-REPLACE-01`）。
提交：`[TURN-STEER-01] Steer in-flight Anvi turns with follow-up user input`（见最终回复 commit hash）。

## 用户澄清：Steering 不是 abort/cancel

用户明确：Anvi 正在处理（模型推理、工具循环、浏览器操作等）时继续发消息，是 **steering**（补充要求），不是中断：
前端已经由 `LOADING-REPLACE-01`（`80bb49b`）做到“旧处理框退出 + 新 loading 进入、新用户消息立即显示”，看起来像生效了；
后端要等当前模型调用/工具/浏览器操作自然完成后，让模型带着新补充继续决策或重新回复，而不是取消当前模型调用/工具/任务或另起并行的新回合。

因此本任务：
- **不**在用户补充到达时设置 `agent_cancel`、不取消 Pi 模型进程、不中断正在执行的工具（包括浏览器/审批等待）、不调用 `stop_active_operators` 停止浏览器任务、不丢任务/子代理状态；
- 不用 abort/cancel 方案；仅保留原有真实 stop/disable/shutdown/超限/模型错误路径；
- 前端零修改。

## 根因（实现前）

- `command_send` 在 worker 的 `in_reasoning=true` 期间只把新用户消息塞进 `queue_user` 并立即写时间线；当前回合的模型调用和工具循环完全看不到这条补充，会按旧目标继续完成并输出旧回复，之后才把补充当独立新回合。
- 模型阻塞期间新输入、工具循环期间新输入都不会进入下一次模型 prompt。
- `build_prompt_and_images` 的【最近时间线】来自最近全部消息，包含当前用户输入自身以及未来尚未处理的排队/补充用户消息，导致 prompt 重复/混淆。

## 实现（后端仅 Rust：`src-tauri/src/superbot/{mod.rs,agent_loop.rs,pi.rs}` + 测试）

### 1. 队列/状态与边界（`mod.rs`）

- `QueuedInput` 新增 `message_id: Option<String>`：用户输入的 `queue_user` 项对应时间线消息 id；宿主事件/任务结果/子代理结果为 `None`。
- 新增 `SteeringInput { text, at, attachments, message_id }`：`text` 始终是脱敏後的模型输入副本（inline 凭证只保存脱敏 `model_input_text`，明文永不进入 steering/prompt/日志/事件），用户气泡仍是原始显示消息（既有契约）。
- `Inner` 新增 `pending_steer: VecDeque<SteeringInput>`，与 `queue_user`/`queue_result` 分离。
- 边界：`MAX_PENDING_STEER = 8`（按回合运行中可挂起的补充条数）、每回合保留 `MAX_STEERING_ITEMS = 8`、单条 `MAX_STEERING_ITEM_CHARS = 4_000`、Steering prompt 段落总预算 `MAX_STEERING_SECTION_CHARS = 8_000`。超过待处理 steering 上限时 `send`/`choose_pending` 返回既有“待处理消息队列已满”，且在 append 时间线消息之前拒绝，不丢消息、不重复显示。
- `command_send` 在锁内按 `inner.in_reasoning` 分流：
  - `true`：append 用户显示消息后写 `pending_steer`（不写 `queue_user`，不取消当前回合）；
  - `false`：照旧写 `queue_user`（后台任务 busy 但 worker 空闲时也是普通下一回合）。
- `command_choose_pending` 产生的用户选项输入同样按 `in_reasoning` 走 steering/queue 分流。
- `queue_result`（宿主事件/任务结果/子代理结果/schedule）路径完全不变，不触发 steering；`cancel_all_work`（disable）同时清空 `pending_steer`。
- 回落竞态：`worker_loop` 在 `run_turn` 返回后、同一把锁内置 `in_reasoning = false` 前，把仍留在 `pending_steer` 的条目转成 `queue_user`（复用已 append 的时间线消息 id，不重复写 Message），作为下一轮正常用户回合；因此最终回复已原子提交后到达的补充不会丢失，也不会被旧回合消费。

### 2. Steering 回合状态机（`agent_loop.rs`）

`run_turn` 维护本轮已收集的 `steering: VecDeque<SteeringInput>`，并复用统一 `reason_call` 错误路径：

- 每次模型调用返回后、解析/校验/执行 `tool_calls` 或 `apply_plan_text` **之前**，在协调器锁内检查 `pending_steer`：
  - 有补充：取出并按到达顺序合并（有界，超过保留最新 8 条），**丢弃本次在补充之前生成的模型输出**（无论是 tool_calls、最终 reply 还是无效格式），不执行工具、不写 reply、不产生 system error；用“原始当前输入 + 已保留真实工具结果 + 全部本轮 steering”重新调用模型。
  - 无补充：按原逻辑执行 tool_calls 或应用最终 reply。
- 工具循环期间收到 steering：**不中断当前工具**；当前工具自然完成后保留其真实结果在 `entries`；同一批 `tool_calls` 中尚未执行的过时后续调用不再执行（让模型看真实结果+steering 后重新决定继续/调整/停止），然后下一次模型 prompt 注入 steering。不调用 `stop_active_operators`。
- 最终 reply 应用前原子门控（`apply_plan_text` 返回 `bool` + `append_message_if_unsteered`）：同一把 `inner` 锁内检查 `pending_steer` 为空才 append assistant 消息；有补充则丢弃旧 reply/旧 operation 计划并重试模型，无任何 system 错误；若 steering 在 assistant 消息已经原子 append 之后才到（例如通知钩子期间），旧回复属于已完成回合，补充走 worker 回落为下一轮正常用户消息（顺序 `user1, assistant1, user2, assistant2`）。
- 迭代/工具调用上限、shutdown/disable/用户 stop、真实模型错误、持久化/通知/结论/审计路径保持原样；重试路径在 steering 重问后重置 `retried_invalid`，不吞真实错误。
- 多次 steering：同一模型调用期间到达的多条按顺序全部进入下一次 prompt；已收集但未被最新模型吸收的旧 steering 仍随本轮保留可见；新一轮回合从空列表开始，不重复注入旧回合 steering。

### 3. Prompt 与历史过滤

- 新增 `compose_steering_section` / `compose_turn_prompt`（`compose_tool_prompt` 保留为无 steering 兼容入口）：
  - 新增独立段落 `【用户补充（Steering）】`：明确说明是用户在处理过程中补充的最新要求、按到达顺序、优先级高于旧计划、可调整/暂停/停止过时步骤、不要向用户提内部术语；每条使用脱敏 `model_text` 再经 `bounded_prompt_text` 约束；总 prompt 仍共享 `MAX_TOOL_PROMPT_CHARS` 预算，无 steering/无工具时输出与之前完全一致。
  - 工具结果仍按原来的 `【工具调用与结果】`（保留真实结果/不可信内容标记/超时/审批语义）。
- `build_prompt_and_images`：
  - 以当前输入 `message_id` 在时间线中的位置为 cut-off，【最近时间线】只包含当前输入**之前**的消息；当前输入只出现在【当前输入】。
  - 额外排除 `queue_user` 与 `pending_steer` 中 pending 用户消息的 `message_id`（覆盖宿主事件/结果回合的 `message_id=None` 情况），未来排队/补充用户消息不提前泄漏进历史；steering 仅在补充段落出现一次，不重复。
  - 早期摘要 cut-off 逻辑同步在截断前消息切片内应用。
- Prompt 指引：`pi::SYSTEM_PROMPT` 增加 `【用户补充（Steering）】` 规则（最新要求优先、可调整/停止旧计划、不暴露内部术语、补充不取消当前工具/浏览器操作）；`TASK_PROMPT_GUIDANCE` 增加精简一句“收到用户补充要求时视为用户最新要求，优先于旧计划”，并保持空状态 prompt < 4300 字符测试约束（测试通过）。

### 4. 前端

零修改：`80bb49b` 的 loading 替换动效、用户消息立即显示、完成清理逻辑与后端新契约兼容（`busy` 在 steering 等待/处理期间保持 true，用户消息立即入时间线，最终只出现有效 assistant 回复）。

## 新增/更新的测试

新增（`src-tauri/src/superbot/agent_loop_tests.rs`，全部 fake/scripted reasoner、controlled channel、临时目录，无真实 GUI/站点/凭证/网络）：
1. `busy_reasoner_steering_not_cancelled_and_replied_in_same_turn` — 模型阻塞时发送补充：保持 busy、不取消、旧 reply 丢弃且无 system error、第二次 prompt 含【用户补充（Steering）】且不重复、时间线 `user1,user2,assistant(final)`、队列清空。
2. `steering_during_tool_loop_keeps_task_and_injects_next_step` — 慢 `browser.act` 执行中发送补充：工具自然完成、不 stop operator、工具结果保留、下一模型 prompt 含工具结果 + steering、单一最终回复。
3. `steering_arriving_with_tool_calls_skips_stale_tools` — 模型调用期间补充，返回的旧 `browser.open` tool_calls 不执行，重问后最终回复。
4. `multiple_steerings_bounded_and_ordered` — 8 条补充按顺序进入 prompt 且不重复，第 9 条被有界队列拒绝且不显示；下一轮只含本轮新补充。
5. `steering_race_after_final_reply_goes_to_next_turn` — 在 assistant 回复原子提交后的通知窗口发送补充，成为下一正常回合，时间线 `user1,assistant1,user2,assistant2`，历史不重复当前输入。
6. `non_busy_send_and_non_user_results_unchanged` — 空闲发送仍是独立回合；模型阻塞期间到达的宿主结果留在 `queue_result`，不触发 steering、不丢旧回复，随后按结果回合处理。
7. `prompt_history_excludes_current_and_future_queued_users` — 直接验证【最近时间线】排除当前输入、未来 `queue_user` 与 `pending_steer` 用户消息（含结果回合 `message_id=None`），并验证系统提示词含 steering 规则。
8. `steering_prompt_uses_sanitized_credential_copy_not_plaintext` — 带 inline 凭证的补充：用户气泡保留原样显示，prompt steering 段落不含原始账号/密码、包含脱敏站点语义，无 system error。

既有测试适配（保持验证力度，不削弱安全断言）：
- `tests.rs::user_messages_take_priority_over_task_results_and_queues_are_bounded`：按 steering 语义更新——模型阻塞期间到达的 user2 作为 steering 替代旧回复/旧计划，之后排队任务结果仍按优先队列在用户回合结束后处理，并验证无 system error/旧回复不显示。
- `subagent_tests.rs::sync_subagent_result_waits_behind_user_input_priority`、`dispatch_bounds_two_active_stops_one_and_never_resurrects_stopped_result`：在审批宿主事件回合结束后再发送下一条用户输入，避免把审批事件回合的 steering 与测试脚本自动应答混入（保持原本子代理用户优先级/并发槽验证）。
- 其余现有 prompt/event/credential/tool-loop/subagent/security 测试全部保持通过。

## 验证命令与结果

均在专用 target 目录运行，无 workspace 外写入：

```text
CARGO_TARGET_DIR=/Volumes/work/anvil-target-turn-steer RUSTUP_AUTO_INSTALL=0 \
  cargo test --locked --offline -p anvil --lib superbot:: -- --test-threads=8
  -> 456 passed; 0 failed; 17 ignored; 497 filtered out

CARGO_TARGET_DIR=/Volumes/work/anvil-target-turn-steer RUSTUP_AUTO_INSTALL=0 \
  cargo test --locked --offline --workspace --no-fail-fast
  -> 全 workspace 37 个 test target：1750 passed; 0 failed; 52 ignored
     （anvil lib: 946 passed; 0 failed; 24 ignored）

git diff --check
  -> clean
```

## 限制 / 未完成项

- 本任务只做 Rust 后端与 fake/scripted 测试：真实桌面 GUI、真实隔离 app、真实本地模型/真实站点上的 steering 体验复验（用户补充后旧 loading 退出、新 loading 保持、模型吸收补充后最终回复、浏览器操作中途补充）由 coordinator 后续用隔离 app + 合成 fixture + 本地模型完成。
- 前端未修改；视觉动效仍为本任务 base 已合入的 `LOADING-REPLACE-01`（`80bb49b`）。
- 本轮内被模型立即吸收的 steering 若携带新附件（文件/图片），显示与转下一回合的附件保留已处理，但当前回合已发出的 model request attachments 仅含回合初始附件，不追加中途新附件；本次范围未要求中途附件扩展，后续如需可在 steering 模型调用前合并附件准备。
- 未 merge/push/tag；仅 commit 本任务文件与证据。
