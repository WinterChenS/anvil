# Pi 子代理接入调查与交接

2026-12-25（UTC+8）· 停工中 · 仅有调查、计划和文档提交；没有实施、模型调用、进程启动、合并、推送、tag 或发版。

用户要求继续调查 Pi 的子代理能力，并完成实施计划和交接。本次没有恢复此前的 `CORE/APP/WEB/UI` 队列，也没有改超级 Bot 的未提交源码。接手人须先读本交接、[Pi 子代理实施计划](../superpowers/plans/2026-12-25-pi-subagents.md) 和 [原交接](2026-12-25-superbot-handoff.md)，再由用户确认恢复范围。

## 1 · 本轮产物

- 新计划：`docs/superpowers/plans/2026-12-25-pi-subagents.md`，按 `PI-SUBAGENT-01` 至 `09` 拆分；取代 `docs/superpowers/plans/2026-12-25-chat-stability.md` 中 `SUBAGENT-MODEL-01` 的粗步骤，保留旧编号和已核实样本。
- 本交接另有两处可读副本：两个隔离分支各自的 `docs/handoffs/2026-12-25-pi-subagents-handoff.md`；归档目录 `/Volumes/work/anvil-wt/handoff-20261225/` 有副本和计划。
- 生产源码未改。超级 Bot 工作树的 15 个停工现场未提交文件仍在原处，左证补丁仍为 `/Volumes/work/anvil-wt/handoff-20261225/superbot-wip.patch`（SHA-256 `ee41128836f219e82c41010845e1df9abd5db1047a1e9f6e3a5dc8c51c798fe6`）。不要为了写文档或调查提交它们。
- 当前无相关工作进程。隔离加载探测只在 `/tmp` 使用临时 `HOME`、临时 `PI_CODING_AGENT_DIR`、`--mode rpc --no-session`，没有读写用户真实会话、设置或登录；未调用模型。

## 2 · 已核实的结论

### 2.1 Pi 核心与两种“子代理”

- Pi 核心没有内置 `subagent` 工具，提供扩展 API 和子会话 SDK。
- 内置 Pi 1.8.0 自带的 `examples/extensions/subagent` 是示例：支持同步单任务、并行、chain，但整次调用阻塞，没有后台运行、中途控制或完整真实模型报告。
- 用户本机个人 Pi 另装 `pi-subagents 0.90.0`（独立生态扩展，MIT，要求 Pi >=1.2.0）。它用原生 Pi 子会话提供真正的同步和异步：`async:false` 前景阻塞，`async:true` 启动独立后台 runner；还支持逐任务 `model`/`thinking`/`timeoutMs`、角色、并行/chain/工作流、真实状态/会话、`steer`/`interrupt`/`stop`/`resume`、工具/角色上限、并发/期限和生命周期产物。它是 Anvil 现在未充分利用的能力来源，但不能说成 Pi 核心自带。
- Anvil 已经自动安装并正在同步 `subagent` 链路使用内置 Pi 1.8.0 的示例扩展副本（单任务/并行/chain），不是没有内置子代理扩展；另有自研 `anvil-background` 后台任务（Rust 宿主启动 `pi -p`、固定 30 分钟、写 wake report）。旧同步/后台调用参数没有逐任务 model/thinking，面板模型来自请求，不能单独证明实际运行模型。现有同步扩展可以继续扩展或升级为完整 `pi-subagents`，但两者都不能绕过宿主每轮关闭 Pi 导致的 async 生命周期缺口。

### 2.2 关键限制：不能只“装上扩展”

1. **Anvil 的父 Pi 是按轮启动的。** `crates/anvil-session/src/adapters/pi.rs::send_turn` 每轮启动 RPC Pi，收到 `agent_settled` 后关闭 stdin/回收进程；`src-tauri/src/session.rs` 通过 `claim_turn` 和 `send_wake` 生成下一轮。`pi-subagents` 的宿主文档说 session shutdown 会停用结果 watcher，而 detached runner 继续运行，完成时可能没有任何人收到通知。只装插件可能“后台任务还在跑，但完成报告丢了”。
2. **原生事件形状和旧示例不同。** 上游 async 用 `subagent-notify` 自定义消息与 `details.runs`，前景/后台 tool details 也是新形状；Anvil 当前 `translate()` 忽略 `message_start`/`message_end` 等事件，只认旧 `exitCode/messages` 结果。不先归一化会丢卡片、丢模型证据、丢唤醒，并可能与宿主 turn 所有权冲突。
3. **后台 runner 的扩展面更大。** 文档明确说前景 child 不加载 ambient extensions，后台 child 在独立 runner 内会加载，除非策略拒绝。Anvil 的 `anvil-background`、shell、MCP、用户扩展可能被带进 child；capability ceiling 默认应 `denyExtensions`，但这只是同进程策略，不是安全沙箱。
4. **上游默认与 Anvil 安全边界不同。** `autoResume` 默认可能重开后自动续跑，`async`/`asyncByDefault` 默认偏后台，部分 composite async 无顶层总时限，并有分享、外部 CLI、定时、任务书、命令 gate、lane/worktree 清理等强能力。必须关闭或显式覆盖，不能依赖默认。
5. **后台进程需要宿主真正拥有。** 如果只读 `status.json` 的 PID 来杀进程，会遇到 PID 复用和应用退出后孤儿 runner；需要平台可验证的 supervisor/launcher 或进程归属。不同时注册两个 `subagent`，也不把旧自研 worker 当作 native 使用。

