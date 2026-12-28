# Anvi 协作式持久 Agent 架构设计（Muse 公开架构原则的本地化落地方案）

- 日期：2026-12-28
- 状态：Proposed（待实施）
- 范围：Super Bot / Anvi 主 Agent、browser-operator、工作区、安全策略、凭证代理、多 Agent 协作
- 参考（公开资料，仅产品/安全架构说明，未获取其内部源码；不等于照搬其实现）：
  - Meta Muse 官网 <https://muse.ai/>：用户与 Agent 共享一台持久 Secure VM（带完整浏览器），可随时介入；重要动作先审批；完整审计。
  - Muse 安全架构博客 <https://muse.ai/blog/security-and-safety-for-ai-agents-our-approach-with-muse>：Hatch 1 运行在隔离 runtime cell；独立 Sentinel 作为唯一权限权威；Secure Credentials Store + authd 注入，模型看不到密码；browser sub-agent 经独立 CDP broker 只读无障碍树；skills/CLIs、subagents/swarms/crons；hatch-safety 独立分类器；tainted egress 与 capability 审批；记忆/文件可见可编辑。
  - Muse 安全与隐私页 <https://muse.ai/security-and-privacy>：按 connector 授权、审批、凭证保管、记忆控制。
  - Muse Connector 平台文档 <https://platform.muse.ai/docs>：工具 Read/Write/Sensitive write 分类、按工具 Ask first use/Always allow、失败先检查原状态/防重复、保留进度。

## 1. 问题与目标

### 1.1 当前实现的根本局限

现有 Super Bot 是“一次性 RPC 协调器”而不是协作式 Agent 运行时：

1. 主协调器 `superbot/mod.rs` 只输出 JSON operations，没有真实工具循环；`Backend::browser_run(goal)` 是一次性阻塞调用，只有 `done/handoff/failed` 终态才回传，主 Bot 中途看不到页面，也不能与 browser-operator 对话。
2. browser-operator 按任务新建/绑定隔离标签并在一轮任务内运行；遇到登录直接 host 强制/模型 handoff 终止任务，凭证卡与后续任务割裂，不能“汇报页面 → 主 Agent 决策 → 继续同页”。
3. 安全规则、页面判断、登录/字段/弹窗处理大量散落在宿主启发式与提示词中；主 Agent 与浏览器 Agent 之间没有共享状态/事件协议，导致流程僵硬、每次修一个站点特例又暴露下一个。
4. 没有持久工作区（文件、页面、计划、技能、工具、任务板、审计）作为多 Agent 的共同事实来源；子 Agent 协作只有只读单次 dispatch。

### 1.2 目标

- **持续协作**：主 Anvi、browser-operator、其他子 Agent 在同一持久 Workspace 内通过结构化事件/工具/消息协作；用户可随时查看、介入、接管。
- **动态规划**：主 Agent 有真实工具循环与持久 Plan/Task 状态，可根据真实观察、页面反馈、登录/验证码/错误动态重规划；不依赖固定站点模板。
- **浏览器页面可共享**：主 Agent 可直接观察当前浏览器页面摘要/工具结果；browser-operator 在页面变化、问题、登录需求时通知主 Agent，并等待/接受主 Agent 指令后在同一页面继续。
- **安全与执行解耦**：独立 Policy/Approval/Audit 与 Credential Broker；模型永远看不到凭证值；Read/Write/Sensitive write 分级、能力范围审批、幂等/防重复；危险操作不靠提示词自觉。
- **本地优先**：不依赖云 VM/OAuth/外部账号即可实现核心协作闭环；普通 Agent 的浏览器路径 100% 不变。
- **可迁移**：旧 Super Bot state/API/UI 兼容周期内保留；新能力通过明确协议逐步替换。

### 1.3 非目标（本阶段）

