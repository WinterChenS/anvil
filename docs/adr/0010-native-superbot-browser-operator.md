# ADR 0010：Super Bot 浏览器任务改用宿主管控的原生 `browser-operator` 子代理

- 日期：2026-12-26
- 状态：已采纳（B1–B4 已接线；2026-12-27 `SUPERBOT-BROWSER-FIX` 在已验证平台默认启用原生浏览器 operator 并桥接终态 handoff/failed 反馈，真桌面复验留待后续任务）
- 取代：无（替换 Super Bot 自研浏览器 planner/control 循环的后续方向；普通 Agent 浏览器路径不变）
- 影响任务：SUPERBOT-BROWSER-01（本 ADR + 策略/角色/补偿控制 + 测试），后续 B2/B3 运行时接线与真桌面验收

## 背景

Super Bot 现在的浏览器任务由宿主自研的 planner/control 循环驱动：`superbot/browser/pi.rs`
（`PiPlanner`/`TurnAccumulator`）、`browser/plan.rs`（JSON plan/batch）、大部分
`browser/runner.rs` 与 `browser/control.rs` 自己定义了一套规划、轮次、控制与协议。
它既重复了 Pi 已提供的多轮 agent loop，又难以复用 `pi-subagents 0.91.0` 的后台 runner
所有权、生命周期与可控性。

2026-12-26 的隔离运行探针（bundled Pi 1.11.0 + pi-subagents 0.91.0）确认：

- 原生 async `browser-operator` child 是完整的多轮 agent loop；宿主关闭父 RPC、父进程退出
  甚至父进程被 SIGKILL 后，detached runner 仍继续到终态并保留结果文件；重启不会自动续跑。
- per-task agent markdown（`tools: browser`、`extensions:` 空、`subagentOnlyExtensions:`
  指向宿主生成的 per-task 扩展、`outputSchema` `{outcome:"done"|"handoff"|"blocked", summary}`、
  `context: fresh`、`inherit*: false`、`async: true`）在 settings 覆盖
  （`subagents.defaultExtensions: []` + 每角色 `extensions: []`）下可用；child 只看到声明的
  `browser` 工具 + 内部 `structured_output`，ambient 扩展从不加载，`extensionBindings` 仍禁用。
- 当前原生 capability ceiling 的 `denyExtensions:true` 会剥掉 `subagentOnlyExtensions`
  provider（child 只剩 `structured_output` 并失败）；`denyExtensions:false` 配合上述
  settings/角色覆盖时，child 仍只看到声明扩展工具 + `structured_output`。
- `outcome:"handoff"` 在上游仍是 `complete`，宿主必须检查 `structuredOutput.outcome`；
  缺失 structured output 时上游自动补一轮后 `failed`，不可当成功、也不自动重试。
- 宿主可直接写 `asyncDir/control/steer-requests|stop-requests` 文件 inbox 控制后台 child，
  无需长驻父会话；PI-07 的 `control_session_run_with` 等已有宿主路径可复用。
- 文件路径与完整证据：`.tmp/browser-probe/SUMMARY.md`（探针脚本 `probe{1,2,3}-*.mjs`、日志
  `.tmp/browser-probe/logs/`）。该目录是本地产物（ignored），不包含真实模型、用户 `~/.pi`、
  `~/.anvil`、GUI 或真实凭证。

## 决策

1. **浏览器任务改用宿主管控的原生 async `browser-operator` child。** 主 Bot 保持
   JSON-only/tool-less；宿主负责专属隔离标签页、固定 `BrowserTarget`（`dispatch_for_target`）、
   仅浏览器工具的宿主扩展、PI-04 生命周期/一次性 ledger/宿主 deadline/清理，以及 PI-07
   文件 inbox steer/stop（仅受信任宿主审批；后续阶段接线）。
2. **工具与终态由宿主钉死。** `browser-operator` 角色只允许单个 `browser` 工具；浏览器工具
   扩展由宿主在隔离 native agent 目录按任务生成，并带 per-task token/绑定文件，只连到该任务
   专属隔离标签页/目标，不回退到 `active_tab`，也不加载到普通 Pi。子代理返回结构化
   `outcome: done | handoff | blocked`：`done` → 完成；`handoff` → 保留标签页，并把有界脱敏终态结果
   发回主 Bot；`blocked` → 失败并同样反馈主 Bot（用户主动 stop 不排结果）；缺失/非法 structured
   output 一律失败，不假成功、不自动重试。
