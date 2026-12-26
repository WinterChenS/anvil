# PI-SUBAGENT-06 决策记录：同步/异步与真实模型证据 UI、可验证控制

2026-12-26（UTC+8）· 分支 `feature/pi-subagents`（基线 `8234db3`）· **仅 macOS arm64 本机验证；Windows 10 22H2/19045 与 Linux NOT_RUN；真实隔离桌面验收 BLOCKED（macOS GUI 会话不可安全启动）；未改前端依赖/技术栈，未合并/推送/tag。**

> **2026-12-26 更新（macOS GUI 解锁后）：** PI-SUBAGENT-06 的**真实隔离桌面验收已在 macOS arm64 完成**（bundled Pi 1.11.0 + pi-subagents 0.91.0 + loopback 确定性 fixture provider；**临时 gate-open 测试构建，未提交**），覆盖同步/异步单 child UI、模式徽标、请求/实际/上游 resolved/宿主观测模型与 thinking 分层、未确认/冲突、折叠正文、默认禁用 steer、停止/中断确认与回执、默认 off 的续跑计划、显式开启后的 steer/targetedStop/interrupt/explicitResume、中英文标签、草稿/缩放与旧面板隔离；门禁关闭提交构建也做了真实桌面 fail-closed 检查。详见 `docs/evidence/pi-subagent-desktop/acceptance.md` 与 `docs/evidence/pi-subagent-09/desktop/`。**仍未验证：**真实模型/凭据、Windows 10 22H2/19045、Linux/macOS x64、真实桌面旧功能全回归。**发现真实原生异步 UI 缺陷（随后已在代码/测试修复）：**父 turn 结束时 `seal_open_subagents` 把 async rail 行封为 `interrupted`/`the run ended before the agent reported back`，造成异步重复 2 行（匿名 `子 Bot`）且错误文本与宿主绑定状态并存；已在独立提交 `[PI-SUBAGENT-06] Fix async native rail sealing/duplication` 修复（见 `docs/evidence/pi-subagent-desktop/async-rail-fix.md`；真实桌面复验 NOT_RUN）。已修复并复验的缺陷：pi-subagents `PI_SUBAGENT_ASYNC_JSON:` 内部 widget JSON 不应渲染为聊天提示（提交 `3431bf0`）。生产 `native_execution_enabled()` 仍为 `false`，默认开关仍 `legacy`，未合并/推送/tag。

> **2026-12-26 更新（真实模型 → deepseek-v4.1-flash 桌面验收）：** 真实模型桌面验收已在 macOS arm64 完成（临时 gate-open TEST build from `81fa202`，真实本地 magpie 端点 `http://127.0.0.1:3425/v1`，模型 `magpie/auto/deepseek-v4.1-flash`；隔离数据/HOME/TMP/webview，无 fixture provider、无外部凭据）：sync/async 单 child 均完成；请求/有效/上游解析/宿主观测模型均 `magpie/auto/deepseek-v4.1-flash`、思考 `low`、核对一致/已回报；异步严格 1 行 rail（无匿名重复、无 `interrupted`/`the run ended before the agent reported back`），唯一 `host_wake` delivery ledger 与 1 条 wake run；**`81fa202` async rail 修复与 `foreground_receipt`→`前景回执` 标签均获真实桌面复验 PASS**。详见 `docs/evidence/pi-subagent-desktop/real-model-acceptance.md` 与 `docs/evidence/pi-subagent-desktop/real-model/`。**边界未变：**真实生产门禁 `native_execution_enabled()==false`、默认 `legacy`、临时补丁未提交；真实用户凭据、Windows/Linux/macOS x64、真实桌面旧功能全回归仍 NOT_RUN；隔离 catalog 写入 custom 行 `magpie/auto/deepseek-v4.1-flash` 的测试种子事实见验收文档 §4。

## 0 · 结论摘要

