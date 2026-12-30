# ANVI-SPAWN-ACK-01 — 异步子代理派发后必须产生模型生成的用户回复/确认

日期：2026-12-30
工作树：`/Volumes/work/anvil-wt/anvi-spawn-ack`，分支 `feature/anvi-spawn-ack`，base `c4d0189`。
仅宿主主代理工具循环、提示词与脚本化测试改动；未合并/推送/打标签/安装，未触碰真实 app、真实 PID、`~/.anvil`、`~/.pi`、账号或凭证，未新增依赖。

## 用户反馈与根因

用户反馈（附截图）：「安排subagent，也不能一句话不回复，至少要回用户对话吧，比如已经安排什么的（可以有更好的回复）。」截图里右侧栏有 4 个子代理，但用户最新消息后聊天区没有助手回复。

根因（代码，`src-tauri/src/superbot/agent_loop.rs`）：

- 模型在 `tool_calls`（如 `agent.spawn`）的同一个 JSON 中返回的 `reply` 在工具循环里被忽略，只有 `tool_calls` 为空的最终输出才会走 `apply_plan_text`。
- `agent.spawn` 异步返回 `state=running` 后，下一次模型调用可能返回 `{"reply":"","tool_calls":[]}`；`apply_plan_text` 把空 `reply` 当合法最终结果，不追加助手消息，回合静默结束。

## 实现

### 1. 使用工具调用同轮的模型回复（`agent_loop.rs`）

- 当 `tool_calls` 非空且批次包含 `agent.spawn` 时，用新增的 `pi::parse_reply_text` 提取同轮 `reply`；非空则通过 `Superbot::commit_assistant_reply`（沿用 `append_message_if_unsteered` + `notify_assistant` + `record_conclusion` 既有路径）在工具执行前提交为真实助手消息。
- 记录本回合已提交的回复文本；最终回复若与已提交预工具回复完全一致（去首尾空白）则跳过重复消息但保留 legacy operations 执行（`apply_plan_text_without_reply`）；若不同则正常再提交最终回复。
- 若模型本轮没有预工具回复，行为保持原样继续。

### 2. `agent.spawn` 工具结果指令（`agent_loop.rs`）

- 仅当结构化结果 `ok=true` 且输出 JSON 的 `state` 为 `running`/`started`（真实异步启动；失败、拒绝、待审批或终态不触发）时，在下一轮模型 prompt 的工具结果条目里追加有界指令 `AGENT_SPAWN_ACK_DIRECTIVE`：「已成功异步启动子代理。现在必须先用自然语言回复用户：已安排什么、接下来会怎样，不要等待子代理同步完成；不要只返回空 reply。」该指令只进入给模型的工具结果文本，不直接展示为聊天内容。

### 3. 空最终回复时强制有界确认（`agent_loop.rs`）

- 回合跟踪 `async_spawn_started`（结构化 `state=running/started`）与 `assistant_reply_committed`（同轮预工具回复或 ack 已提交）。
- 最终模型输出 `reply` 为空，且本轮成功异步启动过子代理、尚无用户可见助手回复时，不静默结束：用同一 reasoner/backend 发起最多 `AGENT_SPAWN_ACK_ATTEMPTS = 2` 次仅确认模型调用；prompt 由原任务、真实工具结果与 steering 经 `compose_turn_prompt` 组合后有界截断，再追加 `AGENT_SPAWN_ACK_PROMPT`（「刚才已成功异步安排子代理……必须填写 reply，不要调用工具，不要等子代理完成」）；不执行任何新工具。
- 该调用的输出用现有归一化（含 code fence/DSML 规范化）和 `parse_reply_text` 解析：非空且未被 steering 抢先则提交为模型生成的助手消息并结束；输出无效/为空则重试，两次都失败不伪造助手文本，追加可见系统错误 `superbot: 子代理已安排，但模型没有生成回复`，子代理状态保持不变、不重复启动。
- steering/stop/disable：预工具回复、ack 提交仍走原子 unsteered 门禁；ack 调用期间收到 steering 时丢弃旧 ack 并按既有 steering 重提示路径处理；收到 stop/disable/shutdown 时保持既有取消/停止语义，不强制 ack。

### 4. 提示词与工具描述加强

- `pi::SYSTEM_PROMPT` 与 `TASK_PROMPT_GUIDANCE` 的异步子代理规则补充：调用 `agent.spawn` 时必须同时或立刻给用户一句自然语言回复（同一次 JSON 的 `reply` 或工具返回后立刻 `reply`），不能只返回 `tool_calls` 空 `reply` 就结束回合，不要等子代理完成才回复，后续等宿主事件或真实结果再汇报。
- `crates/anvil-agent/src/tools.rs` 的 `agent.spawn` 工具描述补充：派发后始终用自然语言告诉用户（同一 JSON 回复或工具返回后回复）、不得以 `tool_calls` + 空 `reply` 结束回合、不要等待子代理完成、后续按宿主事件/真实结果汇报；保留既有描述措辞。

