# PI-SUBAGENT 真实模型桌面验收（macOS arm64 隔离，DeepSeek V4.1 Flash）

2026-12-26（UTC+8）· 工作树 `/Volumes/work/anvil-wt/pi-subagents-20261225` · 分支 `feature/pi-subagents` · 测试时 HEAD `81fa202a330fe97b07159198851014065ed57dd2`（`[PI-SUBAGENT-06] Fix async native rail sealing/duplication`）· 提交主题 `[PI-SUBAGENT-09] Record real deepseek native desktop acceptance`。**本记录只证明 macOS arm64 隔离桌面 + 临时 gate-open 测试构建 + 真实 magpie 端点 `deepseek-v4.1-flash` 的同步/异步单 child UI/模型证据/rail 修复复验；未提交临时门禁补丁，生产 `native_execution_enabled()` 仍为 `false`、默认仍为 `legacy`；未使用真实用户凭据，未触碰 `/Applications/Anvil.app`、真实 `~/.anvil`、`~/.pi`、PATH 外部 Pi/nvm/全局 npm、真实账号/桥/连接器；未合并/推送/tag；Windows 10 22H2/19045、Linux、macOS x64 与真实桌面旧功能全回归仍未验证。**

## 0 · 结果摘要

| 项目 | 结果 | 证据 |
|---|---|---|
| 临时 gate-open TEST build（基线 `81fa202`，未提交补丁） | **PASS** | `temp-build.diff`、`sanitized-build.log`、`model-metadata.json`；启动日志 `executionEnabled=true`；二进制 SHA-256 `5d2f2510164d434516d82c8e92cc23ef27807a0a0b0d1dd892fc42f4c176d8ea` |
| 隔离配置与真实端点（`127.0.0.1:3425/v1`，无 fixture/mock/外部凭据） | **PASS** | `model-metadata.json`；`GET /v1/models` HTTP 200，含 `auto/deepseek-v4.1-flash`（reasoning/tool_call/context_window 等；见 §1.2） |
| 真实模型同步单 child 桌面运行（scout，explicit model/thinking low） | **PASS** | `screenshots/01`–`04`、`sync-panel.ax.json`、`sync-drawer.ax.json`、`lifecycle-summary.json`、`model-metadata.json` |
| 真实模型异步单 child 桌面运行（scout，explicit model/thinking low，host wake） | **PASS** | `screenshots/05`–`07`、`async-panel.ax.json`、`async-drawer.ax.json`、`lifecycle-summary.json`、`model-metadata.json` |
| 异步 rail 修复真桌面复验（`81fa202`） | **PASS** | 面板仅 **1** 行、无匿名重复 `子 Bot`、无 `the run ended before the agent reported back` / `interrupted` 与 `已完成 · 宿主绑定` 并存；`05`–`07` 与 AX/Lifecycle 元数据 |
| 同步 `modeSource=foreground_receipt` 标签修复真桌面复验 | **PASS** | 抽屉显示 `前景回执`（`sync-drawer.ax.json`；`未知来源 (foreground_receipt)` 0 次） |
| 模型/provider/thinking 元数据（隔离会话 JSONL + child meta，仅元数据） | **PASS** | 父/子会话均 `provider=magpie model=auto/deepseek-v4.1-flash`；子 `thinkingLevel=low`；证据 `effective/resolved/observed` 一致；无正文/thinking 文本入库 |
| 异步只唤醒一次、无重复/自动续跑/重试 | **PASS** | `deliveries/` 仅 1 条 `host_wake`；`runs` 共 3 条（sync parent、async parent、1 条 wake），无自动 resume/额外 child |
| 真实用户凭据 / 旧功能桌面回归 / Windows/Linux/macOS x64 / PI-SUBAGENT-08 | **NOT_RUN** | 本轮范围外；生产门禁/默认未改 |

## 1 · 环境、临时构建与隔离

### 1.1 主机与 GUI 工具

