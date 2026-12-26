# PI-SUBAGENT-06/07/09 macOS 真实隔离桌面验收（2026-12-26）

分支 `feature/pi-subagents`（基线 `d6c169d`；随后修复提交 `3431bf0`）· 用户已解锁 macOS GUI 会话并明确授权 `agent-desktop` 真桌面测试 · **本记录只证明 macOS arm64 隔离桌面（bundled Pi 1.11.0 + pi-subagents 0.91.0 + loopback 确定性 fixture provider）的 UI/控制验收；真实模型/凭据、Windows 10 22H2/19045、Linux/macOS x64、真实桌面旧聊天/连接器/渠道/会议/定时/浏览器全回归仍未验证。未合并/推送/tag；未改默认 `legacy`；生产 `native_execution_enabled()` 保持 `false`。**

## 1 · 环境、隔离与工具

- 主机：macOS 15.4.1 (24E263) arm64；`agent-desktop` 1.0.2 (tool 2.5)；`agent-desktop status`：accessibility/screen_recording=`granted`；`list-displays` 返回 1920x1080 display `id=2`（此前记录的 `session_id:null`/`list-displays:[]` 阻塞不再存在）。
- 所有 GUI 运行均使用 `env -i` 最小环境 + 独立临时 `HOME/TMPDIR/data/webview`，只读取：
  - `ANVIL_FRONTEND_DIST=<worktree>/frontend/dist`
  - `ANVIL_BUNDLED_PI_DIR=<worktree>/.tmp/pi-subagent-02/bundle-final`（bundled Node 24.16.0 / Pi 1.11.0 / pi-subagents 0.91.0）
  - `ANVIL_INITIAL_URL=/chat`
  - 未触碰 `/Applications/Anvil.app`、真实 `~/.anvil`、`~/.pi`、PATH pi/nvm/global npm、真实 bridge/连接器/渠道/接收人/凭据、真实数据库/窗口/进程；所有 prompt/task 为合成字符串；无外部网络。
- 临时 base：`<worktree>/.tmp/pi-subagent-desktop/{closed,open,legacy,provider,evidence}`；隔离日志中未出现 `/Users/winterchen` 或真实 `~/.pi`、`~/.anvil`。证据已复制并脱敏到 `docs/evidence/pi-subagent-09/desktop/`（PNG 仅 `--window-id` 窗口截图，不含全屏用户内容；`sanitized-*.log` 已替换绝对路径）。
- **macOS debug 直接执行限制（工具链事实，非产品 bug）：** 直接执行 debug `anvil` 二进制时 Tauri `resource_dir()` 返回 `unknown path`，`bundled::load` 在读取 `ANVIL_BUNDLED_PI_DIR` 前先失败（日志 `pi: bundled runtime unavailable ... cannot locate Anvil's install resources: unknown path`，截图 `00-direct-debug-no-bundle.png`；与 `docs/evidence/superbot-gate/desktop-acceptance.md` 记录一致）。本次用临时 `.app` 包装（`<temp-base>/AnvilDeskAccept.app/Contents/MacOS/anvil` 复制同一二进制 + 最小 `Info.plist` + `Contents/Resources`）启动，`resource_dir()` 正常，随后 `ANVIL_BUNDLED_PI_DIR` 生效；**未改动 `/Applications/Anvil.app` 或安装包**。正式 `.app` 安装不受此开发态限制。

## 2 · 提交构建（门禁关闭）真实桌面检查

