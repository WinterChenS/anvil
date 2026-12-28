# Anvi 协作式持久 Agent 实施计划

- 依据：[Anvi 协作式持久 Agent 架构设计](../specs/2026-12-28-anvi-collaborative-agent-architecture.md)
- 日期：2026-12-28
- 目标：把 Super Bot 的一次性 `browser_run(goal)→终态` 流程升级为 Muse 式本地协作架构：持久 Workspace + 主 Agent 工具循环 + 双向 browser-operator 协作 + 独立 Policy/Credential 权威 + 多 Subagent/技能/计划；普通 Agent 浏览器路径保持不变。
- 执行方式：每 Task 由独立 subagent 在隔离 worktree 实现；不冲突的新 crate/纯协议层可并发；集成由 coordinator review/cherry-pick/验收。所有 Task 必须有 focused tests + 证据；涉及运行时的最终验收必须使用真实桌面 + 真实本地 magpie 模型 + 本地合成站点，不访问真实站点/凭证，不调用会议/麦克风。

## 阶段总览与并行分组

| 阶段 | Task | 依赖 | 可并行 | 主要产物/目录 |
|---|---|---|---|---|
| P0 | ARCH-00 设计/协议冻结 | - | - | spec、plan、ADR（本文件） |
| P1 | ARCH-01 `anvil-agent` 核心（Workspace/Event/Plan/Policy/ToolRegistry） | ARCH-00 | 与 ARCH-02 并行 | 新文件 `crates/anvil-agent/**`、workspace Cargo 成员 |
| P1 | ARCH-02 `anvil-browser-session` 协作状态机（持久会话/双向协议/认证协商） | ARCH-00 | 与 ARCH-01 并行 | 新文件 `crates/anvil-browser-session/**`、workspace Cargo 成员 |
| P2 | ARCH-03 BrowserBroker + 协作 operator 接入 Tauri/现有 browser 栈 | 01,02 | 与 04 部分并行（不同文件） | `src-tauri/src/anvi/**`、`superbot/browser/**`、`browser.rs` 适配 |
| P2 | ARCH-04 Anvi 主 Agent 工具循环 + 持久 Plan/Event 适配 | 01 | 与 03 并行（01 契约已冻结） | `src-tauri/src/anvi/agent_loop.rs`、`superbot/{mod,pi,host}.rs` 适配 |
| P3 | ARCH-05 多 Agent 消息总线/Workspace 文件/Skills/Schedules 接入 | 01,03,04 | - | `crates/anvil-agent` 扩展 + Tauri 适配 |
| P3 | ARCH-06 Trusted UI：协作时间线、Plan/Workspace/Audit、审批/安全卡状态 | 03,04 | 可与 05 并行（frontend） | `frontend/src/pages/superbot/**`、`settings/**` |
| P4 | ARCH-07 迁移/兼容/Policy 硬核 + 真实验收 + 文档 | 03-06 | - | migration、tests、evidence、ADR |

P1 的 ARCH-01 与 ARCH-02 只新增独立 crate（共享 workspace Cargo.toml 仅新增一行成员，合并时由 coordinator 解冲突），可立即并发启动。P2 的 ARCH-03/04 在 P1 契约合入后开工；若文件集合不同可并行。

## 共享契约（先冻结，所有 Task 遵循）

### Event / Message 约定（`anvil-agent` 定义或镜像到 browser-session）
- 所有持久/跨 Agent 数据为 camelCase serde JSON，字段有界（默认文本 16k、摘要 2k、事件 payload ≤8k），禁止凭证值、模型 thinking、原始 AX 大转储；外部网页文本标记 `untrusted: true`。
- 事件 kinds：`user_message`, `assistant_message`, `tool_call`, `tool_result`, `plan_updated`, `task_status`, `browser_observation`, `browser_page_report`, `browser_question`, `browser_auth_required`, `browser_approval_needed`, `browser_done`, `browser_blocked`, `browser_failed`, `approval_requested`, `approval_decided`, `workspace_change`, `audit`。
- 代理标识：`anvi`、`browser-operator`、`subagent:<id>`、`host`、`user`；taskId/sessionId/messageId 稳定字符串。
- Idempotency：每个有副作用工具调用带 `idempotencyKey`；同 key 重放返回原结果/不重复执行。