3. **本 ADR 的策略/安全改动只限原生 `pi-subagents` 策略面（B1）。**
   - `NATIVE_ALLOWED_AGENTS` 新增 `browser-operator`；`NATIVE_ROLE_TOOLS` 仅给它
     `["browser"]`；`NATIVE_ALLOWED_TOOLS` 新增 `browser`。`reviewer`/`scout`/`worker`
     原有工具集完全不变，且不获得 `browser`。
   - 规范 `native_capability_ceiling()` 的 `denyExtensions` 从 `true` 改为 `false`，
     **唯一目的**是允许宿主生成的 per-task `subagentOnlyExtensions` 浏览器 provider 加载
     （上游在 `denyExtensions:true` 下会将其剥掉）。`validate_capability_ceiling` 对嵌套/请求
     ceiling 同时接受 `false`/`true`（`true` 只是更严格），但规范宿主 ceiling 必须为
     `false`，由 `preflight_native_policy` 明确校验；`policy.json` 的 `denyExtensions` 改为
     来自 `ceiling.deny_extensions`（`false`）。
   - 补偿控制（必须同时成立，见下方测试与预检）：`subagents.defaultExtensions: []`；
     所有角色（含 `browser-operator`）`agentOverrides.*.extensions: []`、
     `allowNestedSubagents:false`、`allowedAgents:[]`、继承上下文/skills 全 `false`；
     `policy.json` 的 `ambientExtensions:"deny"`；`DISABLED_FEATURES` 仍含
     `extension-bindings`；`NATIVE_FORBIDDEN_OPTION_KEYS` 仍含 `extensionBindings`；
     项目信任仍是 untrusted（`--no-approve`、`projectTrust:"untrusted"`）；策略扩展仍拒绝
     越权父工具/启动选项/模型发起的 resume/steer/stop；浏览器扩展只允许宿主生成在隔离 native
     目录并带 per-task 绑定；`NATIVE_ALLOWED_PARENT_TOOLS` 不新增 browser/steer/stop；
     `autoResume:false`、高级能力默认关闭、平台门禁仅 macOS arm64 均保持不变；
     `native_execution_enabled()` 自 2026-12-27 `SUPERBOT-BROWSER-FIX` 起为 `true`，默认运行时在
     `native_platform_supported()`（macOS arm64）为 `native`，其他平台为 `legacy`
     （不支持平台与显式 persisted `legacy` 仍 fail-closed/保留 legacy fallback）。
   - `POLICY_VERSION` 在 B1 升到 `2026-12-26.7`；2026-12-27 `SUPERBOT-BROWSER-FIX`
     升至 `2026-12-27.8` 记录 `executionEnabled:true` 与 `blockedBy:[]`。旧
     `policy.json`/`settings.json` 仍按既有 fail-closed 规则拒绝静默覆盖，需要显式迁移。
4. **普通 Agent 浏览器路径 100% 不变。** `/rpc`、`active_tab`、`anvil-browser` CLI、风险/审计/
   配置、普通 Agent 的工具/扩展加载全部不改；`browser-operator` 只是原生 policy/ceiling 中
   的新角色，不进入 Super Bot 通用 `ALLOWED_DISPATCH_AGENTS`（仍为 `scout`/`reviewer`），
   也不影响普通浏览器逻辑。
5. **旧自研 planner 仅保留为未验证平台/显式 legacy 的 fallback。** 2026-12-27
   `SUPERBOT-BROWSER-FIX` 起，已验证平台默认运行时为 `native`，浏览器任务默认走原生
   `browser-operator`；不支持平台与显式 persisted `legacy` 继续使用 legacy planner，原生路径
   自身失败 fail-closed（不静默回退）。真桌面复验完成后再决定是否移除旧 planner/control 代码。
6. **B1 不做运行时接线。** 本任务只落 ADR、策略/角色/补偿控制与单元测试；per-task agent
   markdown、宿主浏览器工具扩展/loopback 绑定、native dispatch/终态映射、steer/stop 接线
   与真桌面/真实模型验收在 B2/B3 实现。

## 安全与策略变化