- 主机 macOS 15.4.1（24E263）arm64；用户已解锁 GUI 并授权 `agent-desktop` 测试。
- `agent-desktop status`：`platform:"macos"`、`version:"1.0.2"`（tool 2.5），`permissions.accessibility="granted"`、`screen_recording="granted"`、`automation="unknown"`。
- 本轮同时只运行一个自启动 Anvil 实例；窗口 `w-49600`（PID `24734`，`list-windows --app Anvil` 参数 `1180x820 @ 370,84`，标题 `Anvil`）；窗口置前使用 `agent-desktop focus-window --window-id w-49600`。
- 所有键入使用 `agent-desktop --headed type`（headless type 不会提交到 React textarea，既有工具事实）；所有 prompt 为合成指令、无直引号（避免 macOS 智能引号替换）；点击/发送用语义 `agent-desktop click`；截图全部 `agent-desktop screenshot --window-id w-49600`（仅窗口，无全屏）。

### 1.2 临时 gate-open TEST build（不提交）

- 命令：`git worktree add --detach /Volumes/work/anvil-wt/pi-desktop-real-model 81fa202`。
- 仅应用 `docs/evidence/pi-subagent-desktop/temp-build.diff` 等价的 **2 行** 临时补丁到临时工作树（`crates/anvil-session/src/native_subagents.rs`：`native_execution_enabled()` 返回 `true`；`preflight_native_policy` 的 `executionEnabled` 断言匹配 `native_execution_enabled()`）；`git diff` 保存为 `docs/evidence/pi-subagent-desktop/real-model/temp-build.diff`（SHA-256 `4a25b3e88312665f56339d58c305ca8d8cb32f8f40deb81d0551ede8d86f5802`）。**未提交、原工作树未改，生产源仍为 `native_execution_enabled()==false`。**
- 临时工作树复制 `frontend/dist`（来自主工作树 `81fa202`，包含 async rail 修复的 `前景回执`/`Foreground receipt`，`frontend/dist/assets/client-CBfhFono.js` SHA-256 `96eaa4165e0ee935fa32faeca6d82a88ebefea57eb079d7b5fe16f00766c53b4`；`index.html` SHA-256 `c587d50c834b63090182c76b51fb50703adbc6ac3614965d5ce262be823f912c`）与 `vendor/onnxruntime/lib/libonnxruntime.dylib`。
- 专用 target `/Volumes/work/anvil-target-pi-desktop-real`（从本分支既有 target 只读复制预热产物，未改源）：`CARGO_TARGET_DIR=/Volumes/work/anvil-target-pi-desktop-real cargo build --locked --offline -p anvil`，退出码 0，`Finished dev profile in 26.15s`（`sanitized-build.log`）。
- 临时 `.app` 包装：`<tmp>/AnvilDeskAccept.app`（`Contents/MacOS/anvil` 复制上述临时二进制 + 最小 `Info.plist` + 空 `Contents/Resources`），解决 macOS debug 直接执行时 Tauri `resource_dir()` 为 `unknown path` 的工具链事实；**未改 `/Applications/Anvil.app`**。
- 启动日志（`sanitized-app.log`）：`pi: bundled 1.11.0 (node 24.16.0) at <shared-staged-bundle>`；`pi-subagents: startup assertions passed: ... pi 1.11.0, pi-subagents 0.91.0, executionEnabled=true ...`；`policy.json` 中 `executionEnabled:true`、`mode:"native"`、`policyVersion:"2026-12-26.6"`。

### 1.3 隔离配置与真实端点

- 隔离根：`<worktree>/.tmp/pi-desktop-real-model/run1/{data,home,tmp,webview,workspace}`（ignored `.tmp`）；`env -i` 启动环境：
  ```text
  env -i HOME=<tmp>/home TMPDIR=<tmp>/tmp PATH=/usr/bin:/bin:/usr/sbin:/sbin \
    ANVIL_DATA_DIR=<tmp>/data ANVIL_WEBVIEW_DATA_DIR=<tmp>/webview \
    ANVIL_FRONTEND_DIST=<worktree>/frontend/dist \
    ANVIL_BUNDLED_PI_DIR=<shared-staged-bundle> \
    ANVIL_INITIAL_URL=/chat \
    <tmp>/AnvilDeskAccept.app/Contents/MacOS/anvil
  ```
