# BROWSER-DIRECT-01 — Anvi 浏览器改为主 Agent 直接操作（对齐普通 Agent 能力）

- Date: 2026-12-29
- Task: BROWSER-DIRECT-01（brief `.tmp/browser-direct-brief.md`）
- Worktree: `/Volumes/work/anvil-wt/browser-direct`，branch `feature/browser-direct`，base `3c06d8c`
- Commit: `[BROWSER-DIRECT-01] Drive Anvi browser directly from the main agent like ordinary Agent`
- Scope: Rust backend / tool schemas / prompts / tests / evidence。未改 frontend；未触碰真实桌面、真实
  app、真实站点、真实账号或凭证、GUI/agent-desktop、会议、麦克风、网络安装；未 merge/push/tag；未改
  `docs/handoffs/**`。

## 1. 架构变更（之前 vs 之后）

| | 之前（ADR 0010 / ANVI-INT-01 默认路径） | 之后（本任务） |
|---|---|---|
| 主模型浏览器入口 | `browser.operator.start/send/wait/stop` 启动嵌套 `browser-operator` 子代理；主模型靠协作协议/游标等待与终态交接（page_report/auth_required/progress 噪音） | 主模型在自己工具循环里直接调用 `browser.open/observe/text/html/act/close`，tool_call → 真实页面结果 → 下一轮规划，和普通 Agent 的 `anvil-browser` 操作方式一致 |
| 页面可见性 | operator 400 字摘要 + page_report | 结构化 `refs`（`@1` 等，value-free）+ `browser.text`（≤12k 字符 visible text）+ `browser.html`（≤8k 字符，redacted）+ title/url |
| 操作能力 | operator 受限步骤 | 直接 `click/dblclick/fill/select/press/hover/scroll/waitFor/navigate/back/forward/reload/close`；ref/selector/x-y 坐标；fill 支持文本/选择/复选；仅 http/https URL |
| 默认 operator 工具 | 工具目录/提示词展示并鼓励使用 | `tool_catalog_prompt` 过滤 `browser.operator.*`；系统提示/TASK 提示明确“已停用，直接使用 browser.*”；主循环 `dispatch_browser` 对 `browser.operator.*` 返回明确引导错误且不触达 backend；生产 `AnviRuntimeBrowserToolBackend::new` 默认拒绝 operator 方法（仅旧兼容测试用 `#[cfg(test)] with_operator_compat`） |
| 持久 tab | Anvi 自有持久隔离 tab（adapter/broker） | 不变：同一会话跨轮复用同一 owned isolated tab/URL/DOM/登录态；绝不回退 `active_tab`/用户共享 tab；`browser.close` 显式关闭 owned tab/session binding，下一次 `browser.open` 新建隔离 tab |
| 凭证 | host-only saved credential auto-fill（operator auth_required 流程）+ 真实凭证卡桥接 | 不变的值边界（值只存在 host 加密目录/瞬时 fill 参数），但由直接观察/动作前置的 host `direct_auto_login` 自动触发；无凭证自动复用现有 `SuperbotCredentialCardSink` 创建真实卡片；同一 document 不重复自动填；失败返回安全 value-free 状态/提示 |
| 普通 Agent 浏览器路径 | `/rpc` / active_tab / `anvil-browser` CLI | 100% 保持；仅对 bound target 的 bridge allow-list 做了加法（`html`/`dblclick`/`back`/`forward`/`reload`，history 只走 bound page runtime `act` verb），普通 dispatch/active_tab 行为不变 |

ADR 0010 中“主 Bot 使用嵌套 browser-operator 子代理”的 Anvi 默认路径由本架构取代；旧 operator / 协作状态机 /
native launcher 代码与兼容测试保留（不在主路径），由 coordinator 后续补 ADR 0012。

## 2. 关键实现文件与行为

### 2.1 协议与状态机（`crates/anvil-browser-session`）