- 二进制：`/Volumes/work/anvil-target-pi/debug/anvil`（2026-12-26 07:09 构建，SHA-256 `005e8f5186862dc091210d3c30343ba2accee995ffbb642de5d0a3875a69b6e3`，对应 `5e2cbae`/`d6c169d` 的 `native_execution_enabled()==false`）。
- 隔离 native 会话：预写 `<data>/pi-subagents/runtime-mode.json` = `{"schema":1,"mode":"native"}`、`<data>/models.json`（loopback fixture provider，未启动服务，仅 catalog 发现）与 `settings.json`。
- PID `81301`，窗口 `w-49509`（`1180x820 @ 370,84`，标题 `Anvil` / webarea `对话 · Anvil`）。
- 启动日志（`sanitized-gate-closed-app.log`）：`pi: bundled 1.11.0 (node 24.16.0)`；`pi-subagents: startup assertions passed: ... executionEnabled=false ...`；`pi-subagents: runtime mode=native (execution stays fail-closed: native Pi subagents chat execution remains disabled: ... keep the runtime switch at legacy and native execution disabled; legacy extension install skipped)`；`layout-probe: viewport=1180x820 ... overflow=false`。
- 真实桌面操作与结果：
  - `/chat` 渲染正常；模型选择器显示 `pi · family/model-a`；无任何 Pi/node 子进程（`pgrep -P 81301` 为空）。
  - `--headed type @s3js7j8nhg9yul:e17 "SYNC_ONE..."` → 点击 `发送`：会话创建但立即失败，UI 显示真实 fail-closed 原因（`02-gate-closed-error.png`；AX `gate-closed-snapshot.json`）：
    `本轮失败：not_found: native Pi subagents chat execution remains disabled: PI-SUBAGENT-05 adapter/model normalization, PI-SUBAGENT-06 UI/controls/wiring, PI-SUBAGENT-07 advanced orchestration capabilities ... keep the runtime switch at legacy and native execution disabled`（并附 policy invalid/config 原因，因门禁关闭时未生成执行态配置）。`sessions.sqlite`：1 session `failed`、0 runs、0 events。
  - 历史可读：点击侧栏 `New chat · model-a 0 条消息`（`@s3fxhkq8adrz84:e13`）后会话重新载入并保留失败消息（`gate-closed-history-snapshot.json`）。
- **默认 legacy 未受影响：** 另起隔离 base（无 `runtime-mode.json`）启动同一构建，PID `87558`/窗口 `w-49520`：`data/pi-subagents` 目录未创建；日志无 `pi-subagents` 行；`pi: bundled` 正常、`/chat` 渲染（`03-legacy-default-chat.png`、`legacy-default-snapshot.json`、`sanitized-legacy-default-app.log`）。提交代码的门禁/默认值未改，真实对话仍 legacy/fail-closed。

## 3 · 临时 gate-open TEST BUILD（不提交）

- 临时 detached worktree：`/Volumes/work/anvil-wt/pi-desktop-acceptance`（基线 `d6c169d`，随后复制修复提交的 `pi.rs`）；专用 target：`/Volumes/work/anvil-target-pi-desktop`（不复用其他活跃 worktree 的 target）。临时工作树复制 `frontend/dist` 与 `vendor/onnxruntime/lib/libonnxruntime.dylib`（后者为 `tauri.macos.conf.json` 资源路径必需，首次 build 因缺少该文件失败，退出码 1，记录于 `.tmp` 日志；补齐后 build 成功 19.68s）。
- **临时补丁（仅测试构建，不提交，见 `docs/evidence/pi-subagent-desktop/temp-build.diff`，机器可读副本 `docs/evidence/pi-subagent-09/desktop/temp-build.diff`）：**
  - `crates/anvil-session/src/native_subagents.rs`：`native_execution_enabled()` 返回 `true`（提交版保持 `false`）。
  - `crates/anvil-session/src/native_subagents.rs`：`preflight_native_policy` 的 `executionEnabled` 断言改为匹配 `native_execution_enabled()`（使测试构建的测试态 policy 能通过 start-up preflight；生产断言仍要求 false）。
  - 未提交、未改默认开关、未削弱生产代码；原工作树 `native_execution_enabled()` 仍为 `false`。