| 项 | 变化（B1） | 补偿/边界 |
|---|---|---|
| `NATIVE_ALLOWED_AGENTS` | 新增 `browser-operator` | 仅宿主生成的 per-task 角色文件可用；`validate_native_role` 仍拒绝未知/别名/外部 CLI/提权角色 |
| `NATIVE_ALLOWED_TOOLS` / `NATIVE_ROLE_TOOLS` | 新增 `browser`，只映射给 `browser-operator` | 其他角色工具精确不变（不获得 `browser`）；settings 校验按角色精确工具集 |
| `capabilityCeiling.denyExtensions` | 规范值 `true` → `false` | 只允许宿主生成的 per-task `subagentOnlyExtensions` provider；ambient 仍由 `defaultExtensions:[]`、各角色 `extensions:[]`、`ambientExtensions:"deny"`、`extension-bindings` 禁用、untrusted 与策略扩展拒绝；preflight 强制规范值为 `false` 且嵌套 `true` 仍更严格 |
| `subagents.defaultExtensions` / 角色 `extensions` | 保持 `[]` | `validate_settings_value` 精确角色集合/工具/`[]` 校验是承重测试；拒绝非空扩展、`subagentOnlyExtensions` 覆盖键、未知角色、扩大工具、nested/inherit 放松 |
| `extension-bindings` / `extensionBindings` | 保持禁用/拒绝 | 每任务走 agent 文件 + `subagentOnlyExtensions` 路径，不需重新开启 extensionBindings |
| 父工具与项目信任 | 不变 | 策略扩展仍白名单父工具、拒绝 forbidden launch options、`--no-approve`、`projectTrust:"untrusted"` |
| 原生执行门禁/平台 | 2026-12-27 起默认启用已验证平台 | `native_execution_enabled()==true`；默认运行时 `native` 仅 macOS arm64，其他平台 `legacy`；显式 `legacy` 保留；平台门禁仍 fail-closed |
| 普通 Agent 浏览器 | 不变 | `/rpc`、active_tab、`anvil-browser` CLI、风险/审计/配置不动 |

## 后果与风险

- **正面**：浏览器 child 获得真正的多轮规划/操作 loop、detached runner 生命周期的宿主收尾、
  结构化终态与 PI-07 控制路径；不再维护自研 planner/control 协议；主 Bot 保持无工具隔离。
- **风险：ambient 拒绝依赖 settings/agent 校验与策略预检。** 上游 ceiling 在
  `denyExtensions:false` 下不再剥扩展，因此 `validate_settings_value`、
  `defaultExtensions:[]`、每角色 `extensions:[]`、`DISABLED_FEATURES`、
  `NATIVE_FORBIDDEN_OPTION_KEYS` 与 `preflight_native_policy` 的规范 ceiling 断言都是承重控制；
  测试必须覆盖扩权/未知角色/非空扩展/嵌套/继承的拒绝路径。
- **风险：per-task 文件与绑定。** B2/B3 必须把 per-task agent markdown 和浏览器工具扩展
  写在隔离 native agent 目录（0700/0600、无符号链接/越界），并用 per-task token/绑定文件把
  工具调用固定到该任务专属隔离标签页与 `BrowserTarget`，不得回退 `active_tab` 或普通浏览器
  通道。
- **风险：终态与取消/超时。** 宿主必须检查 `structuredOutput.outcome`（`handoff`/`blocked`
  不被上游自动映射），缺失/非法 structured output 必须失败且不自动重试；宿主 deadline、
  一次性 ledger、清理自有 runner/tab、重启标中断不续跑由 PI-04 与 B3 验证。
- **风险：超时与慢模型。** `timeoutMs` 需显式设置且不超过宿主 30 分钟上限（不能沿用旧
  180s/主 Bot 120s）；`httpIdleTimeoutMs` 必须适配慢本地模型（探针显示 1.5s 会 abort 请求）。
- **风险：凭证自动填充。** 已保存凭证的宿主自动填充/复用（后续 §3B）必须留在宿主侧按精确
  origin 解密并填入匹配字段，不暴露给模型/planner/观察/事件/快照/日志；缺字段/OTP/失败则
  handoff。