- `<data>/models.json`：provider `magpie`、`baseUrl http://127.0.0.1:3425/v1`、`api openai-completions`、`apiKey` 为本机字面 dummy key（未写入本证据/日志）、model `auto/deepseek-v4.1-flash`（name `DeepSeek V4.1 Flash`, `reasoning:true`, `input:["text"]`, `contextWindow:1048576`, `maxTokens:384000`, cost 全 0）。
- `<data>/settings.json`：`defaultProvider:"magpie"`、`defaultModel:"auto/deepseek-v4.1-flash"`、`defaultThinkingLevel:"medium"`。
- `<data>/pi-subagents/runtime-mode.json`：`{"schema":1,"mode":"native"}`。
- 无 fixture/mock provider、无环境变量 provider override、无外部凭据；本地 magpie 端点为环境提供，仅做只读 HTTP 探测与模型调用（未启动/停止该服务）。
- 端点探测：`curl -s http://127.0.0.1:3425/v1/models` HTTP 200；`auto/deepseek-v4.1-flash` 条目（`/models` 自述）：`display_name "DeepSeek V4.1 Flash"`、`context_window 1000000`、`max_output_tokens 384000`、`reasoning true`、`reasoning_levels ["none","low","high","max"]`、`tool_call true`、`modalities.input ["text","image"]`（仅模型元数据，见 `model-metadata.json`）。
- **隔离 catalog 种子（仅测试数据，不改产品逻辑）：** 首次启动（PID `24085`）自动发现把 `pi|auto/deepseek-v4.1-flash|discovered|enabled=1|is_default=1` 写入 `<data>/catalog.sqlite`；因 `native_model_catalog` 对 `model_id` 调用 `split_provider_id`（要求 `provider/model` 前缀）才能解析出 `provider=magpie` 与 `id=auto/deepseek-v4.1-flash`，停止自启动 PID 后在该隔离 SQLite 写入 custom 行 `pi|magpie/auto/deepseek-v4.1-flash|origin=custom|enabled=1|is_default=1|thinking_levels=["off","minimal","low","medium","high"]|context_window=1048576|max_tokens=384000`，并把自动发现的裸 `auto/deepseek-v4.1-flash` 行置 `enabled=0,is_default=0`。重启后（PID `24734`）模型选择器显示 `pi · magpie/auto/deep…`、思考 `Medium`（`screenshots/01-chat-model-picker.png`）。**这是隔离测试 catalog 种子；生产 catalog 发现/校验未改。**

## 2 · 真实模型同步单 child 桌面运行

- 会话 `pi-1798249928755-0`（`sessions.sqlite`：`runtime_id=pi`, `model=magpie/auto/deepseek-v4.1-flash`, status `idle`）。
- 输入合成 prompt（`--headed type` 到 composer；task 文本在证据中已脱敏，仅记录语义字段）：要求 `subagent` 工具恰好一次，`agent scout`，任务要求子模型只返回固定短结果且禁用工具（任务正文在证据中脱敏），`async false`，`model magpie/auto/deepseek-v4.1-flash:low`，`timeoutMs 120000`，`label desktop-real-sync`，返回后简短回复；点击 `发送`。
- App 日志：`session: pi-1798249928755-0 turn completed in 17052 ms (94 events)`；父 Pi 会话 JSONL 元数据：`model_change provider=magpie, modelId=auto/deepseek-v4.1-flash`、`thinking_level_change medium`，助手消息 `provider=magpie model=auto/deepseek-v4.1-flash thinkingLevel=medium`，先 `stopReason=toolUse`（工具调用）再 `stopReason=stop`。
- 隔离 child 会话 JSONL 元数据（`data/pi-subagents/sessions/<runId>/run-0/session.jsonl`，独立父会话路径）：`model_change provider=magpie, modelId=auto/deepseek-v4.1-flash`、`thinking_level_change low`；助手消息 `provider=magpie model=auto/deepseek-v4.1-flash thinkingLevel=low stopReason=stop`（`content_types` 含 `thinking`,`text`，正文未入库）。Child `_meta.json`：`runId=307309a4-1c97-4318-b37f-767ab3a4fa65`, `agent=scout`, `model=magpie/auto/deepseek-v4.1-flash:low`, `exitCode=0`, `toolCount=0`, `durationMs=5343`, usage `input=2123/output=228/turns=1`。
- 宿主绑定/证据（`lifecycle-summary.json`）：
  - binding `307309a4-…`：`mode=sync`, `operation=single`, `agents=["scout"]`, `label="desktop-real-sync"`, `state=completed`, `stateReason="foreground receipt: isError=Some(false), timedOut=false, cancelled=false, exitCodes=[0]"`, `requiresUserAction=false`, `parent={"pid":24934,...}`。
  - evidence：`identity.identityKind="foreground_receipt"`；`requestedModel={value:"magpie/auto/deepseek-v4.1-flash",source:"explicit_tool_arg",raw:"magpie/auto/deepseek-v4.1-flash:low"}`；`requestedThinking={value:"low",source:"explicit_model_suffix"}`；`effectiveModel={provider:"magpie",model:"auto/deepseek-v4.1-flash",source:"upstream_result"}`；`effectiveThinking={value:"low",source:"upstream_result"}`；`observedAssistant=[{provider:"magpie",model:"auto/deepseek-v4.1-flash",thinking:"low",assistantTurn:1,source:"child_session_assistant"}]`；`resolvedModel` 未回报（如实）；`requestedVsReported="match"`, `thinkingVsRequested="match"`, `status="reported"`；无任务/输出/thinking 文本。