- 构建命令：`CARGO_TARGET_DIR=/Volumes/work/anvil-target-pi-desktop cargo build --locked --offline -p anvil`（exit 0）；临时二进制 SHA-256 `3a6f088ab50b036e903b46a68ad1c6aee693e04f7844893876b99d917ee435f3`；启动日志 `startup assertions passed ... executionEnabled=true`（`sanitized-open-app-fixed.log`）。
- **确定性 loopback provider**：`<temp-base>/provider/provider.mjs` 用 bundle 自带 Node 24.16.0，监听 `127.0.0.1:47891`，OpenAI-compatible SSE；按合成 prompt 标记返回确定的 `subagent` 工具调用/子响应（`SYNC_ONE`/`ASYNC_ONE`/`ASYNC_LONG`/`ASYNC_STEER`；子任务 `FIXTURE_CHILD_TASK_*`，`CHILD_LONG`/`CHILD_STEER` 先调用 `bash sleep 45/14` 用于观察运行态与控制）。日志仅记录 seq/kind/marker/model/reasoningEffort/工具名/`sawSteerMarker` 等元数据，不含 prompt/正文/thinking/凭据（`sanitized-fixture-provider-final.log`）。无外部依赖/网络；未读取真实用户数据。
- **隔离 provider/catalog 配置：** `<data>/models.json` provider `fixture`（`api: openai-completions`, dummy key `fixture-dummy-key`, `baseUrl http://127.0.0.1:47891/v1`, models `family/model-a` / `family/model-b` / `deterministic-1`），`settings.json` `defaultProvider=fixture, defaultModel=family/model-a`；<data>/catalog.sqlite` 预置 custom 模型 `runtime_id=pi, model_id=fixture/family/model-a, origin=custom, enabled=1, is_default=1`（使 `native_model_catalog` 解析出 provider `fixture` + id `family/model-a`，与子任务显式模型 `fixture/family/model-a:low` 及上游 effective 对齐；模型选择器显示 `pi · fixture/family/mod...`）。**此 catalog 自定义行为仅测试 fixture 配置，不改产品逻辑。**
- `capabilities.json`：先缺省（全部默认关闭），随后在测试 data 根写入 `streamingProgress/steer/targetedStop/explicitResume=true`、`boundedFanout/workflowScripts=false`（`capabilities-enabled-temp.json`；仅临时数据，未提交/未改默认）。

## 4 · 真实桌面 UI / 控制验收结果（PID 88197，窗口 `w-49531`，`1180x820`；修复后复验 PID 8212，窗口 `w-49559`）

所有 `--window-id` 截图与 AX 快照见 `docs/evidence/pi-subagent-09/desktop/`。默认语言 zh-CN，后经设置页真实菜单切换 en-US。

### 4.1 同步单 child（显式 model/thinking）

- Prompt：`SYNC_ONE: Use the subagent tool exactly once for the fixture task, then respond briefly.`（composer `--headed type @s3js7j8nhg9yul:e17`、发送 `@s28cucwxdotzmn:e22`）。
- Provider 元数据：父 `model=family/model-a, reasoning_effort=medium, hasSubagentTool=true`，发出 1 次 `subagent` 工具调用（`agent=scout, async=false, model=fixture/family/model-a:low, label=desktop-sync`）；子请求 `model=family/model-a, reasoning_effort=low`；父续写完成。App 日志 `session: ... turn completed in 1184 ms (17 events)`。
- 绑定/证据（`lifecycle-summary.json`）：`mode=sync`, `operation=single`, `agents=[scout]`, `requested.model=fixture/family/model-a`, `requested.thinking=low`, `state=completed`, `requiresUserAction=false`；evidence `requestedModel.source=explicit_tool_arg`, `requestedThinking.source=explicit_model_suffix`, `effectiveModel={provider:fixture, model:family/model-a, source:upstream_result}`, `effectiveThinking=low`, `observedAssistant=[fixture/family/model-a, turn 1, source=child_session_assistant]`, `resolvedModel` 未回报（如实），`requestedVsReported=match`, `thinkingVsRequested=match`, `status=reported`；无 prompt/任务/输出/thinking 正文入库。
- UI（`05-open-sync-completed.png`、`06-open-sync-panel-zh.png/json`、`07-open-sync-drawer-zh.png/json`）：
  - composer 行出现 `子 Bot 共 1`（`aria-label=子 Bot / 后台任务`）；面板行 `子 Bot 同步 scout ... 请求模型: fixture/family/model-a · 实际模型（上游回报）: fixture/family/model-a · 第 1 轮 · 已完成 · 宿主绑定`。
  - 抽屉：模式 `同步`、角色 `scout`、状态来源/错误来源 `宿主绑定`、请求模型 `fixture/family/model-a`（`工具参数显式指定`）、实际模型（上游回报）`fixture/family/model-a`（`上游结果`）、上游解析模型 `未回报`（来源 `子进程助手元数据`）、观测 child assistant `fixture/family/model-a · 第 1 轮 · 隔离子会话记录 · low`、请求思考 `low`（`模型后缀`）、有效思考 `low`（`上游结果`）、模型核对/思考核对 `一致`、证据状态 `已回报`；任务正文折叠（`内容已折叠`），结果 `FIXTURE_CHILD_OK` 折叠/有界；`重新连接状态` 可用，`运行中插话` 禁用并明确标注需要显式开启开关；无旧 `background_worker` 行/旧 worker 事件串扰。
  - 轻微发现：同步行模式来源显示 `未知来源 (foreground_receipt)`（UI 映射缺 `foreground_receipt` 键；诚实回退，未改代码，见 §5）。

### 4.2 异步单 child、通知/唤醒一次与模型证据

- Prompt：`ASYNC_ONE: ...`（新会话 `pi-1798246044671-1`）。
- Provider 元数据：父发出 1 次 `subagent` 工具调用（`async=true, label=desktop-async`）；子请求 1 次（`CHILD_ASYNC`, `reasoning_effort=low`）后返回 `FIXTURE_CHILD_OK`；随后父被宿主唤醒 1 次（`kind=other marker=OTHER`，返回 `FIXTURE_WAKE_ACK`）。
- 绑定/证据：`runId=7552f957-0d68-4283-b77b-b4d6d1e395e2`, `mode=async`, `operation=single`, `state=completed`, `deliveryChannel=host_wake`, `deliveredAtMs=1798246046575`, `requiresUserAction=false`, `upstreamSessionId` 隔离会话文件；evidence `effectiveModel=upstream_status/upstream_result`（历史保留）、`effectiveThinking=low`、`launchModel=fixture/family/model-a:low`、`resolvedModel=fixture/family/model-a`（`upstream_resolved_model`）、`observedAssistant` 来自隔离会话/事件，`requested` 来源显式参数/模型后缀。
- 一次性唤醒：`deliveries/7552f957-...json` 唯一一条 `{channel: host_wake, state: completed, claimedAtMs: 1798246046575}`；`sessions.sqlite` 仅 1 条 wake run（`r1798246046658-4`，prompt `后台 worker「scout」已完成任务... native subagent run 7552f957...`）并完成 `FIXTURE_WAKE_ACK`；无重复 claim/重放。`autoResume:false`，无自动续跑。
- UI（`08-open-async-panel-zh.png/json`，修复前；`30-fixed-async-no-widget-json.png/json` 修复后）：面板显示 `异步`、`scout`、请求/实际模型、`已完成 · 宿主绑定`；异步行与旧 legacy 分区不混行。
- **发现两个真实原生异步 UI 缺陷（见 §5）：** 修复前每次 async 都在 transcript 出现两条 `扩展面板: PI_SUBAGENT_ASYNC_JSON:{...}` 原始快照噪音（已在 `3431bf0` 修复并真桌面复验 0 次）；以及父 turn 结束时 `seal_open_subagents` 把同步/异步 rail 行封成 `the run ended before the agent reported back`/`interrupted`，导致异步出现 2 行（一行匿名 `子 Bot`/`Sub-bot`）且错误文本与宿主绑定状态同时显示（**随后已在代码/测试中修复，见 §5.2 与 `async-rail-fix.md`；真实桌面复验 NOT_RUN**）。

### 4.3 默认 capabilities 全部关闭时的控制矩阵

- 长异步运行（Prompt `ASYNC_LONG`，子 `bash sleep 45`；`09-open-long-live-default-zh.png/json`、`10-open-long-live-drawer-default-zh.png/json`）：抽屉显示 `异步`、`运行中`、`宿主绑定`；按钮 `重新连接状态`、`中断`、`停止`，`运行中插话` 禁用且 `aria-label` 明确 `当前宿主未启用原生运行中插话（需显式开启开关）`；无自动重放/续跑。
- 停止确认取消（`11-open-stop-confirm-default-zh.png`）：点击 `停止` 出现内联确认 `确认停止这个原生运行？不会自动重试或切换模式。`，点击 `取消` 确认消失，binding 仍 `running`。
- 停止确认执行（`12-open-stop-applied-default-zh.png/json`）：再次 `停止` → `确认`；binding `state=cancelled`, `stateReason=stopped by trusted UI user action; no retry`, `requiresUserAction=true`；回执 `操作回执 / 宿主已接收并执行`；UI `已停止`；无残留 runner/child 进程；`deliveryChannel` 空（不唤醒/不重试）。
- 续跑计划（默认 `explicitResume=false`；`13-open-resume-confirm-default-zh.png`、`14-open-resume-planned-default-zh.json/png`）：出现 `续跑（新子任务）`，确认文案 `确认续跑？宿主会校验新子任务，不会自动启动或改写旧运行。`（无消息输入）；确认后回执 `宿主已校验续跑计划；尚未启动新子任务`（`phase=planned, started=false`），binding 仍 `cancelled`，绑定数量不变、无新 child。
- 无自动续跑/重试：上述 `cancelled`/`interrupted` 运行未产生新 child；`sessions.sqlite` 无额外 child 请求。

### 4.4 显式开启高级能力（临时 `capabilities.json`）后的控制矩阵

- **运行中 steer**（`ASYNC_STEER`，子 `bash sleep 14`；`15-open-steer-confirm-enabled-zh.png/json`、`17-open-steer-receipt-queued-zh.png/json`）：抽屉显示 `运行中插话: 向运行中的子任务发送插话；回执不代表模型遵从` 可用；点击弹出内联确认含 `插话模式` 下拉（steer/follow_up/auto）与 `插话内容（仅发送给运行中的子任务，不写入日志）`；`--headed type` 输入 `FIXTURE_STEER_MSG ...` 后确认；回执显示 `操作回执 / 宿主已接收并执行 / 上游投递状态 已排队 / 回执不代表模型遵从`（不伪造 compliance）；临时 data `control/steer-inbox-closed.json` 在完成后关闭；provider 日志记录子进程后续 2 次请求 `sawSteerMarker:true`（实际输入送达子模型）。若运行已终态再确认 steer，宿主明确拒绝并显示 `宿主操作失败：run ... is terminal (completed); steer is refused for a terminal target`（`16-open-steer-terminal-refusal-zh.png/json`），不伪造成功。
- **目标停止（targetedStop）**（`ASYNC_LONG`，`18-open-long-enabled-controls-zh.png/json`、`19-open-targeted-stop-applied-zh.png/json`）：点击 `停止`→`确认`；binding `state=cancelled`, `stateReason=stopped by trusted UI user action (upstream stop inbox); no retry`, `requiresUserAction=true`；asyncDir `control/stop-inbox-closed.json`（`closedAt`）与 `control/steer-inbox-closed.json`（`state=stopped`）；回执 `宿主已接收并执行`；无残留 runner/child；未按 PID 杀。
- **中断（interrupt）**（`20-open-interrupt-confirm-zh.png/json`、`21-open-interrupt-applied-zh.png/json`）：确认文案 `确认中断这个原生运行？之后需用户显式续跑。`；确认后 binding `state=interrupted`, `stateReason=interrupted (paused) by trusted UI user action via upstream interrupt inbox; requires an explicit new child to resume`, `requiresUserAction=true`；asyncDir control 关闭 `state=paused`；UI `已中断` + `操作回执 / 宿主已接收并执行`；未自动续跑。
- **显式续跑（explicitResume）应用**（`22-open-resume-apply-confirm-zh.png/json`、`23-open-resume-applied-zh.png/json`）：`续跑（新子任务）` 确认出现必填文本框 `续跑消息（已开启显式续跑，将创建新子任务并重新校验角色/模型/期限/配额）`；输入 `FIXTURE_STEER_MSG resume after interrupt` 确认；宿主启动隔离控制 Pi 经上游 `resume` RPC 创建新 run `1e11ff7e-eaf2-4aba-9a56-b903f84b8f1e`（`state=running`, `resumedFrom=6cb2797d...`，旧 run 仍 `interrupted`；provider 记录新子请求含 resume 消息标记）；UI 回执 `宿主已接收并执行`；新 run 后完成并由 host wake 交付一次（`deliveries/1e11ff7e...json`）。**观察：**该 host-resume 新绑定没有独立 `evidence/<runId>.json`（13 bindings / 12 evidence），状态卡可显示但模型证据不完整；记录为残余风险/后续项。
- **中英文标签**（`24-open-panel-en.png/json`、`25-open-drawer-en.png/json`、`27-en-live-drawer-controls.png/json`、`28-en-stop-confirm.png/json`、`29-en-stop-applied.png/json`）：通过设置页真实菜单 `Interface language` 从 `简体中文` 切到 `English`（点击 combobox `界面语言`/`Interface language`，`list-surfaces` 菜单两项，点击 `English` menuitem；日志 `i18n: language=en-US htmlLang=en-US`）。英文面板显示 `Sub-bots / Background tasks`、`Sub-botAsync`、`Requested model`、`Effective model (upstream reported)`、`Host binding`；英文抽屉显示 `Mode`/`Role`/`Error source`/`Requested thinking`/`Effective thinking`/`Model check: Match`/`Thinking check: Match`/`Evidence status`；英文控制显示 `Reattach status`/`Interrupt`/`Stop`/`Resume (new child)`/`Steer: Send a steer message to a running child; a receipt is not model compliance` 与禁用文案；英文确认 `Stop this native run? It will not be retried or switched to another mode.`；英文回执 `Stopped` / `Host accepted and applied`。切回中文验证见前文 zh 截图。
- **草稿/窗口/旧面板隔离**（`26-en-draft-resize-900x640.png`）：在英文 `/chat` composer 输入草稿 `DRAFT_KEEP_CHECK ...`，打开/关闭子 Bot 面板后草稿保留（AX value 相同）；`resize-window --width 900 --height 640` 后草稿保留，日志 `layout-probe: viewport=900x640 ... overflow=false`；恢复 `1180x820` 正常；无旧 worker 面板/legacy 行串扰（native 工具面也未提供旧 `background_worker`/`subagents_enable`）。

### 4.5 修复后真桌面复验

- 提交 `3431bf0` 修复 `PI_SUBAGENT_ASYNC_JSON:` widget 行；将修复文件应用到临时 worktree 后重新 build（`CARGO_TARGET_DIR=/Volumes/work/anvil-target-pi-desktop cargo build --locked --offline -p anvil` exit 0，5.24s），用临时 `.app` 包装启动（PID `8212`，窗口 `w-49559`），发送 `ASYNC_ONE`：AX 快照中 `PI_SUBAGENT_ASYNC_JSON` 出现 **0** 次，`Extension panel` 出现 **0** 次，transcript 正常显示用户消息、`FIXTURE_PARENT_DONE` 与一次 host wake `FIXTURE_WAKE_ACK`；新 delivery ledger `870c9aef...` 一条 `host_wake`（`30-fixed-async-no-widget-json.png/json`）。原始 `extension_ui` 事件仍按契约记入 ledger，仅不再渲染为聊天提示。

## 5 · 发现、缺陷与修复

1. **已修复（提交 `3431bf0`，`[PI-SUBAGENT-06] Filter pi-subagents async snapshot widget notices`）：异步运行把 pi-subagents 0.91 的 TUI 内部 `setWidget` 快照行（`PI_SUBAGENT_ASYNC_JSON:{...}`）以 `扩展面板:` 原始 JSON 形式显示在聊天 transcript（`08-open-async-panel-zh.png` 可见两条）。** 修复：`crates/anvil-session/src/adapters/pi.rs::ui_request` 过滤以 `PI_SUBAGENT_ASYNC_JSON:` 开头的 widget 行（全部过滤后与“清除面板”一致，前端不渲染 notice），保留人工 widget 行；新增单测 `adapters::pi::tests::pi_subagents_async_status_snapshot_widget_is_dropped_without_hiding_human_lines`；`cargo test ... adapters::pi` **48 passed**；真桌面复验 `30-fixed-async-no-widget-json` 通过。未改门禁/默认开关。
2. **已修复（代码/测试，独立后续提交 `[PI-SUBAGENT-06] Fix async native rail sealing/duplication`；真实桌面复验 NOT_RUN，见 `async-rail-fix.md`）：** 父 turn 结束时 `crates/anvil-session/src/service.rs` 的 `seal_open_subagents` 会把仍未终态的 `sub_agent` rail 行一律封为 `interrupted` + `the run ended before the agent reported back`；对 native async run（异步收据 agentId=`runId` 与 started agentId=`toolCallId#0` 两行）导致：
   - 面板出现重复 2 行（其中一行匿名 `子 Bot`/`Sub-bot`），计数 `子 Bot 共 2`；
   - 即使宿主 binding 显示 `已完成/运行中 · 宿主绑定`，行内仍保留 `the run ended before the agent reported back` 错误文本（`08/09/24` 截图与 AX 可见）；
   - 旧 `background_worker` 面板无此问题；native async 的 rail 终态应由宿主绑定/通知事件驱动，不能按父 turn 结束封口。
   修复：`Store::seal_open_subagents` 跳过异步拥有的行（`mode=async`/`asyncReceipt`/`notification` 及通过 `toolCallId`/原生 `runId`/`asyncId`/`asyncDir` 链接的同一次调用），legacy/sync 未报告 child 仍封 `interrupted` 并带原因；`rail::collect_subagents` 与前端 `buildTurnParts`/`mergeSubAgents` 将异步收据与迟到/重复 `subagent-notify` 归并到启动行 `call_id#0`（1 行、无匿名重复、无伪造错误），parallel/chain 多 child 不猜测归属；后端 `anvil-session --lib` **345 passed**（含 `store`/`rail`/`service` 新测试）、前端 vitest **130 files / 1197 passed**、tsc/vite build/`cargo check --workspace` 通过；未改门禁/默认开关。真实桌面复验因本次红线（不启动 `agent-desktop`）**NOT_RUN**，建议由后续验收补跑。