- **PI-SUBAGENT-06 范围内实现与自动化验证 PASS（受下列边界限制）：** `frontend/src/pages/chat/SubAgents.tsx`、`ChatPage.tsx`、`client.ts`、`useChatSession.ts`、新的 `useNativeSubagents.ts` 和 zh/en `i18n` 现在按 PI-SUBAGENT-05 的稳定后端值展示：真实显式 `sync`/`async`/`unspecified` 模式（不从工具名/卡片推断）、角色、请求模型 vs 上游 effective / resolved / 宿主 child-assistant 观测（明确未确认/冲突/迟到，绝不把请求值当实测值）、请求 thinking vs 有效级别、状态/错误来源。旧 `background_worker` 面板、旧 rail 记录与 legacy 1.8.0 形状保持原样；native 宿主运行单独分区，native 与 legacy/worker 不混行；外部 Pi 任务不会被伪造成应用内运行。
- **受信控制与最小宿主命令已接：** 新增两个最小 Tauri 命令 `native_subagents_status`（读/限界 reattach）与 `native_subagents_control`（stop/interrupt/explicit resume；steer 明确拒绝），仅授予 `capabilities/main.json` 的 `main` webview，无新 HTTP/通用 invoke/shell、无权限放宽；`host_contract` 已覆盖。命令校验真实 session、owner/run 身份、live/terminal 状态、确认标志、一次性审批 id、过期/跨会话/非用户来源拒绝；不自动重放/换模式/续跑。UI 区分发送中、宿主回执（`applied`/`planned`）与运行态，状态轮询仅在面板/抽屉打开时节流执行；敏感任务正文/结果/工具输出默认折叠并按上限裁剪。
- **自动宿主接线已实现并由真实进程证据验证：** gate-open 的 bundled-native `PiAdapter` 使用隔离参数/环境/agent/session 根与 provider 状态挂载，自动把原始 RPC 记录投影到 PI-SUBAGENT-04/05 的绑定/证据存储，settle 时附加已验证父进程身份；`SessionState` 观察 tick 按会话限界观察 live async 运行、执行宿主期限、绑定 runner 归属，并经一次性 delivery ledger 最多产生一次宿主 wake。原生 sync/async 单 child 路径现已在隔离临时目录用 bundled Pi 1.11.0 + pi-subagents 0.91.0 跑通（fixture provider，无凭据/外部 Pi）。
- **原生执行门禁保持 fail-closed、默认开关保持 legacy：** macOS GUI 会话当前不可安全启动（`agent-desktop list-displays` 为空、`list-windows` TIMEOUT `APP_UNRESPONSIVE`），因此无法完成真实隔离桌面验收；`native_execution_enabled()` 仍恒 `false`、真实对话在 native 模式下仍 fail-closed，默认开关仍为 legacy。策略元数据已更新到 `POLICY_VERSION=2026-12-26.5`，记录 `uiEnabled/uiVersion`、`hostControlCommands`、`automaticWiringEnabled/Version`、`blockedBy=["PI-SUBAGENT-06-desktop-acceptance","PI-SUBAGENT-09"]`、`executionEnabled=false`。未宣称 06 桌面 PASS、07/08/09 完成或 Windows/Linux 通过。

## 1 · UI/后端契约映射

### 1.1 显示字段与稳定来源

后端（PI-SUBAGENT-05 已有 + 本 Task 扩展）：

- `adapters/pi.rs` 已在 `sub_agent` 事件保留 `mode` / `modeSource` / `operation` / `requestedModel` / `requestedThinking` / `modelEvidence` / `runId` / `toolCallId` / `source` / `terminalReason` / `timedOut` / `asyncReceipt` 等；`subagents.rs` 提供稳定 source 常量：`explicit_tool_arg`、`explicit_task_arg`、`explicit_inherit`、`explicit_model_suffix`、`role_default`、`parent_inheritance`、`upstream_requested`、`upstream_result`、`upstream_status`、`upstream_resolved_model`、`child_assistant_message`、`child_session_assistant`、`subagent_notify`、`legacy_foreground_receipt`、`tool_receipt`、`tool_receipt_async_dir`、`unknown`。
- `crates/anvil-session/src/rail.rs` 的 `RailSubAgent` 新增可选字段 `mode/modeSource/operation/nativeRunId/toolCallId/requestedModel/requestedThinking/modelEvidence/source/notification/terminalReason/timedOut/asyncReceipt`，只在对应事件 payload 存在时写入/合并（observed-assistant 行按身份去重、conflicts/late 并集、children 按 index 合并）；旧记录不产生这些键（`rail::tests::native_subagent_evidence_and_mode_are_carried_without_changing_legacy_rows`）。
- 前端 `chat/client.ts` 的 `NativeRunView`/`NativeControlReceipt`/`ModelEvidenceView`/`ChildModelEvidenceView`/`ModelValueView`/`ReportedModelView`/`AssistantObservationView` 与 `RailSubAgent` 可选字段对应同一后端 camelCase 结构；`useChatSession.ts` 解析并合并 live 事件证据；`SubAgents.tsx` 统一展示。