- 不实现云 Secure VM、多设备同步、真实外部 OAuth connectors、支付、外部 IM 渠道（需另行授权/ADR）。
- 不改变普通 Agent `/chat`、`/rpc`、`active_tab`、`anvil-browser` CLI、风险/审计/配置。
- 不把模型或网页内容当作权限来源；所有外部副作用仍经宿主策略层。

## 2. Muse 公开架构给我们的工程启示

| Muse 公开做法 | Anvil 本地化映射 |
|---|---|
| 用户与 Agent 共享持久 Secure VM + 浏览器 | 每 Anvi 会话持久隔离 Workspace（文件/浏览器/计划/记忆/技能/事件）+ 持久自有页面；用户可同屏介入 |
| 主 Agent 用 CLI/Skills/工具，能起 subagents、写工具、后台/cron | Anvi 主 Agent 改为真实工具循环 + 动态 ToolRegistry + 持久 Plan/Task + 子 Agent 消息总线 |
| 专用 browser sub-agent，经 broker/CDP 只看 AX 树 | BrowserBroker 管理持久页面/动作；operator 经 broker 观察/操作，不直接 DOM；主 Agent 也可调用 broker 观察 |
| Secure Credentials Store + authd 注入，模型不见密码 | 现有加密 catalog 凭证库升级为 CredentialBroker；host 在授权动作点填入/注入；Agent 只收到状态，不收到值 |
| Sentinel 独立权限权威 + capability 审批 + 审计 | host PolicyEngine 独立于模型：工具风险分类、站点/动作/时效范围审批、幂等键、完整 audit log |
| Sentinel 在执行前拦截，用户批准经独立 UI 直返 | 现有 Tauri 审批 UI 升级为 capability 审批卡片，审批结果直接绑定具体动作/范围；审批不是对话建议 |
| hatch-safety 独立模型/分类器检查输入输出、tainted egress | 外部网页/工具文本统一不可信围栏；高风险输出/动作走独立规则+可选分类器；网络/连接器出站经策略 |
| 记忆/文件用户可读可改；Skills 指导复杂服务 | Workspace 文件/Plan/Goals/Memory 持久且 UI 可查看/编辑；技能目录动态加入工具说明 |
| Connector 工具 Read/Write/Sensitive write 分级、失败检查原状态防重复 | ToolSpec 带 risk_class 与 idempotency；失败先查询原任务状态再决定重试；不得盲目重复副作用 |

## 3. 目标架构

```
┌──────────────────────── Anvi Workspace（持久，本地隔离目录/未来沙箱）──────────────────────┐
│ workspace files / memory.md / plan.json / goals.json / events.log / tasks / skills / downloads │
│                                                                                              │
│  ┌──────────────┐   tool_calls / tool_results   ┌─────────────────────┐   policy/audit      │
│  │ Anvi Agent   │◄──────────────────────────────►│ Host Runtime        │◄──────────────┐     │
│  │ (tool loop)  │   events / messages             │ ToolRegistry        │               │     │
│  └──────┬───────┘                                 │ Plan/Task Store     │        ┌──────┴─────┐│
│         │ steer/reply/question                    │ Event Bus           │        │ PolicyEngine││
│         ▼                                         │ CredentialBroker    │        │ (Sentinel) ││
│  ┌──────────────┐    broker API / AX tree          └─────────┬───────────┘        └──────┬─────┘│
│  │BrowserOperator│◄──────────────────────────────────────────┤                           │      │
│  │ (Pi subagent) │   observation / auth_required / question   │                           │      │
│  └──────┬───────┘                                            ▼                           │      │
│         │ controlled tools                          ┌────────────────┐                  │      │
│         └──────────────────────────────────────────►│ BrowserBroker  │◄─────────────────┘      │
│                                                      │ persistent tab │                         │
│                                                      │ AX snapshot/act│                         │
│                                                      └────────────────┘                         │
│  Subagent Bus: scout/researcher/worker/shared workspace/steer/stop/concurrency bounds           │
└──────────────────────────────────────────────────────────────────────────────────────────────┘
                                        ▲
                                        │ events / approvals / secure credential card
                                  Trusted UI（Anvi 时间线 + 工作区/计划/审计面板）
```