### BrowserOperator 协议（ARCH-02 定义，ARCH-03 适配）
Operator→Supervisor（事件/outbox）：
- `page_report { url, title, textSummary, refsSummary, auth: none|login_detected|verification, untrusted: true }`
- `progress { detail, step?, url?, title?, taskId? }`
- `question { messageId, question, choices?, context? }`（等 Supervisor `answer`）
- `auth_required { requestId, origin, displaySite, reason: credentials_missing|credentials_rejected|verification_required|manual_takeover, fields: [{key,type,label,placeholder?,required,secret}], message? }`（无凭证值；已有用户凭证时不默认请求重输）
- `approval_needed { actionId, summary, risk, scopeKey, argsSummary }`
- `done { summary }` / `blocked { reason }` / `failed { reason }`
Supervisor→Operator：
- `continue { instruction? }`、`steer { instruction }`、`answer { messageId, text }`、`auth_decision { requestId, decision: use_vault|ask_user|take_over|cancel, note? }`、`stop { reason? }`。
Host Credential 通知（host 内部→operator，不含值）：`credential_filled { requestId, origin, fieldsFilled }`, `credential_unavailable { requestId, origin, status }`, `credential_rejected { requestId, origin }`, `verification_required { ... }`.
投递语义：operator 事件投递 Supervisor 队列；需回复时 operator 在带 timeout 的等待状态（工具调用长轮询/消息游标）；Supervisor 异步管理 operator，不阻塞等终态，可并发观察/规划/审批/询问用户；超时/停止/断开有界 fail-closed 并保留 BrowserSession 页面。

### ToolSpec / Policy 约定
- `ToolSpec { name, description, inputSchema, risk: read|write|sensitive_write, requiresApproval, scope, handler }`。
- `PolicyRequest { agentId, taskId, tool, risk, scopeKey, argsRedacted, idempotencyKey, untrustedContext }`；
  `PolicyDecision { Allow | RequireApproval { approvalId, summary, scope, risk } | Deny { reason } }`；
  `Grant { id, scopeKey, risk, kind: once|session|task|time, expiresAt?, createdAt, createdBy }`；
  `AuditEntry { id, at, agentId, taskId, tool, risk, decision, grantId?, argsSummaryRedacted, resultSummaryRedacted, untrustedContext }`。
- 规则：read 自动允许（受预算/visibility 约束）；write 默认 Ask first use，可按 scope 授予 once/session/task/time；sensitive_write 必须显式用户批准且不可 always；读取 untrusted 外部内容后的 sensitive_write/出站提升审批；模型不可自批；审批与审计持久化且 Agent 不可改删。
- CredentialBroker：`status(origin) -> {state: missing|available|user_supplied|rejected, displaySite}`；`store_user_credentials(...)`（受信 UI/内联输入）；`fill_saved_login(session, request, grant?) -> FillOutcome {filled, verification_required, rejected, unavailable}`（host 内部执行；值不序列化/不记录）；绝不把凭证值返回给 Agent/ToolResult/Event/Audit。

### BrowserSession 持久语义
- `BrowserSession` ID（默认每 workspace 一个）绑定 Super Bot 自有隔离标签页；同 tabId/url/DOM/历史/登录态跨回合、跨 operator activation 保留；operator 终态不关闭页面；只有用户关闭/不可用才新开；永不回退 `active_tab`/用户共享标签；普通 Agent 浏览器路径不接入。
- `observe` 返回 AX 摘要/元数据（不含输入值/密码明文），`act` 仅受控方法+guard；凭证输入只能 host CredentialBroker 注入。

## 并发实施批次（立即启动）

### ARCH-00 设计/计划（完成于本提交）
- 产出：spec + plan（本文件）；后续可选补 ADR 0011（记录从一次性 RPC 到持久协作架构的决策/替代方案/后果）。coordinator 负责提交。