| 显示项 | 请求/来源语义 | UI 行为（不与其它层混写） | 测试 |
|---|---|---|---|
| 模式 | 仅 `payload.mode` 的 `sync`/`async`/`unspecified`；宿主绑定用 `hostRun.mode` | 明确中文/英文 badge（同步/异步/未指定模式）；缺失旧记录显示 `unspecified`，绝不因工具名/卡片类型推断为 async | `subagentNative.test.tsx`：mode、legacy rows；`rail.rs` test |
| 请求模型 | `requestedModel.{value,source,raw}`；`inherit`/`parent_inheritance` 显示“继承父会话模型”，不伪造具体 id | `chat-subagent-requested-model` 显示值与 source 文案（如“工具参数显式指定”） | mode/evidence 层 test |
| 实际模型（上游回报） | `effectiveModel`（`provider/model` 保留 `/`，来源 `upstream_result`/`upstream_status` 等） | `chat-subagent-effective-model`：有值显示完整 id + source；无值显示“尚未确认”，且 `data-reported="false"`，绝不回退显示请求值 | layered evidence + unconfirmed test |
| 上游 resolved | 仅 `resolvedModel`（`upstream_resolved_model`）；foreground 未回报时显示“未回报” | `chat-subagent-resolved-model` 独立块，不当作服务端独立证明 | layered evidence test |
| 宿主 child 观测 | `observedAssistant[]`（`child_assistant_message` / `child_session_assistant`）与 turn/thinking/source | `chat-subagent-observed-model` 列出有界前 8 行；空则显示“尚未确认” | layered evidence test |
| 请求/有效 thinking | `requestedThinking` 与 `effectiveThinking` 各自 source；不宣称服务端内部推理量 | `chat-subagent-requested-thinking` / `chat-subagent-effective-thinking`，后者无值显示“尚未确认” | layered/unconfirmed test |
| 核对与冲突 | `requestedVsReported`/`thinkingVsRequested`/证据 `status`/`conflicts[]`/`late` | 对照显示“一致/不一致/未确认”与证据状态；冲突列表有界；late 标记 `data-late="true"` | conflict/late test |
| 状态/错误来源 | 宿主绑定 `status_source="host_binding"`；事件用 `source`/`modeSource` 或 `runtime_event` | `chat-subagent-status-source` 与 `chat-subagent-error-source` 显示来源文案；行 `data-status-source` 同步记录 | source/conflict test |
| 旧记录/旧 worker | 无 normalized 字段的旧 `RailSubAgent`/旧 `background_worker` | 旧 worker 行保持 `后台任务` + `异步` 标签；旧 subagent 行 `data-mode="unspecified"` 不伪造证据；native-only 宿主运行只在独立 `chat-native-runs` 分区渲染，与 legacy/worker 不混行 | legacy/native section test；原有 `subagent.test.tsx` 全部保持通过（无删除/放宽） |

### 1.2 敏感内容、折叠与有界渲染

- 任务正文（`chat-subagent-brief`）、结果（`chat-subagent-result`）、工具输出（`chat-subagent-tool-output`）、子代理 thinking（既有 `.chat-subagent-think`）均为默认关闭的 `<details>`；正文不在展开前暴露为可见段落。
- 渲染上限：任务/结果/文本步骤 4,000 字符、工具输出 2,000 字符、错误 2,000 字符、source 240 字符、observed 行最多 20（显示前 8）、冲突最多 8 行；超限附 `chat-subagent-truncated` 提示（测试用 12k 工具输出确认 DOM 总文本 < 6k）。
- UI/日志不写prompt、child输出、thinking文本或凭据；证据文件仅含元数据（05 已验证，本 Task 真实测试再次断言原始 evidence 不含 `FIXTURE_CHILD_TASK` / `FIXTURE_CHILD_OK`）。

### 1.3 双语与稳定后端值