3. **已修复（代码/测试，真实桌面复验 NOT_RUN）：** 同步运行 `modeSource=foreground_receipt` 在抽屉显示 `未知来源 (foreground_receipt)`（`07-open-sync-drawer-zh`）；已在 `SubAgents.tsx::KNOWN_SOURCES` 与 zh/en catalogue 增加 `前景回执`/`Foreground receipt`，未知来源仍诚实回退 `未知来源 (raw)`/`Unknown source (raw)`，新增双语测试（见 `async-rail-fix.md` §3/§4）。
4. **观察（非阻塞）：** 显式续跑创建的新 binding 缺少 `evidence/<runId>.json`（13 bindings/12 evidence），模型证据层未自动生成；`1 subagent run was interrupted in another session...` 为 pi-subagents 扩展自身可读提示（`24-open-panel-en`），内含 native session id；未视为本 Task 缺陷。
5. **工具/环境：** 直接运行 debug 二进制 `resource_dir()` 失败（§1）；临时 `.app` 包装解决，未修改系统安装。`agent-desktop select` 对已存在隐藏 `#tools-menu` 菜单仍报 `ACTION_FAILED`，本次语言切换用点击 combobox 弹出原生菜单（`list-surfaces` 两项）后点击 `English` 完成，不依赖物理坐标。

