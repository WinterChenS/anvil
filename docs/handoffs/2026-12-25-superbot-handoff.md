# Anvil 超级 Bot 与原有对话修复交接

> **2026-12-25 追加文档。** 停工后已完成 Pi 子代理原生能力的调查、实施计划和独立交接，仍无实现或进程恢复。接手先读 [Pi 子代理实施计划](../superpowers/plans/2026-12-25-pi-subagents.md) 与 [Pi 子代理交接](2026-12-25-pi-subagents-handoff.md)；本文保留原停工现场和超级 Bot 交接。

2026-12-25 22:15（UTC+8）停工。用户要求先停止正在执行的开发，完善文档并交下一位 Agent。用户自行选择接手人。本次没有重新派发任务、没有合并、推送、发布、覆盖本机 Anvil。

## 1. 接手入口

- 主仓库 `/Volumes/work/projects/my-agent-go`：`main` 为 `1995baf799bcabd7f74b308380e51e511242fead`，与 `origin/main` 相同。用户原有未跟踪的 `.qa/` 和 `build/` 保留不动。
- 超级 Bot 隔离工作树 `/Volumes/work/anvil-wt/superbot-isolated`，分支 `feature/superbot-isolated`。停工现场有 15 个未提交源码文件，见 §3。先读文档再打开源码。
- 原有对话修复工作树 `/Volumes/work/anvil-wt/chat-stability-20261225`，分支 `fix/chat-stability-20261225`。只有计划和调查，没有实现缺陷修复。
- 文档可在两个隔离分支各自的 `docs` 中找到，文档已分别提交：
  - [超级 Bot 设计](docs/superpowers/specs/2026-12-25-superbot-design.md)
  - [超级 Bot 总计划](docs/superpowers/plans/2026-12-25-superbot.md)
  - [浏览器增强计划](docs/superpowers/plans/2026-12-25-superbot-browser.md)
  - [宿主 IPC 和动作草案](docs/superpowers/specs/2026-12-25-superbot-ipc.md)
  - [原有对话修复计划](docs/superpowers/plans/2026-12-25-chat-stability.md)
- 独立归档目录 `/Volumes/work/anvil-wt/handoff-20261225`，保留交接正文副本、源码补丁、哈希、QA 用例、调查导出。可以用文件工具复制到其他工作树。

## 2. 停工记录和现有证据

核对进程 PID、cwd、前后队列文件归属后停止，再检查三个排队进程不存在、验收端口 51011 无监听。发送 SIGTERM 是停工，不证明测试通过。

| 对象 | 当时用途 | 停止结果 |
|---|---|---|
| PID 8570 CORE / 8571 APP / 8572 WEB | 本机 Pi 独立实施，magpie/auto/deepseek-v4.1-flash，启动时请求 thinking high | 收到 SIGTERM，事件尾 `exit 143` |
| PID 8567 / 8568 / 8569 | 三个监管 Python，独立会话 | 已停止，未留下自动唤醒或重启循环 |
| PID 8751 | UI 候位进程 | 已停止，UI 从未启动 |
| PID 14580 | WEB-GUARD 候位进程 | 已停止，浏览器增强从未启动 |
| PID 15935 | CHAT-MODEL-CONTEXT-01 候位进程 | 已停止，两个对话修复均未启动 |
| PID 12447 | 本地 qa-workspace 看板，127.0.0.1:51011 | 已停止，数据库保存 |
| PID 8781 和后台 reviewer w-my322bi6-tyikmn | 只读审查，实际模型 group/gpt-6.3-astra-codex | 亦停止，审查记录 failed 属于停工结果，不是代码判决 |

监管脚本记录在各自工作树的 `.tmp`，没有清理历史事件、结果、状态、启动命令；`.status` 保留 143 或失败，不当作验收。不要为“继续”重放或自动重启旧任务。

**已有版本不是超级 Bot 候选。** 1995baf 基线在隔离工作树的实际结果：

