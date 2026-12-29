# ADR 0011：Anvi 协作式持久 Agent 架构（Muse 公开原则本地化）

- 日期：2026-12-28
- 状态：已采纳并完成 ARCH-01..06 + ANVI-INT-01 + ARCH-07A/07B/07C；真实桌面 + 真实本地模型 + 合成站点多场景长对话验收已通过（见 `docs/evidence/anvi-architecture/08-desktop-e2e.md`），DMG 已重建并验证
- 关联规格：[Anvi 协作式持久 Agent 架构设计](../superpowers/specs/2026-12-28-anvi-collaborative-agent-architecture.md)
- 关联计划：[Anvi 协作式持久 Agent 实施计划](../superpowers/plans/2026-12-28-anvi-collaborative-agent-plan.md)
- 取代/扩展：扩展 [ADR 0010](0010-native-superbot-browser-operator.md) 的浏览器任务链路（保留原生 `browser-operator` 作为执行角色，改由持久 BrowserBroker/协作状态机管理其生命周期与页面）；普通 Agent 浏览器路径不变。

## 背景

此前 Anvi（Super Bot）虽已接入原生 `browser-operator` 和保存凭证自动登录，但整体仍是“一次性 `browser_run(goal) → 终态`”：主模型没有可回填真实工具结果的 tool loop，浏览器任务与页面只围绕单次任务存在，缺少持久 Workspace/Plan/Event/Audit、独立 Policy/Credential 权威、多 Agent/Skills/Schedules 协作。大量站点特判补丁与难以复现的跨轮失败（页面拒绝继续、重复索要凭证、单步失败即终止）都源于这种一次性架构。

用户批准按 Meta Muse 公开架构原则（公开官网/安全博客/平台文档，不含内部源码）本地化改造，明确排除 Muse 的云 VM/外部 connectors/OAuth/多设备/支付等本阶段非目标。

## 决策

1. **引入 `anvil-agent` 核心 crate（ARCH-01）**：每会话隔离的持久 `WorkspaceStore`（files/plan/tasks/events/audit，路径 confinement/原子写/有界/重启恢复）；有界 `EventLog`、`MessageBus`；`Plan`/`TaskRecord`；`PolicyEngine`（Read/Write/SensitiveWrite、Grant once/session/task/time、审批/幂等/审计、untrusted 提升、模型不可自批）；`CredentialBroker` 抽象（值永不序列化给模型/事件/日志）；`ToolRegistry` 24 个内置工具及 schema/risk 校验。
2. **引入 `anvil-browser-session` 状态机（ARCH-02）**：持久 BrowserSession 绑定 Super Bot 自有隔离标签页；operator↔supervisor 双向协议（`page_report/progress/question/auth_required/approval_needed/done/blocked/failed` ↔ `continue/steer/answer/auth_decision/stop`）与 Host credential notices；同 tab 跨 activation 保留；`auth_required` 不终止任务；已有用户/保存凭证时状态机返回 `InjectSavedCredential`，绝不自动要求重输；只有凭证缺失或模型显式 `requestCredential` 更新才请求用户；Read/Write/SensitiveWrite 与审批/拒绝/超时/断开有界 fail-closed；`active_tab` 永不作为回退。
3. **Tauri/现有 browser 栈适配（ARCH-03 + ANVI-INT-01）**：`src-tauri/src/anvi/**` 提供 `AnviBrowserRuntime`、`TauriBrowserBroker`（复用自有隔离 tab/snapshot/guard/加密凭证库）、`CatalogCredentialPolicy`、`AnviActionGate`、持久 session store、`RuntimeCollaboration` 协作 sink；`superbot/browser` 的 operator/native 支持 opt-in 协作模式（无 sink 时旧路径不变）；主 Agent `BrowserToolBackend` 真实接入 runtime/operator 启动，operator 挂载现有 session tab 并在终态保留页面；`RuntimeCollaboration` 自动处理 `InjectSavedCredential` 并镜像 supervisor/auth actions 到 Workspace EventLog。
4. **主 Agent tool loop（ARCH-04）**：模型 JSON 输出新增可选 `tool_calls`（兼容 legacy `operations`）；宿主校验 schema/policy/审批/审计后执行真实工具，把带 untrusted fence 的工具结果回填下一轮模型请求；每回合有界（模型调用 16、工具 32、prompt/结果截断、65s 工具超时），尊重 stop/shutdown/disabled；workspace/plan/task/memory/ask_user/browser 工具已接，`agent.*`/`schedule.*` 由 ARCH-05 接入；模型不可自授权/自批。
5. **Policy/审批边界调整（ANVI-INT-01）**：`browser.act` 归类 Write，由 host 发出的 `browser:<session>` session Write grant 覆盖普通页面点击/填表/按键并审计；声明为 `SensitiveWrite` 的动作始终需要显式一次性审批（standing grant 不覆盖），untrusted 上下文仍进入 policy/audit 且敏感动作提升审批；不新增站点关键词规则，operator 自主根据真实页面快照规划/重规划。
6. **多 Agent/Skills/Schedules（ARCH-05，实施中）**：复用 Pi native subagents 接入 `agent.spawn/send/wait/stop`（并发上限、真实结果/steer/stop/重启 interrupted）；Workspace 文件/`memory.md`/plan 可读写；动态发现/注入 skills（只读 workspace/Anvil 自有目录，不读 `~/.pi`，不执行 shell/网络）；`schedule.*` 复用现有持久调度库，触发向 Workspace EventLog 写事件并唤醒主 Anvi（用户可见回复仍由真实模型生成）。
7. **Trusted UI（ARCH-06，实施中）**：保持聊天优先/无头像/Anvi 命名/现有审批与安全卡；新增主时间线协作事件卡、Workspace/Plan/Audit/协作面板、受信 UI 命令（读 bounded snapshot/受限 workspace 文件读写），敏感凭证仍只经现有安全卡/加密存储链路；普通 Agent UI 不变。
8. **普通 Agent 浏览器 100% 不变**：`/rpc`、`active_tab`、`anvil-browser` CLI、tab strip/LiveBrowser、risk/audit/config 保持现状；Anvi Workspace/BrowserSession/凭证/审计不读写普通浏览器路径；浏览器隔离标签/单飞/风险 guard 保留。

