# Anvi 异步子代理分工 + 右侧栏过程 + 应用操作/MCP/连接器能力验收

日期：2026-12-30  
分支：`integration/pi-superbot-candidate`  
相关提交：`45ac914`（ANVI-SUBAGENT-ROLE-01）、`fcc6e0d` + `766420d`（APP-ACTIONS-BRIDGE-01）、`ce5f0a6`（prompt test bound）

## 1. 异步子代理规则 + 右侧栏过程

### 系统提示词限制
- 更新 `src-tauri/src/superbot/mod.rs` 的 `TASK_PROMPT_GUIDANCE`、`src-tauri/src/superbot/pi.rs` 的 `SYSTEM_PROMPT`、`crates/anvil-agent/src/tools.rs` 的 `agent.spawn` 描述：
  - 用户交代的**实质性任务**（调研、检索、资料分析、整理、多步处理等）默认用 `tool_calls` 调 `agent.spawn` 交给**异步 subagent**（researcher/worker；宿主返回 running + runId，进度显示在右侧栏「子代理」页）。
  - 派发后简短告知用户已安排，不在同一回合里长时间 `agent.wait` 阻塞对话；等宿主事件/真实结果回来后汇报；不编造进度/结果；并发上限 2，满了诚实说明。
  - 只有非常简单闲聊/确认/单句回复才由主 Bot 直接回复。
  - 主 Agent 仍负责浏览器直连、工作区写入、应用/连接器工具等必须由主 Agent 执行的操作；子代理为宿主只读角色（researcher→scout，worker→只读 reviewer），权限边界不扩大。
- 更新提示词/工具目录测试；合并后空提示词约 5889 字符，测试上限调为 6100 并注明原因。

### 右侧栏「子代理」过程视图
- Host：`anvi_ui_snapshot` 新增 bounded `subagents` 字段：读取 workspace `agents.json` 最近 16 条记录，按 runId 合并 `native_lifecycle::session_run_statuses(data_dir, "superbot:anvi")` 的真实状态/模型/进度（tool/turn/currentTool/recentTools 等，有界脱敏）；原生状态不可读时降级为持久化记录，不报 snapshot 错误；整体仍受 64 KiB 预算裁剪。
- Frontend：`SuperbotSidebar` 新增第 8 个 tab「子代理 / Subagents」，带运行中数量 badge；`AnviAgentsPanel` 展示任务目标、状态、role/native role、模型、更新时间、实时工具/turn/current/recent 进展、结果/错误和过程事件（状态行）。旧 host 无该字段时诚实显示不可用/空态。
- 自动打开：检测到新的 active subagent id 时自动展开右侧栏并切到「子代理」tab；同一 agent 后续刷新/手动切 tab/折叠不会被反复抢开；terminal-only 记录不触发；若浏览器面板正开着不会强行关闭，关闭浏览器后侧栏显示子代理 tab。
- 真实桌面验收（隔离 app + 真实本地 magpie `auto/deepseek-v4.1-flash`）：发送“帮我做一次小调研…请先安排一个异步子代理去查资料分析”后，模型调用 `agent.spawn` 异步派发并立即自然回复“已经安排一位子代理去查资料了…这期间你可以忙别的”；右侧栏自动展开「子代理」tab，显示 1 个运行中、任务目标、role researcher / scout、状态与等待进展。截图：`docs/evidence/superbot-ui/agents-sidebar-desktop.png`。
- 自动化：`anvil::anvi::ui::tests::snapshot_reports_bounded_redacted_subagents_from_agents_json` / `snapshot_merges_native_status_progress_and_degrades_when_native_read_fails`、prompt/tool tests；前端 `anviTrustedUi.test.tsx` / `anviClient.test.ts` / `sidebar.test.tsx` 覆盖渲染、严格解析、自动打开与旧 host 兼容。

## 2. Agent / Superbot 创建 MCP 与连接器 + 更多应用功能

### 共享 app-action dispatcher（`src-tauri/src/app_actions.rs`）
- 白名单动作 + 参数校验 + 有界脱敏输出；写操作与读操作分开。
- Read：`app.capabilities`、`preferences.status`、`mcp.list`、`connector.types`、`connector.list`、`connector.call`（只读工具）、`bot.list/get`、`skill.list/detail`、`schedule.overview/list/calendar`、`channel.overview/list/peers`、`meeting.capabilities/list/detail`、`memory.overview/search`、`library.overview`、`session.list/search/detail`。
- Write/Sensitive：`mcp.add/test/probe/remove`、`connector.save/toggle/probe/delete/call`（写/发送工具）、`bot.save/delete`、`skill.create/save_file/import/remove`、`schedule.save/toggle/run_now/delete`、`channel.save/toggle/restart/delete/send`、`meeting.start/stop/pause/resume/rename/delete`、`memory.save/update/delete/switches`、`library.import/export`、`session.rename/archive/pin/delete/fork/compact/set_model`。
- 密钥/凭据/connector secret/env/header 值不返回、不写日志/事件/审计；MCP 配置写入扩展 header 支持；未知 action/危险 key/超大 payload 拒绝。
- 未暴露：provider key 管理、runtime/应用更新安装、workspace 文件（已有 workspace.* 工具）、模型管理、meeting 导入/转写模型安装/播放控制、library preview/reveal、channel rename-peer、memory clear、skill.read_file；见详细证据。