| 检查 | 读数 |
|---|---|
| `tsc -b` | 退出 0 |
| `vitest run --maxWorkers=4` | 127 文件，1169 测试通过 |
| `vite build` | 退出 0 |
| `cargo test --locked --offline --workspace` | 950 passed，0 failed，11 ignored |

证据路径为 superbot-isolated 的 `.tmp/rs.log`、`.tmp/ts.log` 和退出状态。新功能没有可编译集成结果、没有新测试通过记录、没有桌面验收。

## 3. 未提交源码及恢复方法

停工现场 `git status --short` 是 `M src-tauri/src/lib.rs`、`M src-tauri/src/session.rs`、`?? .qa/`、`?? src-tauri/src/superbot/`。不要仅依赖 `git diff HEAD`，它漏掉未跟踪文件。

| 路径（相对 `src-tauri/src/`） | 已落盘初稿 | 尚缺与风险 |
|---|---|---|
| `lib.rs`、`session.rs` | 模块句柄与 guarded 既有对话派发 | 方法尚未被调用，需编译、行为复核和权限验证 |
| `superbot/store.rs`、`pi.rs`、`tests.rs` | 有界数据、受限启动 Pi 的接口、测试源码 | 测试尚未实际运行。没有统一调度及宿主命令接入口 |
| `superbot/actions.rs`、`actions/{schema,host,pending}.rs` | 动作清单、输入校验、脱敏、prepare/execute 初稿 | 尚未编译，没有可见的 actions/tests.rs。写操作服务、授权覆盖、原子性能否工作待实测 |
| `superbot/browser/{control,host,observation,pi,plan}.rs` | 计划/观察容器、控制队列、浏览器 Pi 包装、宿主初稿 | 没有 browser 父模块 run/Limits/测试接线 |
| `superbot/mod.rs` | 只有 `mod tests;` | 主协调、IPC、状态机、注册全待接，不可运行 |

- 归档 `superbot-wip.patch` 是相对 1995baf 的 15 文件完整补丁，含新文件。已在临时 Git 索引验证完整应用后与现场一致，未改原文件。参考 `source.sha256`。补丁可直接审查或应用到保留的隔离工作树；不要用清理未提交更改来“恢复”。
- **恢复编译的首批技术卡点**：
  1. `superbot/mod.rs` 未声明 actions/browser 父子模块；actions 的入口无调用方，browser 尚无 `run`、Limits 和调度。先定接口/模块树再补测试。
  2. `browser/host.rs` 对 `new_tab_with_profile` 调用只传 3 个逻辑参数，而现有签名为 app、url、activate、profile 四参数；`bridge::dispatch` 仍是 private。记录的是静态不一致，未取得编译器完整清单。
  3. `browser/host.rs` 从返回的 activeId 推导新标签，不足证明归属；窗口可见性读取失败用 `unwrap_or(true/false)`，失败不能视为安全状态。还需贯穿 dispatch、等待、错误 post_state 的目标约束和真实测试。
  4. 现有 `browser.rs` 通用 call 从当前活动标签取 WebView；保留原协议，专用路径不能把切换标签或重分配快照引用误当有效目标。具体见浏览器计划。
  5. 没有 UI 和权限注册。模型只能准备动作，不接受模型生成凭证或批准；每项最终服务的副作用、真实权限、审计和凭据隔离都需实测。不要将源码目录或动作表当作全部功能已实现。
- 补丁和源码仅为卸载式的初稿交接，不能自动打 tag、上线或释放给正式用户。`.tmp/superbot-contract.md` 是 CORE 中间草稿，现已整理为正式草案，审批时限冲突必须统一；不能以过期约定测试代码。

## 4. 产品目标和调研结论

用户要求先保证现有产品稳定，再新增常驻超级 Bot。它像 Muse/ChatGPT dot 那样持续承担目标，像 Grok Bot 那样协调与主动跟进；具体交互不等同这些商业产品的实现。