- `frontend/src/i18n/catalogue.ts` 同时在 zh-CN 与 en-US 新增全部 mode/source/model/thinking/比较/证据状态/native 控制键；`catalogue.test.ts` 通过（键集一致、英文无中文、无 stage/task 码、所有 pages/shell 字面 `t()` key 存在）。
- 后端稳定 source 值经映射表转成 zh/en；未知 source 不硬编码中文，显示“未知来源 (raw)”并裁剪；英文 UI 测试断言抽屉无 CJK 且显示 `Explicit tool argument` / `Upstream result` / `Stop` / `Steer`。

## 2 · 控制状态矩阵与宿主校验

| 动作 | 宿主实现 | UI 行为 | 校验/拒绝 |
|---|---|---|---|
| status / reattach | `native_subagents_status(sessionId, runId?, reattach?)` → `native_lifecycle::session_run_statuses` / `session_run_status` / `reattach_session_run` | 面板/抽屉打开时立即读一次 + 4s 轮询（节流最小间隔 1.5s，页面隐藏时不请求；仅面板/抽屉打开时轮询），操作前不扫日志；`重新连接状态` 显式调用 `reattach:true` 做一次限界权威观察 | 非存在 session 报 “session … does not exist”；非 session/空 id 拒绝；legacy 模式列表返回空、显式 run 状态/控制报 legacy 错误；跨 session 报 cross-session；native 策略损坏 fail closed |
| stop / interrupt | `native_subagents_control(action=stop/interrupt, confirm=true)` → `control_session_run` → `evaluate_control` + `execute_stop_or_interrupt` | 仅当 `supportedControls` 含 `interrupt`/`stop` 时显示按钮；点击先显示内联确认（`chat-native-confirm`），确认后才回调；回执 `phase="applied"`、`started=true`、返回终止结果并更新 binding 状态（cancelled/interrupted + requires_user_action） | 无确认/非 UserUi 来源/跨 session/过期/已消费 approval/目标不符/已终态拒绝；仅身份校验通过的 runner 才会被信号，父进程/外来 token 拒绝；不重试/不换模式 |
| explicit resume | `native_subagents_control(action=resume, confirm=true, newRunId?)` → `evaluate_control(Resume)` | 仅 `supportedControls` 含 `resume` 时显示；确认后调用；回执 `phase="planned"`、`started=false`，UI 明示“尚未启动新子任务”，不改旧 binding、不创建新 binding | 仅 interrupted/cancelled/timed_out/failed 可进入；必须新 runId（缺省由宿主生成、复用旧 id 拒绝）、角色重校验、**active async 配额与 session spawn 配额**、期限按宿主上限重算；模型/child result/file/autoResume 来源拒绝；不自动启动/续跑 |
| steer | 宿主明确不支持（`ControlAction::Steer` 直接返回错误，无上游控制发送） | 渲染禁用按钮 `chat-native-control-steer` `data-supported="false"` 并附“不支持”提示，不可触发回调、不伪造成功 | 即使被调用也显式拒绝 “live steer is not supported …”；留给 PI-SUBAGENT-07 设计 |

- 审批构造：`session.rs::native_control` 只用主窗口可信 UI 的 `approvalId` 构造 `ApprovalRequest { source: UserUi, session_id, action, target: runId, issued_at_ms: now, expires_at_ms: now + 10min }`，在 `SessionState` 的内存 `ApprovalLedger` 一次性消费；重启后需新确认。模型/网页/child 输出没有路径调用该 Tauri 命令（ACL 仅 `main` webview）。
- 发送/回执/运行态：`useNativeSubagents` 控制调用期间设 `busy="<runId>:<action>"`，控件显示“正在发送…”且禁用；成功后保存 `NativeControlReceipt`（`applied`/`planned`）并立即更新对应 run state；后续状态轮询以宿主 binding 为准。错误（`nativeError`）以 `role=alert` 明确显示，不静默吞掉。
- UI 安全：面板/抽屉为普通可在键盘聚焦的 `<button>`/`<details>`，无自动焦点抓取；`Escape` 关闭面板；外部 pointerdown/mousedown 仍只关闭一次；窗口 `resize` 不卸载面板或丢草稿/焦点（测试含已聚焦输入框草稿保持）；native 控件 testid/事件与旧 worker 面板隔离，不串事件。