## 6 · 命令与退出码（摘要；完整逐个动作见上方正文及 PNG/JSON 证据）

| 阶段 | 命令（关键） | 退出/结果 |
|---|---|---|
| 工具探测 | `agent-desktop status` / `list-displays` / `list-windows` | exit 0；display id 2；窗口可枚举 |
| 门禁关闭启动 | `env -i ... "$APP/Contents/MacOS/anvil"`（committed binary） | PID 81301；`w-49509`；日志 `executionEnabled=false` |
| 门禁关闭发送 | `agent-desktop --headed type @s3js7j8nhg9yul:e17 ...` / `click @s28cucwxdotzmn:e22` | 会话失败并显示 fail-closed 原因；0 Pi child；`sessions.sqlite` `failed` |
| 默认 legacy 启动 | 同 env 无 `runtime-mode.json`（committed binary） | PID 87558；`w-49520`；无 `data/pi-subagents` |
| 临时构建 | `git worktree add --detach /Volumes/work/anvil-wt/pi-desktop-acceptance d6c169d`；`CARGO_TARGET_DIR=/Volumes/work/anvil-target-pi-desktop cargo build --locked --offline -p anvil` | 首次 exit 1（缺 `vendor/onnxruntime/lib/libonnxruntime.dylib`）；补齐后 exit 0（19.68s）；修复后 rebuild exit 0（5.24s） |
| 修复单测 | `CARGO_TARGET_DIR=/Volumes/work/anvil-target-pi-desktop cargo test --locked --offline -p anvil-session --lib adapters::pi` | exit 0；**48 passed, 0 failed**（含新测试） |
| 修复提交 | `git commit -m "[PI-SUBAGENT-06] Filter pi-subagents async snapshot widget notices"` | `3431bf0` |
| gate-open 同步 | `--headed type @s3js7j8nhg9yul:e17 "SYNC_ONE..."` / 发送 | `turn completed in 1184 ms (17 events)`；binding sync completed；UI 证据完整 |
| gate-open 异步 | `ASYNC_ONE`（新会话） | binding async completed；1 条 `host_wake` ledger；1 条 wake turn；UI 异步显示（含上述缺陷观察） |
| 默认控制 | `ASYNC_LONG` → 停止确认取消 → 停止确认 → 续跑计划确认 | cancel 保持 running；stop `cancelled` + `requiresUserAction`；resume `planned`/不建 binding；0 残留 |
| 高级能力控制 | 写入临时 `capabilities.json`；`ASYNC_STEER`（steer 确认/回执 + 终态拒绝）；`ASYNC_LONG` targeted stop / interrupt / explicit resume | steer 回执 `已排队` + not-compliance，child 请求 `sawSteerMarker=true`；targeted stop `cancelled`（upstream stop inbox）；interrupt `interrupted`（paused）；resume 新 binding `resumedFrom` + 新 child，旧 run 保留 interrupted |
| 语言/草稿/缩放 | 设置页 combobox → `English`；`--headed type` 草稿；`resize-window` 900x640 → 1180x820 | `i18n: language=en-US`；草稿面板开关/缩放保持；`overflow=false`；英文截图 24–29 |
| 修复复验 | 重新 build → 临时 `.app` 启动 → `ASYNC_ONE`（en-US，PID 8212/`w-49559`） | AX `PI_SUBAGENT_ASYNC_JSON` 0 次；`Extension panel` 0 次；wake 1 次；`30-fixed...` |
| 清理 | `kill -TERM` 自启动 PID（81301/87558/88197/8212）及 provider PID；`git worktree remove --force`；删除 temp target/base | 无残留进程/窗口；原工作树仅 docs 改动 |