### ARCH-01 `crates/anvil-agent` 核心（独立新 crate，可与 02 并行）
工作树：基于当前集成分支 HEAD 新建 `feature/anvi-agent-core`。只新增 `crates/anvil-agent/**` 和根 `Cargo.toml` 成员；不改 `src-tauri/**`/`frontend/**`。
交付：
1. `workspace.rs`：`WorkspaceStore` 管理 `<dataDir>/anvi/workspaces/<id>/`（`workspace.json`, `plan.json`, `events.jsonl`, files dir）；安全路径 confinement/拒绝 symlink/控制字符；有界 read/write/list、原子写、events append/cursor/limit、plan 读写；snapshot struct；重启恢复。
2. `events.rs`：`AgentEvent` enum/struct + redaction/bounds + EventLog persistence/read cursor；事件类型覆盖上述 kinds；`MessageBus`（有界 per-agent inbox/outbox、send/read/wait cursor、history retention、no secrets）。
3. `plan.rs`：`Plan/PlanStep/PlanStatus`、`TaskRecord/TaskStatus`、更新/校验/进度计算。
4. `policy.rs`：`RiskClass`, `PolicyRequest`, `PolicyDecision`, `GrantKind/Grant`, `ApprovalTicket`, `AuditEntry`, `PolicyEngine` trait + reference implementation (read allow, write ask-first/grants by scope, sensitive always approval, untrusted escalation, idempotency result cache); persistent audit store trait/memory impl; tests.
5. `credentials.rs`：`CredentialStatus`/metadata/fill outcome enums + `CredentialBroker` trait (no value serialization; Debug redacted), fake broker for tests; explicit invariant tests no secret in debug/event/log/audit.
6. `tools.rs`：`ToolSpec`, `ToolCall`, `ToolResult`, `ToolRegistry` register/list/validate JSON object args against simple schema subset / lookup / risk metadata; tool names for planned catalog constants (`workspace.read/write/list`, `plan.get/update`, `task.get/list`, `browser.open/observe/act/operator.start/send/wait/stop`, `agent.spawn/send/wait/stop`, `ask_user`, `approval.request`, `schedule.create/list/cancel`, `memory.search`); host-independent tests.
7. `protocol.rs`：shared generic `AgentMessage`/`ToolCallRequest`/`ApprovalDecision`/`UserQuestion` structs if needed; no browser-specific duplicate that conflicts with ARCH-02 (ARCH-02 owns browser operator protocol crate).
8. Crate tests + clippy/cargo test locked workspace; evidence `docs/evidence/anvi-architecture/01-agent-core.md`；commit `[ANVI-ARCH-01] Add persistent workspace, event bus, policy, tools core`。
验收：`cargo test --locked --offline -p anvil-agent`；全 workspace tests pass；无现有行为 regression；公开 API 文档/注释清晰，供 ARCH-03/04 接入。

### ARCH-02 `crates/anvil-browser-session` 协作状态机（独立新 crate，可与 01 并行）
工作树：基于当前集成分支 HEAD 新建 `feature/anvi-browser-session`。只新增 `crates/anvil-browser-session/**` 和根 `Cargo.toml` 成员；不改现有 `src-tauri/**`；可用 fake host/纯状态机，不接真实 Tauri/浏览器。
交付：
1. 协议 types：上述 BrowserOperator/Supervisor/Credential 事件消息（serde tagged/camelCase），payload 有界/redacted；`untrusted` 标记；`AuthRequiredReason/AuthDecision`; request/message IDs.
2. `BrowserSession`/`BrowserSessionStore`: sessionId、persistent tab binding 元数据/url/title/activation 记录、状态持久 snapshot（可内存/file）；session 生命周期跨 activation 保留；`close` 仅显式用户/失效。
3. `BrowserBroker` trait（fake 测试实现）：`open`, `observe`, `act`, `inject_credential_fill`, `status`, `close`；observe 返回 bounded AX summary/refs metadata（no values）；act guard/ref validation hooks；凭证 fill 仅由 host 内部调用且结果不含值。
4. `BrowserSessionMachine`（核心状态机）：
   - start/continue operator activation（同一 session/tab；goal/instruction/context），operator 事件入 bus/事件队列；supervisor `continue/steer/answer/auth_decision/stop` 路由到 operator inbox；等待/超时/队列有界；operator done/blocked/failed 不关闭 session。
   - auth 协作状态机：observe login → `auth_required(missing/rejected/verification_required/manual_takeover)`；supervisor `use_vault` → host inject_credential_fill（成功→operator `credential_filled`；fail→status）; `ask_user` → waiting_user + user input callback/event; `take_over`/`cancel`；verification → user takeover on same page；credential rejected → update/ask path；**已有 user_supplied/available 凭证时绝不重新生成 missing 请求/要求重输**（状态机约束 + 测试）。
   - approval gate hook：`approval_needed` → waiting_approval → decision；读/写/敏感动作调用 PolicyDecision trait（可接 ARCH-01 实现或本地 fake trait）。
   - 事件/消息持久化 cursor，supervisor 异步处理；`observe_page` supervisor 可主动读取当前 session observation（shared page state）。