### 1.4 最小 ACL 与主机契约

- `src-tauri/src/lib.rs::APP_COMMANDS` 新增 `native_subagents_status`、`native_subagents_control`；`src-tauri/src/desktop.rs::generate_handler!` 注册对应 `crate::session::native_subagents_status/control`。
- `src-tauri/permissions/anvil.toml` 新增 `allow-native-subagents-status`、`allow-native-subagents-control` 两个最小权限并加入 default set；`src-tauri/capabilities/main.json` 只把这两个权限加到 `webviews:["main"]`；无新 HTTP 服务、无通用 shell/invoke、无浏览器 pane 权限。
- `src-tauri/tests/host_contract.rs` 同步期望列表；`capability_grants_only_the_main_window_and_the_host_commands` 与 `every_registered_command_is_listed_in_the_acl_table` 均通过；完整 `host_contract` 32 passed。

## 3 · 自动宿主接线（gate-open 路径）

实现（全部只在显式 native 开关 + 门禁开启时才进入生产路径；当前 `native_execution_enabled()` 为 `false`，所以真实对话仍 fail-closed）：

- `crates/anvil-session/src/adapters/pi.rs`：`PiAdapter::bundled_native(bundle, data_dir, catalog)`；`native_command` 用 bundled Node/Pi + `native_extension_args`（`--no-extensions --no-skills --no-prompt-templates --no-context-files --no-mcp --no-approve --offline` + 仅 `-e builtin:tool-search -e bundled pi-subagents -e host policy extension`）、`native_child_environment` 清洗环境（不带 `ANVIL_*`/`MYAGENT_*`/`NODE_OPTIONS` 等）、隔离 session 根 `<data>/pi-subagents/sessions`，并 `mount_native_provider_state` 从 **Anvil 数据根** `<dataDir>/models.json`、`auth.json`（若存在；拒绝 symlink/超大/非 JSON，0600 写入隔离 agent 根）挂载 provider 状态，不读取 `~/.pi` 或外部 Pi。工具面完全由已验证策略决定（不传 legacy `--tools`/`--skill`/`--approve`）。
- `PiAdapter::send_turn`：仅在 native 且 `Turn.owner_session` 非空时创建 `NativeSessionBridge`，每条 RPC 记录先投影到 `NativeEventProjector`（自动创建/更新 04/05 binding/evidence，`subagent-notify` 仍走一次性 ledger）；settle 前以 `capture_parent_identity(child.id(), ps)` 捕获父 Pi 进程身份并 `attach_parent_identity_if_missing` 写入本轮绑定（只用于存活判断，从不发信号）。
- `native_lifecycle::tick_session_lifecycle` / `NativeSessionBridge` / `attach_parent_identity_if_missing`：按 owner session 做限界观察（`status.json`/增量证据，非全日志扫描）、`enforce_deadlines_for_session`、绑定真实 owned runner、`decide_delivery`（父存活/原生通知优先则 defer；父消失且会话开放才 `HostWake` claim；sync 永不 host wake；interrupted/cancelled 不投递）、`build_wake_report` 返回最多一次。
- `src-tauri/src/session.rs`：`native_lifecycle_tick` 汇总 owner 的 wake/deadline（sync 超期取消所属 turn），`deliver_native_wake` 保持“会话忙/关闭不覆盖用户输入、不重放”；`spawn_native_observer` 仅当 native 模式且 `native_execution_enabled()` 时在 `desktop.rs` setup 启动；`SessionState::ensure` 仅在门禁开启时构造 bundled-native adapter，否则仍为带原因的 unavailable adapter（默认 legacy 分支不变）。`native_model_catalog` 从 host catalog 的 enabled `pi` 模型构造校验目录（保留 provider/id 含 `/`）。
- 策略元数据：`POLICY_VERSION="2026-12-26.5"`；`policy.json` 新增 `uiEnabled:true`、`uiVersion:1`、`hostControlCommands:["native_subagents_status","native_subagents_control"]`、`automaticWiringEnabled:true`、`automaticWiringVersion:1`，`executionEnabled:false`、`blockedBy:["PI-SUBAGENT-06-desktop-acceptance","PI-SUBAGENT-09"]`；`preflight_native_policy` 校验这些字段仍存在且 `executionEnabled=false`。