- **风险/限制：平台与真桌面复验。** 2026-12-27 `SUPERBOT-BROWSER-FIX` 在已验证平台
  （macOS arm64）默认启用 `native_execution_enabled()==true` 与 `native` 默认运行时；
  Windows/Linux/macOS x64 仍由平台门禁 fail-closed 并保留 legacy fallback。真桌面/真实模型
  复验留待后续任务（见 `docs/evidence/superbot-full-flow/browser-fix.md`）。未来如需
  Windows/Linux 原生执行，必须先实现并验证对应平台监督/清理机制，不得静默放宽。
- **回滚**：显式写入 `runtime-mode.json {"schema":1,"mode":"legacy"}` 即回到 legacy 运行时
  （浏览器任务回退 legacy planner；generic native subagent 控制/lifecycle 拒绝）；撤掉本 ADR
  与策略改动（`browser-operator`/`browser` 允许、`denyExtensions:false`、`POLICY_VERSION`）
  可回到 PI-SUBAGENT-03 的 `denyExtensions:true` 规范 ceiling；普通 Agent 浏览器路径不受影响。

## B3a 实施记录（SUPERBOT-BROWSER-03）

- 原生浏览器任务使用独立 owner session `superbot:browser`：bindings、observer tick、
  stop 与派发账本不与通用子代理的 `superbot:main` 混用，浏览器 observer/wake 不会被
  通用任务认领，也不会把主 Bot 结果队列当作浏览器结果通道。
- 浏览器子代理派发复用 `superbot/subagent.rs` 的 PI-08 dispatcher/policy 扩展面，但
  只允许 `browser-operator` 角色、`async=true`、`context=fresh` 与非敏感标签
  `browser:task`；通用 `ALLOWED_DISPATCH_AGENTS` 保持 `scout`/`reviewer` 不变。
- 模型/思考级别由宿主按主 Bot 的 bundled Pi 有效默认解析：读取本地 `settings.json`
  （`defaultProvider`/`defaultModel`/`defaultThinkingLevel`）与有界安全的 `models.json`
  （仅 provider/model id），按「显式 provider+model → defaultModel 唯一匹配 →
  defaultProvider 首模型 → models.json 首模型 → enabled catalog default/single」解析，
  产出 provider-qualified full id（如 `magpie/auto/deepseek-v4.1-flash`）。Browser scope
  使用宿主选择校验（格式/边界/thinking/匹配 catalog 行 thinking ladder；不要求存在已启用
  catalog 行），Generic scope 保持严格 enabled catalog 校验；无法解析、歧义、无效
  settings/models 或 unsupported thinking 时 fail-closed，不从主 Bot 输出、页面或浏览器
  child 接受模型。2026-12-27 `SUPERBOT-BROWSER-MODEL` 更新，详见
  `docs/evidence/superbot-full-flow/browser-fix.md`。
- B3a 的停止/接管控制走既有 PI-04 `execute_stop_or_interrupt`/verified termination
  （宿主发起的可信停止，不改写终态 binding）；PI-07 受信任 UI 审批台账的 steer/stop/
  handoff 与实时 steer 文件收件箱留给 B3b；B3a 对 `steer` 控制消息明确在进度中显示
  “B3b 接入中”并保持任务继续，不静默丢弃。
- **历史记录（B3a 当时）：** `native_execution_enabled()==false`、默认 legacy planner；gate
  打开但平台/原生开关/策略/模型/宿主会话不可用时直接 fail-closed，不静默回退。此状态已被
  2026-12-27 `SUPERBOT-BROWSER-FIX` 取代（见上方决策/下方更新）。

## B3b 实施记录（SUPERBOT-BROWSER-03）

- **宿主受信任浏览器控制（PI-07 复用）**：新增
  `crates/anvil-session/src/native_lifecycle.rs::control_browser_session_run`。它只接受
  `superbot:browser` owner session（常量 `BROWSER_OPERATOR_OWNER_SESSION`），要求
  `confirm=true`、可信 UI `ApprovalRequest`（`ApprovalSource::UserUi`、一次性
  ledger、短 TTL ≤120s（生产每次签发 60s）、session/target 精确匹配）与已验证的 async browser 绑定及
  `asyncDir`；复用既有 `evaluate_control`/`execute_steer_control`/
  `execute_upstream_stop_or_interrupt`/`execute_stop_or_interrupt`，不再写第二套协议。
  `Steer` 写 `asyncDir/control/steer-requests/` 并等待 `status.json /steering/recent`
  的 `delivered`/`failed`/超时回执（不是模型遵从），浏览器路径单次强制最多 1 条 pending；
  `Stop`/`Interrupt` 优先上游 stop/interrupt inbox，未确认时回退到身份验证终止；
  `resume` 不属于浏览器流程，直接拒绝。模型/子结果/文件/autoResume 来源、未知 owner、
  sync/终态/foreign/缺 asyncDir 绑定与重放审批都在写任何 inbox 文件前拒绝。