### Superbot 工具循环
- `crates/anvil-agent` 新增 `app.read`（Read）与 `app.write`（SensitiveWrite）；`agent_loop` 路由到共享 dispatcher，`app.write` 走真实一次性审批卡/审计/脱敏（connector.call 按工具读写动态分级），结果真实返回。
- 提示词新增 `【应用操作】` 指引：用户要求创建/连接 MCP 或连接器时直接用应用操作（`mcp.add/test/remove`、`connector.save/probe/delete` 等），不要让用户自己去设置页点击；不在聊天里索要/复述凭据；确需用户提供时通过安全方式。
- 测试：`app_actions::tests` 8 项（MCP add/list/test/probe/remove、connector save/toggle/probe/delete/call、bot/memory/library/schedule/session/meeting、白名单/危险 key/脱敏）、Superbot app.read/app.write 审批/审计/脱敏测试。

### 普通 Agent（Pi）
- 桥接新增 `POST /app/read` / `POST /app/write`，生成 `~/.anvil/bin/anvil-app.mjs` CLI；`anvil-connector.mjs` 文档/行为扩展。普通 Agent 的 system prompt 新增 `anvil-app.mjs` 用法与明确说明：可通过 `app.write` 创建/测试/移除 MCP server，创建/切换/探测/删除连接器及其他应用功能（先征得用户同意，不在回复/日志回显凭据）。
- 普通 Agent 原有 `anvil-browser/schedule/connector/memory/channel` CLI/提示词保持兼容。
- 限制：普通 Agent 走本地 bridge 写操作沿用现有本地 agent 权限模型（无 Superbot 那种 UI 审批卡）；提示词要求先询问用户确认；Superbot 写操作始终走宿主审批卡。

## 3. 动态连接器类型调研

结论：**当前连接器不支持动态创建类型**。`src-tauri/src/connectors/mod.rs` 的 `descriptor(kind)` 只匹配内置静态类型 `MAIL`/`NOTION`/`DINGTALK_DOC`；`connector_save` 对未知 kind 返回“不支持的连接器类型”，`connector_probe`/`call_tool` 也按 kind 静态 match；前端 `connector.types` 的字段/tools 均为编译期静态表。因此今天通过 Superbot/Agent 创建“新平台”连接器仍需改 Rust 代码并重新构建。
- MCP 已经是配置级动态扩展：任意 stdio/http/websocket MCP server 可通过 `mcp.add`（Superbot/普通 Agent CLI）接入，无需为新平台改代码；工具由 MCP server 自己声明。
- 建议新增一个 **声明式通用 HTTP 连接器**（如 `kind:"HTTP"` 或 `custom`）：
  - config 保存 `baseUrl`、认证方式/secret header 引用、可选 probe 请求，以及工具数组：`{name, description, method, path/url, query/headers/body 模板, read/write, responsePath}`；
  - `connector_save` 只校验通用 schema，不按平台写死；`probe` 调 probe 定义；`call` 做模板替换与受限 HTTP 请求；`connector.types` 暴露一个通用类型和 JSON 工具定义字段，现有 `connector.list/call`、Superbot `app.read/write`、普通 Agent `anvil-app.mjs`/`anvil-connector.mjs` 自动复用；
  - 安全：仅 http/https、域名/私网 SSRF 限制、header/secret 留在宿主且不回显、响应体大小/超时/脱敏、写/发送工具标记需审批；
  - 也可进一步支持导入 OpenAPI/Swagger 子集生成工具定义。
- 当前提交只完成上述调研与设计建议，未实现通用 HTTP/custom 连接器类型（避免在未确认安全边界前引入任意 HTTP 出站能力）；可作为下一步 ADR/实现任务。

## 4. 验证与最新 DMG

- Rust workspace：**1879 passed / 0 failed / 56 ignored**（`/tmp/final8-rust.log`）。
- Frontend：**154 files / 1504 tests passed**；`npm --prefix frontend run build` exit 0。
- `node scripts/browser-runtime-check.mjs` exit 0；`git diff --check` clean。
- 最新 DMG：`/Volumes/work/anvil-target-integration/release/bundle/dmg/Anvil_0.1.53_aarch64.dmg`（98.37 MiB）
  - SHA-256：`dc73e5891190dd25c91154d0c02213bfb388052ff1fcaf872c4da830b33eb403`
  - `hdiutil verify` VALID；`codesign --verify --deep --strict` 通过（ad-hoc 未公证）；bundle id `app.anvil.desktop`，version `0.1.53`，`CFBundleIconFile=icon.icns`；前端含「子代理」新界面；bundled Pi 1.11.0 / Node v24.16.0。
- 集成代码 HEAD `ce5f0a6`（docs 随后提交）。包含 PR #1 TinyASR 会议合并、历史会话查询优化、新应用图标、异步子代理右侧栏、应用操作/MCP/连接器能力。
- 未验证/限制：Windows/Linux 真机、真实 MCP server/连接器/外部服务端到端、动态连接器类型（未实现，仅调研设计）、真实桌面仅验证异步子代理与右侧栏自动展开（应用操作/MCP/连接器由单元测试覆盖）。