### 2.3 已做的隔离加载探测

- 仅把 `pi-subagents` 目录复制到临时位置让内置 Pi 1.8.0 加载，失败：`Cannot find module 'yaml'`。它依赖 `yaml`、`jiti`、`acorn`、`undici`、`@js-temporal/polyfill` 等，需要完整依赖闭包；不能只拷目录，也不能让运行时联网安装。
- 用本机已有完整依赖安装树以只读路径加载到同一内置 Pi，临时 agent dir 下 `get_state`/`get_commands` 返回成功，扩展注册了 `subagents`/`run`/`subagent-cost` 等命令并发出 `setWidget` 的 `extension_ui_request`（`subagent-async`）。这证明加载接口可接受该包；**不证明**后台 runner 能启动、通知能到达、真实模型可运行、Windows/macOS 打包后路径可用或真实桌面 UI 正常。
- 上游 standalone 后台的完整验证目标在文档中是 Linux x64 官方 Pi 1.2；Windows host recognition 仍实验性。Anvil 必须单独验证内置 Pi 的 macOS/Windows 打包资源、应用路径含空格、runner 启动/清理和真实模型。未测项不能宣称通过。

## 3 · 计划已定的路线

1. **保留现有内置路径并升级，不自研等价物。** 现有内置示例副本已经提供同步单任务/并行/chain，可直接使用，也可扩展作为过渡；推荐路线是经许可证/来源/校验审核，将获准完整 `pi-subagents` 版本及完整依赖闭包作为应用内置资源，旧扩展作为 legacy/回退。不读用户个人 `~/.pi`，运行时不联网安装；先默认关闭并可切换，同一会话不并存两个同名工具。
2. **宿主拥有后台。** 用宿主 binding + 权威状态/产物 + 一次性 delivery ledger 处理 native async，父 Pi 已退出时由宿主读取并唤醒，父进程还活着时防止原生通知和宿主重复唤醒。应用退出清理 runner；重开只标中断，不自动 resume/重放；所有后台有宿主期限。
3. **先硬化再开放。** 先过 capability ceiling、工具/角色白名单、项目信任、环境清理、隔离 artifact/temp 根、禁止 ambient 扩展和危险 feature；默认关闭外部 CLI/远端/分享/定时/清理/workflow gate/自动 fork 等。headless `ask` 在无受信 UI 时失败关闭。
4. **模型和模式分清来源。** 显式同步/后台、按任务 model/thinking、保留旧继承/默认语义；请求值、上游 `resolvedModel`、child assistant 真实元数据、未确认/冲突分开显示。不从任务正文、父模型或混合日志推断；不静默换模型/模式。
5. **顺序不可跳过。** 01 隔离真实 runner 探针和可校验包来源 → 02 固定包/开关 → 03 权限隔离硬化 → 04 宿主同步/异步生命周期和只一次唤醒 → 05 适配器/实测模型 → 06 UI/控制 → 07 高级编排能力 → 08 超级 Bot/浏览器边界接入 → 09 全回归/真机门禁。01 若只能依赖用户个人安装或无法安全清理 runner，必须 BLOCKED，不改生产代码。

## 4 · 接手时的第一步和未决项

1. 先确认用户是否要恢复、恢复哪个 Task 和哪一工作树；不要自动启动任何子代理，不续跑 `.tmp` 队列。建议在独立隔离工作树从 `PI-SUBAGENT-01` 开始，先只做临时目录探针，不先改 `session.rs` 或 `adapters/pi.rs`。
2. 拿到并校验固定版本的获准发布包和完整依赖（当前不能拿用户个人安装目录作为默认供应链）。探针要获得真实父子进程、模型、同步完成、父进程先退出后异步完成、应用回收四个证据；不能只看 mock fixture 或加载日志。
3. 探针通过后，先把 03 的权限/环境边界测试写失败再实现，不得先打开 native 后台再补安全。04 的“只一次唤醒”必须覆盖父进程退出前/后和原生通知与宿主 watcher 同时到；`autoResume` 实测应为关。
4. Windows 10 22H2/19045 真机、Linux 真机、真实桌面授权和用户测试账户仍是外部阻塞或待测项；macOS `agent-desktop` 的 accessibility/screen_recording 仍以用户授权为准。未得到证据就保持 native 开关关闭，不合并、不发布。
5. 原 `CHAT-MODEL-CONTEXT-01` 上下文刷新问题仍只有调查，与 Pi 子代理接入分开；先修它还是先做 `PI-SUBAGENT-01` 由用户决定。原超级 Bot 代码与浏览器专用子代理也未完成，不能因本计划文档而被当成已实现。

## 5 · 可复现的探测命令要点（不包含凭据）

- 使用内置 Pi 路径 `/Applications/Anvil.app/Contents/Resources/runtime/pi/pi/node_modules/@earendil-works/pi-coding-agent/dist/cli.js` 和其 `node/bin/node`。
- 设临时 `HOME`、临时 `PI_CODING_AGENT_DIR`，以 `--mode rpc --no-session` 启动；只发送 `{"id":"...","type":"get_state"}` 和 `{"id":"...","type":"get_commands"}`，读响应后结束探测进程。
- 只在临时目录/只读已安装扩展上做，不发送 `prompt`、不登录、不读真实会话和设置；完整自动化复现步骤留给实现 Task 的测试，避免把个人路径或任何登录状态写进仓库。