真实隔离进程验证（`.tmp/pi-subagent-02/bundle-final`：bundled Pi 1.11.0 + pi-subagents 0.91.0 + Node 24.16.0；临时 data/HOME/TMP/workspace + loopback fixture provider，无真实模型/凭据/外部 Pi）：

| 测试（ignored） | 证据 | 结果 |
|---|---|---|
| `real_fixture_automatic_bridge_observes_and_wakes_exactly_once` | 原始 RPC 记录经 `NativeSessionBridge` 自动绑定 async/single、owner session、requested model/thinking；settle 附加真实父身份；父存活 tick defer（0 wake/0 ledger）；父退出后 child 才完成（parent_exit 859ms < child_finished 3768ms），observer 观察到 `completed` 并 claim 1 次 `host_wake`；二次 tick 0；无重放 child_requests=1；证据无任务/输出文本；残留 0 | **PASS**（最终日志 `SUMMARY real_auto_bridge … state=completed wakes=1 delivery_channel=host_wake … residual=0`） |
| `real_fixture_native_adapter_projects_async_run_and_observer_wakes_once` | 直接驱动 gate-open `PiAdapter::bundled_native` 经 `SessionService` 打开并发送真实 bundled Pi；自动投影出绑定（owner=session id、async/single、requested `fixture/family/model-a`/`low`、父身份已附）、证据（requested source、observer 后 `reported`、observed_assistant 非空）；observer 只 claim 1 次 host wake，原证据无任务/输出文本，残留 0 | **PASS**（隔离临时数据根，SUMMARY `real_native_adapter … state=completed wakes=1 delivery_channel=host_wake observed_assistant=1 residual=0`） |
| 既有 05 夹具回归 `real_fixture_async_event_flow…` / `real_fixture_events_bind_explicit_and_inherited…` / `real_fixture_invalid_thinking…` | 同批串行重跑 5/5 通过，原异步 native notify 唯一 claim 与显式/继承/前置拒绝行为未回归 | **PASS** |
| `native_subagents_load`（真实加载） | staged bundle 加载仍通过，新策略字段预检通过 | **PASS** |

## 4 · 失败→通过测试、命令与计数

所有命令使用 `CARGO_TARGET_DIR=/Volumes/work/anvil-target-pi`、`--locked --offline`；日志在 `.tmp/pi-subagent-06/evidence/`（忽略目录，不含凭据/正文/thinking 文本）。

### 4.1 红基线（实现前）

| 命令 | 退出码 | 结果 / 日志 |
|---|---|---|
| `cd frontend && ./node_modules/.bin/vitest run src/pages/chat/__tests__/subagentNative.test.tsx src/pages/chat/__tests__/useNativeSubagents.test.tsx src/chat/__tests__/nativeClient.test.ts --maxWorkers=4` | 1 | **3 files failed，13 failed / 1 passed**（旧 UI 无 mode/evidence/controls/折叠/英文标签，`useNativeSubagents` 尚不存在）`red-baseline-frontend.log` |
| `cargo test --locked --offline -p anvil-session --lib rail::tests::native_subagent_evidence_and_mode_are_carried_without_changing_legacy_rows -- --exact` | 101 | **1 failed**，失败断言 `left: Null right: "sync"`（rail 未携带 normalized mode）`red-baseline-backend.log` |

### 4.2 绿基线（实现后最终）