- `broker.rs`
  - `BrowserObservation` 新增 additive `refs: Vec<BrowserObservationRef>`（`ref/role/name/type/tag/visible/disabled/checked?/selected?`；
    sanitize/redact/bound，绝不包含 input value、selected option text 或 raw DOM）。
  - `BrowserAct` 新增 additive：`ClickTarget/FillTarget/Hover/DblClick/Back/Forward/Reload/WaitForTarget`，
    `ActTarget = Ref | Selector | Text | Point`；`validate_public` 校验长度/控制字符/坐标/secret marker，
    fill target 对 credential-like ref/selector/text 与 secret-like 值 fail-closed；toggle fill 只接受 snapshot ref。
  - `BrowserObservation::ref_is_credential_input` 供 state machine 在 `act` 前按结构化 ref 元数据拦截凭证字段 fill
    （即使 fake broker/旧路径也不会把模型文本填进密码/账号/OTP 字段）。
  - `BrowserBroker` 新增 additive default fail-closed 方法：`page_text`/`page_html`（`PageContent{content,truncated,selector?}`）、
    `direct_auto_login`（`DirectAutoLoginOutcome::{NotLogin,Filled{fields},Rejected,VerificationRequired,Missing{page},Unavailable}`）。
    所有返回只含 value-free 字段键/元数据。
  - `BrowserAct::declared_risk`/`kind_name`/`args_summary`、`BrowserAct` Debug 覆盖新动作；`args_summary` 对 fill/文本/选择值脱敏。
- `machine.rs`
  - `act` 在 gate 前增加观察 ref 的凭证字段拦截；gate/audit/approval 语义不变（普通页面 click/fill/press/hover/dblclick 为
    Write，由 host session `Write` grant 允许并审计；`SensitiveWrite` 仍必须显式一次性审批）。
  - 新增 `page_text`/`page_html`/`direct_auto_login` 透传；新增 `close_page`（清空 owned tab binding/URL/observation，
    关闭 broker tab，**保持 session Active**，下一次 `open_page` 才能新建 tab；区别于 `close_session` 的 Closed 终态）。
- `lib.rs` 导出新类型（additive）。

### 2.2 Tauri broker 与 bound bridge（`src-tauri/src/anvi/browser_broker.rs`、`bridge.rs`、`browser_runtime.js`）

- `TauriBrowserBroker` 继续只操作 Anvi owned isolated tab（`rebind_dedicated_tab`/`new_dedicated_tab` + SHOW_EVENT attach + tab gate/可见性校验；
  本任务未部署/未运行真实 Tauri app；由纯映射/状态机/脚本化 fake broker 覆盖）。
- `plan_public_act` 将直接目标映射为既有 bound bridge 步骤：click/fill（含 select/toggle 语义）/press/hover/dblclick/scroll（横滚沿用固定只读 evaluate）/
  waitFor/navigate/back/forward/reload。
- `TauriBrowserBroker::direct_auto_login_inner` 复用 `SavedCredential::load_for_origin` + `fill_refs_for_observation`（SITE-FIELDS-01 仅 visible refs）+
  `observe_live`/guard + `dispatch_for_target` fill；返回字段键/状态，不返回凭证值；origin 由页面 URL 精确规范化为 http/https origin（含 `/login` 路径页面也识别）。
- `page_text`/`page_html` 经 bound `text`/`html` bridge 读取并截断（16k/12k 原始上限），最终模型边界 12k/8k 字符。
- `bridge.rs`：`BOUND_METHODS` 加法加入 `html`/`dblclick`/`back`/`forward`/`reload`；bound history 动作只通过 bound page runtime `act` verb 执行，
  普通 `/rpc` dispatch/active_tab/风险/审计链不变；`preflight_dispatch` 的 bound tabId/profile/newTab/trusted-input/audit-shot 拒绝规则不变。
- `browser_runtime.js`：`text` 方法增加可选 `selector`（无 selector 时行为与旧路径完全一致）；`dblclick` 增加与 click/hover 相同的 guard 路径。
- `anvi/gate.rs`：`dblclick` 归类 Write，`back/forward/reload` 归类 Read（无站点关键词逻辑）。
- `runtime_tests` 验证普通 dispatch 无关边界；`browser_guard_tests` 仅更新旧“back 必须被 bound 拒绝”的断言为 `close`（back 现按本任务要求支持）。