### 3.1 Workspace & Session Store（`crates/anvil-agent`）

关键对象（serde camelCase JSON 持久化在 `<dataDir>/anvi/workspaces/<id>/`，所有读写有界、原子写、清理截断）：

```jsonc
// workspace.json
{
  "id": "workspace-default",
  "createdAt": 0,
  "updatedAt": 0,
  "title": "Anvi",
  "browser": { "sessionId": "default", "lastUrl": "", "lastTitle": "" },
  "files": ["notes.md"],
  "memoryFile": "memory.md",
  "planId": "plan-1",
  "status": "active"
}
```

```jsonc
// plan.json
{
  "id": "plan-1",
  "goal": "user goal text",
  "status": "active|done|blocked|paused",
  "steps": [
    { "id": "step-1", "title": "Observe target site", "status": "todo|doing|done|blocked|skipped", "note": "", "updatedAt": 0 }
  ],
  "createdAt": 0,
  "updatedAt": 0
}
```

```jsonc
// event (append-only, bounded/redacted; also drives UI timeline)
{
  "id": "evt-...",
  "at": 0,
  "kind": "user_message|assistant_message|tool_call|tool_result|plan_updated|task_status|browser_observation|browser_auth_required|browser_question|approval_requested|approval_decided|workspace_change|audit",
  "agent": "anvi|browser-operator|subagent:<id>|host|user",
  "taskId": "task-...",       // optional
  "payload": { /* kind-specific bounded JSON, never secrets */ },
  "redacted": true
}
```

- `WorkspaceStore` API（Rust）：`open(dataDir, workspaceId)`, `snapshot()`, `write_file(rel, text, max_bytes)`, `read_file(rel)`, `list_files(limit)`, `append_event(event)`, `events_since(cursor, limit)`, `update_plan(...)`, `bound()`. 拒绝路径穿越/符号链接/控制字符；最大文件/事件/总数有硬上限。
- 每个 Anvi 会话一个持久 Workspace；旧 `superbot/state.json` 的 messages/tasks/goals/approvals 可由迁移层映射为事件/计划（兼容读取，不丢历史）。

### 3.2 Event Bus / Message Bus / Plan

- 所有 Agent/工具/审批/页面事件进入同一有序事件日志，事件带单调序号/时间/agent/task；UI 与上下文构建器都从它读取。
- `MessageBus`：点对点/广播有界消息通道，支持 `send_message`, `wait_for_message(since, timeout)`, `subscribe(agent)`, `steer/stop`；主 Agent 与 browser-operator、subagent 之间双向通信；消息红acted/bounded，不写思考文本/凭证值。
- Plan 是持久状态而非提示词文本：主 Agent 可通过工具 `plan.get/plan.update` 修改步骤/状态；外部事件可触发重规划；UI 可展示进度。
- Task 记录：兼容现有 `task id/status/title/detail/tabId`，增加 `agent`、`parent_task_id`、`session_id`、`idempotency_key`、`blocked_on`、`updated_at`；状态含 `queued|running|waiting_user|waiting_agent|handoff|completed|failed|stopped`。

### 3.3 Tool Registry & Anvi 主 Agent 工具循环（`crates/anvil-agent` + Tauri 适配器）

- `ToolSpec`:

```jsonc
{
  "name": "browser.observe",
  "description": "Observe the persistent Anvi browser page (AX snapshot summary; no secrets)",
  "inputSchema": { "type": "object", "properties": { "sessionId": {"type":"string"} } },
  "risk": "read",              // read | write | sensitive_write
  "requiresApproval": false,
  "scope": "workspace",
  "handler": "host"            // host-owned implementation id
}
```