| 命令 | 退出码 | 结果 / 日志 |
|---|---|---|
| `cd frontend && ./node_modules/.bin/tsc -b` | 0 | 通过 `tsc_final2.log` |
| `cd frontend && ./node_modules/.bin/vitest run --maxWorkers=4` | 0 | **130 files passed, 1186 tests passed**（基线 127/1169；+3 测试文件/+17 新测试，无删除/放宽）`vitest_final.log` |
| `cd frontend && ./node_modules/.bin/vite build` | 0 | 通过（dist 生成）`vite_final.log` |
| `cargo test --locked --offline -p anvil-session --lib subagents` | 0 | **37 passed, 0 failed**（293 filtered；含 `native_subagents` 与 `subagents::tests`）`final_session_subagents.log` |
| `cargo test --locked --offline -p anvil-session --lib native_lifecycle` | 0 | **23 passed, 0 failed**（307 filtered；17 既有 + 6 新 status/control/bridge/tick）`final_native_lifecycle.log` |
| `cargo test --locked --offline -p anvil-session --lib adapters::pi` | 0 | **46 passed, 0 failed**（284 filtered；45 既有 + 1 新 native command 隔离参数/环境）`final_adapters_pi.log` |
| `cargo test --locked --offline -p anvil-session --lib` | 0 | **330 passed, 0 failed** `final_session_lib.log` |
| `cargo test --locked --offline -p anvil --lib` | 0 | **392 passed, 0 failed, 7 ignored**（含新 native command/catalog 单测与 native gate 保持）`final_anvil_lib.log` |
| `cargo test --locked --offline -p anvil --test host_contract` | 0 | **32 passed, 0 failed** `final_host_contract.log` |
| `cargo check --locked --offline --workspace` | 0 | Finished `final_check.log` |
| `ANVIL_NATIVE_BUNDLE_DIR=$PWD/.tmp/pi-subagent-02/bundle-final cargo test --locked --offline -p anvil-session --test native_subagent_lifecycle real_fixture_ -- --ignored --nocapture --test-threads=1` | 0 | **5 passed, 0 failed**（19.40s；05 三个夹具回归 + 06 automatic bridge/native adapter 两个真实进程）`final_real_fixture.log` |
| `ANVIL_NATIVE_BUNDLE_DIR=$PWD/.tmp/pi-subagent-02/bundle-final cargo test --locked --offline -p anvil-session --test native_subagents_load -- --ignored --nocapture` | 0 | **1 passed, 0 failed**（3.31s，真实隔离加载仍绿）`native_subagents_load.log` |
| `git diff --check` | 0 | 无空白/冲突错误 |

## 5 · 门禁状态、桌面阻塞与剩余步骤

- **默认开关：** `<dataDir>/pi-subagents/runtime-mode.json` 缺省/损坏仍读为 `legacy`；本 Task 未启用默认 native，也未改旧扩展/旧 worker/旧数据。
- **执行门禁：** `native_execution_enabled()` 恒 `false`；`executionEnabled:false`；`EXECUTION_BLOCKED_REASON` 明确记录 05/06 已实现但真实隔离桌面验收被 macOS GUI 会话阻塞、07 高级编排/steer/上游 resume 仍开放、09 全回归/跨平台仍开放；`SessionState` 在 native 模式下继续注册 `PiAdapter::unavailable(reason)`，历史读取可用。
- **真实隔离桌面验收 BLOCKED（未伪造截图/jsdom 替代）：** 命令与输出保存于 `.tmp/pi-subagent-06/evidence/desktop_status.log`：
  - `agent-desktop status`：permissions accessibility/screen_recording=granted，但 `session_id:null`、`platform:macos`、`ref_count:27`。
  - `agent-desktop list-displays`：`data:[]`（无可用显示器）。
  - `agent-desktop list-windows`：`TIMEOUT`，`attempts≈90`，`kind:"global_window_inventory_unstable"`、`last_code:"APP_UNRESPONSIVE"`。
  - 因 macOS GUI 会话不可安全启动，本 Task 未启动真实 Tauri 桌面窗口/未做真实桌面截图；按规则保持门禁 fail-closed，绝不把 jsdom/单元测试当桌面 PASS。
- **翻转 `native_execution_enabled()` 的精确剩余步骤：** (1) 在可用的 macOS GUI 会话中启动隔离数据根 + 隔离 HOME/TMP 的 Anvil 构建（`ANVIL_DATA_DIR`/`ANVIL_BUNDLED_PI_DIR` 指向 staged bundle，禁止触碰 `/Applications/Anvil.app`、`~/.pi`、`~/.anvil`），写入显式 `native` 开关；(2) 在真实桌面完成 bundled Pi 1.11.0 + pi-subagents 0.91.0 sync/async 单 child 真实运行、请求/effective/resolved/宿主观测模型与 thinking 展示、reachable 控制（stop/interrupt、resume 计划、steer 不可用）中英文截图/证据；(3) 记录真实模型（仅用户授权凭据）与不泄露正文/thinking 的脱敏证据；(4) 通过 PI-SUBAGENT-09 全回归与跨平台门禁后再由用户决定是否翻门/改默认；在此之前保持 `native_execution_enabled()=false` 和默认 legacy。