- 桌面 UI（`screenshots/02-sync-completed.png`、`03-sync-panel.png`、`sync-panel.ax.json`、`04-sync-drawer.png`、`sync-drawer.ax.json`）：
  - 「子 Bot / 后台任务」面板仅 **1** 行：`子 Bot同步 scout … 请求模型: magpie/auto/deepseek-v4.1-flash · 实际模型（上游回报）: magpie/auto/deepseek-v4.1-flash 第 1 轮 · 已完成 · 宿主绑定`（task 文本在 AX 中脱敏为长度占位）。
  - 抽屉：`模式 同步` / **`前景回执`**（`modeSource=foreground_receipt` 映射修复生效；`未知来源 (foreground_receipt)` 出现 0 次）、`角色 scout`、`状态来源 宿主绑定`、`错误来源 宿主绑定` + `completed`、`请求模型 magpie/auto/deepseek-v4.1-flash（工具参数显式指定）`、`实际模型（上游回报） magpie/auto/deepseek-v4.1-flash（上游结果）`、`上游解析模型 未回报（子进程助手元数据）`、观测 assistant `magpie/auto/deepseek-v4.1-flash · 第 1 轮 · 隔离子会话记录 · low`、`请求思考级别 low（模型后缀）`、`有效思考级别 low（上游结果）`、模型/思考核对均 `一致`、`证据状态 已回报`；`任务 · 内容已折叠`；`重新连接状态` 可用、`运行中插话` 默认禁用并标注需显式开启。
  - 事件流（`sessions.sqlite`）同步观察最终 `status=completed`, `mode=sync`, `modeSource=foreground_receipt`，无 `interrupted`/错误文本；无旧 `background_worker` 事件串扰。

## 3 · 真实模型异步单 child 桌面运行（rail 修复复验）

- 新会话 `pi-1798250142162-1`（`model=magpie/auto/deepseek-v4.1-flash`）。输入合成 prompt（task 文本脱敏）：`agent scout`、`async true`、`model magpie/auto/deepseek-v4.1-flash:low`、`timeoutMs 120000`、`label desktop-real-async`；点击 `发送`。
- 结果时间线：父 turn `session: pi-1798250142162-1 turn completed in 12621 ms (97 events)`；随后宿主产生 1 条 wake run `pi-1798250142162-1:r1798250155421-2`（`status=completed`, prompt_len 436，仅元数据）；`runs` 共 3 条（sync parent、async parent、1 wake），**无**额外唤醒/重试/自动续跑。
- 隔离 child 会话 JSONL 元数据：`model_change provider=magpie modelId=auto/deepseek-v4.1-flash`、`thinking_level_change low`；助手消息 `provider=magpie model=auto/deepseek-v4.1-flash thinkingLevel=low stopReason=stop`。Child `_meta.json`：`runId=3d4cd52f-2055-47e8-9ebc-a41d644b295b`, `agent=scout`, `model=magpie/auto/deepseek-v4.1-flash:low`, `exitCode=0`, usage `input=2123/output=141/turns=1`；async run `status.json`：`state=complete, pid=25514`。
- 宿主绑定/证据：
  - binding `3d4cd52f-…`：`mode=async`, `operation=single`, `agents=["scout"]`, `label="desktop-real-async"`, `state=completed`, `stateReason="observed terminal state from status-snapshot"`, `deliveryChannel="host_wake"`, `deliveredAtMs=1798250155363`, `nativeNotifyObservedAtMs=1798250159407`, `requiresUserAction=false`。
  - delivery ledger：`lifecycle/deliveries/3d4cd52f-….json` **唯一一条** `{channel:"host_wake", state:"completed", claimedAtMs:1798250155363}`；`deliveries/` 目录文件数 1，无重复 claim。
  - evidence：`effectiveModel={provider:"magpie",model:"auto/deepseek-v4.1-flash",source:"upstream_status"}`（历史另含 `upstream_result`）、`effectiveThinking={value:"low",source:"upstream_status"}`、`launchModel="magpie/auto/deepseek-v4.1-flash:low"`、`resolvedModel={provider:"magpie",model:"auto/deepseek-v4.1-flash",source:"upstream_resolved_model"}`、`observedAssistant=[{provider:"magpie",model:"auto/deepseek-v4.1-flash",thinking:"low",assistantTurn:1,source:"child_assistant_message"}]`；`requestedModel/requestedThinking` 来源同 sync（显式参数/模型后缀）；核对均 `一致`，`status="reported"`；无任务/输出/thinking 文本。