- **全局能力默认保持关闭**：`control_browser_session_run` 仅在验证 browser owner 与
  async binding 后复制一份局部有效能力视图（`steer=true`/`targetedStop=true`，pending≤1）；
  不改 `AdvancedCapabilitiesConfig::default()`、`advanced_capabilities()`、
  `advanced_capabilities_policy_metadata()` 的 `defaultsDisabled:true`，也不放宽通用
  `control_session_run_with`（能力开关关闭时仍拒绝 steer/targeted stop）。未新增任何模型工具、
  协议或策略版本变化；主 Bot 仍无 steer/stop 工具，dispatcher/策略扩展继续拒绝模型发起
  的控制。
- **Native 浏览器线程控制环**：现有 Superbot control mpsc receiver 不变（sender map 不改），
  主 Bot `steer`/`stop`/`handoff` 命令仍映射到同一 `{type,text}`/`{type}` 消息。native flow
  每次轮询接收控制并驱动 `control_browser_session_run`：`steer` 成功/失败只产生有界安全
  progress（不回显 steer 文本/secret、不终止活跃任务）；`stop` 经 Stop helper/验证终止后
  关闭自有标签页并返回 stopped（不产生迟到结果/wake）；`handoff` 经 Stop helper/验证终止后
  `keep_open=true` 保留标签页并返回 handoff（2026-12-27 起 handoff/failed 终态结果进入有界
  结果队列反馈主 Bot；用户 stopped 不排结果）；`hidden`/`lost` 强制 handoff 保留标签页；
  `command_visible(false)`/`cancel_browser_tasks` 仍发送 stop 并清理关闭；mpsc 断开走宿主
  验证终止并关闭。
- **进度/UI 安全化**：native 进度继续通过既有 `progress` 回调/`apply_browser_progress`
  更新 task kind=`browser` 的 status/detail/step/tabId；detail 由 B2 的步骤/方法/成功标志 +
  经 B2 清理的页面 title + origin+path 组成，native 再次剥离 URL query/fragment 并经
  `redact_output`/控制字符过滤/400 字上限处理，不包含 token/endpoint/prompt/completion
  或页面正文/secret；forced/model/control handoff 发出有界 handoff progress。UI 卡片实时
  状态、浏览器面板固定、steer/stop/handoff 按钮契约保持不变，未改前端序列化形状。
- **重启/陈旧清理与退出**：native 浏览器启动/prepare 前调用 B2
  `BrowserOperatorHost::cleanup_stale(data_dir)`（只删除隔离 native agent 根下三个自有
  生成路径与自有扩展目录；symlink/越界拒绝；foreign 文件/用户目录不碰）；重启
  `reconcile_after_restart` 将 `superbot:browser` running binding 标记 interrupted/
  `requires_user_action`，不自动续跑/重放/wake；Superbot 持久化的 running browser task 在
  `Superbot::new` 标 failed “interrupted by restart”；不自动重开标签页/配置。应用退出仍由
  Tauri `RunEvent::Exit` → Superbot `shutdown`（control stop + join 浏览器线程）+ PI-04
  `shutdown_owned_runs` 终止并标记 owner browser runner interrupted；限制：进程退出会结束
  本进程 loopback tool server 与未持久化的临时监听，清理仅覆盖本宿主拥有的隔离文件/进程，
  不触碰外部浏览器会话或用户目录。
- **测试/证据**：`native_lifecycle` 新增 3 个浏览器控制测试（默认关闭下 steer 收件箱/
  回执 pending·delivered·failed·timeout、1 pending 上限、消息上限、拒绝矩阵与零 inbox 写入、
  stop/interrupt inbox 及验证终止回退）；`superbot::browser::native_tests` 新增/更新 native
  flow 控制与进度/清理测试（共 31）；`superbot::tests` 新增主 Bot steer/stop/handoff/
  visible=false 路由测试并明确重启浏览器任务断言；B4 真桌面/真实模型验收仍待执行。

