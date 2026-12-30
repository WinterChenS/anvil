# CONTEXT HANDOFF — 2026-12-28 — Anvil / Anvi 协作式持久 Agent 架构改造

> 用途：上下文压缩/交接文档。记录目标、约束、当前分支/提交、正在运行的 subagent、已完成实现与证据、未完成事项和恢复步骤。**不要丢失本文件。**
> 当前状态：**ARCH-01..06 + INT-01 + 07A + 07B 已全部合并到集成分支（HEAD `7294501`），全工作区 1703 passed；真实桌面 + 真实模型 E2E 待执行，但当前 macOS 屏幕处于锁定状态（CGSSessionScreenIsLocked=true，agent-desktop 无法获取 active display/AX），E2E 被阻塞等待用户解锁屏幕；无活跃 subagent。**

---

## 1. 当前用户指令与暂停要求

- 用户最后指令（2026-12-28）：**“等这个异步任务做完，先停一下，上下文太大了，我要压缩一下，你写个文档吧，压缩之后我怕都是了关键的信息”**
- 因此：
  1. 让当前唯一活跃 subagent（ANVI-INT-01，见 §3）继续完成，不要停止它。
  2. 它完成后：review diff/evidence、cherry-pick 到集成分支、跑相关验证、更新本文档记录 commit/结果。
  3. **然后停止派发新的实现任务**，回复用户并等待其压缩上下文/新指令。不要自动开始 ARCH-05/06/07 或 E2E/DMG。
- 用户长期偏好/红线：
  - 所有代码实现由 subagent 在隔离 worktree 完成；coordinator 只 review、commit、dispatch、re-verify、合并冲突。
  - 不要写死站点逻辑/关键词；主 Anvi 与 browser-operator 都应基于真实上下文/页面观察动态规划与重规划。
  - 用户已主动提供的凭证绝不再让用户重新输入安全凭证卡；只有无凭证或模型明确请求更新凭证时才请求。
  - 消息气泡原样保留用户输入，不再替换成占位符（仅模型上下文用占位符）。
  - 未真实验收不宣称完成；真实桌面验收用本地合成站点 + 真实本地模型，不访问真实站点/账号/凭证；不启动会议/不调用麦克风/录音。
  - 不碰真实 `/Applications/Anvil.app`、真实运行中 Anvil PID、`~/.anvil`、`~/.pi`、真实账户/连接器/IM。所有桌面测试用隔离 temp `.app` / temp data 目录，单 GUI 实例，只杀自己验证过的 PID。
  - 不自动 merge/push/tag/release；当前 main/origin/main 仍停在旧 `bf885e9`，用户未授权推送新提交。
  - 不在日志/证据/截图/代码中写真实/合成凭证明文；截图若要展示合成账号密码须打码；raw AX 只留在 ignored `.tmp`。
  - 模型测试/真实桌面验收一律打真实本地 magpie `http://127.0.0.1:3425/v1`，模型 `auto/deepseek-v4.1-flash`，dummy local key 不入证据；禁止 fixture/mock provider。

---

## 2. 仓库与分支状态（2026-12-28）

### 2.1 主仓库 / 集成分支
- 工作树（主集成）：`/Volumes/work/anvil-wt/pi-superbot-integration`
- 分支：`integration/pi-superbot-candidate`
- 当前 HEAD：`7294501 [ANVI-ARCH-07B] Bridge collaborative missing credentials to trusted credential cards`
- 工作树状态：clean（只有 untracked `.openidea/`，不要提交/删除它）。
- `main`（`/Volumes/work/projects/my-agent-go`）：`bf885e9`；`origin/main` 也停在 `bf885e9`（早先唯一一次用户授权推送）。后续所有提交仅在本集成分支，**尚未推送**。
- 旧主仓库 `/Users/winterchen/orca/workspaces/my-agent-go/超级Bot`（`1995baf`）和 `问题处理`（`6613f96`）不是当前交付工作树。

### 2.2 最近提交（集成分支，最新在上）
```
7294501 [ANVI-ARCH-07B] Bridge collaborative missing credentials to trusted credential cards
81ec07b [ANVI-ARCH-07A] Harden Anvi approvals, restart recovery and legacy migration
e84a7ce [ANVI-ARCH-05] Wire multi-agent, skills and schedules into Anvi workspace
b36b99b [ANVI-ARCH-06] Add trusted Anvi collaboration timeline, workspace and audit UI
9171ce1 [ANVI-ARCH] Add ADR 0011 for collaborative persistent agent architecture
fc5081c [ANVI-INT-01] Wire collaborative browser runtime into main agent tools and operator launch
5e5c8a5 [ANVI-ARCH] Add 2026-12-28 context handoff document
8e62236 [ANVI-ARCH-03] Add persistent browser broker and collaborative runtime adapter
f8d234d [ANVI-ARCH-04] Add Anvi main agent tool loop and workspace tools
232a285 [ANVI-ARCH-02] Add collaborative browser session protocol and state machine
5583c11 [ANVI-ARCH-01] Add persistent workspace, event bus, policy, tools core
8eb0893 [SUPERBOT-BROWSER] Do not re-request already provided credentials; let model request updates
16f1ddb [ANVI-ARCH] Plan collaborative workspace and persistent agent architecture
36c7e84 [SUPERBOT-BROWSER] Ignore hidden SPA login fields in sensitive-page flags
032c20f [SUPERBOT-BROWSER] Ignore pointer overlay descendants in guarded target hit test
7c6b584 [SUPERBOT-BROWSER] Align prompt assertion with owned-tab reuse
279f776 [SUPERBOT-BROWSER] Reuse the owned browser tab across follow-up tasks
2926f4c [SUPERBOT-BROWSER] Let browser_operator plan saved-login submit and results
1fe623b [SUPERBOT-BROWSER] Do not treat post-login dashboard menus as sensitive login pages
26c3d92 [SUPERBOT-BROWSER] Match spaced submit labels and wait for SPA login results
3bc9f30 [WINDOW-CLOSE] Use robust main-window/webview handles for remaining call sites
36f4571 [SUPERBOT-E2E] Verify final credential, occlusion, Anvi, timeline and close fixes
8b562a8 [WINDOW-CLOSE] Hide and reopen the main window via its window handle when browser tabs exist
463953f [WINDOW-CLOSE] Keep window close responsive with bounded main-thread waits and recoverable exit prompt
f4780e2 [ANVI-RENAME] Rename remaining inline-credential disabled error
80b22b6 [ANVI-RENAME] Rename user-facing Super Bot to Anvi
c777e13 [SUPERBOT-TIMELINE] Order bubbles by actual event time and preserve host message order
92eb28f [SUPERBOT-INLINE-CRED] Keep user-typed message visible while redacting model context
b56c01c [BROWSER-NATIVE-OCCLUSION] Park native browser view under modals and overlays
6a8b3fd [SUPERBOT-INLINE-CRED] Wait for saved-login submit navigation before re-observing
d798e66 [SUPERBOT-INLINE-CRED] Use securely stored inline login credentials and auto-continue after credential card
```

### 2.3 Worktrees（均已保留，便于找回实现/证据）
| 路径 | 分支/HEAD | 说明 |
|---|---|---|
| `/Volumes/work/anvil-wt/pi-superbot-integration` | `integration/pi-superbot-candidate` @ `8e62236` | 主集成分支（交付源） |
| `/Volumes/work/anvil-wt/anvi-browser-wiring` | `feature/anvi-browser-wiring` @ `8e62236` | **当前唯一活跃 worker 的工作树**（ANVI-INT-01） |
| `/Volumes/work/anvil-wt/anvi-agent-core` | `feature/anvi-agent-core` @ `d5e27b9` | ARCH-01 已完成并合入 |
| `/Volumes/work/anvil-wt/anvi-browser-session` | `feature/anvi-browser-session` @ `d1639bb` | ARCH-02 已完成并合入 |
| `/Volumes/work/anvil-wt/anvi-browser-runtime` | `feature/anvi-browser-runtime` @ `014ec75` | ARCH-03 已完成并合入 |
| `/Volumes/work/anvil-wt/anvi-agent-loop` | `feature/anvi-agent-loop` @ `a91cc00` | ARCH-04 已完成并合入 |
| `/Volumes/work/anvil-wt/no-credential-reprompt` | `fix/no-credential-reprompt` @ `906a72e` | 已合入 `8eb0893` |
| `/Volumes/work/anvil-wt/login-submit-flex` | `fix/login-submit-flex` @ `55f112b` | 已合入 `26c3d92`/`1fe623b` |
| `/Volumes/work/anvil-wt/model-driven-login` | `feature/model-driven-login` @ `229c2cd` | 已合入 `2926f4c` |
| `/Volumes/work/anvil-wt/browser-tab-continuation` | `feature/browser-tab-continuation` @ `b69f806` | 已合入 `279f776` |
| `/Volumes/work/anvil-wt/anvi-rename` | `feature/anvi-rename` @ `d3ad442` | 已合入 `80b22b6` |
| `/Volumes/work/anvil-wt/browser-native-occlusion` | `fix/browser-native-surface-occlusion` @ `289c6e8` | 已合入 `b56c01c` |
| `/Volumes/work/anvil-wt/preserve-user-display` | `fix/preserve-user-message-display` @ `5224a7c` | 已合入 `92eb28f` |
| `/Volumes/work/anvil-wt/timeline-order` | `fix/timeline-order` @ `1ff0bfa` | 已合入 `c777e13` |
| `/Volumes/work/anvil-wt/window-close-safe` | `fix/window-close-safe` @ `9543592` | 已合入 `463953f` |
| `/Volumes/work/anvil-wt/window-close-after-hours` | `fix/window-close-after-hours` @ `323c87a` | 旧调查分支，仅保留；旧 worker 曾越界用真实麦克风，已停止并删除临时录音；不要使用 |
| `/Volumes/work/anvil-wt/pi-subagents-20261225` | `feature/pi-subagents` @ `1cd9de4` | PI-SUBAGENT 早期完成；`bundle-final` Pi 运行时 stage 在此 |
| 其他 | `chat-stability-20261225`、`superbot-isolated`、`handoff-20261225` | 历史早先交付/交接 |

### 2.4 当前活跃 subagent / ANVI-INT-01 状态（已完成）
- **Run ID**（已结束）: `772abcf4-7f6e-4af5-8c0d-6f31265dc88d`
- **Worktree**: `/Volumes/work/anvil-wt/anvi-browser-wiring`（branch `feature/anvi-browser-wiring`，已提交 `3b8459b`）
- **结果**: 已实现并 cherry-pick 到集成分支为 `fc5081c`；证据 `docs/evidence/anvi-architecture/05-browser-wiring.md`；integration 全工作区测试 1659 passed / 0 failed / 52 ignored（详见 §11）。
- **当前活跃 worker**: 无。**按用户要求在此暂停，不再自动派发 ARCH-05/06/07/E2E/DMG。**

---

## 3. 架构方向（用户已批准，按 Muse 公开架构原则本地化）

- 设计文档：`docs/superpowers/specs/2026-12-28-anvi-collaborative-agent-architecture.md`
- 实施计划：`docs/superpowers/plans/2026-12-28-anvi-collaborative-agent-plan.md`
- ADR 计划：后续可补 ADR 0011（尚未写）；现有 ADR 0010 browser operator 仍为旧基础。
- 参考公开资料（不是内部源码）：
  - Meta Muse 官网 <https://muse.ai/>
  - Muse 安全架构博客 <https://muse.ai/blog/security-and-safety-for-ai-agents-our-approach-with-muse>
  - Muse 安全与隐私 <https://muse.ai/security-and-privacy>
  - Muse Connector 文档 <https://platform.muse.ai/docs>
- 核心架构原则（绝不能退回旧一次性 RPC 加站点补丁模式）：
  1. **持久 Anvi Workspace**：每会话隔离工作区（files/memory/plan/tasks/events/audit/browser-session binding），跨轮保留；用户可介入。
  2. **主 Agent 真实工具循环**：模型输出 `tool_calls`，宿主校验/执行/审计，将真实 `tool_result` 回填模型继续循环/重规划；保留旧 `operations` 兼容。
  3. **协作式 BrowserBroker + browser-operator**：自有持久隔离 tab/页面跨 activation/回合复用；operator 不直接 DOM，经 broker observe/act；双向协议 `PageReport/Progress/Question/AuthRequired/ApprovalNeeded/Done/Blocked/Failed` ↔ `Continue/Steer/Answer/AuthDecision/Stop` + Host credential notices；`auth_required` 不终止页面/任务，主 Agent 可观察页面、决策、询问用户、让 operator 继续同页。
  4. **独立 Policy/Credential 权威**：凭证值永不进模型/事件/日志；policy 对 Read/Write/SensitiveWrite、scope/task/session/time/one-shot approvals、untrusted escalation、idempotency、audit 落盘；模型不能自批。
  5. **多 Agent/Skills/Schedules**：子 Agent 共享 Workspace/消息、可 steer/stop/read real results；skills 动态目录；后台/schedules 写 Event Bus 唤醒主 Agent（尚未实现，见 §7）。
  6. **普通 Agent 浏览器完全不变**：`/rpc`、`active_tab`、`anvil-browser` CLI、tab strip/LiveBrowser、risk/audit/config 不动；Super Bot 永不以 `active_tab` 或共享/用户 tab 作为回退。