## 7 · 验收映射与未测项（诚实边界）

- **可以宣称（macOS arm64 隔离桌面，fixture provider）：**
  - 门禁关闭提交构建：native 模式可见 fail-closed 原因、无 Pi 子进程、历史可读、默认 legacy 未受影响（默认启动不生成 `pi-subagents` 目录）。
  - 临时 gate-open 构建：真实 bundled Pi 1.11.0 + pi-subagents 0.91.0 的同步/异步单 child UI、模式徽标、请求/effective/resolved/observed 模型与 thinking 分层、核对/冲突/未确认、折叠敏感内容、诚实来源、默认禁用的 steer、stop/interrupt 确认与回执、默认 off 的 resume 计划、显式开启后的 steer/targetedStop/interrupt/explicitResume（新 child）、中英文标签、草稿/缩放保持、旧面板隔离、一次 host wake/通知且不自动续跑；无 `~/.pi` 读取。
- **仍未验证 / BLOCKED / NOT_RUN：**
  - 真实用户模型/服务商凭据与真实 provider 的模型/thinking 证据（本 Task 只用 loopback fixture；真实 magpie 仅 05 夹具记录，不在此宣称）。
  - 真实桌面完整旧功能回归（旧聊天队列/流式/停止/通知、真实 `background_worker` 活动行、连接器/渠道/会议/定时/浏览器、迁移/回滚）；仅 `ANVIL_INITIAL_URL=/chat` 旧路径启动与默认 legacy 启动验证；旧 `background_worker` 在 native 模式策略下无该工具。
  - 真实桌面中的 gate 关闭提交构建的 native 执行路径仍按设计 fail-closed；未翻转 `native_execution_enabled()`、未改默认 `legacy`、未合并/推送/tag。
  - Windows 10 22H2/19045、Linux、macOS x64 真机（NOT_RUN；native 保持禁用）。
  - PI-SUBAGENT-08 超级 Bot/浏览器边界（待用户决定）。
  - 代码/单测/前端测试已修复的缺陷：native async rail 重复行/父 turn 误封 `the run ended before the agent reported back`（§5.2，见 `async-rail-fix.md`；真实桌面复验仍 NOT_RUN）；`modeSource=foreground_receipt` 标签（§5.3）。建议桌面复验后再由用户审阅是否翻门。