- 主 Agent 循环（替换“只输出 operations 一次”的固定流，兼容旧 operations 适配层）：
  1. Host 发送 `ReasonRequest`：system prompt + 当前上下文（用户输入、workspace 摘要、plan、活跃 tasks、最近事件/消息、goals、memory、capabilities/tool list、未决审批）。
  2. 模型输出 JSON：`{"reply": "...", "tool_calls":[{"name":"...", "arguments":{...}, "callId":"..."}], "operations":[...legacy]}`（每轮最多 8 个调用；无工具调用则回合结束）。
  3. Host 对每个 tool call 校验 schema/存在性/权限，过 PolicyEngine → 必要的审批/用户输入 → 执行 → 产生 `tool_result` 事件 → 回填给下一轮模型；有等待中的异步任务/消息时可等待或结束本轮，交给事件驱动唤醒。
  4. 有界循环（每用户回合最多 N=16 次模型调用/工具步；超时/预算/停止取消；失败返回真实 error，不编造）。
- 首批工具：
  - Workspace: `workspace.read`, `workspace.write`, `workspace.list`
  - Plan/State: `plan.get`, `plan.update`, `task.get`, `task.list`, `memory.search`
  - Browser: `browser.open`, `browser.observe`, `browser.act`, `browser.operator.start`, `browser.operator.send`, `browser.operator.wait`, `browser.operator.stop`
  - Collaboration: `agent.spawn`（browser/researcher/worker roles）、`agent.send`, `agent.wait`, `agent.stop`
  - User/Approval: `ask_user`（创建 pending question/card）、`approval.request`（通常由策略层自动触发，不由模型自批）
  - Time/Skill: `schedule.create/list/cancel`（复用现有 schedules）、skills 工具按目录注册
- 旧 `operations`（action/browser/pending/goal/goal_update/steer/stop/clear_pending）在迁移期由适配器转为现有执行器，保证旧状态与测试可运行；新 capability 优先走 tool loop。

### 3.4 BrowserBroker 与协作式 browser-operator

- `BrowserSession`（每 Workspace 至少一个默认 session；普通 Agent 浏览器不受影响）：
  - Host 持有持久自有的隔离页面/标签（同一 session 跨回合复用；同 tabId/页面状态/登录态，不刷新不跳 blank）。
  - `BrowserBroker` API（host-side，权限过策略层）：
    - `open(session, url)`：复用/导航当前自有标签；受 URL policy 限制。
    - `observe(session, options)`：返回 AX/快照摘要（title/url/text summary/refs 元数据/focused/hasPassword/captcha/verification/auth state 提示），不含输入值与密码；可被主 Agent 直接调用。
    - `act(session, action)`：`click/fill/press/scroll/navigate/waitFor/...`，ref 绑定快照/文档 guard，危险动作过 PolicyEngine；**fill 凭证只能由 CredentialBroker 在 host 内部发起**，模型不能传密码值。
    - `subscribe(session, cursor)`：事件流（navigation/observe 变化/auth 状态/页面错误摘要）。
    - `status(session)`/`screenshot`（有界，可信 UI/受控工具用）。
  - 浏览器动作/guard/AX 快照可复用并扩展现有 `src-tauri/src/browser.rs` + `superbot/browser/observation.rs`/Host 能力；普通 `/rpc`/`active_tab` 入口不改。