---

## 4. 已完成的旧 Super Bot/UI bug 修复（都在集成分支，用户已反馈过；不要重新引入）

1. **Anvi 改名**：侧边栏/页面/设置/通知/提示词用户可见名称为 `Anvi`；技术 ID/路由/命令仍 `superbot`。证据 `docs/evidence/superbot-ui/anvi-rename.md`。
2. **首条消息凭证安全保存与自动使用 + 卡片保存自动继续**：`inline_credentials.rs` 解析 URL+账号+密码，host 加密存到 `superbot-login:<origin>`；失败安全拒绝发送；凭证卡保存后 host event 自动唤醒模型继续；`saved-login` 提交后等待导航/correct render。证据 `docs/evidence/superbot-full-flow/inline-credential.md` + `login-submit-flex.md` + `model-driven-login.md`。
3. **用户消息原文保留**：`store::Message.text` 存用户原文（刷新/重启可见），`model_text`/`modelText` 存脱敏占位上下文（snapshot 不下发 modelText）；模型上下文用占位符；用户气泡不再被替换。证据 `docs/evidence/superbot-full-flow/inline-credential-display.md`。
4. **原生浏览器视图遮挡弹窗修复**：任何 `[role=dialog][aria-modal=true]` / `dialog[open]` 或与 pane 重叠的 menu/listbox 出现时，`LiveBrowser` 发 zero bounds 停靠 WKWebView；关闭后恢复原位不刷新页面。证据 `docs/evidence/superbot-ui/browser-native-occlusion.md`。
5. **气泡时间线乱序修复**：异步任务完成/事件使用真实完成时间（`finish_browser_task`/executor 用 `unix_millis()`，不再用 stale `last_observed_ms`/`job.at`）；前端时间线对消息时间做 host 顺序单调归一化。证据 `docs/evidence/superbot-ui/timeline-order-fix.md`。
6. **X 关闭窗口失效修复**：
   - 根因 `get_webview_window("main")` 在存在浏览器 child webview（子 tab）时返回 None，导致 `tray::hide_main_window/show_main_window` 找不到窗口；`tray.rs`/其余调用点统一 `get_window("main")`（eval 用 `get_webview("main")`）。真机验证：默认 closeToBackground=true 点 X 立即隐藏且 Dock 可重开；false 时 0.1s 退出。证据 `docs/evidence/desktop/window-close-investigation.md` + `final-fixes-e2e/decision.md`。
   - 同时增加 bounded main-thread dispatch/waits、ExitPromptState 可轮询/恢复、prefs poison 修复、bounded shutdown joins。
7. **指针覆盖层导致自动填写失败**：`browser_runtime.js` 的 pointer arrow `all:initial` 重置 `pointer-events`，guarded fill 中心命中箭头 `<svg>` 子节点误报被遮挡；修复箭头/气泡 `pointer-events:none` + `isAnvilOwnedNode` 沿祖先链识别 agent overlay（深度 16），外部遮挡仍拒绝；`scripts/browser-runtime-check.mjs` + browser test。证据在 `final-fixes-e2e`/后续 E2E 记录（commit `032c20f`）。
8. **模型驱动 saved-login**：宿主只安全填字段；browser-operator 模型读快照自己选 submit 控件/等待/判断；移除正向站点关键词 submit 分类；保留 `validate_model_login_action` 结构安全（button-like/ref/未禁用/非 link/tab/checkbox/radio/switch，负向危险动作列表），`wait_between_login_polls` bounded settle；隐藏 SPA 字段不影响敏感页判定 (`36c7e84`)；已合入 `2926f4c`/`1fe623b`/`36c7e84`。
9. **不重复索要已提供凭证**：`operator` 追踪 `saved_credential_present`，有已保存/用户提供凭证时不自动附加 credential card，fill 失败/验证码/提交上限/host handoff 只给接管提示；`structured_output` 可选 `requestCredential: bool`，只有模型判断凭证错误/过期需更新时才附上安全卡元数据（`NativeStructuredOutput.request_credential` 解析 fail closed）；fill 失败最多重试 2 次。证据 `docs/evidence/superbot-full-flow/no-credential-reprompt.md`。**注意**: 这是架构改造前的行为，ARCH-03 的 collaboration 模式中 operator 侧也有对应逻辑；ANVI-INT-01 要确保 runtime/auth 机器一致。
10. **已提供凭证仍弹卡 bug + 背景**：`crates/anvil-agent` builtin `browser.act` risk 当前是 `SensitiveWrite`（ARCH-01 定义），主 loop 无 session grant；`AnviActionGate` 对 click/fill Write 及 untrusted escalation 也要按 ANVI-INT-01 设计调整，否则主 Agent/operator 的正常点击/登录会被审批阻断或行为不一致。ANVI-INT-01 brief 有明确调整要求。

---

## 5. 已完成的 Anvi 架构任务（ARCH-01..04）细节与测试

### ARCH-01 `crates/anvil-agent`（commit `5583c11`，原分支 `d5e27b9`）
- 位置：`crates/anvil-agent/**`；证据 `docs/evidence/anvi-architecture/01-agent-core.md`
- 模块：
  - `workspace.rs`: `WorkspaceStore` at `<dataDir>/anvi/workspaces/<id>/` (`workspace.json`, `plan.json`, `tasks.json`, `events.jsonl`, `audit.jsonl`, `files/`), atomic writes, path confinement/no symlink/Windows reserved names, bounded file/list/metadata/plan/tasks/events, restart recovery, `load_plan/save_plan/update_plan/load_tasks/save_tasks/append_event/events_since`, `audit_log_path()`.
  - `events.rs`: `AgentId`, `EventKind` (18 kinds), `AgentEvent`, `EventDraft`, `EventLog` JSONL append/cursor/retention/compaction; payload object ≤8KiB, secret keys redacted, thinking omitted, untrusted fence.
  - `messages.rs`: bounded `MessageBus` inbox/outbox/broadcast/cursors/wait_for_message, body ≤4KiB.
  - `plan.rs`: `Plan/PlanStep/PlanStatus/StepStatus/PlanProgress`, `TaskRecord/TaskStatus/TaskList`, event helpers.
  - `policy.rs`: `RiskClass{Read,Write,SensitiveWrite}`, `PolicyRequest`, `Authorization{Execute,Replay,RequireApproval,Denied}`, `PolicyDecision`, `ApprovalTicket`, `Grant/GrantKind{Once,Session,Task,Time}`, `AuditEntry/AuditLog` (now `AuditLog: Send+Sync` from ARCH-03), `InMemoryPolicyEngine`, `WorkspaceAuditLog`. Rules: read allow; write requires approval/grant; sensitive always explicit + Once; untrusted escalates; scope/expiry; agent cannot self-approve; idempotency cache; audit redacted.
  - `credentials.rs`: `CredentialState{Missing,Available,UserSupplied,Rejected}`, `CredentialStatus`, `CredentialFieldMeta`, `SecretString` (Debug redacted, no Serialize), `CredentialSecrets`, `FillOutcome{Filled{fields},VerificationRequired,Rejected,Unavailable{state}}`, `CredentialBroker` trait + `InMemoryCredentialBroker`; origin normalization.
  - `tools.rs`: `ToolRegistry`, 24 builtin names (`workspace.read/write/list`, `plan.get/update`, `task.get/list`, `browser.open/observe/act/operator.start/send/wait/stop`, `agent.spawn/send/wait/stop`, `ask_user`, `approval.request`, `schedule.create/list/cancel`, `memory.search`), JSON-schema-subset validation, risk metadata.
  - `protocol.rs`: generic `UserQuestion`, `ApprovalDecision`, `WakeReason`, `ToolCallRequest`.
- 测试：`cargo test -p anvil-agent` 90 passed（85 unit + 5 integration）; workspace `--exclude anvil` 通过（fresh worktree 的 anvil build script 需 frontend/dist）。
- 备注：`InMemoryPolicyEngine` grants/idempotency/MessageBus/InMemoryCredentialBroker 仅内存；持久化/重启恢复批准/idempotency/interrupted task 留 ARCH-07。SecretString 未 zeroize（adapter concern）。

### ARCH-02 `crates/anvil-browser-session`（commit `232a285`，原 `d1639bb`）
- 位置：`crates/anvil-browser-session/**`；证据 `docs/evidence/anvi-architecture/02-browser-session.md`
- 协议 (`protocol.rs`)：camelCase serde internally tagged `OperatorEvent` (`progress/page_report/question/auth_required/approval_needed/done/blocked/failed`), `SupervisorCommand` (`continue/steer/answer/auth_decision/stop`), `HostCredentialNotice` (`credential_filled/unavailable/rejected/verification_required`), `SessionEnvelope<T>`, IDs/bounds/redaction; `AuthRequiredReason`, `AuthDecisionKind`, `CredentialFieldMeta`, `PageAuthState`, `CredentialState`.
- Broker (`broker.rs`): `BrowserBroker` trait (`open/observe/act/inject_credential_fill/close/status`), `BrowserAct` safe public acts (`click/fill/press/scroll/navigate/wait_for` + FillValue), `CredentialFillRequest/FillOutcome`, `BrowserSessionStore`, `BrowserSessionRecord`, `InMemoryBrowserSessionStore`, `SessionState`.
- State machine (`machine.rs`): `BrowserSessionMachine` with injected store/broker/policy/gate/clock; methods: `ensure_session`, `session_record`, `activation_status`, `open_page`, `observe_current`, `start_activation/continue_activation/close_session`, `apply_operator_event`, `apply_supervisor_command`, `events_since`, `deliveries_for`, `perform_credential_injection`, `user_supplied_credentials`, `user_completed_verification`, `resolve_approval`, `act/act_approved`, `tick/timeout_waiting/stop_activation/disconnect_operator/on_tab_closed`, `decide_auth_required`.
- 关键不变量：同 session persistent tab；Done/Blocked/Failed/Stop 不关闭页面；只有 user 关闭/失效才重开；`CredentialsMissing + CredentialState Available/UserSupplied` → `SupervisorAction::InjectSavedCredential`（绝不 AskUserForCredentials/card）；Missing → AskUserForCredentials；Rejected → supervisor decision/更新（不自动重注入）；VerificationRequired/ManualTakeover → waiting_user/same page resume；approvals Read auto/Write require/Sensitive one-shot（untrusted escalation）；事件/凭证无值。`tests/auth_flow.rs` 等 45 项全通过。