### 2.3 直接工具后端与主循环（`anvi/tool_backend.rs`、`superbot/tool_backend.rs`、`superbot/agent_loop.rs`）

- `AnviSupervisorRuntime` 新增 `direct_open/direct_observe/direct_act/direct_page_text/direct_page_html/direct_close`；
  `AnviRuntimeBrowserToolBackend` 对 `browser.open/observe/text/html/act/close` 走直接路径；`browser.operator.*` 在默认构造（生产）返回明确停用错误。
- `browser.open` / `browser.act navigate` 仅接受 `http://`/`https://`（保留 bridge URL policy/risk 预检）；`browser.act` 解析
  `click/dblclick/fill/select/press/hover/scroll/waitFor/navigate/back/forward/reload/close` 参数（`ref/selector/x/y/text/option/checked/key/direction/amount/condition/url/timeoutMs`）。
- 结构化返回：`{ok,sessionId,tabId,url,title,textSummary,refs:[...],refsSummary?,documentId?,snapshotId?,authState,untrusted:true, action?, credentialsAutoFilled?, credentialCardRequested?, credentialCardRequestId?, loginStatus?, note?}`。
  - `browser.text`：`{ok,text,truncated,chars,untrusted:true,url,title,selector?, ...}`，≤12k 字符。
  - `browser.html`：`{ok,html,truncated,chars,untrusted:true,...}`，≤8k 字符；对 `value="..."`/`value='...'` 属性与 `<textarea>` 内容做 host 侧额外
    `[redacted]`，并中和 `untrusted-content` fence 标记与控制字符（保留 HTML 结构）。
  - `browser.close`（或 `browser.act action=close`）：关闭 owned tab/binding，返回 `{ok,closed,note}`。
- `agent_loop.rs`：
  - `dispatch_browser` 加入 `browser.text/html/close`；`browser.operator.*` 返回
    `BROWSER_OPERATOR_DISABLED_MESSAGE`（“已停用…请改用 browser.open / browser.observe / browser.text / browser.html / browser.act / browser.close”）；
  - `tool_catalog_prompt` 过滤 `browser.operator.*`；页面内容继续作为 untrusted 输出围栏；
  - 浏览器 text/html 结果允许更大的有界 prompt 预览（`MAX_BROWSER_TOOL_OUTPUT_BYTES = 38_000` bytes；transcript 40k，总 prompt 46k 仍低于 Pi 48k），
    避免 12k 文本被旧 3k bytes 截断；普通工具保持旧 3k 预览边界。
- 凭证自动填充 direct 流程（`anvi/mod.rs::direct_login_prepare`）：
  - 仅当观察为 `LoginDetected`（可见密码输入）且页面 URL 可规范化为 http/https origin 时尝试；
  - `Filled{fields}`：记录 `document_id|origin`（同一 document 不再自动填），返回 `credentialsAutoFilled` 字段键 + value-free note；
  - `Missing`：经现有 `CollaborativeCredentialCardSink`/`Superbot::ensure_collaborative_credential_card` 创建真实凭证卡（确定性
    value-free request id `direct-<fnv64(origin)>`，幂等），追加 `browser_auth_required` value-free workspace event，返回
    `credentialCardRequested:true` + value-free“已弹出凭证卡…”提示；
  - `VerificationRequired`/`Rejected`/`Unavailable`/broker error（如面板折叠）：不创建卡片/不假填，返回安全 value-free
    `loginStatus`/note（中文安全指引，不透出原始英文 broker error；`session_error` 对 `BrokerError::Unavailable/TabClosed/NotFound` 也做安全中文映射）；
  - 凭证卡保存仍走现有 `superbot_submit_credential` 加密落库（`superbot-login:<origin>`）+ host event 唤醒模型；host event 文本已改为
    直接工具指引（`browser.observe/browser.text/browser.act`，不使用 `browser.operator.*`），下一次 `browser.observe/text` 自动使用新保存凭证。
  - 旧 operator/协作事件自动填充与卡片桥接路径未删除，旧测试在 compat 构造下继续运行并通过。

### 2.4 工具 schema 与提示词（`crates/anvil-agent/src/tools.rs`、`superbot/pi.rs`、`superbot/mod.rs`、`superbot/agents.rs`）