### 5. 修改文件

- `src-tauri/src/superbot/agent_loop.rs`
- `src-tauri/src/superbot/mod.rs`
- `src-tauri/src/superbot/pi.rs`
- `crates/anvil-agent/src/tools.rs`
- `src-tauri/src/superbot/agent_loop_tests.rs`
- `src-tauri/src/superbot/prompt_tests.rs`
- `docs/evidence/superbot-ui/async-spawn-ack.md`（本证据）

## 测试与结果

新增/更新（全部脚本化 fake Reasoner / FakeAgentService，无真实 Pi、模型、浏览器、桌面、账号或用户数据）：

- `agent_loop_tests.rs`：
  - `agent_spawn_pre_tool_reply_is_committed_and_empty_final_does_not_force_ack`：`agent.spawn` 同轮非空 `reply` + 下一模型调用 `{"reply":""}` => 助手消息为该模型回复、回合不静默、spawn 仅一次、不额外 ack 调用；工具结果含指令。
  - `agent_spawn_empty_reply_forces_bounded_ack_only_model_call_and_commits_model_reply`：空 `reply` spawn + 空最终回复 => 触发一次仅确认调用，prompt 含 `【必须回复用户】`/ack 指令/原任务/工具结果，确认回复作为助手消息提交，无新工具执行。
  - `agent_spawn_ack_empty_or_invalid_twice_surfaces_system_error_without_fake_reply`：两次 ack 输出为空/无效 => 最多两次尝试、无伪造助手文本、出现可见系统错误、子代理仍 active。
  - `agent_spawn_failed_or_rejected_does_not_force_ack`：dispatch 失败与 `browser` 角色拒绝 + 空最终回复 => 不误触发 ack，无额外模型调用，子代理状态 `failed`/无 active。
  - `agent_spawn_pre_tool_reply_then_different_final_commits_both_and_duplicate_is_skipped`：预工具回复 + 不同最终回复 => 两条模型生成消息；完全相同最终回复 => 跳过重复，仅一条助手消息。
  - `steering_or_stop_during_spawn_ack_discards_stale_ack`：ack 调用进行中收到 steering => 旧 ack 丢弃并按 steering 重提示；收到全局 stop => 旧 ack 不提交，出现既有“用户已停止本轮工具循环”系统消息。
- `prompt_tests.rs`：
  - `prompts_require_async_subagent_delegation_for_substantive_tasks` 增加新提示词短语断言。
  - 新增 `async_spawn_ack_directive_and_bounded_prompt_keep_reply_model_generated`：断言指令/ack prompt 有界与关键措辞、可见错误存在。
- `pi.rs`：新增 `reply_parser_handles_fences_empty_and_invalid_output`，覆盖 code fence、空白、非字符串、非法 JSON、非对象输出。
- `crates/anvil-agent/src/tools.rs`：`agent_spawn_spec_describes_async_dispatch_and_sidebar_progress` 增加新工具描述短语断言。

命令与结果（工作树根目录执行）：

```text
CARGO_TARGET_DIR=/Volumes/work/anvil-target-spawn-ack RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline --workspace --no-fail-fast
# exit 0；anvil lib: 1045 passed, 0 failed, 25 ignored（共 1070）
# anvil-agent lib: 91 passed, 0 failed
# 全部 workspace test result 合计：1907 passed, 0 failed, 56 ignored
# Doc-tests: tinyasr 2 passed；其余 0 failed

git diff --check
# exit 0（无空白/冲突标记问题）
```

说明：以上均为脚本化测试；未运行真实模型/Pi、真实桌面窗口或真实安装包验收。

## 限制与后续

- ack-only 调用依赖同一 reasoner/backend；若模型两次仍不产出有效 `reply`，只显示现有风格系统错误，不伪造助手文本。
- ack 调用不执行 `tool_calls` 或 `operations`，只解析 `reply`；若确认输出夹带其他字段会被忽略。
- 仅当 `agent.spawn` 结构化结果 `state` 为 `running`/`started` 时触发强制确认；立即终态或失败/拒绝不会触发，避免误判。
- 真实桌面端到端（真实 Pi 模型在派发后生成确认的自然语言回复）仍待按真机验收流程验证；本工作树为 macOS 环境，未在 Windows 真机复验。