- **协作协议**（持久任务 + 双向消息，不再只有终态）：
  - Operator → Supervisor（事件/消息）:
    - `browser.progress`（步骤摘要，不含 DOM 密钥/凭证）
    - `browser.page_report`（responding to `look/report`：url/title/可见摘要/关键元素/登录/验证码状态）
    - `browser.question`（选择题/澄清，带 `messageId`，可等待回复）
    - `browser.auth_required`（`origin`、`reason: credentials_missing|credentials_rejected|verification_required|manual_takeover`、`fields`=观察到的字段元数据、`requestId`；绝不含值）
    - `browser.approval_needed`（危险动作/出站请求，由 PolicyEngine 绑定具体动作）
    - `browser.done` / `browser.blocked` / `browser.failed`
  - Supervisor → Operator（消息/工具）:
    - `continue`（继续当前目标）
    - `steer`（追加要求/上下文）
    - `answer`（回答 question / 给出决策）
    - `auth_decision`（`use_vault | ask_user | take_over | cancel`；宿主执行凭证注入，operator 只收到“已填入/需验证/失败类型”）
    - `stop`
  - 投递语义：operator 需要决策时通过 tool/HTTP long-poll 或事件等待接收 supervisor 消息（有界 timeout）；supervisor 异步管理 operator，不阻塞等待终态，可以在收到 `page_report/auth_required/question` 后规划、调用工具/审批/询问用户，再发送指令；双方事件和消息均写 Event Bus，UI 可见。
  - **登录/凭证协作流程（示例）**：
    1. Supervisor `browser.operator.start(goal="打开 URL 看看页面")` 或直接 `browser.observe`。
    2. Operator 观察页面 → `browser.page_report`（“问我是否登录”/或自动分析）→ 若发现登录：`browser.auth_required{reason=credentials_missing, fields:[username,password...], origin}`（不等同终态）。
    3. Supervisor 查 `CredentialBroker.status(origin)`：已有用户凭证（含首条消息内联保存）→ 发 `auth_decision=use_vault`；无凭证 → `ask_user`（创建安全凭证卡请求，仅此时需要用户输入）。
    4. Host 在策略允许下由 CredentialBroker 注入用户名/密码（模型不可见）；operator 收到 `credential_filled` 后根据当前页面快照自主选择提交控件、等待异步结果、判断错误并 `browser.progress` / `browser.question` / `browser.auth_required{reason=credentials_rejected}`。
    5. 若凭证被拒/需要更新：Supervisor 根据真实页面/原因决定 `ask_user` 更新凭证（通过安全卡或下一条消息内联保存）或直接让用户接管；若验证码/二次验证 → 请求用户在同一页面完成并通知 operator 继续；若成功 → 同 tab/页面继续任务并 `browser.done`。
  - 凭证来源规则：`CredentialBroker` 区分 `missing / available / user_supplied / rejected`，已经由用户提供且保存的凭证绝不再创建“重新输入”卡；只有 missing 或模型/策略明确判断需要更新时才请求用户输入（与 `NO-CREDENTIAL-REPROMPT` 计划一致）。
  - 任务生命周期：页面保留跨 round；operator 可结束当前 activation 但 BrowserSession/tab 保留；后续 `browser.operator.start/continue` 可在同一 session 恢复页面并自动带入最近页面摘要/任务上下文（不要求用户重开 URL/新 tab）。

### 3.5 Policy / Approval / Audit（Sentinel 原则本地化）

- `PolicyEngine`（crates/anvil-agent + Tauri adapter）：
  - 输入：`PolicyRequest { action, risk, scopeKey (origin/connector/tool/destination), args(redacted), taskId, agentId, idempotencyKey }`.
  - 分类：`Read` 默认允许；`Write` 按策略可要求一次性/会话/任务/时效范围审批（Ask first use / Allow once / Allow session / Allow task / Deny）；`SensitiveWrite`（支付、删除、发送外部消息、授权、凭证/权限更改、出站高风险）必须显式用户批准且不可“always”绕过。
  - 审批返回 `Grant { id, scope, expiresAt, oneShot, createdAt }` 持久审计；工具调用必须匹配 scope 才执行；重复/重放同 idempotencyKey 不重复副作用。
  - 工具/动作执行前 `check`，执行后记录 `AuditEntry { at, agent, taskId, tool, risk, decision, grantId, resultSummary, redactedArgs }`；所有事件/审计不含凭证值/模型内部思考。
  - `tainted` 思路可简化实现为：来自网页/外部 connector 的内容标记 `untrusted=true`；凡读取过 untrusted 数据后的敏感写/出站默认提升审批等级，不可自动放行。