## 旧 planner 回退/移除计划

- **历史（B1）**：默认 `legacy`，旧 Super Bot 浏览器 planner/control 保持原状作为 fallback。
- **历史（B2/B3）**：实现宿主浏览器工具桥、per-task agent/扩展/绑定、native async dispatch、
  `structuredOutput.outcome` 终态映射、PI-04 生命周期/ledger/deadline/清理与 PI-07 steer/stop；
  用 gate seam/临时验收构建验证，当时默认门禁仍关闭。
- **当前（2026-12-27 `SUPERBOT-BROWSER-FIX`）**：已验证平台默认运行时改为 `native`，浏览器
  默认走原生 `browser-operator`；不支持平台与显式 persisted `legacy` 保留旧 planner fallback。
  真桌面/真实模型复验完成后，再按任务决定是否移除 `superbot/browser/pi.rs`、
  `browser/plan.rs` 与大部分 `runner.rs`/`control.rs`；在那之前不删。

## 为什么不选其它方案

| 方案 | 不选的原因 |
|---|---|
| 继续扩展自研 planner/control 循环 | 重复 Pi 已有的多轮 agent loop，生命周期/后台控制/结构化终态都需自己维护，难以达到原生 child 的连续操作与 detached runner 语义 |
| 让主 Bot 直接拥有浏览器工具 | 主 Bot 必须保持 JSON-only/tool-less；工具权限与用户确认链会绕过宿主隔离/审计边界 |
| 保持 `denyExtensions:true` 并重新开启 `extensionBindings` | 上游 `denyExtensions:true` 会剥掉 `subagentOnlyExtensions`（探针实测 child 只剩 structured_output 失败）；`extensionBindings` 是既定禁用能力，不能重开 |
| 把浏览器工具塞进 ambient/全局扩展 | 会把工具暴露给所有 child/Pi 会话，违反普通 Agent 浏览器隔离与 ambient 拒绝 |
| 由子代理 shell 调用 `anvil-browser`/`bash` | 探针确认隔离 child 没有 `anvil-browser`，且会扩大 shell/MCP 面；不能复用宿主 `dispatch_for_target` 风险/URL/确认链 |
| 在 B1 顺手打开原生执行门禁 | 违反“先策略/ADR，再运行时接线与真桌面验收”的顺序，且平台/用户决定未决 |

## 证据与影响文件

- 探针摘要：`.tmp/browser-probe/SUMMARY.md`；日志：`.tmp/browser-probe/logs/`（本地隔离产物）。
- 策略与测试：`crates/anvil-session/src/native_subagents.rs`、
  `crates/anvil-session/tests/native_subagents_load.rs`。
- Super Bot 通用 dispatch 既有断言随策略变更调整（仍只允许 `scout`/`reviewer`）：
  `src-tauri/src/superbot/actions/dispatch_tests.rs`。
- 后续 B2/B3 影响面（本 ADR 明确但不在此实现）：`crates/anvil-session/src/native_lifecycle.rs`
  （PI-04/PI-07 复用）、`src-tauri/src/superbot/subagent.rs`、`src-tauri/src/superbot/mod.rs`、
  `src-tauri/src/superbot/browser/{host,browser,bridge}.rs`、per-task agent/扩展/绑定文件与
  真桌面验收证据。

## 复杂浏览器回归能力补充（2026-12-27）

真实桌面 + 真实 `magpie/auto/deepseek-v4.1-flash` 复杂 fixture 回归发现两处宿主/运行时
能力缺口，均为**加法式安全修复**，不新增方法、不放宽敏感/交接/URL 策略，也不改普通 Agent
浏览器路径（`/rpc`/`active_tab`/CLI）：

- `browser_runtime.js` 的 `fill` 现在接受非 disabled 的原生 `<select>`：按选项 `value` 或可见
  文本（trim/空白折叠/大小写不敏感）匹配，仍通过既有 `HTMLSelectElement.prototype.value`
  setter 写入并派发 `input`/`change`；未匹配返回 `option_not_found`，disabled/readOnly 仍拒绝
  `not_editable`。`isEditable` 对键盘路径的语义保持不变。