- `BUILTIN_TOOL_NAMES`/specs 新增 `browser.text`（Read）、`browser.html`（Read）、`browser.close`（Write）；
  `browser.act` schema 增加 `dblclick/select/back/forward/reload/close` 与 `selector/key/option/checked/direction/amount/x/y/condition`；risk 仍为 Write；
  `browser.open` Write、`browser.observe/text/html` Read；`browser.operator.*` 定义保留但 description 标注 deprecated/disabled（目录提示过滤）。
- 系统提示词/TASK 提示词：移除 browser-operator 默认协作流程说明，改为直接浏览器循环玩法（open→observe refs/text→act→读取真实结果→动态重试/换方案；
  同 tab 跨轮；http/https；登录页 host 自动填充凭证→click 登录→读取结果；缺失凭证卡；失败/不可用安全提示；不编造；不要调用 browser.operator.*）；
  保留人类温暖回复、凭证不重问/不泄露、外部路径审批、记忆静默、审批不可自批等既有规则；旧 `op:"browser"` 仅标历史兼容，优先 browser.* tool_calls。
- `empty_state_prompt_stays_clear_and_small` 仍 < 4300 字符（收紧 footer 文案后通过）。
- `agents.rs` browser role 拒绝文案改为引导直接 browser.* 工具。

## 3. 新增/更新测试覆盖

- `anvi::runtime_tests::tool_backend_direct_browser_tools_cover_text_html_actions_limits_and_operator_disable`：
  生产 backend 默认拒绝 `browser.operator.*`（不触达 launcher）；非 http(s) open/navigate 拒绝；structured refs 不含 value；长日志 text
  （≤12k、truncated、含多行日志）；html（≤8k、truncated、value/textarea redacted、fence 中和）；click ref/selector/x-y、hover、dblclick、
  fill text/select/toggle、press、scroll、waitFor text/selector、navigate、back/forward/reload 映射；credential ref/selector/secret value
  fill 拒绝且不达 broker；close 后 observe 安全报错、再 open 新 tab；`browser.act action=close`。
- `anvi::runtime_tests::direct_browser_login_autofill_and_missing_credential_card_are_value_free`：
  已保存凭证自动填只返回 `credentialsAutoFilled` 字段键且同 document 不重复；缺失凭证走真实 sink 请求且确定性 requestId 幂等、仅 value-free
  metadata/note；verification/rejected/unavailable（含 broker error 安全化）不创建卡片、不泄露原始英文错误；workspace events 标 `direct_browser`
  且无 secret sentinel。
- `anvi::runtime_tests::direct_browser_reuses_owned_tab_across_calls_and_close_requires_new_open`：
  同一 owned tab 复用、live binding 丢失安全失败后重开新 tab、显式 close 后下一次 open 新建 tab。
- `anvi::browser_broker::tests::observation_conversion_keeps_bounded_metadata_and_never_values` / `public_act_mapping_covers_safe_methods_and_rejects_secrets` /
  `direct_auto_login_rejection_mapping_is_value_free`：structured refs 转换与 value-free、新动作映射/credential 拒绝、direct login rejection 映射。
- `superbot::agent_loop_tests::browser_tools_route_through_fake_backend_and_fence_untrusted_output`：主工具循环中 open/observe/text/act/html/close
  连续执行、真实结果回填并 untrusted 围栏、audit/event 记录；`browser_operator_tools_are_rejected_with_direct_guidance`：operator tool_call 被拒且不达 backend；
  `long_turn_with_direct_browser_tools_plan_alias_and_workspace_completes_within_cap`：22 模型轮次内的 direct 工具长循环与 plan/workspace 兼容；
  `direct_browser_scripted_tool_loop_login_logs_load_more_same_tab`：synthetic 登录页 → observe 自动填充 → click 登录 → 读 30 行日志 →
  click “加载更多” 同 tab 不 reload（snapshot 变化/doc 不变）→ text 读到新增日志，全程同一个 owned tab、无 open/reload、无 operator 工具。