- `CredentialBroker`：
  - 包装现有 `anvil_catalog` 加密凭证库（`superbot-login:<origin>` 迁移兼容）；API：`status(origin)`, `store_user_credentials(...)`（安全 UI/内联输入入口）, `inject_fill(session, fieldsPlan, origin, policyGrant)`（host 内部执行 DOM/网络边界注入，值不出 host 进程/不进事件/不进模型）, `mark_rejected(origin)`；
  - 事件只暴露 `origin/displaySite/field metadata/status/reasonCode`；普通 Agent/浏览器路径不使用此 broker。
- 工具风险元数据由 ToolSpec 声明 + host 规则校验，模型不能自授权。

### 3.6 多 Agent / Skills / Workspace 文件

- `SubagentBus`：复用 Pi native subagents 基础，支持 `agent.spawn(role, goal, tools?, workspace, budget)`、`agent.send`、`agent.wait`、`agent.stop`；角色权限由 PolicyEngine 限制（browser-operator 只能 browser broker；researcher 只读 workspace/web；worker 在 workspace 文件内读写，不触真实外部服务除非批准）。
- 子 Agent 共享 Workspace 文件/事件/消息，独立上下文但可互相引用；并发上限（现有 2 并发只读，后续可配置）与预算；失败可被主 Agent 读取真实结果后重规划。
- Skills：`<workspace>/skills`/现有 skill root 的说明与工具模板动态注入 ToolRegistry/上下文；主 Agent 可发现、选择、组合 skills；不执行未注册 shell/外网命令。
- Schedules/cron 复用现有 `schedules`，触发即向 Workspace Event Bus 写事件并唤醒主 Agent；后台任务与对话共享 Workspace/页面（可选新 session）。
- 记忆：保留现有 approval-gated memory + memory.md/文件可读改；主 Agent 上下文由 WorkspaceStore 组装，历史/摘要/目标/计划/事件均有界。

### 3.7 Trusted UI 交互

- Anvi 时间线显示主 Agent 与 operator/subagent 的协作事件（页面观察摘要、登录协商、问题/回答、任务进度、计划变化、审计/审批）、可展开工作区/计划/审计面板；用户可随时看当前浏览器页、发消息介入、批准/拒绝动作、在安全卡输入凭证/验证码、重新规划或停止。
- 凭证/验证码等敏感输入仍是受信本机 UI → host CredentialBroker/Policy；不进入模型/事件文本/日志/截图。
- 普通 Agent UI/路由不受影响。

## 4. 数据流与关键状态机

### 4.1 用户场景（网站→页面协作→登录→继续）

1. `user_message`: 给 URL + 目标（+可选凭证，host 内联安全保存为 CredentialBroker 的 available，不进入模型明文）。
2. 主 Agent tool loop 调 `browser.operator.start`（或 `browser.open`+`browser.observe`）→ BrowserBroker 打开/复用 Workspace 持久自有标签。
3. Operator 观察页面 → 回 `browser.page_report`/`browser.auth_required`（字段元数据、origin、原因，不含值）；Supervisor 可同时 `browser.observe` 得到页面摘要，二者共享真实 observation。
4. `auth_required(credentials_missing)` → Supervisor 查 broker：已有用户凭证 → `auth_decision=use_vault`；Host 内部注入并通知 operator `credential_filled`；没有凭证 → Supervisor `ask_user`（安全卡）或等待用户后续消息内联提供。
5. Operator 根据页面快照自主选择提交/等待/重试/提问，通过 events 持续通知；主 Agent 根据真实结果动态 `plan.update`/`steer`/`ask_user`/`agent.spawn`/重规划。
6. 成功 → Supervisor 汇报真实结果；页面保留为 Workspace 自有页面，下一轮用户“在当前页面继续/点击…”继续同 session，不新开 tab。
7. 失败/验证码/凭证错误 → `auth_required(reason)`/`question` → Supervisor 判断：验证码/二次验证请用户接管当前页并继续；凭证 rejected/过期时请求更新（安全卡/下一条消息更新内联凭证），绝不在凭证已 available 且非凭证错误时要求重输。
8. 全程事件/审批/审计记录；普通 Agent 路径不参与。