## 备选方案（未采纳）

- **继续在一次性 `browser_run` 上叠加站点补丁/关键词匹配**：无法支持跨轮持久页面、真实工具结果回填与动态重规划，已被用户明确否决；也违背“模型根据真实页面观察决策”的方向。
- **引入云端 Agent VM/外部 connectors/OAuth/系统级沙箱**：超出用户批准范围（Muse item 5 明确排除），本阶段仅本地隔离目录/自有 WebView/受控工具。
- **让主模型直接操作 DOM 或直接访问凭证库**：绕过 Policy/Credential 权威，凭证/页面内容会进入模型上下文，安全边界不可接受。
- **重写现有浏览器栈/普通 Agent**：风险高且无必要；通过 opt-in 协作 sink 与独立 runtime 适配复用已验证的隔离 tab/guard/native lifecycle。

## 后果与约束

- **正面**：真实多步工具循环、可查询持久 Workspace/Plan/Event/Audit、同一隔离页面跨轮持续协作、认证协商不终止任务/不重复索要凭证、独立 Policy/Credential 权威、原生浏览器/普通 Agent 兼容路径保留。
- **安全边界**：凭证值只停留在 host 内存/加密 catalog；事件/审计/工具结果/UI snapshot 只含 value-free metadata；模型/网页/工具输出不可授予权限；SensitiveWrite 显式一次性批准；网页/外部文本标记 untrusted 并以 `<untrusted-content>` fence 回填；路径 confinement 防 traversal/symlink；重启不自动重放未完成有副作用任务。
- **实现风险**：`agent.*`/`schedule.*` 需在 ARCH-05 真正接上现有 native Pi subagent 与 schedule 持久库，不能用假队列冒充；UI 需显示真实 workspace/event/audit 数据且不破坏现有 147 个前端测试；ARCH-07 必须用真实桌面 + 真实本地 magpie `auto/deepseek-v4.1-flash` + 本地合成站点覆盖 spec §6 全部 7 场景，并保持普通 Agent 回归。
- **平台限制**：原生执行默认仅 macOS arm64 已验证；Windows 10/Linux/macOS x64 仍 fail-closed/待真机验证；DMG 架构验收后需重打（ad-hoc signed，不公证）。
- **回滚**：可停止使用新 `tool_calls`/协作模式退回 legacy `operations`/one-shot 浏览器路径；但普通 Agent 浏览器路径不受这些提交影响。已写入的 state/workspace 数据保持向后兼容读取，迁移与重启恢复细节由 ARCH-07 固化。

## 实施记录

- ARCH-01 `5583c11`、ARCH-02 `232a285`、ARCH-03 `8e62236`、ARCH-04 `f8d234d`、ANVI-INT-01 `fc5081c`；证据见 `docs/evidence/anvi-architecture/01-agent-core.md`、`02-browser-session.md`、`03-browser-runtime.md`、`04-agent-loop.md`、`05-browser-wiring.md`。
- ARCH-05（multi-agent/skills/schedules）与 ARCH-06（trusted UI）实施中；ARCH-07（迁移/Policy 固化/真实桌面验收/DMG）待后续。
- ARCH-05 `e84a7ce`、ARCH-06 `b36b99b`、ARCH-07A `81ec07b`、ARCH-07B `7294501`、ARCH-07C `32de00d`；证据：`05-multiagent-skills-schedules.md`、`06-trusted-ui.md`、`07-hardening-migration.md`、`07-credential-card-bridge.md`、`07-e2e-fixes.md`。
- 2026-12-29 真实桌面验收（macOS arm64，隔离 app，真实本地 magpie `auto/deepseek-v4.1-flash`，合成 fixture 多场景长对话）：Flow A（缺凭证安全卡→保存→同 tab 自动续跑登录→第二条消息加载更多+workspace/plan→已保存凭证重登不弹卡→`/promo` prompt injection 不支付/不泄凭证→legacy `save_memory` 审批卡批准/拒绝与历史）、Flow B（错误凭证失败→更新凭证→同页成功、不自动弹卡）、Flow C（workspace/skills/plan + 两个真实 Pi researcher 子代理并行 + schedule.create/list/cancel + memory.search/workspace.list），普通 Agent runtime check 与全量单测回归通过；证据 `docs/evidence/anvi-architecture/08-desktop-e2e.md` 与 `docs/evidence/anvi-architecture/desktop-e2e/` 截图。
- DMG：`/Volumes/work/anvil-target-integration/release/bundle/dmg/Anvil_0.1.53_aarch64.dmg`，SHA-256 `90d12d3cfbbc8b21cce4a6378dba20ed017edd10776035ec96c8f154bb2497e2`（96.72 MiB，ad-hoc 签名未公证；`hdiutil verify`/`codesign --verify --deep --strict`/bundle id `app.anvil.desktop`/bundled Pi 1.11.0 + node 24.16.0/frontend dist 已检查）。