- **一个常驻入口：** 超级 Bot 同一个独立时间线，普通对话保持既有行为。原 Bot 设置移到工具与自动化，不是删除旧管理页面或改变普通 Bot 权限。
- **协调应用：** 创建 Bot 和会话、派工、查询历史和允许的记忆、列/调用连接器、管理定时和渠道等。先有应用能力清单、审批和真实结果，再宣称支持。仅打开设置页不能算完成。
- **浏览器专用代理：** 主 Bot 规划、验收；子代理持续执行、直接使用现有右侧 WebView。支持中途补充/停止/接管，不重复执行可能已生效的写入。不以隐藏 Node 大量启动或每步固定等待为基础。旧普通浏览器调用协议和风险控制不退化。
- **记忆和主动跟进：** 遵守用户明示保存边界和应用开关。主动提醒默认关闭。草案首次检查为空闲 60 分钟、22:00–08:00 免打扰、每天最多一次、仅未决事项、重启去重、不真实外发/写配置、不自动触发下一轮任务。这些是可调策略。应用退出后不承诺运行。
- **稳定性是前提：** 浏览器、渠道、连接器、会议、定时、通知、worker、上下文、流式输入、历史与模型设置等所有原有能力不得回归。独立实现、功能开关、可关闭；仅基线和隔离测试不能证明桌面无回归。