- `browser_runtime.js` 的 `fill` 现在正确写入 `contenteditable` 区域（替换文本并派发
  `input`/`change`），配合 `press Enter` 支持标签 chip 类输入；此前 `setValue` 误用
  `HTMLInputElement` setter 会对非 input 元素抛错。
- 快照行新增 `selected` / `selectedText`（`<option>`/`role=option` 与原生 `<select>`），
  宿主紧凑观察对 checkbox/radio/switch 暴露有界 `checked`、对 option 暴露 `selected`、
  对原生 select 暴露有界 `selectedOption`（新字段均经既有页面文本净化，旧快照负载缺字段时
  安全默认 false/空，且参与观察指纹）；不再让模型盲猜选中状态。
- 生成的 per-task 浏览器扩展对并行 `browser` 工具调用增加模块级 Promise 串行队列（按调用顺序逐个发送到 loopback 端点），避免 Pi 在单轮并行发出多个 fill/click 时触发宿主 4 并发上限的 `503 busy` 错误并迫使模型重试；宿主工具服务器的并发上限/单线程状态锁保持不变。
- `browser-operator` 生成提示增加一行简短用法提示（原生 select 用 `fill` 选项文本/value、
  checkbox/radio/switch 用 `click` 并以观察行 state 字段确认、contenteditable 用 `fill` +
  `press Enter`）。12 个允许方法、参数校验、敏感关键词/密码/验证码 handoff 与安全边界不变。


## SUPERBOT-BROWSER-FIX 更新（2026-12-27）

本更新关闭用户反馈的浏览器任务根因缺口（完整证据见
`docs/evidence/superbot-full-flow/browser-fix.md`）：

- **默认启用原生引擎**：`native_execution_enabled()` 返回 `true`；`runtime-mode.json` 缺失时
  `read_mode` 在 `native_platform_supported()`（macOS arm64）返回 `native`，其他平台返回
  `legacy`；损坏/未知/错误 schema 仍 fail-closed 到 `legacy`；显式 persisted `legacy` 继续
  被尊重。浏览器 `run` 仅在 `native_execution_enabled() && native_platform_supported()` 且
  模式为 `native` 时选 native，未验证平台与显式 `legacy` 保留 legacy planner；native 路径失败
  仍 fail-closed，不静默回退。`POLICY_VERSION` 升到 `2026-12-27.8`，`policy.json`
  `executionEnabled:true`、`blockedBy:[]`。`autoResume:false`、审批/TTL、隔离、单飞、
  `browser-operator` 仅 `browser` 工具、平台 fail-closed 均未放宽。
- **终态结果反馈主 Bot**：`finish_browser_task` 对 `completed`/`handoff`/`failed` 写入有界结果
  队列并唤醒 worker（用户主动 `stopped` 与迟到结果仍不交付）；文本/详情经脱敏与长度上限，
  handoff 保留净化后的凭证附件并提示用户接管/填写凭证卡（不含值/页面正文/secret），failed
  明确说明浏览器任务失败原因。主 Bot 系统提示与 `build_prompt` 任务说明明确仅
  `queued/running` 任务可 steer/stop，终态任务不得 steer/stop 或声称仍在运行，收到终态结果
  必须向用户说明实际结果与下一步（handoff 说明接管/凭证卡，failed 说明原因与建议），无新理由
  不要重复派发同一任务；终态错误信息单前缀、清晰安全。
- **瞬态观察重试**：`browser/operator.rs` 新增纯分类器
  `classify_observation_failure`（页面未加载完成 / snapshot 超时 / 页面到宿主通道沉默 /
  导航中为瞬态）与 `ObservationCore::observe_with_pointer` 有界重试（最多 2 次额外尝试，间隔
  600 ms）；安全/丢失/隐藏/tab-gate/策略/页面凭证、host-block 错误立即永久 handoff，不重试；
  失败后沿用既有 forced handoff 与主 Bot 反馈。page-guard/stale-ref/sensitive-action 检查、
  清理语义与 10 分钟总上限不变。
- **限制**：本任务未做真实桌面/真实模型验收（后续任务）；真实 Windows/Linux/macOS x64 原生
  执行仍未验证并保持 fail-closed。