5. Tests（纯 fake host/broker，无 GUI/真实站点）：完整用户场景（URL→page_report→auth_required→use_vault→credential_filled→submit→slow SPA waiting→done→same session second activation continue，state/tab preserved）；question/answer；verification/takeover；rejected credential update；already-supplied no re-prompt; approval required/deny/allow; timeout/stop/disconnect fail-closed; bounded queue/secret redaction invariants; no new tab on follow-up; ordinary independent session not using active_tab concept.
6. Evidence `docs/evidence/anvi-architecture/02-browser-session.md`；commit `[ANVI-ARCH-02] Add collaborative browser session protocol and state machine`。
验收：`cargo test --locked --offline -p anvil-browser-session`；全 workspace tests pass；public APIs documented for ARCH-03 adapter.

### ARCH-03 BrowserBroker/Operator Tauri 接入（P2，待 01/02 合入）
- 新建 `src-tauri/src/anvi/browser_bridge.rs` + `operator_bus.rs` 适配现有 `browser.rs`/`superbot/browser`（AX observation、guard、隔离标签、凭证 fill）；实现 supervisor `browser.observe/act/operator.*` 工具后端与 operator 长轮询/消息通道；普通 Agent 浏览器方法不动。
- 保留现有单飞/隔离/安全 guard；移除 per-task 一次性终态依赖；凭证注入走 CredentialBroker 适配器 + no-reprompt 规则；所有事件进 `anvil-agent` EventLog。
- 验收：Rust 测试（fake broker/operator）+ 真实桌面合成站点基础协作流程（operator page_report/auth_required/supervisor decision/continue/same tab）待 ARCH-04 后可跑完整。

### ARCH-04 Anvi 主 Agent 工具循环（P2，可与 03 并行）
- 新 `src-tauri/src/anvi/agent_loop.rs` + 适配 `superbot/{mod,pi,host}.rs`：Reasoner JSON tool_calls envelope、ToolRegistry/catalog 注入、host 工具执行（workspace/plan/browser/operator/subagent/ask_user/schedule/memory/legacy operations adapter）、tool_result 回填、loop bounds、evented wake。
- 兼容 legacy `operations`/现有 state/UI snapshot；旧 browser_run 由新 BrowserBroker 替换或适配层调用。
- 真实模型测试验证：多步工具调用、动态 replan、页面观察/登录协商回调（fake/真实模型合成）。
- Acceptance 不能只依赖 prompt 字符串；真实桌面 E2E 在 03+04 完成。

### ARCH-05 多 Agent / Workspace 文件 / Skills / Schedules（P3）
- 子 Agent 共享 Workspace/消息总线；`agent.spawn/send/wait/stop` 适配现有 Pi native subagents；并发/预算；workspace 文件/`memory.md`/`plan.json` UI 可读写；skills 目录动态注册工具说明；schedules 触发写 event/wake。
- 普通 Agent 不受影响。

### ARCH-06 Trusted UI（P3，可与 05 并行）
- Anvi 时间线/协作事件视图（operator page report/auth negotiation/question/task/plan/audit）、Workspace/Plan 面板、审批/安全卡状态；敏感值不进前端 state/事件/日志（只受控 modal 输入直传 host）；Anvi 名称保持。
- Vitest 测试 + 真实桌面截图（合成 UI/凭证脱敏）。

### ARCH-07 迁移、Policy 硬化、最终真实验收（P4）
- 旧 state/operations 兼容层与迁移测试；PolicyEngine/CredentialBroker 接入所有写/敏感/凭证路径；审计/审批 UI；重启恢复/任务 idempotency；普通 Agent 全回归。
- 真实桌面 + 真实模型 + 本地合成站点 E2E（须覆盖 spec §6 全部 7 场景），包含同一 tab 持续协作、auth 协商、验证码/错误更新、多 Agent/workspace、审批/审计；不访问真实站点/凭证/会议/麦克风；macOS arm64 真机 + 其余平台诚实 BLOCKED。
- 更新 ADR/README/evidence；重建 DMG。

## 验证与提交纪律

- 每 Task：focused 测试 → workspace tests → `git diff --check` → evidence doc（真实限制）→ commit 带 Task ID；不 merge/push/tag（coordinator 统一合入）。
- 并行 Task 各自独立 worktree；不要修改别人 ownership 文件；根 `Cargo.toml` 成员冲突由 coordinator 合并解决。
- 禁止在测试/证据/日志/截图写凭证值、真实站点/账号、真实用户数据；任何模型测试用本地 magpie `auto/deepseek-v4.1-flash`；桌面测试在隔离 app/data，不触碰 `/Applications/Anvil.app`、PID 96292、`~/.anvil`/`~/.pi`。
- 不做与架构无关的站点关键词补丁；若实现中发现需要新启发式，必须提供结构化/模型驱动替代方案并写回 spec。