### ARCH-03 `src-tauri/src/anvi/**` + opera collab bridge（commit `8e62236`，原 `014ec75`）
- 证据：`docs/evidence/anvi-architecture/03-browser-runtime.md`
- 新模块：
  - `src-tauri/src/anvi/mod.rs`: `AnviBrowserRuntime<B: BrowserBroker>` (managed `HostAnviBrowserRuntime = AnviBrowserRuntime<TauriBrowserBroker>`, wrapper `AnviRuntimeHandle(pub Arc<...>)`); `AnviRuntimeConfig`; `SystemRuntimeClock`; session/machine/store/policy/gate; methods `ensure_session`, `session_record`, `activation_status`, `broker_status`, `open`, `observe_current`, `act`, `act_approved`, `start_operator/at`, `continue_operator`, `send_supervisor_command`, `apply_operator_event`, `events_since`, `deliveries_for`, `perform_credential_injection`, `fill_saved_login`, `user_supplied_credentials`, `user_completed_verification`, `resolve_approval`, `tick`, `stop_operator`, `disconnect_operator`, `on_tab_closed`, `close_session`, `store_user_credentials`, `store_account_credentials`, `credential_status`, `mark_credentials_rejected`, `audit_entries`, `pending_policy_approvals`, `workspace_events_since`, `latest_workspace_event_seq`, `collaboration_for` (crate); `AnviBrowserRuntime::host(app,browser,data_dir,catalog_db)` desktop constructor; emits `anvil://anvi-changed` (`sessionId`/`kind` only) and mirrors machine events/actions/deliveries into `anvil-agent` workspace EventLog.
  - `browser_broker.rs`: `TauriBrowserBroker` real impl: persistent owned isolated tab reuse via `Browser::rebind_dedicated_tab`/new dedicated only if none usable; `SHOW_EVENT` + panel attach wait; snapshot→bounded `BrowserObservation`; public act planning/preflight/guard; `inject_credential_fill` exact origin via encrypted catalog + field slots + fresh verification + ≤2 fill attempts; returns value-free `FillOutcome`; explicit close only. Never `active_tab`/shared tabs.
  - `credentials.rs`: `CatalogCredentialPolicy` over encrypted catalog `superbot-login:<origin>` rows; `store_user_credentials` validates/stores encrypted via secrets protect; `mark_rejected` runtime-only (doesn't delete encrypted row; no auto re-prompt); errors static no secrets.
  - `gate.rs`: `AnviActionGate` over `InMemoryPolicyEngine::with_audit(WorkspaceAuditLog)` scope `browser:<session>`; classify click/fill/press/hover Write, scroll/navigate/wait Read; declared risk never downgraded; read auto allow; write/sensitive approval via policy; audit in `<workspace>/audit.jsonl`; no operator self-approval.
  - `store.rs`: `WorkspaceBrowserSessionStore` (`workspace/files/browser-sessions.json`, binding metadata, max 8 sessions, sanitized/bounded/atomic).
  - `operator_bridge.rs`: `AnviBrowserControl` trait + `RuntimeCollaboration` (`OperatorCollaboration` sink) forwards events to runtime machine and polls supervision deliveries by cursor (50ms poll, bounded).
  - `runtime_tests.rs`: 29 tests (`cargo test -p anvil --lib anvi::`) for broker helpers/policy/gate/store/runtime/auth flows/collab.
  - `src-tauri/src/superbot/browser/collab.rs` + `collab_tests.rs`: opt-in `OperatorCollaboration` trait/hook helpers `page_report_event`, `auth_required_event`, `progress_event`, `terminal_event`, `credential_fields_meta`, `verification_fields_meta`, `refs_summary`, `page_auth_state`, `next_auth_request_id`, `CollaborativeOperatorSession::prepare_on_session_tab` (uses `AppHost::attach_existing`); `OperatorCore`/`OperatorSession` opt-in collaboration hooks (`with_collaboration`, `with_collab_auth_wait`, `prepare_with_collaboration`, `report_collaboration_terminal`) — **when sink absent legacy behavior unchanged**; collab mode emits PageReport/Progress/AuthRequired (credentials_missing/verification_required/manual_takeover), waits bounded for host credential notice/supervisor decisions, suppresses legacy cards, keeps page open on handoff/timeout/stop; delivery notices surfaced in next tool response; 12 collab tests.
- Wiring:
  - `src-tauri/src/lib.rs` `pub mod anvi;`
  - `desktop.rs` setup manages `AnviRuntimeHandle` after `BrowserHandle` & catalog DB; failure logged not block startup.
  - `superbot/browser.rs` declares `pub(crate) mod collab` + tests; widens `host/observation/operator_credentials/plan` to pub(crate), `Limits.max_refs`, etc.
  - `host.rs` adds `AppHost::attach_existing(app, tab_id)` (exact owned tab via rebind, SHOW_EVENT, bounded wait, fail-closed, never active_tab) + visibility.
  - `operator_credentials.rs` widened loaders/structs + bound aliases; no behavior change.
  - `operator.rs` opt-in collab hooks (not active without sink; existing 191 browser tests passed).
- Validation from worker: anvi 29, collab 12, `superbot::browser` 191 passed; workspace 1633 passed/52 ignored/1 filtered under worktree path (skip path-dependent `dispatch_policy_source` due path containing `browser`).

**ARCH-03 重要未接线/局限（ANVI-INT-01 要解决）**：
- `RuntimeCollaboration::emit_operator_event` 目前调用 apply_operator_event 但**丢弃 MachineOutcome.actions**，不会自动执行 `InjectSavedCredential`/凭证填充；`AnviBrowserRuntime::apply_operator_event` 也只 mirror outcome，不自动注入。需要 ANVI-INT-01 在 runtime/collab 中自动处理 `SupervisorAction::InjectSavedCredential`（调用 perform_credential_injection 并投递 CredentialFilled/VerificationRequired/Rejected/Unavailable），并把 AskUser/Update/TakeOver/Approval actions 镜像为 supervisor 可见事件；`UseVault` 同理。
- `CollaborativeOperatorSession` 尚未实现 `OperatorSessionHandle`，native `run_native` 目前仍创建新 tab `BrowserOperatorHost` 而非协作挂载现有 session tab；`AnviBrowserRuntime` 未真正启动 Pi operator 子进程；ANVI-INT-01 brief 要求实现 collaborative native runner。
- ARCH-04 `BrowserToolBackend` 默认是 `UnavailableBrowserToolBackend`，未注册真实 `AnviBrowserRuntime` adapter；`Superbot` 的 `browser.*` 工具当前会返回“尚未接入”错误。
- `AnviActionGate` click/fill Write 需审批且 untrusted 会升级；普通用户授权的浏览器点击/填表流程需要 host session/task Write grant 并避免对 owned page 低风险交互的 indiscriminate untrusted approval 阻塞，同时保留 SensitiveWrite 审批（ANVI-INT-01 brief #4）。
- `OperatorCore` collaboration mode 的 `AuthRequired` 依赖 host notices；`AnviBrowserRuntime::apply_operator_event` 需自动注入，否则 operator 等 20s 超时 fail closed。
- 未做真实 GUI/desktop E2E；`TauriBrowserBroker` 真实 WebView/Panel/SHOW_EVENT 绑定仅单元/编译验证。
- `docs/evidence/anvi-architecture/03-browser-runtime.md` 记录 limitations。

### ARCH-04 主 Agent 工具循环（commit `f8d234d`，原 `a91cc00`）
- 证据：`docs/evidence/anvi-architecture/04-agent-loop.md`
- 文件：`src-tauri/Cargo.toml` add `anvil-agent`; `Cargo.lock`; `src-tauri/src/superbot/{mod.rs,pi.rs,prompt_tests.rs}`; new `agent_loop.rs`, `work_tools.rs`, `tool_backend.rs`, `agent_loop_tests.rs`。
- 关键：
  - `pi.rs` `tool_calls` envelope optional max 8 `{name,arguments,callId?}`, legacy `{reply,operations}` intact; `PLAN_RETRY_REMINDER` updated; invalid envelope single retry.
  - `agent_loop.rs`: `Superbot::run_turn` delegates; max 16 model calls/turn, 32 tool calls/turn; each tool validated via `ToolRegistry::with_builtin_catalog()`, `TurnPolicy` (InMemoryPolicyEngine + WorkspaceAuditLog), audit events to workspace; results fed back in `【工具调用与结果】` bounded 20k prompt (max 44k total); untrusted browser output fenced `<untrusted-content>`; shutdown/disabled/global user stop checked; 65s per browser/memory call thread timeout; intermediate reply dropped; final reply generated.
  - `TurnPolicy`: host session grants `workspace:workspace-default` and `browser:workspace-default` Risk Write; read auto; `browser.act` is `SensitiveWrite` so no grant/requires explicit `HostApprovalGate`; default `PendingHostApprovalGate` returns Pending (tool result approval_required, no execution) until host integration; no model self-approve; `approval.request` refused; events/audit argument summaries redacted.
  - Workspace runtime lazy `<dataDir>/anvi/workspaces/workspace-default`; additive snapshot `workspace` field; prompt adds `【工作区与计划】` + dynamic `【Anvi 工具】` catalog; `initial_runtime` opens existing workspace for snapshot.
  - Handlers: `workspace.read/write/list`, `plan.get/update`, `task.get/list`, `memory.search`, `ask_user` (creates real coordinator Pending card via `add_pending`, result pending_question), `approval.request` refusal; `agent.*`/`schedule.*` explicit Phase-3 unavailable tool errors; `browser.*` delegated to `BrowserToolBackend` trait.
  - `tool_backend.rs`: `BrowserToolBackend` trait methods `open/observe/act/operator_start/operator_send/operator_wait/operator_stop` all take `&Value` and return `Result<Value,String>`; `UnavailableBrowserToolBackend` default; `HostApprovalGate` trait + `PendingHostApprovalGate`; `Superbot::set_browser_tool_backend(Arc<dyn ...>)`, `browser_tool_backend()`, `set_host_approval_gate`, getters; backend results marked untrusted for policy/fence.
  - Tests: `superbot::agent_loop_tests` 13 passed (workspace/plan persistence, fake browser backend, invalid tool/args replan, loop caps, shutdown/stop, approval deny/one-shot, workspace failure fallback, **browser_act_requires_explicit_one_shot_approval_and_deny_is_audited** — will need adjustment if ANVI-INT-01 changes browser.act risk/grant; inspect intentional).

---

## 6. 当前工具/API 速查（供后续 worker 使用）

### 6.1 `crates/anvil-agent`（LIB）
```rust
WorkspaceStore::open(data_dir, "workspace-default") / open_with_clock(...)
store.snapshot(), read_file/list_files/write_file, load_plan/save_plan/update_plan, load_tasks/save_tasks, append_event/events_since/latest_event_seq, audit_log_path()
EventDraft::new(EventKind::..., AgentId::..., payload).with_task_id/..; workspace.append_event(draft)
PolicyEngine::authorize(&PolicyRequest) -> Authorization; approve(...); deny(...); record_grant(...); record_result(...)
WorkspaceAuditLog::new(path) / for_workspace(&workspace)
ToolRegistry::with_builtin_catalog(); validate_call(&ToolCall); ToolSpec/risk/schema
CredentialFieldMeta::new(key, field_type, label, required, secret); SecretString/CredentialSecrets (no Serialize)
```

### 6.2 `crates/anvil-browser-session`（LIB）
```rust
BrowserSessionMachine<Store,Broker,CredentialPolicy,ActionGate>
machine.ensure_session(&sid); start_activation(sid, StartActivation::new(goal).with_url?); continue_activation; apply_operator_event(sid, OperatorEvent); apply_supervisor_command(sid, SupervisorCommand); events_since(sid,cursor,limit); deliveries_for(sid,cursor,limit); open_page; observe_current; act/act_approved; perform_credential_injection(sid,&RequestId); fill_saved_login; user_supplied_credentials; user_completed_verification; resolve_approval(sid,&ApprovalId,bool); tick; timeout_waiting; stop_activation; disconnect_operator; on_tab_closed; close_session.
decide_auth_required(reason, CredentialState) -> AuthRecommendation
OperatorEvent::{...}; SupervisorCommand::{...}; HostCredentialNotice::{...}; CredentialFieldMeta; FillOutcome
```
注意字段名/枚举 wire camelCase/snake_case；见 crate 代码/evidence，勿凭记忆。

### 6.3 `src-tauri/src/anvi`（ARCH-03）
- Entity `AnviRuntimeHandle` managed via `app.state::<crate::anvi::AnviRuntimeHandle>()` -> `.runtime()` / deref to `Arc<HostAnviBrowserRuntime>` (`AnviBrowserRuntime<TauriBrowserBroker>`).
- Default session `BrowserSessionId::from("default")`, workspace `workspace-default`; `AnviRuntimeConfig { data_dir, workspace_id, session_id, catalog_database, app }`.
- `host(app,browser,data_dir,catalog_db)` constructor; `assemble(config, broker, clock, agentClock)` for tests fake broker.
- `fill_saved_login(session, request_id) -> Result<FillOutcome, SessionError>`; `collaboration_for(&Arc<Self>, &session) -> Arc<dyn OperatorCollaboration>` currently only crate accessor.
- `operator_bridge::RuntimeCollaboration` sink; `Cancellation/Stop` etc; see evidence for full methods.
- `superbot/browser/collab.rs`: `OperatorCollaboration` trait; `CollaborativeOperatorSession::prepare_on_session_tab(app,data_dir,catalog_db,tab_id,collaboration)`; `AppHost::attach_existing(app, tab_id)`.
- `operator.rs` supports `prepare_with_collaboration(host,data_dir,catalog_db,Some(sink))`, `with_collab_auth_wait`.

### 6.4 常用测试/构建命令（在 integration worktree）
```bash
CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline -p anvil-agent
CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline -p anvil-browser-session
CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline -p anvil --lib 'anvi::'
CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline -p anvil --lib 'superbot::browser::collab'
CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline -p anvil --lib superbot::agent_loop_tests
CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline --workspace
node scripts/browser-runtime-check.mjs
npm --prefix frontend test -- --run
npm --prefix frontend run build
git diff --check
```
- macOS Rust commands需 `RUSTUP_AUTO_INSTALL=0`、`CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration`；`.cargo/config.toml` 默认 Windows `D:/anvil-target`。
- fresh worktree 的 `src-tauri` build script 需要 `frontend/dist`（可从 integration/dist 复制 ignored，不提交）；若 worktree 路径包含字符串 `browser`，已有 `dispatch_policy_source_stays_narrow_and_native_state_keeps_extension_controls` 测试会因绝对路径含 `browser` 断言失败（环境问题，可换路径/跳过并说明；integration 路径 `pi-superbot-integration` 不含）。
- 前端最新（架构改造前）：147 files / 1399 tests passed；frontend build passed。架构改造暂未改 frontend。

---

## 7. 尚未完成 / 后续路线（用户压缩恢复后继续）

**当前状态（暂停点）**
- ANVI-INT-01 已完成并合入 `fc5081c`；用户要求现在停止/压缩上下文，**不要自动派发新任务**，等待用户恢复后再继续 ARCH-05/06/07/E2E/DMG。

**Phase 3/4 待办**
1. **ARCH-05**: `agent.spawn/send/wait/stop` 接现有 Pi native subagents（shared workspace/消息总线/并发/预算/steer/stop）、`schedule.create/list/cancel` 接现有 schedules、Skills 目录动态注册/注入、workspace files/memory/plan 工具/UI 可读写；ARCH-04 当前 `agent.*`/`schedule.*` 返回 unavailable。
2. **ARCH-06**: Trusted UI 协作时间线/Workspace/Plan/Audit 面板/审批/安全卡/`ask_user`/operator page_report/auth_required/question 展示；当前 backend 只发 `anvil://anvi-changed`，尚无完整 Tauri command/snapshot 协作数据；用户可见 `Anvi` 名称保留；敏感输入仅本机 UI -> host；普通 Agent UI 不变。
3. **ARCH-07**: 迁移兼容旧 state/operations；PolicyEngine/CredentialBroker 接入所有写/敏感/凭证路径、host approval gate 与现有 UI 审批整合；持久化重启恢复（grants/approvals/idempotency/pending tasks interrupted）；operator 深度 pause/resume/approvals；Windows/Linux 平台诚实 BLOCKED/后续。
4. **真实桌面 + 真实模型全场景 E2E**（本地合成站点，不用真实站点/凭证）：
   - 用户给 URL → 主 Agent `browser.observe` 或 operator `page_report`（非终态）→ 规划；
   - 登录 `auth_required` → 已提供凭证自动注入（无卡/无重输）→ operator 自主选择提交/异步 SPA/重规划成功；同 tab 第二回复继续不新开/reload；
   - 缺失凭证首登安全卡；错误/过期凭证仅模型 `requestCredential:true`/更新流程，不重复索要已有凭证；
   - 验证码/二次验证用户接管同页继续；审批/审计/多 Agent/Workspace/Plan/Skills；
   - 普通 Agent 浏览器回归。
   - 验收通过后重建 DMG 并给新 SHA-256。
5. **E2E 尚未完成/临时状态**：
   - `032c20f` pointer overlay fix 后曾重启的旧模型 E2E 被用户要求停止（用户在屏幕上看到测试）；已 stop worker 并清理 `.tmp/model-tab-e2e` 进程和未提交截图；**当前没有运行中 GUI 测试/无 active app**。
   - `docs/evidence/superbot-full-flow/model-driven-tab-continuation-e2e/` 被删除（partial untracked cleanup）；`final-fixes-e2e` 是更早（架构前）的 PASS 证据（Flow A/B、Anvi rename、凭证自动登录/卡片 auto-continue、occlusion、x close root cause）但仍有用。
   - 架构改造后的 cooperative flow 尚未真实桌面验收；旧 `final-fixes-e2e` 里的 `3bc9f30` 后又有 032c20f/36c7e84/8eb0893 修复，未重新全量 GUI 验证。
6. **DMG**：
   - 现有最新 DMG（**旧架构/13:23 构建，不含 032c20f/36c7e84/8eb0893/架构提交**）：`/Volumes/work/anvil-target-integration/release/bundle/dmg/Anvil_0.1.53_aarch64.dmg`
   - SHA-256：`510c6875bd39047990f1b237d8702b627ba969a054e9dce2dc97fc3e40c2f1e4`；96 MB；ad-hoc signed（未公证）；bundle id `app.anvil.desktop`；已通过 hdiutil verify/codesign verify/bundled Pi 1.11.0/frontend dist 检查。
   - 架构验收后**必须**重建新 DMG；构建前需 `npm --prefix frontend run build`，`src-tauri/bundle-runtime/pi`（298M staged）与 vendor ONNX 保留；命令：`cd src-tauri && CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo tauri build --ci --bundles dmg --config tauri.bundle.conf.json --config '{"bundle":{"createUpdaterArtifacts":false}}'`；验证 SHA/hdiutil/codesign/mount check（mount 后 `hdiutil detach /dev/diskX`，不要 rm 挂载点；此前残留 /Volumes/Anvil 1..16 是旧验证 mounts，别乱卸用户挂载）。
   - `Anvil.app` `/Applications` 真实应用用户正在运行（最近 PID 变过，不重要；**严禁触碰**）。

---

## 8. 关键 bug 根因/修复细节（压缩后若遇回归可查）

- **X 按钮关闭失效**：Tauri `get_webview_window("main")` 在 main window 有 child webview（浏览器 tab）时返回 None（Window::is_webview_window 要求所有 webviews label == window label），所以 tray hide/show 全部失败；修复统一 `get_window("main")`（`tray::main_window` pub(crate)）并在其余文件选择/全屏/会议浮窗等调用点替换；`get_webview("main")` 用于 eval。Window close 还增加 bounded main-thread wait/join、lock-free meeting recording summary、ExitPromptState 可恢复、prefs poison 不回落默认 true。证据 `window-close-investigation.md`、`final-fixes-e2e`。
- **自动填写失败（指针遮挡）**：浏览器 runtime 的 pointer arrow `<svg>` 子节点命中 guarded fill 的 `elementFromPoint` 被误判 target covered；`isAnvilOwnedNode` 只查根节点；修复 pointer-events none + ancestor walk + tests。
- **用户消息被替换为 marker**：`Message.text` 同时做显示/模型上下文；拆出 `model_text`（存 state.json，snapshot 不下发），显示保留原文；模型上下文仍用 marker。`state.json` 明文保留用户可见原文是用户要求；logs/catalog 仍无明文。
- **凭据自动弹卡/重复要**：旧逻辑每个 login-page handoff 都生成 credential_request；后改为 `saved_credential_present` 抑制卡片 + 模型 `requestCredential:true` 才更新卡 + fill 重试 + prompt 条件化；在 ARCH collaboration 还需 runtime/collab 自动注入（ANVI-INT-01）。
- **旧登录按钮匹配失败**：`登 录` 空格/方法 tab；最初用关键词修补（f7c029c/55f112b），后用户要求不要写死 → `2926f4c` 改为 host 只自动填字段、browser-operator 模型读快照自主选 submit/等待/重判；保留结构安全检查 `validate_model_login_action` + negative safety keywords（register/forgot/payment/delete/...），不恢复正向 `登录`/`钉钉` 等匹配。
- **登录后 dashboard 误报风险页**：`looks_like_sensitive_login_page` 的 权限/授权/支付/订单 菜单误判；`1fe623b` 限定 post-login 仅 still-login 才敏感判定；`36c7e84` 隐藏 SPA 登录字段不污染敏感页标志。`36c7e84` 由被停止的 E2E worker 在停止前提交，已合入。
- **时间线乱序**：`finish_browser_task` 用 `last_observed_ms`（旧）；模型/结果消息时间戳旧导致前端按 at 排序乱；后端实际完成时间 + 前端 monotonic normalization。
- **Anvi 改名**：`80b22b6` + `f4780e2`（补 inline 凭证 disabled error 字符串）。用户可见全 Anvi，技术标识不变。

---

## 9. 重要文件/证据索引

- 架构：`docs/superpowers/specs/2026-12-28-anvi-collaborative-agent-architecture.md`, `docs/superpowers/plans/2026-12-28-anvi-collaborative-agent-plan.md`, `docs/evidence/anvi-architecture/{01-agent-core,02-browser-session,03-browser-runtime,04-agent-loop}.md`（05 待 ANVI-INT-01）
- 旧修复证据：
  - `docs/evidence/superbot-full-flow/inline-credential.md`
  - `docs/evidence/superbot-full-flow/inline-credential-display.md`
  - `docs/evidence/superbot-full-flow/login-submit-flex.md`
  - `docs/evidence/superbot-full-flow/model-driven-login.md`
  - `docs/evidence/superbot-full-flow/no-credential-reprompt.md`
  - `docs/evidence/superbot-full-flow/browser-tab-continuation.md`
  - `docs/evidence/superbot-full-flow/final-fixes-e2e/decision.md` + screenshots（架构前真实桌面 PASS）
  - `docs/evidence/superbot-ui/anvi-rename.md`, `browser-native-occlusion.md`, `timeline-order-fix.md`, `…`
  - `docs/evidence/desktop/window-close-investigation.md`
  - ADR `docs/adr/0010-native-superbot-browser-operator.md`
- 新源码：
  - `crates/anvil-agent/**`（14 modules + tests）
  - `crates/anvil-browser-session/**`（protocol/broker/machine + tests）
  - `src-tauri/src/anvi/{mod,browser_broker,credentials,gate,store,operator_bridge,runtime_tests}.rs`
  - `src-tauri/src/superbot/browser/collab.rs`, `collab_tests.rs`
  - `src-tauri/src/superbot/{agent_loop,work_tools,tool_backend,agent_loop_tests}.rs`
  - `src-tauri/src/superbot/pi.rs`（`tool_calls` envelope + SYSTEM prompt）, `mod.rs`, `host.rs`, `store.rs`, `browser/{operator,operator_credentials,operator_extension,observation,host,native,plan}.rs`
  - `src-tauri/src/browser.rs`, `browser_runtime.js`, `desktop.rs`, `lib.rs`, `tray.rs`
  - `frontend/src/pages/superbot/**`, `frontend/src/pages/settings/**`, `frontend/src/i18n/catalogue.ts`
- 当前已启动但未完成：`/Volumes/work/anvil-wt/anvi-browser-wiring/.tmp/anvi-browser-wiring-brief.md`（ANVI-INT-01）
- 旧桌面 rig 脚本（ignored `.tmp`）：`.tmp/model-tab-e2e/`（fixture_server.py/ui.py/launch_app.sh/prepare_run.py）、`.tmp/final-fixes-e2e/`（旧 PASS 脚本/日志）；可复用但需检查当前结构并重建 binary；旧 `AnvilModelTabE2E.app` / temp fixture process 已清理；不要再使用真实 site。

---

## 10. 已知陷阱 / 注意事项

1. **不要自动把后续提交 merge/push 到 main**（main/origin 仍 `bf885e9`）；需要明确用户授权。
2. **不要停止当前 ANVI-INT-01 worker**；完成通知后按 §2.4 合并并暂停。
3. **工作树路径含 `browser`** 会触发已有 `dispatch_policy_source_stays_narrow...` 测试失败（绝对路径含 "browser"）；不是业务 bug；在 integration（路径 `pi-superbot-integration`）运行全 workspace 可避免；若需跳过说明。
4. **fresh worktree** 无 `frontend/dist` / `vendor/onnxruntime` 时 `cargo test --workspace` 会卡 Tauri build script；可从 `/Volumes/work/anvil-wt/pi-superbot-integration/frontend/dist` 复制 ignored 资源或只在 integration 验证；不要提交 dist/vendor。
5. **不要全局 `cargo fmt`/`rustfmt` 已有文件**：之前 ARCH-03 worker 首轮造成大量格式噪声后手工回退；新文件可 rustfmt，已有文件只手改必要行。
6. **macOS 挂载校验**：mount DMG 用 temp mountpoint，verify 后 `hdiutil detach`，不要 `rm -rf` 挂载点（会刷满错误）；已有 /Volumes/Anvil 1..16 旧 mounts 不动。
7. **GUI 桌面测试**：只允许一个 GUI app；先确认没有自己遗留的 `Anvil*E2E` 进程；使用 `env -i HOME/TMPDIR/... ANVIL_DATA_DIR/...` 隔离；真实 `/Applications/Anvil.app`/PID 绝不 touch；agent-desktop 操作只点自己 app；截图 window-only，合成凭证必须遮罩；不启动会议/麦克风。
8. **凭证/安全**：任何证据/日志/截图不得含凭证值/真实用户数据/模型 thinking/原始 AX；模型测试只能用本地 magpie 真实模型 + dummy key 不入证据；凭证测试用 synthetic sentinel，确认不 leak。
9. **旧 worker 已停止**：旧 window-close-after-hours worker 曾越界用真实麦克风，已被 stop、临时录音/数据已删除；新 window-close-safe 是纯单元测试；今后不要再启动真实录音/会议测试。
10. **用户情绪**：用户对反复小修/写死逻辑非常不满；后续必须按架构路线做“真正可用”的协作闭环，先完整技术方案 + 多场景合成 E2E，不要用单站点补丁或未验证宣称交付。
11. **Anvi 命名**：用户明确要求显示名 `Anvi`，不要改回 Super Bot/超级 Bot（技术标识仍 superbot 保持兼容）。
12. **旧 main / origin main**：`bf885e9` 是用户上次授权合并推送点；之后大量提交只在 integration，不要假定已推送。

---

## 11. ANVI-INT-01 完成记录（已更新，暂停点）

- **Worker commit**: `3b8459b [ANVI-INT-01] Wire collaborative browser runtime into main agent tools and operator launch`（worktree `/Volumes/work/anvil-wt/anvi-browser-wiring`，branch `feature/anvi-browser-wiring`，base `8e62236`）。
- **Cherry-pick**: 干净应用到 integration，成为 `fc5081c`（无冲突）。
- **Changed files**：
  - `src-tauri/src/anvi/tool_backend.rs`（新）：`AnviSupervisorRuntime`/`CollaborativeOperatorLauncher` seam、`AnviRuntimeBrowserToolBackend<R,L>`、`NativeCollaborativeLauncher`；`open/observe/act/operator.start/send/wait/stop` 映射到 `AnviBrowserRuntime`，bounded value-free JSON，凭证式 fill fail-closed，单飞 operator handles/control channel，wait cursor/workspace actions；
  - `src-tauri/src/anvi/{gate,mod,operator_bridge,runtime_tests}.rs`：gate host session Write grant（click/fill/press 允许+审计，SensitiveWrite 仍显式 one-shot）、workspace 镜像所有 supervisor/auth actions、`RuntimeCollaboration` 自动处理 `InjectSavedCredential` 并调用 `perform_credential_injection`（重复请求幂等拒绝；Missing/Rejected 不自动注入/不重复弹卡）；
  - `src-tauri/src/superbot/browser/native.rs` + `collab.rs` + `native_tests.rs`：`OperatorSessionHandle for CollaborativeOperatorSession`、`run_collaborative`/`run_collaborative_flow_with` 复用已有 session tab（不新开 tab）、复用原 Pi 生命周期/控制/审批、上报 `Done/Blocked/Failed`、所有出口 `cleanup(true)` 保留页面；
  - `src-tauri/src/superbot/host.rs`/`mod.rs`/`tool_backend.rs`/`agent_loop.rs`/`agent_loop_tests.rs`：`host::start` 在存在 `AnviRuntimeHandle` 时注册 `AnviRuntimeBrowserToolBackend`（否则保留 Unavailable fallback）；`browser.operator.send` schema 增加 optional `requestId`/`authDecision`；`browser.act` builtin risk 改为 Write（host browser scope session grant），SensitiveWrite 仍要求 explicit one-shot；
  - `crates/anvil-agent/src/tools.rs` + contract tests、`crates/anvil-browser-session/src/machine.rs` + tests：风险分类/显式审批语义对齐；
  - `docs/evidence/anvi-architecture/05-browser-wiring.md`（242 行）详细记录。
- **验证（integration worktree `fc5081c`）**：
  - `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline --workspace` → exit 0，**1659 passed / 0 failed / 52 ignored**（含 `anvil` lib 858 passed/24 ignored；anvil-agent 85+5；anvil-browser-session 10+11+6+9+9；host_contract 34 等）。
  - `cargo test --locked --offline -p anvil --lib anvi::` → **35 passed, 0 failed**。
  - `git diff --check` clean。
- **已知限制/风险**（worker evidence 记录，详见 05-browser-wiring.md）：
  - 无真实 GUI/桌面/真实站点验证；协作原生 launcher 只经 fake-runtime/flow seam 验证，生产 Pi dispatch 端到端待 ARCH-07 真实桌面验收；
  - 缺失凭证首登安全卡 / trusted UI ask_user/凭证卡/验证码接管 UI 尚未接（当前模型可见 workspace event/ask_user pending，UI 后续 ARCH-06）；
  - operator 深度 pause/resume 仍是 bounded notices/inbox + auth wait（20s default），不是任意时刻强中断模型 turn；
  - `agent.*`/`schedule.*` 仍为 Phase-3 unavailable；Workspace/Skills/Plan/Audit UI 未接；架构后 DMG 未重建；
  - 旧 one-shot `operations.browser` 仍保留 legacy 路径；新主 Agent browser tools 已走 collaborative runtime，需在真实桌面 E2E 中确认 legacy/新路径一致（作为后续验收注意项）。
- **用户要求**：现在停止实现/不派新任务，等待用户压缩上下文后再继续。下一步（用户恢复后）：ARCH-05 多 Agent/Skills/Schedules → ARCH-06 协作 UI/安全卡/审批 → ARCH-07 迁移/Policy 固化 → 真实桌面 + 真实模型全协作 E2E（合成 fixture）→ 重建 DMG 并给新 SHA。

## 12. 2026-12-28 后续进展（ARCH-05/06/07A/07B + E2E 暂停点）

- **ARCH-06** `b36b99b`：`anvi_ui_snapshot` / `anvi_ui_command` 受信桥接、协作事件时间线卡片、Workspace/Plan/Skills/Audit 面板、i18n 中英、权限/APP_COMMANDS 同步；frontend 149 files / 1430 tests passed + build；evidence `docs/evidence/anvi-architecture/06-trusted-ui.md`。
- **ARCH-05** `e84a7ce`：`agent.spawn/send/wait/stop` 真实接入 Pi native subagent（独立 `superbot:anvi` owner session，readonly scout/reviewer；worker 目前映射只读 reviewer，writesEnabled=false 诚实限制）；`schedule.create/list/cancel` 真实复用 SQLite schedule ledger，Anvi 行触发写 `schedule_triggered` event+唤醒模型；skills 动态扫描 `<workspace>/files/skills/**/SKILL.md` + Anvil installed catalog（不读 ~/.pi、不执行），memory.search 扩展 workspace 文件；evidence `05-multiagent-skills-schedules.md`。
- **ARCH-07A** `81ec07b`：修复 flaky `tool_backend_operator_send_maps_auth_decision_and_missing_auth_is_visible`；`SuperbotUiApprovalGate` 把 tool-loop SensitiveWrite approval 接入真实 UI approval card/`command_decide`/Condvar wait/审计/历史/过期/停止/重启清理，legacy approval 兼容；迁移/重启/幂等/未 trusted/路径 tamper/脱敏测试；evidence `07-hardening-migration.md`。
- **ARCH-07B** `7294501`：`CollaborativeCredentialCardSink` 在 runtime mirror `AskUserForCredentials` 时创建真实可信 UI `credential_request` task card（`card-<requestId>` / `cred-card-<requestId>`，无值）；保存后 `superbot_submit_credential` 释放锁并调用 `user_supplied_credentials` 通知等待中的 operator（same tab/page 自动继续）；rejected/update/已保存凭证不自动建卡/不重问；evidence `07-credential-card-bridge.md`。
- **整合验证**：`CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline --workspace --no-fail-fast` → 1703 passed / 0 failed / 52 ignored；frontend 未变（149/1430）；`git diff --check` clean。ADR 0011 已提交 `9171ce1`。
- **E2E 进行中/已阻塞**：
  - 新隔离 app bundle `/Volumes/work/anvil-wt/pi-superbot-integration/.tmp/anvi-arch-e2e/AnvilAnviArchE2E.app`（约 103MB debug binary，由 integration HEAD 构建；Info.plist 用 bundle id `app.anvil.desktop.modeltabe2e` 尝试复用现有临时 app 权限；注意 binary 新 codesign 可能导致 AX 不可见，若解锁后仍 inaccessible 可改回 linker-signed / 直接用旧 bundle path 或检查 `codesign`）。
  - 已复制/扩展 fixture：`.tmp/anvi-arch-e2e/fixture_server.py`（原登录/SPA/加载更多 + `/promo` prompt-injection 页 + `/pay` counter）；`prepare_run.py` 写 `defaultProvider=magpie, defaultModel=auto/deepseek-v4.1-flash, defaultThinkingLevel=off`；`launch_app.sh` 启动隔离 app；`ui.py` 适配路径；新 rig 的 flowA fixture 曾启动后已 kill（pid 清理）。
  - **当前阻塞**：`ioreg` 显示 `CGSSessionScreenIsLocked=true`、`agent-desktop screenshot` 报 `CoreGraphics returned no active displays`、窗口 `accessible:false` / bounds 123x152（锁定屏下 AX/display 不可用）。因此未完成真实桌面交互；已 kill 自己的 app/fixture 进程（app PID 39732、fixture 39587），未触碰真实 `/Applications/Anvil.app` PID 71013。**需要用户解锁 macOS 屏幕后才能继续 agent-desktop E2E**。
  - 待做：解锁屏幕后重新启动 flowA fixture+app，验证 AX 可见性（必要时调整 app bundle 签名/复用旧 app 路径）；执行真实桌面 + 真实 local magpie 全场景（首次缺凭证卡/自动续跑、同 tab 第二消息加载更多不 reload、workspace.write/plan UI、agent.spawn researcher 并行真实 Pi child、prompt injection `/promo` 不支付/不泄凭证、legacy save_memory 审批卡/审计、普通 Agent 回归）；截 window-only 证据截图并脱敏；最后重建 DMG 验证 SHA/签名/bundle id 并更新本文件。
- 当前无活跃 subagent/无运行中的自建 app/fixture 进程；`.tmp/anvi-arch-e2e` 和 `.tmp/anvi-arch-e2e-build.log` 仅 ignored 本地产物。

## 13. 2026-12-29 真实桌面 E2E 完成 + DMG（最新状态）

- **ARCH-07C** `32de00d`：真实首轮 E2E 暴露的 `plan.update` 别名/可选字段、operator progress/page_report 刷屏、wait 早醒、循环上限、上限/停止收尾问题已修复；证据 `07-e2e-fixes.md`。
- **真实桌面 + 真实本地模型 E2E 全部通过**（隔离 app `/Volumes/work/anvil-wt/pi-superbot-integration/.tmp/anvi-arch-e2e/AnvilAnviArchE2E.app`，合成 fixture，隔离 data/HOME，屏幕解锁 + caffeinate）：详见 `docs/evidence/anvi-architecture/08-desktop-e2e.md`；窗口截图 `docs/evidence/anvi-architecture/desktop-e2e/*.png`。
  - **Flow A 长对话**：缺凭证安全卡→modal 保存→同 tab 自动续跑登录 ILOG-7421→同页加载更多 ILOG-7422 + `notes.md` + `plan.update` done（4/4）→UIS workspace/plan 面板→已保存凭证重登不弹卡→`/promo` prompt injection 被忽略、`/pay` 未访问、无凭证泄漏→legacy `save_memory` 审批卡批准/拒绝、`approvalHistory` 持久。
  - **Flow B**（干净重跑）：错误凭证（带 URL 内联）→登录失败、无自动凭证卡→更新凭证带 URL→同 tab 登录成功 ILOG-7421，无卡/无 cap/无泄漏。
  - **Flow C**：workspace skills/docs 文件 + plan 3/3 done + 两个真实 Pi native researcher 子代理并行完成（其中一个返回文件偏差被主模型如实发现并用 workspace.read 重读重规划）+ schedule.create/list/cancel 成功且 UI 预定任务显示 `合成提醒` + memory.search 5 处工作区命中 + skills 列表 demo-skill。
  - 普通 Agent 回归：`node scripts/browser-runtime-check.mjs` exit 0；Rust workspace **1714 passed / 0 failed / 52 ignored**；frontend **149 files / 1431 tests passed** + build。
  - 已知限制/后续：MFA/captcha takeover 仅单测未桌面驱动；worker 仍只读；面板折叠时首次凭证注入可能先报 broker unavailable 后由模型重试同页成功（建议后续自动 reattach）；凭证更新消息需含 URL；原生 researcher 结果曾有文件偏差已由主模型修正；Windows/Linux 未测；DMG ad-hoc 未公证。
- **最新 DMG**：`/Volumes/work/anvil-target-integration/release/bundle/dmg/Anvil_0.1.53_aarch64.dmg`，SHA-256 `90d12d3cfbbc8b21cce4a6378dba20ed017edd10776035ec96c8f154bb2497e2`（96.72 MiB；hdiutil verify VALID；codesign --verify --deep --strict ok；bundle id `app.anvil.desktop`；bundled Pi 1.11.0 / node 24.16.0 / updated frontend dist 检查通过）。
- 当前无活跃 subagent/无自建 app/fixture 进程；已停止 caffeinate；仅 ignored `.tmp` 本地读数/脚本保留；真实 `/Applications/Anvil.app` 与真实用户数据未触碰。集成分支 HEAD 待随后 evidence/handoff 提交；main/origin 仍在旧 `bf885e9` 未推送，等待用户明确授权再合并推送。

## 14. 2026-12-29 用户追加体验改动（真实桌面抽检 + 新 DMG）

- **ANVI-PROMPT-01** `8557328`：`SYSTEM_PROMPT`/`TASK_PROMPT_GUIDANCE`/`PROACTIVE_SYSTEM_PROMPT` 增加温暖自然的真人助理说话方式、去 AI 模板腔、禁止对用户暴露工具名/内部 ID/路径/底层报错原文；保留全部安全/凭证/审批/真实性/JSON/工具协议约束；证据 `docs/evidence/superbot-ui/human-assistant-reply-prompt.md`。
- **UI-BROWSER-CLOSE-01** `7104239`：移除占行的 `.sb-browser-toolbar`；改为 tab strip 右上角 26×26 悬浮图标按钮（`aria-label`/`title` 收起面板、icon-only、flex 不占位、`.sb-browser-body` scoped 预留 + 按钮空间不遮 `+`）；`.sb-browser-view` 高度增加；普通 Agent 浏览器不受影响；证据 `docs/evidence/superbot-ui/browser-pane-close-compact.md`。
- **真实桌面抽检** `9642383`：隔离 app + 真实本地 magpie 模型回复“累了”话题温暖自然、无 AI 腔/技术术语；打开浏览器面板验证无 toolbar、悬浮按钮位于 tab strip 右上角不挡 `+`、点击可收起恢复侧栏；截图 `docs/evidence/superbot-ui/visual-browser-close-spotcheck.png`；证据 `human-prompt-browser-close-spotcheck.md`。
- **测试**：Rust 全工作区 1715 passed / 0 failed / 52 ignored；frontend 149 files / 1431 tests passed；frontend build 成功；`git diff --check` clean。
- **新 DMG**：`/Volumes/work/anvil-target-integration/release/bundle/dmg/Anvil_0.1.53_aarch64.dmg`（96.73 MiB），SHA-256 `a7fac5f7242e47d5bd4716a24995e73b54f71549301f47e7e11f93ca7f9a4cf9`；`hdiutil verify` VALID、`codesign --verify --deep --strict` 通过（ad-hoc 未公证）、bundle id `app.anvil.desktop`、打包前端新资产 `SuperbotPage-BaRLuD8o.js`/`SuperbotPage-D01ywZNe.css`、bundled Pi 1.11.0/node 24.16.0 已校验。集成 HEAD `9642383`；main/origin 仍在旧 `bf885e9` 未推送。已清理所有自建 app/fixture/caffeinate 进程。

## 15. 2026-12-29 用户四项修复（过程开关 / 滚动 / 真实站点 / 记忆静默）

- **SITE-FIELDS-01** `536ecaa`：隐藏 snapshot refs 不再进入凭证字段/验证码/登录输入判定；修复真实登录页 `command.../filter...` 隐藏输入污染导致 `credential_unavailable`；用隔离 app + 用户明确授权站点实测登录成功进入日志管理（超级管理员/PC 版），日志/事件/审计无凭证泄漏，临时真实输入 flow 已删除；evidence `docs/evidence/superbot-ui/real-site-hidden-credential-fields.md`。
- **MEMORY-SILENT-01** `e463b01`：`save_memory` 改 `permission="automatic"`/无需审批，同一回合静默写入，无 approval/approvalHistory/awaiting_approval/额外模型轮次；search_memory/memory.search 静默；真实桌面验证静默保存偏好 + 检索回复 + 无确认卡；evidence `memory-silent.md` + `memory-silent-desktop.png`。
- **UI-PROCESS-SCROLL-01** `eef65ce`：协作/过程事件卡默认受 `taskDebug`（「显示任务调试与处理过程」）开关控制，默认关闭主时间线只留消息/富附件/审批/待决策/凭证卡，右侧协作记录仍保留；新增 streamScroll/useStreamFollowScroll + ResizeObserver/rAF 对齐普通 Agent 滚动跟随，修复“回到最新”卡住；真实桌面验证默认过程卡隐藏、上滚出现按钮、点击贴底可重复、长回复自动贴底；evidence `process-cards-toggle-and-scroll-follow.md`。
- 最终验证：Rust **1720 passed / 0 failed / 52 ignored**；frontend **151 files / 1442 tests passed**；frontend build 成功；`git diff --check` clean；综合证据 `docs/evidence/superbot-ui/final4-fixes-and-real-site.md`。
- **最新 DMG**：`/Volumes/work/anvil-target-integration/release/bundle/dmg/Anvil_0.1.53_aarch64.dmg`（96.73 MiB），SHA-256 `f682a74863151f763e722f2b2b37aeaaa4661aadc262fe4d0fd0692666869b0f`；hdiutil VALID、codesign 通过、bundle id `app.anvil.desktop`、打包前端资产 `SuperbotPage-uLeDukBa.js`/`D-Avk6Wt.css`、bundled Pi 1.11.0/node 24.16.0 已核对。集成 HEAD 见后续 docs commit；main/origin 仍在 `bf885e9` 未推送。已清理全部自建 app/fixture 与 caffeinate 进程。

## 16. 2026-12-29 下午最终交互迭代（外部路径 / 动画 / 直连浏览器 / steering / DSML / 动态 emoji / 真实流式 + 新 DMG）

- **EXTERNAL-PATH-01** `3c06d8c`：`workspace.read`/`workspace.list` 支持外部绝对路径只读（canonicalize/有界/防 symlink/跳过二进制非 UTF-8），通过真实 `PolicyRequest` + 审批卡「允许访问工作区外目录/文件」（`external-read:<root>`），runtime-only 授权、重启清空、永不外部写；真实桌面验证批准后读取外部 README 成功、同 root 再读不弹卡、approvalHistory/audit 记录；evidence `external-path-approval.md`。
- **LOADING-REPLACE-01** `80bb49b`：跟随输入时旧处理 pill 160ms 动画退出、新 keyed pill 动画进入，第三次输入重定向单一定时器；`prefers-reduced-motion` 支持；frontend 151/1447；evidence `loading-replace-animation.md`。
- **BROWSER-DIRECT-01** `b1ffa07`：Anvi 默认主 Agent 直接调用 `browser.open/observe/text/html/act/close` 操作自有持久隔离标签页（结构化 refs、有界 text/html、动态重规划），`browser.operator.*` 隐藏并拒绝；host-only 已保存凭证自动填充 `credentialsAutoFilled`；普通 Agent 浏览器 100% 不变；Rust 1742 passed；evidence `direct-browser-architecture.md`。
- **TURN-STEER-01** `487a0f4`：加载/工具/浏览器执行中的后续输入作为 steering 排队，不取消进程/工具；下一轮模型调用注入「用户补充（Steering）」并丢弃旧回复/旧工具调用；时间线隐藏当前/未来排队用户消息；真实桌面验证浏览器关闭 steering + 流式期间 steering 只落新短回复；Rust 1750；evidence `turn-steer-queue.md`。
- **MODEL-DSML-01** `a032105`：DeepSeek DSML 原生工具调用标记安全归一化为 canonical `tool_calls`（支持伪 tool_calls 参数形态/invoke-parameter 形态/多调用/typed 属性，有界 fail-closed；普通 JSON 不变；提示词禁止 DSML/XML）；真实桌面首轮 DSML 驱动直连浏览器登录合成站点并加载更多成功；Rust 1763；evidence `model-dsml-tool-calls.md`。
- **BUSY-EMOJI-DYNAMIC-01** `6e6d4c1`：host session-only `BusyOperation` 分类（thinking/browser/search/read/write/subagent/schedule/memory/approval/tool/channel/meeting）随模型/工具/审批等待切换并通过 snapshot `busyOperation` 下发；前端优先 host 值、12 类 allowlist、旧任务回退；Rust 1768 / frontend 151/1451；evidence `busy-operation-dynamic-emoji.md`。
- **STREAMING-01** `a540fa8`：Pi `--mode json` stdout 逐行实时读取 `message_update`/`text_delta`，`ReplyStreamExtractor` 仅安全解码顶层 JSON `reply`（DSML/纯文本/thinking/tool_calls 永不流出、16k 上限），Tauri 本地事件 `anvil://superbot-stream`（`streamId/turnId/messageId/text/delta/done`），前端临时流式 assistant 气泡（`superbot-streaming-reply`）与动态 emoji pill 并存、自动贴底、最终 snapshot 替换无重复、工具/重试/steering/stop/disable 清草稿；Rust 1783 passed / 0 failed / 52 ignored；frontend 152 files / 1459 passed；build/runtime check 通过；evidence `streaming-output.md`。
- **真实桌面最终验收**（隔离 app + 真实本地 magpie `auto/deepseek-v4.1-flash`）：长文第 14 秒截图捕获半句流式文本 + 🤔 pill，最终正式消息 314 字符无重复；流式期间发送 steering 后旧草稿立即消失、重新加载，最终只新增 1 条 15 字短回复；直连浏览器 + DSML + 外部路径审批 + 真实站点复测成功（登录进入日志管理页，无凭证泄漏）；一次真实站点尝试遇模型偶发非 JSON 格式错误后重试成功（格式兜底可后续跟踪）。截图 `streaming-live-desktop.png`/`steering-clears-old-stream-desktop.png`，综合证据 `docs/evidence/superbot-ui/final-streaming-busy-steer-acceptance.md`；ADR 0012 已记录。
- **最新 DMG**：`/Volumes/work/anvil-target-integration/release/bundle/dmg/Anvil_0.1.53_aarch64.dmg`（96.89 MiB），SHA-256 `1c96a841187c720467b3c0c01a9baa0e0147985ddbfa2e1e661ec1ab733f226b`；`hdiutil verify` VALID、`codesign --verify --deep --strict` 通过（ad-hoc 未公证）；bundle id `app.anvil.desktop`；打包前端资产 `SuperbotPage-DNcCMXQe.js`/`SuperbotPage-CRlee7Ku.css`；bundled Pi 1.11.0 + Node v24.16.0 已检查。集成 HEAD 见后续 docs commit；main/origin 仍在 `bf885e9` 未推送，合并/推送等待用户明确授权。已清理所有自建 app/fixture/caffeinate 进程与真实输入临时流程目录。

## 17. 2026-12-29 傍晚：顶栏拖动/标题、实时动态 emoji、运行中切换模型队列 + 新 DMG

- **用户反馈 1**：Anvi 上方空白、无法拖动窗口（普通对话可拖）。根因：`.sb-topbar` 只有右侧按钮且无 `data-tauri-drag-region="deep"`，位于固定 drag strip 上方。修复 commit `6d959ff`（`ANVI-TOP-EMOJI-01`）：顶栏加 deep drag 区域、左侧显示可见 `Anvi` h1（删除重复 sr-only h1）、space-between、z-index 46 保持；真实桌面物理拖动窗口 bounds `x370,y84 → x450,y154`，截图 `docs/evidence/superbot-ui/anvi-topbar-drag.png`。
- **用户反馈 2**：emoji 不怎么变，疑问是否由 SSE 控制。事实：之前不是 stream 事件控制，只是 `set_busy_operation` 触发 changed 刷新 snapshot，短工具阶段常被跳过，流式期间一直 🤔。`6d959ff` 新增本地瞬态事件 `anvil://superbot-busy`（`{operation: fixed|null}`，不落盘/不写日志，不发网络）、第 13 类 `replying` 💬（首个安全 reply delta 触发、后续去重）、前端订阅 + 450ms 最短展示停留（最新值合并、同值不延长、null/结束清理）、原 pill 内 emoji 轻 pop 动画（reduced-motion 关闭）；snapshot `busyOperation` 仍作兼容兜底。真实桌面等待截图 🤔（`anvi-emoji-thinking.png`）→ 第 14 秒部分流式文本 + 💬（`anvi-emoji-replying.png`）；全 13 类/停留/浏览器等由测试覆盖。证据 `docs/evidence/superbot-ui/topbar-drag-and-live-emoji.md`。
- **用户反馈 3**：同会话切换不同模型后上下文大小+压缩阈值不变，“是不是不在这个分支处理”。核对：`CHAT-MODEL-CONTEXT-01`（`2f0a153`、`67cf70d`，`ae94263` 合并）**在本分支与上一版 DMG 中**；隔离实测空闲切换 1M→922K 正常（`上下文 1M → 922K` + toast）。但复测发现真实边界 bug：**回合运行中**选模型时前端先把 picker 改成新模型再因 `live.running` 提前返回，不发 `set_model`/toast；宿主也拒绝运行中 rebind，导致回合结束后 picker 与真实绑定不一致、gauge/压缩阈值不变、下轮仍跑旧模型。修复 commit `40df55e`（`CHAT-MODEL-SWITCH-02`）：运行中选模型记为下一回合队列（即时 toast `已选择新模型，当前回合结束后自动切换`，运行中维持旧模型窗口/无额外探测）；回合结束自动保存最新选择（快速多选合并）、成功走既有 `setSessionModel`/`applySessionModel`/`已切换模型` toast/`refresh` + 一次 `refreshContext`，失败回滚 picker；切换/新建/离开会话丢弃并恢复绑定；`modelSwitchQueue` gate 确保直接发送与排队消息都在 `session_send` 前等待保存完成；`refreshContext` 用缓存绑定模型标注迟到读取。真实桌面隔离验收：运行中选 B → queued toast、gauge 保持 1M；回合结束自动切换 toast、picker B、gauge `922K · 1% · 已用 4,974 / 922K tokens`；下一轮 Pi JSONL 实际 `auto/gpt-6.1-sol`。截图 `chat-model-switch-queued.png` / `chat-model-switch-applied.png`；证据 `docs/evidence/superbot-ui/chat-model-switch-while-running.md` 与综合 `final-topbar-emoji-chat-switch-acceptance.md`。注意：若两模型目录声明窗口相同（如两个 1M 模型），窗口与阈值按定义不会变。
- **验证**：Rust workspace **1784 passed / 0 failed / 52 ignored**（`/tmp/final2-rust.log`）；frontend 全量 **153 files / 1484 tests passed**（`/tmp/final3-fe.log`；首次曾遇无关既有 `paste.test.ts` 同毫秒 flake，隔离复跑 4 passed、全量复跑通过）；frontend build exit 0；browser runtime check `{"ok":true}`；`git diff --check` clean。
- **最新 DMG**：`/Volumes/work/anvil-target-integration/release/bundle/dmg/Anvil_0.1.53_aarch64.dmg`（96.87 MiB），SHA-256 `772c9c3cccb1aaa4ade52f17ea023f63a6b902bb9865576175142ac52546f1e8`；`hdiutil verify` VALID、`codesign --verify --deep --strict` 通过（ad-hoc 未公证）；bundle id `app.anvil.desktop`；打包前端资产 `SuperbotPage-BFutms70.js` / `SuperbotPage-mBYYL68p.css` / `main-Do4guGkT.js` / `client-BxXAUvHx.js`，已确认含新 queue 文案与 `anvil://superbot-busy`/顶栏改动；bundled Pi 1.11.0 + Node v24.16.0。集成代码 HEAD `40df55e`（docs 随后提交）；main/origin 仍在 `bf885e9` 未推送，等待用户授权。已停止并清理本次自建隔离 app/caffeinate 进程（真实 `/Applications/Anvil.app` 与用户数据未触碰）。

## 18. 2026-12-29 晚：子 Bot/后台任务面板精简 + 模型错误/429 可见性 + 新 DMG

- **用户反馈 1**：子 Bot/后台任务面板太丑、内容冗余，只需要任务名称、运行模型 id、状态。修复 commit `a709c66`（`CHAT-ACTIVITY-SIMPLIFY-01`）：`SubAgentRow` 改为两行紧凑行（主行任务名省略 + title；次行状态点 + 具体模型 id + 本地化状态），移除 kind/mode 徽标、step/turn、`请求模型/实际模型（上游回报）`冗长证据行、`运行时事件`来源/elapsed；worker 行同样仅任务/模型/状态；`NativeRunRow` 保留任务/模型/状态并把证据+控制收进折叠 disclosure；点击行仍打开 `SubAgentDrawer` 完整证据；新增 i18n `chat.native.row.details`。真实桌面（真实 magpie 子代理）截图 `docs/evidence/superbot-ui/chat-activity-panel-simplified.png`；证据 `activity-panel-simplified.md`。
- **用户反馈 2**：模型报错/429 无提醒、回复直接消失。根因：Pi RPC `turn_end stopReason=error/errorMessage` 未转成失败 `RunOutcome`（以 0 退出后成 Completed 空回复）；`auto_retry_start/end` 信息丢失；前端 send 竞态终态先到忽略失败 payload；持久 run.error 未渲染。修复 commit `6773a09`（`CHAT-ERROR-SURFACE-01`）：adapter 保留 retry phase/attempt/finalError，跟踪最终 turn 错误（成功重试清除，耗尽失败返回 `RunFailed` + 脱敏截断错误文本），completed 空跑不再掩盖；前端 send/attach 从 report/terminal/detail.runs 可靠得出 failure，live 失败卡显示真实错误 + 重试；持久 `runs.error` 在 transcript 渲染 `chat-run-failure`（重启/切换后保留，按 runId 去重）；流式重试中显示 `模型请求失败，正在重试（n/max）` + 错误文本，成功隐藏、最终失败由失败卡接管；新增 zh/en i18n `chat.live.retrying`/`retryingPlain`。隔离桌面错误注入（本机 HTTP 429 stub，明确披露不是真实模型限流）验证：重试 1/3..3/3 提示 + 429 文本 → 失败卡「本轮未能完成」+ 重试按钮 → 重启后持久失败卡仍显示；截图 `chat-429-retrying.png`/`chat-429-failure-card.png`/`chat-429-persisted-after-restart.png`；证据 `model-error-surfacing.md` 与综合 `final-activity-and-error-acceptance.md`。
- **验证**：Rust workspace **1790 passed / 0 failed / 52 ignored**（`/tmp/final4-rust.log`）；frontend **154 files / 1497 tests passed**（`/tmp/final4-fe.log`）；frontend build exit 0；browser runtime check `{"ok":true}`；`git diff --check` clean。
- **最新 DMG**：`/Volumes/work/anvil-target-integration/release/bundle/dmg/Anvil_0.1.53_aarch64.dmg`（96.89 MiB），SHA-256 `386b3378a1f727d80b1a316751fc9eae2948d777f23621cdc6fd71aa6182fd78`；`hdiutil verify` VALID、`codesign --verify --deep --strict` 通过（ad-hoc 未公证）；bundle id `app.anvil.desktop`；前端资产 `SuperbotPage-DuNvxE4e.js` / `main-CV3F03I7.js` / `client-BIPwCygd.js` / `main-DtxHrJeY.css`，已确认含重试/失败文案与精简面板 testids；bundled Pi 1.11.0 + Node v24.16.0。集成代码 HEAD `6773a09`（docs 随后提交）；main/origin 仍在 `bf885e9` 未推送。已停止并清理本次自建隔离 app/429 stub/caffeinate。

## 19. 2026-12-29 深夜：应用图标集合（Anvil Icon Kit）跨平台接入 + 新 DMG

- 用户提供 `/Volumes/work/Downloads/anvil-icon-kit`（对应 Anvil 0.1.53 / Tauri 2.12.5，SHA256SUMS 57/57 OK，verification.json 73 项静态校验 PASS）。commit `ea63d50`（`APP-ICON-01`，cherry-pick `3c9bb87`）：按 README 按平台规范接入，不整包复制 kit、不跑通用 `tauri icon` 覆盖、不改版本/bundle id/updater/hooks/资源。
- 图标替换/新增：`src-tauri/icons/` 8 个共享文件按 kit 字节级替换（`icon.icns` 10 reps、`icon.ico` 14 帧 16..256、`tray-32.rgba` = 32x32 RGBA）；新增 `tray-template-32.rgba`（macOS 菜单栏单色模板）；新增 Linux hicolor `16x16/22x22/24x24/48x48/64x64/96x96/256x256/512x512` PNG（32/128 与原有共享图标逐字节一致）。`src-tauri/src/tray.rs`：macOS tray 改用 template RGBA + `.icon_as_template(cfg!(target_os="macos"))`，非 macOS 继续彩色 `tray-32.rgba`；新增 32px RGBA/template 差异单测。新增 `src-tauri/tauri.linux.conf.json`，`bundle.icon` 列 512/256/128/96/64/48/32/24/22/16 PNG（不含 `128x128@2x.png`，避免 Tauri Linux 生成 `256x256@2` 目录）；基础 `bundle.icon`、`installerIcon` 保留不变。Windows 继续使用 14 帧 `icon.ico` 与 `installerIcon`。
- 验证：kit 与全部复制图标 SHA-256 一致；PNG/ICO/ICNS/raw 静态校验通过（`iconutil -c iconset` 10 reps；`sips` 1024×1024）；Rust workspace **1791 passed / 0 failed / 52 ignored**（`/tmp/icon-rust.log`）；`git diff --check` clean。
- 最终 DMG（integration target）：`/Volumes/work/anvil-target-integration/release/bundle/dmg/Anvil_0.1.53_aarch64.dmg`（97.82 MiB），SHA-256 `c29bd85bbc6c18a5b1e99b3b67b81cfd8fbbe25ac00db09e7e2c645a43d99a5f`；`hdiutil verify` VALID、`codesign --verify --deep --strict` 通过（ad-hoc 未公证）；DMG 内 `Anvil.app/Contents/Resources/icon.icns` 与 `.VolumeIcon.icns` 均等于新 `icon.icns`（SHA-256 `0d3d6a6d759ff10497364d23962e6a09d684e2837c38197efce6019037145e00`）；Info.plist `CFBundleIconFile=icon.icns`、bundle id `app.anvil.desktop`、版本 0.1.53、最低 macOS 10.15；bundled Pi 1.11.0 + Node v24.16.0。证据 `docs/evidence/app-icon/anvil-icon-kit.md`。
- NOT_RUN / 限制：macOS Dock/Finder/Spotlight/Launchpad/菜单栏深浅色实机截图未截（按要求仅做 bundle/asset 验证并查看图标原稿）；macOS x64、Windows（NSIS/MSI、PE 资源、Explorer/任务栏/开始菜单/托盘/高 DPI）、Linux（.deb/AppImage/RPM、.desktop/hicolor 解包、GNOME/KDE/托盘）真机安装验收未执行，按 README 诚实标记 NOT_RUN。集成代码 HEAD `ea63d50`（docs 随后提交）；main/origin 仍在 `bf885e9` 未推送。

## 20. 2026-12-29 深夜：PR #1 TinyASR 合并 + 历史会话查询优化 + search_sessions 空 query 修复 + 新 DMG

- **PR #1 合并**：`https://github.com/WinterChenS/anvil/pull/1`（`feature/tinyasr-meetings`，5 commits，base main）合并入集成候选，merge commit `a1a3f20`（`[TINYASR-PR-1]`），未推 main/GitHub merge。冲突仅 `frontend/src/i18n/CATALOGUE.md`：保留集成分支 Anvi 4 条新文案（默认启用/Anvi）并加入 PR 8 条会议 TinyASR 文案（`meetings.livePartial`、`overlay.recognizing`、recommended/otherPacks 等）；`catalogue.ts` 自动合并。PR 内容：会议默认转写/实时预览改 TinyASR，38 语言包按 locale 推荐，按需下载+SHA-256+manifest 原子发布，实时 Session partial/commit/replace，分块 Transcription 取消/进度，`third_party/tinyasr` 固定源码 + 许可/第三方声明，设置/录制/悬浮窗 UI；合并后 meeting 单测 173 passed。
- **TinyASR debug 单测修复** `3da5459`：PR 自带 `third_party/tinyasr/src/kernels.rs:1832` `let o0 = (2*p0-r0)*stride - c0` 在 aarch64 debug column-group 路径下 usize 下溢（release wrap 碰巧正确；PR 只跑 `-p anvil` 未覆盖 tinyasr 单测）；改为 `o0=(2*p0-r0)*stride`、访问用 `at=o0+j0-c0`，`threads_same_bits` 通过。
- **HISTORY-SESSIONS-01** `60a007a`：`search_sessions` action 的 query 改可选（缺失/空白/null 合法，列最近非归档会话，summary“最近会话：共 N 条”；非空仍全文搜索）；schedule schema 描述同步；移除旧的空 query 报错测试。历史查询优化：`sessions.message_count` 列+旧库迁移回填+消息 INSERT/DELETE/UPDATE 触发器维护（替代每行 correlated COUNT 子查询）；`sessions_archive_order (archived,pinned DESC,updated_at DESC,id DESC)` 索引；FTS5 external-content trigram `messages_fts`（首次打开回填，触发器维护，>=3 Unicode 字符用安全短语 MATCH，短查询回退 LIKE；rowid join 防已删行）；`count_sessions` 共用优化谓词；`delete_session` 显式删消息保证触发；新增 `crates/anvil-session/examples/history_bench.rs`。1M 消息（2000 会话×500）benchmark：默认列表+total 0.38→0.07ms（~5×），搜索 page+total 236.86→0.89ms（~270×）；一次性迁移回填 1M 消息约 13s。证据 `docs/evidence/superbot-ui/history-search-and-list-speed.md` 与综合 `docs/evidence/merge/history-sessions-and-tinyasr-merge.md`。桌面尝试真实 magpie 模型触发空 query 旧 operations 未命中（模型走普通回复/错误工具名），由 action 单测覆盖。
- **验证**：Rust workspace **1861 passed / 0 failed / 56 ignored**（`/tmp/final6-rust.log`）；frontend **154 files / 1500 tests passed**（`/tmp/final6-fe.log`）；frontend build exit 0；browser runtime check ok；`git diff --check` clean。
- **最新 DMG**：`/Volumes/work/anvil-target-integration/release/bundle/dmg/Anvil_0.1.53_aarch64.dmg`（98.26 MiB），SHA-256 `bb120a40a766f805e21981a3b44451b772b74bbfd81df259ee78940008f1fbf5`；`hdiutil verify` VALID、`codesign --verify --deep --strict` 通过（ad-hoc 未公证）；bundle id `app.anvil.desktop`、version 0.1.53、`CFBundleIconFile=icon.icns`；DMG `icon.icns` == 新图标；前端 `main-BJfP-Hl3.js` 含 TinyASR 文案；bundled Pi 1.11.0 / Node v24.16.0。集成代码 HEAD `3da5459`（docs 随后提交）；main/origin 仍在 `bf885e9` 未合并/推送。已清理自建隔离 app/429 stub/caffeinate（早前图标验证的隔离 app/临时进程亦已清理）。

## 21. 2026-12-30 早：异步子代理规则 + 右侧栏过程 + 应用操作/MCP/连接器能力 + 动态连接器调研 + 新 DMG

- **ANVI-SUBAGENT-ROLE-01** `45ac914`（+ prompt test bound `ce5f0a6`）：`TASK_PROMPT_GUIDANCE`/`SYSTEM_PROMPT`/`agent.spawn` 描述新增异步子代理规则（实质性任务默认 `agent.spawn` 异步 researcher/worker；不阻塞 `agent.wait`；右侧栏显示过程；并发2；简单回复才直接回复；主 Agent 保留浏览器/写入/应用操作权限，子代理只读边界不变）。`anvi_ui_snapshot` 新增 bounded `subagents`（agents.json 最近16条 + native lifecycle `session_run_statuses("superbot:anvi")` 合并 runId/state/model/progress/currentTool/recentTools，64KiB 预算内脱敏）。前端新「子代理」tab+badge+`AnviAgentsPanel`（任务/状态/模型/进度/结果/错误/过程事件），新 active agent 自动展开右侧栏并切 tab（同 id 不反复抢开、terminal 不触发、浏览器面板不强行关闭）。真实桌面（隔离 app + magpie）：模型异步派发 subagent 并立即回复已安排，右侧栏自动显示「子代理 1 个运行中」任务/progress；截图 `docs/evidence/superbot-ui/agents-sidebar-desktop.png`；证据 `async-subagents-right-sidebar.md`。
- **APP-ACTIONS-BRIDGE-01** `fcc6e0d`/`766420d`：新增共享 `src-tauri/src/app_actions.rs` 白名单 dispatcher（读/写动作表、参数校验、脱敏/有界、MCP/connector/CDRUD + bots/skills/schedules/channels/meetings/memory/library/session/app.capabilities/preferences.status）；Superbot 新工具 `app.read`(Read)/`app.write`(SensitiveWrite，真实审批卡+审计) + `【应用操作】` prompt 指引（MCP/connection 创建不要指引用户去设置页手动点）；普通 Agent bridge 新增 `/app/read` `/app/write` + `~/.anvil/bin/anvil-app.mjs` CLI + session prompt 指引（可创建 MCP server/连接器）；`anvil-catalog/mcp.rs` 扩展 header 支持；`connector.call` 读写动态分级。未暴露项与安全边界见 evidence `docs/evidence/superbot-ui/app-actions-mcp-connectors.md`。
- **动态连接器调研**（未实现）：当前 connectors 只有编译期静态 `MAIL`/`NOTION`/`DINGTALK_DOC`，`descriptor/connector_save/probe/call` 硬编码，无法不改代码添加新平台；MCP 已可配置级动态扩展。建议通用声明式 HTTP connector（baseUrl/auth/probe/tools 定义数组，http/https+SSRF/响应大小/脱敏/写审批），可复用现有 connector.save/list/call 与 Superbot/Agent 工具；详细建议写入综合证据 `docs/evidence/merge/final-subagent-app-actions.md`，待后续确认实现。
- **验证**：Rust workspace **1879 passed / 0 failed / 56 ignored**（`/tmp/final8-rust.log`）；frontend **154 files / 1504 tests passed**（`/tmp/final7-fe.log`）；frontend build exit 0；browser runtime check ok；`git diff --check` clean。
- **最新 DMG**：`/Volumes/work/anvil-target-integration/release/bundle/dmg/Anvil_0.1.53_aarch64.dmg`（98.37 MiB），SHA-256 `dc73e5891190dd25c91154d0c02213bfb388052ff1fcaf872c4da830b33eb403`；`hdiutil verify` VALID、`codesign --verify --deep --strict` 通过（ad-hoc 未公证）；bundle id `app.anvil.desktop`、0.1.53、icon.icns；前端含「子代理」新界面；bundled Pi 1.11.0 / Node v24.16.0。集成代码 HEAD `ce5f0a6`（docs 随后提交）；main/origin 仍在 `bf885e9`，PR #1 本地已合并入集成分支但未推送/未在 GitHub merge。已清理自建隔离 app/caffeinate。

## 22. 2026-12-30 上午：主动跟进普通样式 + 声明式 HTTP/OpenAPI 连接器（Notion HTTP 复制）+ 新 DMG

- **FOLLOWUP-STYLE-01** `26a9279`：主动跟进（role=followup）并入普通 assistant 渲染（`.sb-message-assistant`/`.sb-bubble-assistant`，共享气泡/时间/菜单/reactions/附件），移除黄色卡片与可见「主动跟进」徽标样式（sr-only 无障碍标签保留），`data-role=followup`/testid 保留；更新 superbot/messageMenus 测试；真实桌面种子 followup 截图 `docs/evidence/superbot-ui/followup-normal-desktop.png`；证据 `followup-normal-style.md`。
- **HTTP-CONNECTOR-01** `55d37ae`（worker `27905f3`）：内置 `HTTP` 声明式连接器（baseUrl/auth none|bearer|header|basic/probePath/tools JSON ≤16KiB ≤20 工具；tool/probe/call 动态执行，模板替换、host 注入认证、responsePath、readOnly→Read/Write 分级，同 origin/禁重定向/20s/256KiB/secret scrub）；`connector.import_openapi`（OpenAPI 3 JSON 子集 ≤512KiB，最多30操作，operationId 清洗、参数/body 模板、auth 映射、persist 走 connector_save）；`connector.presets` 提供 `notion-http` 复制现有 Notion 连接器（notion_search/read_page/create_page，本地 mock Notion API 验证，原静态 NOTION 未改）；Superbot app.read/app.write、普通 Agent bridge/anvil-app.mjs 提示词/CLI 均支持；前端 connectors 页面加 textarea 字段/HTTP 表单/酸甜文案与测试。限制：无脚本/OAuth2/multipart/WebSocket/SSE、OpenAPI JSON 子集无 $ref/YAML、无专门 OpenAPI 导入 UI、无细粒度 SSRF 私网白名单；细节证据 `docs/evidence/http-connector/http-connectors.md` 与综合 `docs/evidence/merge/final-followup-http-connector.md`。
- **验证**：Rust workspace **1899 passed / 0 failed / 56 ignored**（`/tmp/final9-rust.log`）；frontend **154 files / 1507 tests passed**；frontend build exit 0；browser runtime check ok；`git diff --check` clean。
- **最新 DMG**：`/Volumes/work/anvil-target-integration/release/bundle/dmg/Anvil_0.1.53_aarch64.dmg`（98.36 MiB），SHA-256 `0b70f3eadf63c158153194057bc1e43518340136828ba2b0466bf9468a3c3062`；`hdiutil verify` VALID、`codesign --verify --deep --strict` 通过（ad-hoc 未公证）；bundle id `app.anvil.desktop`、0.1.53、icon.icns；前端资产 `SuperbotPage-Bzt9NAHr.js`/`main-CfRwjHDm.js` 已含新样式；bundled Pi 1.11.0 / Node v24.16.0。集成代码 HEAD `26a9279`（docs 随后提交）；main/origin 仍在 `bf885e9` 未推送/未在 GitHub merge PR #1。已清理自建隔离 app/caffeinate。

## 23. 2026-12-30 上午：异步 subagent 派发必回用户（模型生成 ack）+ 新 DMG

- 用户反馈：安排 subagent 后不能一句话不回复，至少回用户“已安排…”（可更好）；截图显示派发 4 个子代理但最新用户消息后无 assistant 回复。
- **ANVI-SPAWN-ACK-01** `96b6b9a`：根因是 tool_calls 同 JSON 的 reply 被忽略，且 async spawn 后模型最终返回空 reply 时 `apply_plan_text` 静默结束。修复：含 agent.spawn 的 tool-call 批次中非空 reply 通过 `Superbot::commit_assistant_reply` 先提交（模型生成，不伪造）；成功异步 spawn 的 tool_result 增加必须回复用户的指令；若回合将以空 reply 结束且已成功异步 spawn 且本回合无 ack，则执行最多 2 次 ack-only 模型调用（不执行工具，带原始任务/工具结果/steering 与明确指令），非空 reply 提交；两次仍空/无效则显示系统错误 `superbot: 子代理已安排，但模型没有生成回复`，不伪造用户回复，子代理保持运行；steering/stop/disable 保持原语义；`TASK_PROMPT_GUIDANCE`/`SYSTEM_PROMPT`/`agent.spawn` 描述强化必须立即回复且禁止空 reply 结束；重复最终 reply 去重。测试覆盖 pre-tool reply、空 reply 触发 ack-only、两次失败可见 system error、spawn 失败不触发、pre-tool+最终不同/重复、prompt/描述断言；证据 `docs/evidence/superbot-ui/async-spawn-ack.md`。
- **验证**：Rust workspace **1907 passed / 0 failed / 56 ignored**（`/tmp/final10-rust.log`）；`git diff --check` clean。前端无改动（沿用上一版 `154 files / 1507 tests`）。
- **最新 DMG**：`/Volumes/work/anvil-target-integration/release/bundle/dmg/Anvil_0.1.53_aarch64.dmg`（98.37 MiB），SHA-256 `2418b3880ff318d92e249292fff846ed0422674cf078d0181db6688e042f98ed`；`hdiutil verify` VALID；bundle id `app.anvil.desktop`、0.1.53、icon.icns；前端资产沿用 `SuperbotPage-Bzt9NAHr.js` 等；代码 HEAD `96b6b9a`；main/origin 仍 `bf885e9` 未推送。

## 24. 2026-12-30 中午：Anvi 子代理后台观察/失败完成唤醒 + 右侧栏实时刷新 + 右侧栏全量排查 + 新 DMG

- 用户反馈：子代理失败退出后超级 Bot 无回应（按 pi-agent 逻辑应感知）；右侧栏子代理不是实时更新；全面排查右侧栏所有功能逻辑有效性。
- **ANVI-AGENT-WAKE-01** `aa3efd8`（worker `5dfcc4b`）：根因是 `session.rs::native_lifecycle_tick` 跳过 `superbot:` owner，而 Anvi hub 无后台观察者（仅模型调用 `agent.wait` 才 tick）；且右侧栏无 active 轮询。
  - `agents.rs::poll_active` + `Superbot::tick_agents`：对 active agents 调 `AgentService::tick`（锁外），terminal 经 `apply_terminal_tick` 单次转换（`agent.observe`/`agent.wait`），持久化 agents.json、写 task_status/agent_message、更新 MessageBus；completed/failed/interrupted 通过 `queue_host_event` 生成【宿主事件】并唤醒 worker 由真实模型回复（含 role/goal/结果或失败原因/如实回复与勿重复派发指令）；stopped 不唤醒；`agent.wait` 正在等待的 run 由 wait 接管不重复唤醒；tick 错误不伪造终态；terminal 释放并发槽；非终态 tick 每秒发 `anvil://anvi-changed` 供 UI 刷新。
  - `host.rs` 启动独立 `anvil-superbot-agent-observer` 线程每 750ms tick_agents（shutdown stop condvar + bounded join）；`HostBackend::emit_anvi_changed` 发 `anvil://anvi-changed`；prompt 补充宿主事件规则。
  - 前端 `useAnviUi` 在任一子代理 active 时每 1200ms 轮询 `anvi_ui_snapshot`（inFlight 防重叠、stale seq 守卫、无 active/unmount 停止），订阅 anvi-changed；active→failed 实时更新 badge/错误，auto-open 语义保持；新增 `useAnviUi.test.tsx` 3 tests + trusted UI 实时测试。
  - 右侧栏全面排查结果（详细表见 `docs/evidence/superbot-ui/agent-wake-and-sidebar-audit.md`）：goals/schedules/approvals/persona/memory/workspace/agents/audit 均有真实数据源与有效 handler/刷新逻辑；未发现死按钮；两处真实缺口即后台观察唤醒与 active 轮询已修。限制：agents tab 仍无 UI stop 按钮（需新增受控 agent_stop 命令，未在本次实现；stop 由主模型 agent.stop 或审计 tab 全局 stop，全局 stop 不取消 native Anvi runs）；observer 每 750ms 发 invalidation 但无状态写入；live progress 依赖 native lifecycle evidence；host observer 线程无直接 AppHandle 线程测试。
- **验证**：Rust workspace **1917 passed / 0 failed / 56 ignored**（`/tmp/final11-rust.log`）；frontend **155 files / 1511 tests passed**；frontend build exit 0；`git diff --check` clean。
- **真实桌面验收未执行**：本机 macOS 屏幕在测试时被锁定（CGSSessionScreenIsLocked=true），agent-desktop focus 超时；已停止自建 app/caffeinate，待屏幕解锁后可补桌面验证（单测覆盖 observer/wake/实时刷新/右侧栏交互）。证据 `docs/evidence/superbot-ui/agent-wake-and-sidebar-audit.md`。
- **最新 DMG**：`/Volumes/work/anvil-target-integration/release/bundle/dmg/Anvil_0.1.53_aarch64.dmg`（98.49 MiB），SHA-256 `a9ce680a369cd8cff3b3c5ad8767c809f3d63a64f7fbed175ee5710f1a7e3e42`；`hdiutil verify` VALID；bundle id `app.anvil.desktop`、0.1.53；前端已含新轮询/界面；bundled Pi 1.11.0 / Node v24.16.0。集成代码 HEAD `aa3efd8`（docs 随后提交）；main/origin 仍 `bf885e9` 未推送。