- 进程/套接字元数据（`model-metadata.json`，仅元数据，75 次采样 2026-12-26T01:55:23Z..01:57:40Z）：
  - 自启动 App 后代进程 `25514` 命令行来自 staged bundle：`<shared-staged-bundle>/node/bin/node --import …`（长参数已脱敏），`lsof` 采样到 `127.0.0.1:54369->127.0.0.1:3425 (ESTABLISHED)`（4 次采样，与 async run `pid=25514` 一致）。
  - 父进程 PID `25461` 采样到 `127.0.0.1:54365/54368->127.0.0.1:3425 (ESTABLISHED)`；wake 阶段 PID `25625` 采样到 `127.0.0.1:54372->127.0.0.1:3425`。确认真实端点 `127.0.0.1:3425` 被使用（非 fixture/本地 mock）。
- 桌面 UI（`screenshots/05-async-completed.png`、`06-async-panel.png`、`async-panel.ax.json`、`07-async-drawer.png`、`async-drawer.ax.json`）：
  - 「子 Bot / 后台任务」面板 **恰好 1 行**：`子 Bot异步 scout … 请求模型: magpie/auto/deepseek-v4.1-flash · 实际模型（上游回报）: magpie/auto/deepseek-v4.1-flash 第 1 轮 · 已完成 · 宿主绑定`（AX 中 task 脱敏）。AX 中 `子 Bot 共 2`/匿名 `子 Bot`/`the run ended before the agent reported back`/`interrupted` 均 **0** 次；`子 Bot异步` 1 行；旧 legacy 行 0。
  - 抽屉：`模式 异步 / 子代理通知`（`modeSource=subagent_notify`；无 `未知来源`）、`角色 scout`、`状态来源 宿主绑定`、`请求模型 magpie/auto/deepseek-v4.1-flash（工具参数显式指定）`、`实际模型（上游回报） magpie/auto/deepseek-v4.1-flash（上游状态）`、`上游解析模型 magpie/auto/deepseek-v4.1-flash（子进程助手元数据）`、观测 assistant `magpie/auto/deepseek-v4.1-flash · 第 1 轮 · 子进程助手消息 · low`、`请求思考级别 low（模型后缀）`、`有效思考级别 low（上游状态）`、模型/思考核对 `一致`、`证据状态 已回报`、`任务 · 内容已折叠`。
  - 观测（非阻塞）：异步抽屉末行显示 `这次委派没有留下内容。`（async rail 摘要不带 child 结果正文），实际子结果通过唤醒轮消息在 transcript 显示（内容在 AX 中已脱敏，仅窗口截图可见）；不将“无正文”当缺陷或伪造内容。
- **rail 修复真桌面复验结论：** 对比 `docs/evidence/pi-subagent-desktop/acceptance.md` §4.2/§5.2 记录的修复前问题（重复 2 行/匿名 `子 Bot`/`interrupted`+`the run ended before the agent reported back` 与绑定状态并存），本次真实 deepseek async 运行在 `81fa202`（含 store/rail/service 与前端归并修复）上**仅 1 行、无匿名重复、无伪造错误封口、状态 `已完成 · 宿主绑定`、1 条 `host_wake` ledger**；同步行 `modeSource=foreground_receipt` 标签也显示 `前景回执`（修复前 `未知来源 (foreground_receipt)`）。`sessions.sqlite` 仍保留原始异步收据与跨 turn 通知观察（事件层如实记录），UI rail 归并为 1 行且无错误。**本轮未发现需要新增生产修复的缺陷**（仅隔离 catalog 种子事实，见 §4）。