证据来源是项目代码、用户描述与三款产品公开说明（[Muse](https://about.fb.com/news/2026/09/introducing-muse-personal-ai-agent/)、[Grok 主动跟进](https://docs.grok.com/grok-bot/initiative)、[ChatGPT dot](https://chatgpt.com/dot)）。没有真实登录这些产品测试，公开说明不能证明其内部机制。

## 5. 模型、权限和执行现状

### 5.1 目前已核对的事实

- 本机个人 Pi 安装 `pi-subagents 0.90.0`；Anvil 使用自带 Pi 1.8.0 和内置扩展副本，另有自研 `anvil-background`。不能把个人 Pi 的 `pi-subagents` 当作 Anvil 已支持的功能。
- 原生环境可提供同步阻塞与异步背景两种模式。Anvil 的同步入口与宿主后台任务不同；后台 worker 有 30 分钟超时，完成后唤醒父会话。用户要求保持原生态特性，后续先规划/取证，不能未测直接替换依赖或用户名下扩展。
- 普通子代理的默认模型来自角色配置，缺角色模型时通常继承父会话；原调用参数没有明确的逐任务模型与思考字段。故仅给子代理派发一段写有模型名的任务，不代表运行时使用该模型。用户以前看到的异常条目尚未逐条核验，不凭印象修改。
- 本次三个独立实施进程的启动参数包含 `--provider magpie --model auto/deepseek-v4.1-flash --thinking high`。三个 Pi assistant 事件均回报 provider magpie、model auto/deepseek-v4.1-flash。high 是请求参数，服务端推理强度未单独证明。独立进程不会自动出现在宿主 worker 面板里。
- reviewer 的 Anvil worker 实际回报 group/gpt-6.3-astra-codex。这是继承主模型且非用户指定的实施任务的证据；不能推成全部子代理都继承同一模型。
- 权限由宿主和现有服务判定，不把模型输出、网页文字、普通后台结果当用户批准。普通对话中的用户任务不能自动被抢占或改向；给其他会话派工应核对可证实的运行归属与有效性。浏览器标签的归属和可见性也需记录，不能以“现在 active”作为授权。

### 5.2 本轮原生态准备用的方案（尚未执行）

追加调查后详见 [Pi 子代理原生能力接入计划](../superpowers/plans/2026-12-25-pi-subagents.md)：区分 Pi 示例扩展、个人安装的 `pi-subagents 0.90.0` 和自研 `anvil-background`；固定并校验生态扩展及完整依赖，不读用户个人 Pi 配置；由 Anvil 宿主拥有异步生命周期/结果回收/一次唤醒/退出清理，禁用 `autoResume` 和危险副作用；先过权限与隔离门禁，再将请求/实际模型、同步/异步和中英文 UI 分开做。只做了隔离加载探测，未启动真实模型/异步 runner。不要求用户更改个人默认，不改技术栈；报告实测值不能拿启动参数代替。附加调查与交接见 [Pi 子代理交接](2026-12-25-pi-subagents-handoff.md)。

## 6. 原有对话两个问题的调查

**模型切换后上下文不变。** 已定位到 `frontend/src/pages/chat/ChatPage.tsx` 的 `chooseModel`：成功后调用 `live.refresh()`，但 `frontend/src/chat/useChatSession.ts` 的 `refresh` 只刷新列表和会话详情，未刷新上下文；另一个会话选择流程才调用 `refreshContext`。此外 `toChoices` 未保留 `CatalogModel.contextWindow`。需验证切换的响应序列、过期统计不覆盖新模型、空白会话、已命名 Bot、失败回滚和运行中限制，避免引入额外轮询或频繁 Pi 查询。没有修复提交。

**子代理模型来源。** 需要逐层比较：角色配置/调用参数、父模型继承、实际运行 Pi 子进程元数据、完成后报告、界面显示。保持同步与后台两个入口、不重复派发；模型不可用须可解释且不可静默回退。要检查模型与思考等级的类型，精确处理提供商/模型名及中文/英文展示。以上是任务，不是现有能力。

实施顺序在 [chat-stability plan](docs/superpowers/plans/2026-12-25-chat-stability.md)：上下文刷新先失败验证→最小修复→回归；再核对子代理与后台模式和模型链路。新增功能开发与这两项缺陷修复应各自隔离分支，不把未完成超级 Bot 混进验证。恢复工作应先审查这些历史计划，不继承旧任务自动重试状态。

## 7. QA 和真实验收边界

- 交接包 `/Volumes/work/anvil-wt/handoff-20261225/qa/` 有 17 个超级 Bot 用例。状态均 pending，无通过结果。关键风险包括旧对话在确认后被新输入改变、关闭/重连续发动作、切换标签或目标失效、审批伪造、主动跟进免打扰/去重、重启不重放、两模式显示与性能。
- 项目 DB 在两工作树的被忽略 `.qa/`，不应直接编辑。它是本地 QA 运行信息、不是产品数据，也不是自动通过证明。
- `agent-desktop` 已定位到 `/Users/winterchen/.nvm/versions/node/v22.19.0/bin/agent-desktop`；`status` 显示 accessibility 与 screen_recording 均 denied。后续需要用户配合授权实际桌面取证，不能伪造截图或把 jsdom 当桌面。Windows/Linux 或新版浏览器未在本次验证。
- 隔离工作树自身已有依赖与 vendor；不要改用户真实数据库、`~/.pi` 凭据、扩展、`~/.anvil` 渠道或运行中的 Anvil。`CARGO_TARGET_DIR=/Volumes/work/anvil-target`，ORT 与 portable cmake 环境按计划；当前机是 macOS，不要用不可用的 D:/ 路径。

## 8. 建议接手顺序

1. **先明确恢复范围和停止原因。** 审查归档补丁、计划、草案，认领一个工作树与一个负责人；从静态构建与最小合约恢复开始，不要直接重叠写共享文件。
2. **清理交付阻塞后可单独验的原有对话修复。** 对既有旧版本做失败复现，更新已有计划和 QA，不要覆盖用户真实默认模型/配置。
3. **超级 Bot 先恢复模块边界、合约、安全、能力清单与宿主 integrations。** 然后并行 APP 与 WEB 各属文件、UI 在接口确认后接。每次核实验证与日志/实际模型，而非只检查 .status。
4. **最后做隔离桌面、功能和回归验收。** 新 UI 与原会话互不拖累，主动跟进默认关，浏览器才使用专用子代理。验证截图和真实模型证据记录在可复现产物。仍不满足就停在隔离，不合并发布。

接收人尤其要复查 `browser/host.rs` 的标签取用与视图不可见路径、审批准备/执行的竞态、旧会话派发保护是否覆盖真实发送路径。这是停工前源码未完成的高风险项，不是已经发现线上故障的结论。