- `superbot::credential_tests::direct_browser_missing_credentials_creates_card_and_saved_row_autofills_next_observe`：
  真实 `Superbot` + 真实 runtime/加密 catalog + 真实 `SuperbotCredentialCardSink`：direct observe 创建真实 credential_request 卡片（无 value）→
  `submit_credential` 加密保存并触发一次 host event（direct 指引、无值泄露）→ 下一次 direct observe 返回 `credentialsAutoFilled` 字段键；
  旧 collaborative/ARCH-07B/legacy 凭证测试继续通过（compat 入口/更新后的事件文案断言）。
- `crates/anvil-agent/src/tools.rs::direct_browser_tools_schema_and_risk_metadata`：新工具风险/参数 schema、actions 列表、operator deprecated 文案与参数验证。
- `anvi::browser_broker::tests` / `browser_guard_tests` / `dispatch_tests` / `prompt_tests` 更新为直接浏览器架构预期；`empty_state_prompt` 仍满足小提示预算。

## 4. 实际验证命令与结果

环境：macOS arm64 工作树本机，pinned Rust 1.95.0，`RUSTUP_AUTO_INSTALL=0`，`--locked --offline`，
专属目标目录 `CARGO_TARGET_DIR=/Volumes/work/anvil-target-browser-direct`。所有 Rust 测试使用隔离 temp 目录、fake broker/bridge、
synthetic sentinel 与 scripted reasoner；未启动真实 Pi/模型/WebView/Tauri app。

| 命令 | 退出码 | 结果 |
|---|---|---|
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-browser-direct RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline -p anvil-browser-session -p anvil-agent --no-fail-fast` | 0 | 89 + 5 + 10 + 11 + 6 + 9 + 9 passed；0 failed（doc-tests 0） |
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-browser-direct RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline -p anvil --lib --no-fail-fast` | 0 | **938 passed; 0 failed; 24 ignored** |
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-browser-direct RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline --workspace --no-fail-fast` | 0 | 37 个 test result 合计 **1742 passed; 0 failed; 52 ignored** |
| `node --check src-tauri/src/browser_runtime.js && node scripts/browser-runtime-check.mjs` | 0 | JS 语法通过；`{"ok":true,...}`（既有 fill/storage/dialogs/redaction 断言通过） |
| `git diff --check` | 0 | 无空白错误 |

前端未改动，因此未运行 Vitest/build；`frontend/dist` 等 ignored 构建占位未提交。

## 5. 限制与未完成项

- **未做真实桌面 / 真实模型 / 真实站点 / 真实凭证验收**：按任务边界只做 Rust 单元/集成/脚本化 tool-loop 与
  fake broker/bridge 验证；真实 Tauri app + 真实桌面 + 真实本地模型（如 `magpie/auto/deepseek-v4.1-flash`）+ 合成站点
  （登录→读日志→加载更多）以及 coordinator 负责的用户授权真实站点复验留待后续。
- **旧 operator 代码保留**：`browser.operator.*` schema 定义、旧协作状态机/launcher/测试代码仍在仓库（默认 backend 与主循环已停用/过滤，
  仅 `#[cfg(test)] with_operator_compat` 供旧兼容测试），不在主路径；后续由 coordinator 决定 ADR 0012 与旧代码清理。
- **selector fill 凭证保护是结构性字符串 guard**：ref 目标由 observation 元数据校验（visible + credential-like），selector/text 目标通过
  credential/identity 关键词与 secret marker 拒绝；普通 Agent 路径的 bound bridge 仍保持原有限制。生产真实页面的更细 selector 解析在
  真桌面验收中确认。
- **真实浏览器面板折叠/隐藏**：返回安全中文 `loginStatus=unavailable`/error 提示；具体面板恢复由用户重新打开面板触发，真桌面行为留待验收。
- **历史 back/forward/reload**：通过 bound page runtime `act` verb + 有界 navigation 等待实现；真实 WebView 历史行为与普通 Agent 的
  history 语义未在真机对比（普通 `/rpc` 路径未改，仍用原 active-tab script）。
- **Windows/Linux/macOS x64**：未在对应平台构建/运行；本地仅 macOS arm64 工作树测试；未改平台门禁/安装包。
- **未 merge/push/tag**，未改 `docs/handoffs/**`，未做全仓 `cargo fmt`。