## 4 · 观察、限制与残余风险

- **仅临时 gate-open TEST build 证据：** 生产源 `native_execution_enabled()` 仍为 `false`，默认运行时仍 `legacy`，`policy.json executionEnabled:false`（提交代码未改）；临时补丁不提交。真实用户仍无法在 native 模式执行对话；门禁翻转/默认切换仍需用户明确决定并完成后续跨平台/全回归。
- **native catalog provider 前缀观察（非本轮缺陷/未改产品逻辑）：** `native_model_catalog` 从 host catalog 的 `pi` enabled 行按 `split_provider_id(model_id)` 拆出 provider + id；Pi 自动发现写入的 `model_id` 是 `models.json` 里的裸模型名（此处 `auto/deepseek-v4.1-flash`），会被拆成 provider `auto`/id `deepseek-v4.1-flash`，不能匹配显式请求 `magpie/auto/deepseek-v4.1-flash`。本轮按任务允许在隔离 `catalog.sqlite` 预置 custom 行 `magpie/auto/deepseek-v4.1-flash` 后验证通过；真实部署若使用带 `/` 的模型 id + 自定义 provider（如 magpie），显式 provider-qualified native 子模型请求需要在 catalog 中发现/维护 provider 前缀（后续 catalog/native wiring 评审项，本轮不改代码）。
- **未使用真实用户凭据：** `apiKey` 为字面本地 dummy key，未记录；数据/HOME/TMP/webview 全在 ignored `.tmp`；未读取/触碰 `/Applications/Anvil.app`、`~/.anvil`、`~/.pi`、PATH Pi/nvm/全局 npm、真实 bridge/连接器/渠道/账号；本地 magpie 端点为环境提供、本轮仅只读探测与模型请求。
- **能力开关默认关闭：** 本轮未启用 `capabilities.json` 高级能力（steer/targetedStop/explicitResume/streaming/fanout/workflow 全默认 off）；仅验证 sync/async 单 child、默认 host wake 与 UI 模型证据/rail。`workflowScripts:true` 仍拒绝。
- **未测/未宣称：** Windows 10 22H2/19045、Linux、macOS x64 真机；真实桌面旧聊天队列/流式/停止/通知、真实 `background_worker`、连接器/渠道/会议/定时/浏览器全回归；PI-SUBAGENT-08 超级 Bot/浏览器边界；真实用户账户/凭据/桥；`native_execution_enabled()` 翻转与默认切换。**本次只证明 macOS arm64 隔离桌面真实模型 sync/async 单 child 与 rail 修复复验。**
- **脱敏边界：** 截图仅 `--window-id w-49600` 窗口截图（合成 UI，无全屏内容）；AX JSON 中 prompt/task/助手回复/结果正文均替换为长度占位；`model-metadata.json`/`lifecycle-summary.json` 仅保留模型/状态/时间/计数等元数据，不含 prompt/completion/thinking/凭据；`sanitized-app.log`/`sanitized-build.log` 已替换绝对路径，不含 `/Users/winterchen`。

## 5 · 关键命令与退出码