- **证据路径：** 截图/AX/JSON/日志 `docs/evidence/pi-subagent-09/desktop/`；临时构建 diff `docs/evidence/pi-subagent-desktop/temp-build.diff`；生命周期元数据 `docs/evidence/pi-subagent-09/desktop/lifecycle-summary.json`（13 bindings / 12 evidence / 7 deliveries）；异步 rail 修复证据 `docs/evidence/pi-subagent-desktop/async-rail-fix.md`；建议与限制同时更新于 `docs/evidence/pi-subagent-06|07|09/decision.md`。
- **清理确认：** 自启动 App PID 81301、87558、88197、8212 已 `kill -TERM` 并确认退出（`ps -p`/`list-windows` 无窗口）；临时 provider PID 88130/88858/等最终实例已终止；`ps` 过滤本 Task 临时路径/bundle 为 0（其他 worktree 既有用户进程未触碰）；临时 `.app`、`closed/open/legacy/provider` 数据、临时 worktree `/Volumes/work/anvil-wt/pi-desktop-acceptance`、专用 target `/Volumes/work/anvil-target-pi-desktop` 与 `.tmp/pi-subagent-desktop` 已移除；未触碰 `/Applications/Anvil.app`、真实 `~/.anvil`/`~/.pi`、真实凭据/服务；未合并/推送/tag。