## 6 · 限制、未测项与下一步

> **2026-12-26 真桌面验收更新（取代下面 §5/§6 中仅有的“macOS GUI 阻塞”状态）：** 真实隔离桌面验收已在 macOS arm64 完成（临时 gate-open 构建 + fixture provider；细节见 `docs/evidence/pi-subagent-desktop/acceptance.md`、截图/AX/元数据 `docs/evidence/pi-subagent-09/desktop/`）。
>
> - **门禁关闭提交构建真桌面检查 PASS：** native 模式 `/chat` 可见 fail-closed 原因、0 Pi child、历史可读；默认 legacy 启动不生成 `data/pi-subagents`。直接执行 debug 二进制时 Tauri `resource_dir()` 为 `unknown path` 会先于 `ANVIL_BUNDLED_PI_DIR` 失败（开发态事实，用临时 `.app` 包装启动解决，未改安装）。
> - **疑似旧阻塞记录保留为历史；当前 06 真桌面范围：** sync/async UI/模型证据、控制确认/回执、中英文、草稿/缩放、旧面板隔离均已真桌面验证（fixture provider，无真实模型/凭据）。
> - **仍 OPEN / 后续：** native async rail 重复行与 `seal_open_subagents` 误封口缺陷已在代码/测试修复（§5 截图 `08/09/24`；`docs/evidence/pi-subagent-desktop/async-rail-fix.md`；真实桌面复验 NOT_RUN，建议补跑）；真实模型/服务商凭据；真实桌面旧聊天/worker/连接器/渠道/会议/定时/浏览器全回归；Windows/Linux/macOS x64。
> - **已修复：** `3431bf0` 过滤 pi-subagents async TUI snapshot widget JSON；tmp gate-open 构建重建后真桌面复验 `PI_SUBAGENT_ASYNC_JSON` 0 次（`30-fixed-async-no-widget-json.png`）。
> - **门禁/默认未改：** `native_execution_enabled()` 仍 `false`，默认 `legacy`；未合并/推送/tag。

- **仅 macOS arm64 验证控件、自动接线与夹具真实进程；Windows 10 22H2/19045 与 Linux NOT_RUN。** Windows 无 Job Object/native async 清理实现，native 保持禁用；跨平台路径/资源/清理留 09。
- **真实桌面验收 BLOCKED**（见 §5）；没有真实桌面 PASS、没有真实用户模型/凭据测试（真实进程证据仅 bundled Pi + 确定性 loopback fixture provider）。
- **steer 与真实上游 resume 未实现**：steer 只显式拒绝并显示不可用；resume 仅宿主校验 `ResumePlan`（`phase=planned`, `started=false`），不启动新 child；留给 PI-SUBAGENT-07。
- **provider 状态挂载边界：** gate-open native 路径只复制 Anvil 数据根自身的 `models.json`/`auth.json`（0600 私有隔离目录），不读 `~/.pi`；若真实部署的 provider 凭据只存在于环境变量而非这两个文件，native child 环境按 03 策略会丢弃而未转发（fail closed），需在 09/后续按 provider allowlist 评审。
- **残余风险：** native 适配器的 `allow_tools=false`/read-only 会话目前仍使用策略固定工具面（策略 ceiling 固定 tool 列表），门禁未开不对外生效；父 Pi 身份捕获失败时 observer 保守 defer（无 host wake，不重复投递），需 09 真机复核；`native_lifecycle_tick` 仅在 gate 开启时由桌面 observer 线程启动。
- **未宣称：** PI-SUBAGENT-06 真实桌面 PASS、PI-SUBAGENT-07 高级编排/异步 composite workflow/steer/真实 resume、PI-SUBAGENT-08 超级 Bot/浏览器接入、PI-SUBAGENT-09 全回归/跨平台/默认切换；Windows/Linux。
- **下一步：** 先解决 macOS GUI 会话或转到可用真机完成 06 真实隔离桌面验收；保持默认 legacy/gate fail-closed；随后按计划进入 **PI-SUBAGENT-07**（受控并行/chain 进度、steer 收据、真实 resume、workflow child 归属/期限）与 **PI-SUBAGENT-08/09**。