| 阶段 | 命令（关键） | 退出/结果 |
|---|---|---|
| 宿主探测 | `agent-desktop status` / `list-windows --app Anvil` | exit 0；permissions granted；初启窗口 `w-49596`（PID 24085），重启后 `w-49600`（PID 24734） |
| 临时构建准备 | `git worktree add --detach /Volumes/work/anvil-wt/pi-desktop-real-model 81fa202`；复制 `frontend/dist`、`vendor/onnxruntime/lib/libonnxruntime.dylib`；应用 2 行 diff | exit 0；`temp-build.diff` 已保存 |
| 临时构建 | `CARGO_TARGET_DIR=/Volumes/work/anvil-target-pi-desktop-real cargo build --locked --offline -p anvil` | exit 0；26.15s；binary SHA `5d2f2510…d8ea` |
| 隔离端点探测 | `curl -s --max-time 5 http://127.0.0.1:3425/v1/models` | HTTP 200；含 `auto/deepseek-v4.1-flash` 元数据 |
| 首次启动/目录 | `env -i … ANVIL_INITIAL_URL=/chat <tmp>/AnvilDeskAccept.app/Contents/MacOS/anvil`（PID 24085） | exit 0（进程）；`bundled 1.11.0`、`executionEnabled=true`；catalog 自动发现裸模型行 |
| catalog 隔离种子 | `sqlite3 <data>/catalog.sqlite "UPDATE …; INSERT/UPDATE … magpie/auto/deepseek-v4.1-flash …"` | exit 0；custom row enabled/is_default=1，裸行 disabled |
| 重启应用 | 同 env 启动（PID 24734） | exit 0；`executionEnabled=true`；模型选择器 `pi · magpie/auto/deep…` / Thinking `Medium`（`screenshots/01`） |
| 同步运行 | `agent-desktop snapshot --window-id w-49600 -i --compact`；`--headed type <composer-ref> <synthetic prompt>`；`click <发送>` | type `delivered_verified`；`turn completed in 17052 ms (94 events)`；binding sync completed；1 行 rail；`前景回执` |
| 异步运行 | 新会话；同法 `--headed type` + `click <发送>`；后台 metadata-only 进程/套接字 monitor | `turn completed in 12621 ms (97 events)`；async binding completed；wake run 1 次 completed；delivery ledger 1 条 `host_wake` |
| 截图/AX | `agent-desktop screenshot --window-id w-49600 <png>`；`snapshot --window-id w-49600 --compact` | exit 0；7 张窗口截图；AX 快照已脱敏提交 |
| 元数据提取 | Python 只读解析隔离 `session.jsonl`/`_meta.json`/binding/evidence/delivery/`sessions.sqlite` 元数据 | exit 0；无 prompt/completion/thinking 文本输出；`model-metadata.json`/`lifecycle-summary.json` |
| 清理 | `kill -TERM 24085` / `kill -TERM 24734`（自启动 App）；`kill -TERM 25365`（自启动 monitor）；`agent-desktop list-windows --app Anvil`；`ps` 扫描 | App/监控退出；`list-windows` `APP_NOT_FOUND`；无本 Task 残留进程；`git worktree remove --force` 临时工作树 + 删除专用 target |

## 6 · 清理确认

- 自启动 App PID `24085`、`24734` 已 `kill -TERM` 并确认退出；`agent-desktop list-windows --app Anvil` 返回 `APP_NOT_FOUND`（无本 Task 窗口）；后台 metadata-only monitor PID `25365` 已终止。
- `ps` 扫描确认无 `AnvilDeskAccept`、`pi-desktop-real-model`、`bundle-final`/staged bundle、`async-subagent-run` 或子 Pi/node 残留进程；其他 worktree/用户进程未触碰。
- 临时 detached 工作树 `/Volumes/work/anvil-wt/pi-desktop-real-model` 已 `git worktree remove --force`，专用 target `/Volumes/work/anvil-target-pi-desktop-real` 已删除；ignored `.tmp/pi-desktop-real-model` 仅保留本地原始日志供检查（不提交）。
- 未触碰 `/Applications/Anvil.app`、真实 `~/.anvil`/`~/.pi`、真实凭据/账号/桥/连接器；未合并/推送/tag；提交仅包含 docs 证据与决策记录更新；生产代码/门禁/默认未改（`native_execution_enabled()` 仍 `false`、默认 `legacy`）。

## 7 · 证据路径

- 窗口截图（仅窗口）：`docs/evidence/pi-subagent-desktop/real-model/screenshots/01-chat-model-picker.png` … `07-async-drawer.png`。
- 脱敏 AX JSON：`sync-panel.ax.json`、`sync-drawer.ax.json`、`async-panel.ax.json`、`async-drawer.ax.json`（prompt/task/completion/result 文本为长度占位）。
- 元数据证明：`model-metadata.json`（临时构建/端点/隔离配置/catalog 种子/会话 JSONL 模型与 thinking 元数据/进程套接字 monitor/前端 dist hash）、`lifecycle-summary.json`（bindings/evidence/deliveries/runs/event 计数/sub_agent 观察元数据）。
- 构建/日志/补丁：`temp-build.diff`、`sanitized-build.log`、`sanitized-app.log`。
- 相关既有证据：`docs/evidence/pi-subagent-desktop/acceptance.md`（fixture 桌面验收）、`docs/evidence/pi-subagent-desktop/async-rail-fix.md`（`81fa202` 修复说明）、`docs/evidence/pi-subagent-09/desktop/`（fixture 桌面证据）。