### 4.2 Operator 生命周期状态

`idle → starting → observing ↔ acting → waiting_supervisor / waiting_user / waiting_approval → observing ... → done | blocked | failed | stopped`
- 页面/浏览器 tab 生命周期独立于 operator run：`BrowserSession` 持久；operator 可多轮 activation 在同一 session 继续；终止 run 不关闭页面，用户可关闭页面后下次新建。
- 消息投递有界队列/游标；超时/断开 fail closed 并通知 Supervisor；不自动重复副作用。

## 5. 兼容、迁移与安全边界

- 普通 Agent 浏览器：`/rpc`、`active_tab`、`anvil-browser`、tab strip/LiveBrowser、risk/audit/config 保持不变，不读写 Workspace/BrowserSession broker 数据。
- Super Bot 旧状态/旧 tasks/approvals/goals/messages 保留读取；旧 `operations` 逐步由 tool loop 适配器执行；UI 可继续显示旧时间线并逐步接入新事件。
- 凭证：现有 `superbot-login:<origin>` 密文兼容读取；明文只在 CredentialBroker host 内存；浏览器操作员/模型/日志/事件/审计/snapshot 永不出现值；普通浏览器路径不共享凭证库。
- 安全：模型/网页/工具输出不可授予权限；所有写/敏感动作过 PolicyEngine + 审批；高风险动作来自网页内容提升警惕；审计和 event log 有界/可截断但不可被 Agent 删除伪造；重启未完成 tasks/run 标记 interrupted，不自动重放。
- 时间/预算/并发：每用户回合/工具循环/子 Agent/消息队列/审批/事件均有硬上限；写 workspace 文件路径 confinement。

## 6. 验收场景（必须真实桌面 + 真实模型 + 本地合成站点/普通 Agent 回归）

1. **页面协作**：用户给 URL → 主 Agent 可调 `browser.observe` 获得页面摘要；或启动 browser-operator 看页面并收到 `page_report`（非终态）；主 Agent 继续规划下一步。
2. **登录协商**：页面需登录 → operator 发 `auth_required` → 主 Agent 决策使用已保存凭证（host 注入，模型不见值）→ operator 继续、自主选提交按钮、等异步结果 → 成功；全程同 tab/页面，不弹卡、不需用户重输；若验证码/二次验证/凭证错误 → 明确事件/问题→主 Agent 询问用户或请求更新凭证→用户在同一会话输入→operator 继续同页面。
3. **动态重规划**：页面结构与预期不同（登录方式切换、字段变化、错误页、慢加载、意外弹窗）→ operator 上报真实观察/问题，主 Agent 调整计划/补充 steer/调用 subagent，最终完成，不能因单步失败终止任务。
4. **后续回复继续**：同会话第二条消息在当前页面继续操作（不新开 tab、不 reload），状态保留。
5. **多 Agent 协作/工作区**：主 Agent 启动 researcher/worker 并行处理任务/文件，读取真实结果后规划；workspace 文件/计划事件 UI 可见；重启恢复 plan/files/memory。
6. **权限/凭证/审计**：无凭证首次登录弹安全卡；有凭证不重复要；敏感写/出站动作需审批并可查审计；网页 prompt injection 不改变权限/不泄露凭证。
7. **普通 Agent 回归**：普通 chat 浏览器（/rpc、active_tab、tab strip）自动化用例 100% 通过，行为不变。

## 7. 限制

- Muse 内部代码/完整协议未公开；本设计借鉴公开原则，不复刻其云 VM/系统调用沙箱/eBPF/connectors。本地运行先使用隔离目录/自有 WebView/受控工具；OS 级沙箱、云 VM、多设备、外部 OAuth/connector 需后续单独 ADR/用户批准。
- Windows 10 实机验证在 macOS arm64 完成核心合成验收后另排。
