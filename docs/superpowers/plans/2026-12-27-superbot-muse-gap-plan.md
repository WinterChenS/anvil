# Super Bot Muse 能力 1–4 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在不引入真实连接器/云服务/新依赖且保持主协调器隔离的前提下，为 Super Bot 增加宿主侧上下文自动压缩、记忆闭环、内容驱动主动回复、持久 Goal/Plan 与有界只读子代理并发。

**Architecture:** 全部状态仍持久化在隔离的 `superbot/state.json`（新增字段 `#[serde(default)]` 兼容旧文件）；主协调器继续每轮用独立隔离 bundled Pi 进程（`--no-session --no-tools --no-mcp`）。上下文压缩/主动回复/Goal 解析都在宿主侧完成，模型只能产出受校验的结构化 JSON；记忆写入走现有 trusted-UI 一次性审批 action 流程，侧栏编辑/删除复用现有 `memory_*` Tauri 命令；前端 Snapshot/Command 仅通过既有 `superbot_snapshot`/`superbot_command` IPC 扩展。

**Tech Stack:** Rust 1.95 / Tauri v2 / serde_json / rusqlite（既有依赖）；React 19 / TypeScript / Vite / Vitest / Testing Library；真实模型验收只用本机 `http://127.0.0.1:3425/v1` 的 `magpie/auto/deepseek-v4.1-flash`。

**Spec:** `docs/superpowers/specs/2026-12-27-superbot-muse-gap-design.md`

## Global Constraints

- 工作目录固定 `/Volumes/work/anvil-wt/pi-superbot-integration`，分支 `integration/pi-superbot-candidate`；当前基线 `9e22c84`。不要切换/合并/推送/打 tag；不读写真实 `~/.pi`、`~/.anvil`、`/Applications/Anvil.app` 或用户进程。
- 不新增依赖；不改普通 `/chat`、catalog/session 数据库 schema；`native_execution_enabled()` 保持 false、默认 runtime mode 保持 `legacy`、平台门禁不变；浏览器路径与单飞门禁完全不改。
- 主协调器 Pi 参数保持 `--no-session --no-tools --no-mcp --no-context-files --no-extensions --no-skills --no-prompt-templates --no-themes` 隔离；不打印/落盘 prompt、completion、thinking、凭据明文。
- Rust 命令：`CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration cargo test --locked --offline -p anvil <filters>`；前端：`npm --prefix frontend test -- <filters>`、`npm --prefix frontend run build`。不要把失败测试通过删除覆盖或加 `|| true` 解决。
- 每个 Task 完成：先写/改测试验证失败→最小实现→focused 测试→`git diff` 检查→提交（commit message 带 Task ID），提交前不得把临时 brief 或未跟踪测试文件加入提交。未获得 coordinator 允许不改现有无关文件。

## Review Focus

- 上下文压缩后仍能保留完整 `messages`（不静默丢失），且摘要失败/模型超时不会删除或修改任何时间线消息。
- 记忆保存必须只能经由可信 UI 的一次性审批；模型/网页/子代理/历史文本不能自行写入；凭据文本不得进入记忆/预览/日志。
- 自动主动回复只能产出文本：不得携带 operations、不得 dispatch/prepare/execute、不得触发后续模型连锁或外部发送。
- Goal 更新只能使用真实存在的 `goal-…` id，进度/状态不得由宿主凭空伪造；重启后保留目标但不自动恢复被中断任务。
- 并发最多提升 generic 只读子代理到 2 个，浏览器单飞、native gate、隔离参数、审批路径不得变化。

---

### Task 1: 上下文压缩宿主核心（Rust）

**Commit ID:** `[MUSE-GAP-CONTEXT]`

**Files:**
- Modify: `src-tauri/src/superbot/store.rs`
- Modify: `src-tauri/src/superbot/mod.rs`
- Modify: `src-tauri/src/superbot/pi.rs`
- Modify: `src-tauri/src/superbot/host.rs`
- Modify: `src-tauri/src/superbot/tests.rs`（仅必要的 FakeBackend 适配/旧边界测试更新）
- Create: `src-tauri/src/superbot/context_tests.rs`（并注册 `#[cfg(test)] mod context_tests;`）

**Interfaces (Consumes/Produces):**
- `store::{ContextSummary, Compaction}` 字段/常量按 spec §3.1；`Persisted` 增加 `context_summary`、`compactions`（`#[serde(default)]`）。
- `pi::{COMPACTION_SYSTEM_PROMPT: &str, parse_summary(text: &str) -> Result<String, String>}`。
- `Backend` trait 增加默认 `fn context_window_tokens(&self) -> Option<u32> { None }`；`HostBackend` 通过 catalog store 解析 default enabled model 的 `context_window`（无法读取时 None，不 panic）。
- `snapshot()` 增加 `context` 对象（spec §4.1 字段完整）：`summary`、`compactions`、`totalMessages`、`uncompactedMessages`、`contextChars`、`estimatedTokens`、`triggerChars`、`keepRecentMessages`、`windowTokens`、`compacting`。
- `try build`：
  - `Command` 新增 `compact` → 入队运行时 `queue_compact` 并返回 snapshot；disabled/busy/可压缩消息不足返回错误字符串；worker 在主 user/result 队列为空时处理 compact，执行模型摘要。
  - worker 主轮 `run_turn` 前自动检查并 `maybe_compact(now, trigger="auto")`；失败只 `backend.log` 不写时间线。
  - `build_prompt` 加入 `【早期上下文摘要】`，最近时间线只取 `through_message_id` 之后的未压缩消息；旧状态无 summary 时保持最近 12 条旧逻辑兜底。
  - 不删/不 drain `messages`：移除 `MAX_MESSAGES` 裁剪及对应旧测试断言（改为验证保留全部消息），同时保留其余字段原有上限。
- 测试（`context_tests.rs` 为主；可复用 `tests.rs` 的 fake backend/reasoner 结构或自建最小 fake）：
  1. 自动压缩：填充 > 阈值消息，worker 第一轮前调用一次压缩 reasoner（识别 `COMPACTION_SYSTEM_PROMPT`），把可压缩部分摘要覆盖、保留最新 4 条原文；快照 context 统计正确、compaction marker 有 before/after；后续 prompt 包含摘要和未压缩消息、不再重复被压缩消息。
  2. 手动 compact：disabled/busy/消息不足错误；成功入队后 marker `trigger="manual"`；并发/重复点击被 busy 拒绝或排队明确。
  3. 摘要解析失败/模型错误：不丢消息、不覆盖旧 summary、不新增 marker、主轮仍继续；`parse_summary` 拒绝非 JSON/围栏外非法/缺 summary/额外字段/空值/超长截断（按 spec 允许清理后截断，拒绝非法结构）。
  4. 旧文件兼容：缺新字段可加载；消息超旧 200 条不丢；`compactions` 上限 50。
  5. `estimate_tokens`/contextChars/uncompactedMessages/windowTokens 默认 None 与 HostBackend 路径可测（HostBackend 查询可做纯函数/测试或在 actions 层复用测试；不连接真实服务）。
  6. Prompt 总字符/摘要长度边界、redaction、`through_message_id` 无法定位兜底。

**Steps:**
1. 写失败测试（parser/store/自动/手动/失败/旧兼容）。
2. 最小实现 store/pi/backend/worker/prompt/snapshot/command；跑 focused：`cargo test --locked --offline -p anvil --lib superbot::context_tests`、`superbot::store::tests`、`superbot::prompt_tests`、`superbot::tests`。
3. 修复回归（旧 tests 中对 messages 边界/命令/快照严格字段的断言按新契约更新，不能弱化安全断言）。
4. `git diff --check`，提交 `[MUSE-GAP-CONTEXT] ...`。

---

### Task 2: 上下文压缩前端（Token/窗口显示、按钮、时间线压缩标记）

**Commit ID:** `[MUSE-GAP-CONTEXT-UI]`
**Depends on:** Task 1 snapshot/command 契约。

**Files:**
- Modify: `frontend/src/pages/superbot/client.ts`
- Modify: `frontend/src/pages/superbot/timeline.ts`
- Modify: `frontend/src/pages/superbot/SuperbotPage.tsx`
- Modify: `frontend/src/pages/superbot/superbot.css`
- Modify: `frontend/src/i18n/catalogue.ts`
- Modify: `frontend/src/i18n/CATALOGUE.md`
- Create/Modify tests: `frontend/src/pages/superbot/__tests__/superbot.test.tsx`、`timeline.test.tsx`、`navigation.test.tsx`（按需要）及新建 `context.test.tsx`（Vitest）。

**Interfaces:**
- `client.ts`：定义 `SuperbotContextSummary/Compaction/ContextState`，`SuperbotSnapshot.context` 与 `compactions`；解析旧 snapshot 时缺失 `context` 给安全默认（total/uncompacted/estimated/triggerChars 0、keepRecent 0、compacting false、windowTokens null、compactions []），present 时严格校验类型；新增 `SuperbotCommand` `{ type:'compact' }`。
- `timeline.ts`：新增 `TimelineEntry` kind `'compaction'`，含 `compaction`；`buildSuperbotTimeline` 将 `context.compactions` 按 `at`（同时间确定性 stage）插入；保持现有消息/任务/审批/pending 锚点/顺序测试不退化。
- `SuperbotPage.tsx`：在顶栏或 composer 上方加上下文状态条（可测试 `superbot-context-bar`），展示约 `estimatedTokens` tokens、窗口（`windowTokens` 存在时显示；否则显示未知/预算文案）、已压缩计数、按钮 `superbot-compact`（disabled 条件：!enabled、busy、compacting、uncompactedMessages<=keepRecentMessages 或等于 0；调用 `sendCommand('compact',{type:'compact'})`；错误走现有安全错误显示方式，不能展示 prompt/敏感内容）。时间线渲染 compaction 分隔条（`superbot-compaction-marker`），显示 auto/manual/覆盖条数/时间，无卡片/无头像/不破坏气泡布局。
- i18n key 按项目现有 zh/en 两端与 `CATALOGUE.md` 同步；CSS 与现有主题/暗色/窄屏兼容。

**Steps:**
1. 测试：snapshot parser 旧/新容错、timeline 压缩 marker 与消息排序、按钮 disabled 条件/点击发送 compact/错误显示、标记文案。
2. 实现 parser/timeline/page/css/i18n；跑 `npm --prefix frontend test -- src/pages/superbot/__tests__/context.test.tsx src/pages/superbot/__tests__/timeline.test.tsx src/pages/superbot/__tests__/superbot.test.tsx` 及 `npm --prefix frontend run build`。
3. 提交 `[MUSE-GAP-CONTEXT-UI] ...`。

---

### Task 3: 记忆闭环宿主核心（混合召回、save_memory 审批、会话结论）

**Commit ID:** `[MUSE-GAP-MEMORY-CORE]`

**Files:**
- Modify: `crates/anvil-session/src/memory.rs`
- Modify: `crates/anvil-session/src/store.rs`（必要时 `lib.rs` 无需改，已有 `pub mod memory`；确认导出）
- Modify: `src-tauri/src/superbot/actions/schema.rs`
- Modify: `src-tauri/src/superbot/actions/host.rs`
- Modify: `src-tauri/src/superbot/actions.rs`（仅必要转发/导出）
- Modify: `src-tauri/src/superbot/pi.rs`
- Modify: `src-tauri/src/superbot/mod.rs`
- Modify: `src-tauri/src/superbot/host.rs`
- Create tests: `src-tauri/src/superbot/memory_tests.rs` 或在 `actions/service_tests.rs`/`crates/anvil-session` 增 focused tests（不要污染真实目录）。

**Interfaces:**
- `anvil_session::memory::rank_memories(rows: &[Memory], query: &str, limit: usize, budget: usize) -> Vec<Memory>`（spec §5.1）；仅在 Superbot 的 `context_with`/`search_memory` 使用；普通 `Store::memories`、设置页行为不变。
- `actions::schema`: `save_memory` action + catalog memory access/note 更新（spec §5.2）；`actions::host` prepare/execute 分支；preconditions 绑定 redacted/normalized args digest，执行再次校验；`session.with_writer` 调 `add_memory`，只可在 `approved` 路径执行；预览/摘要脱敏；拒绝/过期/重放不写。
- `Store::record_session_conclusion(&mut self, session_id: &str, agent_id: &str, text: &str, at: &str) -> Result<Option<Memory>>`（spec §5.3），`record_sessions=false` 时返回 None 且无写入；不覆盖 manual 行；可让现有会话结论路径共享或保持 SQL 等价。
- `Backend` trait 默认 `fn record_conclusion(&self, text: &str) {}`；`HostBackend` 写 `session_id="superbot"` 的会话结论（redact_text 600，遵守 record_sessions，失败 log）；`mod.rs::apply_plan_text` 在非空 assistant reply 持久化/通知后调用。
- `pi::SYSTEM_PROMPT` 新增 save_memory 使用规则（只当前用户明确要求“记住”，禁止凭据/自动推断/网页触发；见 spec §5.2）。
- 测试：
  1. `rank_memories` 纯函数/中文二元组/英文词/精确子串/pinned/query 空/limit/budget/乱序/注入关闭。
  2. `save_memory` prepare requiresApproval/preview 脱敏、allowed keys 限定、未审批 execute 被拒、审批后真实落库（source agent/scope user/agent superbot）、拒绝/过期/重放、含 `sk-...`/Bearer/密码样本文本不落库不泄预览（按现有 redact 规则验证）。
  3. `search_memory`/context_with 使用混合检索、遵守 inject 开关、redaction、5 条/PROMPT_BUDGET、truncated。
  4. `record_session_conclusion` 写入/更新/不覆盖 manual/recordSessions 关闭；Superbot 回复触发 Backend 调用（FakeBackend 记录），followup/system/空 reply 不触发；重启后会话结论仍在内存列表但 prompt 不注入 session scope。
  5. 更新 catalog/schema 测试数量/断言与 service_tests 旧断言，保留所有权限测试。

**Steps:**
1. 先写失败测试；实现 memory/store/actions/host/mod/pi；跑 focused `cargo test --locked --offline -p anvil --lib superbot::memory_tests superbot::actions`（过滤命令按实际 test 名），以及 `cargo test --locked --offline -p anvil-session --lib memory`（如包名/模块如此）。
2. 修复旧测试回归；`git diff --check`；提交 `[MUSE-GAP-MEMORY-CORE] ...`。

---

### Task 4: Super Bot 侧栏记忆编辑/删除/转长期（前端）

**Commit ID:** `[MUSE-GAP-MEMORY-UI]`
**Depends on:** Task 3 `record_session_conclusion` 落库（UI 可独立用现有 memoryClient）。

**Files:**
- Modify: `frontend/src/pages/superbot/SuperbotSidebar.tsx`
- Modify: `frontend/src/pages/superbot/superbot.css`
- Modify: `frontend/src/i18n/catalogue.ts`
- Modify: `frontend/src/i18n/CATALOGUE.md`
- Tests: `frontend/src/pages/superbot/__tests__/sidebar.test.tsx`（可新建同目录 `memory.test.tsx`，但需保证 mock 方式一致）。

**Interfaces:**
- 复用现有 `memoryClient.ts` 的 `updateMemory/deleteMemory/saveMemory`（如当前未定义则已在文件中）；MemoryPanel 行内编辑态（textarea + kind select + 保存/取消）、删除按钮、session 行“转长期”按钮；成功后用 host 返回的 overview 更新侧栏（真实 counts/rows），失败显示安全错误、不乐观假成功；保留只读开关/管理跳转/加载失败重试。
- i18n 双语文案与 catalogue；新增测试覆盖 edit/save/delete/promote、空文本禁用、busy/错误、旧只读展示回归。

**Steps:** 写测试→实现→`npm --prefix frontend test -- src/pages/superbot/__tests__/sidebar.test.tsx src/pages/superbot/__tests__/memory.test.tsx`→`npm --prefix frontend run build`→提交 `[MUSE-GAP-MEMORY-UI] ...`。

---

### Task 5: 内容驱动主动回复（Host/Prompt/UI 开关 + 规格更新）

**Commit ID:** `[MUSE-GAP-PROACTIVE]`

**Files:**
- Modify: `src-tauri/src/superbot/store.rs`
- Modify: `src-tauri/src/superbot/pi.rs`
- Modify: `src-tauri/src/superbot/mod.rs`
- Modify: `src-tauri/src/superbot/host.rs`（如 snapshot/configure 无额外；HostBackend log）
- Modify: `src-tauri/src/superbot/gate_tests.rs` / `prompt_tests.rs` / `tests.rs`（适配旧配置默认值与新增断言，不能删除旧 proactive=false 断言）
- Create: `src-tauri/src/superbot/proactive_tests.rs`（或与 prompt_tests 同文件，注册模块）
- Modify frontend: `frontend/src/pages/superbot/client.ts`, `SuperbotPage.tsx`, `superbot.css`, `frontend/src/i18n/catalogue.ts`, `frontend/src/i18n/CATALOGUE.md`, `frontend/src/pages/superbot/__tests__/superbot.test.tsx`（新增开关测试）
- Modify docs: `docs/superpowers/specs/2026-12-25-superbot-design.md`（更新主动跟进段落，说明 opt-in 内容回复与安全边界）

**Interfaces:**
- `Config.proactive_auto_reply: bool` 默认 false (`proactiveAutoReply`)；snapshot 返回，configure 校验布尔；旧 `state.json` 兼容。
- `pi::{PROACTIVE_SYSTEM_PROMPT, parse_proactive_reply}`（spec §6.1/6.2：
  对象仅允许 `reply` 字符串，strip fence，4,000 字，拒绝 operations/未知字段；空 reply 允许返回空串表示不发送）。
- `Superbot::tick`：`proactive_auto_reply=false` 完全保留现有 pending 模板路径与测试；true 时走内容驱动受控路径：相同门禁 + 运行时 `proactive_in_flight`，无内容不调用模型；锁内先占用每日标记/持久化，锁外 `build_proactive_prompt` + `reasoner.reason`；成功非空则追加 role `followup`、emit、notify_followup；失败/空仅 `backend.log`，不写 system/不调用 prepare/execute/不创建任务。范围/字数/脱敏按 spec。
- `build_proactive_prompt` 不泄露 prompt 到日志/证据；包含摘要/最近时间线/目标/任务/待确认/记忆（依 Task 6 的 goals 若尚未实现则允许在 Task 5 写成兼容缺失 goals 的 helper，Task 6 更新为含 goals；避免编译依赖未实现字段的顺序冲突：Task 5 在 Task 6 之前，可先按当前无 goals 实现并在 Task 6 扩展 prompt；Spec 要求最终包含。实现时在 `build_proactive_prompt` 预留 goal helper 接口或 Task 6 再补）。
- 前端 Settings popover 新开关 `proactiveAutoReply`（disabled 当 `!enabled || !proactive` 或 pending；调用 configure；真实 snapshot 字段；hint 中英文；测试）。

**Steps:** 写失败测试（旧行为不变 + 新模式各门禁/输出解析/无副作用/空/失败/每日去重/重启）→实现→focused cargo/frontend→更新 spec 文档→提交 `[MUSE-GAP-PROACTIVE] ...`。
**注意与 Task 6 顺序**：若 Task 6 稍后新增 `goals` 字段/prompt helper，Task 6 必须把 goals 加入 `build_proactive_prompt`（在 Task 6 测试中覆盖）。

---

### Task 6: 长期 Goal/Plan 持久化与结构化操作（Rust）

**Commit ID:** `[MUSE-GAP-GOALS]`

**Files:**
- Modify: `src-tauri/src/superbot/store.rs`
- Modify: `src-tauri/src/superbot/pi.rs`
- Modify: `src-tauri/src/superbot/mod.rs`
- Modify: `src-tauri/src/superbot/prompt_tests.rs` / `tests.rs` / `gate_tests.rs`
- Create: `src-tauri/src/superbot/goal_tests.rs`
- `src-tauri/src/superbot/host.rs` 无需新 Tauri 命令（仍经 superbot_command），必要时仅测试适配。

**Interfaces:**
- `store::{Goal, GoalStep}` 常量/字段 spec §3.2；`Persisted.goals` 默认空；`bound()` 上限 100（保留 active/paused，清理最旧终态不 panic）；旧文件兼容。
- `pi::Operation` 新增 `GoalCreate`/`GoalUpdate`，parser 支持 `goal`/`goal_update` JSON（steps 字符串或对象数组，status 闭合枚举，字段上限；未知 op 错误列表更新）；`SYSTEM_PROMPT` 增补 operation 说明与规则。
- `build_prompt` 新增 `【长期目标】` 段（最多 10 条 active/paused，截断/redaction/空 `（无）`），并更新 `build_proactive_prompt` 包含 active/paused goals（Task 5 已建 helper 则接入；确保总长约束）。
- `Superbot::apply_operations` 处理 GoalCreate（host id `goal-N`，初始 active，anchorMessageId=当前 assistant anchor，持久化/emit）和 GoalUpdate（真实 id 校验，可选 title/description/status/steps，updatedAt，无操作伪造；不存在 id→append system 安全错误）。
- Commands：`goal_update`（可信 UI：至少一个字段，status/steps 等，复用校验；允许用于 UI 暂停/继续/完成/步骤勾选）与 `goal_delete`（真实删除/不存在错误）；snapshot `goals` 带 computed progress；`compact`/pending 等其他命令保持。
- Snapshot goals 字段顺序/结构严格符合 spec（frontend Task 7 依赖），缺省旧状态 `[]`。
- 测试：parser 合法/非法/steps 格式/上限/未知 op；创建更新删除持久化/重启保留；prompt 目标字段/截断/redaction/空；commands 状态/步骤切换/删除/错误/busy?（goal 命令不要求 busy）；与 proactive prompt 兼容；旧 state 兼容；进度计算（无步骤/部分完成/全完成）。

**Steps:** 写失败测试→实现→focused `cargo test ... superbot::goal_tests superbot::prompt_tests superbot::pi::tests`（按实际）→`git diff --check`→提交 `[MUSE-GAP-GOALS] ...`。

---

### Task 7: Goal 侧栏 + 主动回复 UI 合并（前端）

**Commit ID:** `[MUSE-GAP-GOALS-UI]`
**Depends on:** Task 5 snapshot `proactiveAutoReply`、Task 6 snapshot `goals`/commands；Task 5 已加 proactive toggle 可保留/复核。

**Files:**
- Modify: `frontend/src/pages/superbot/client.ts`
- Modify: `frontend/src/pages/superbot/SuperbotSidebar.tsx`
- Modify: `frontend/src/pages/superbot/SuperbotPage.tsx`（若 Task 5 已完全加 proactive toggle，仅复核/补漏）
- Modify: `frontend/src/pages/superbot/superbot.css`
- Modify: `frontend/src/i18n/catalogue.ts`
- Modify: `frontend/src/i18n/CATALOGUE.md`
- Tests: `frontend/src/pages/superbot/__tests__/sidebar.test.tsx`、`superbot.test.tsx`（或新增 goal.test.tsx）。

**Interfaces:**
- `client.ts`: `SuperbotGoalStep/Goal/GoalProgress`、`SuperbotSnapshot.goals`（缺失 `[]` 容错；present 严格解析）、Command `goal_update`/`goal_delete`（依据 Task 6 实际字段）；保留 Task 5 proactiveAutoReply 字段/解析。
- Sidebar：新增 `goals` tab（顺序 `['goals','schedules','approvals','persona','memory']` 或按实际测试；更新 ARIA/键盘导航），展示 goal status/title/description/progress/steps；按钮 pause/resume/complete/delete 与步骤点击切换（发送完整 steps），disabled/busy/错误/空态；不破坏现有四 tab 与 memory 编辑/删除。
- i18n 双语文案与 catalogue；测试覆盖 goals 列表/进度/步骤/状态按钮/删除/旧 snapshot goals 缺失/键盘导航；以及 proactive toggle（若未完成/回归）。`npm --prefix frontend test -- ...` + `npm --prefix frontend run build`。

**Steps:** 测试→实现→focused+build→提交 `[MUSE-GAP-GOALS-UI] ...`。

---

### Task 8: Generic 只读子代理有界并发 2（Rust）

**Commit ID:** `[MUSE-GAP-CONCURRENCY]`

**Files:**
- Modify: `src-tauri/src/superbot/mod.rs`
- Modify: `src-tauri/src/superbot/subagent.rs`
- Modify tests: `src-tauri/src/superbot/subagent_tests.rs`, `tests.rs`/`actions/dispatch_tests.rs`（更新旧“only one active”断言为上限 2 + 保留第 3 拒绝/浏览器单飞测试）
- Create focused test if needed: `src-tauri/src/superbot/concurrency_tests.rs`。

**Interfaces:**
- const `MAX_ACTIVE_SUBAGENT_TASKS: usize = 2` coordinator count status queued|running|awaiting_approval；`apply_action` 允许第 2 个，>=2 拒绝并安全 system 消息。
- `subagent::register_active` 允许不同 key 最多 2（`MAX_ACTIVE_DISPATCHES=2`），重复同 key 或第 3 个拒绝；`active_map` 按 key 独立 cancel，unregister 只删自身 key；`stop`/cancel 目标不误伤另一个；shutdown 仍清理全部相关 run。
- 浏览器单飞 guard、ADR 0010 native gate、凭据/control 路径不改；测试断言浏览器任务并发仍拒绝。
- 测试：两个 generic active 成功、第三拒绝、停止一个释放槽位另一个仍活、重复 key、取消/清理；coordinator FakeBackend 任务计数；既有 dispatch/browser 回归。

**Steps:** 写/改测试（先验证旧断言按新规格失败）→实现→focused `cargo test ... superbot::concurrency_tests superbot::basic`（实际模块）→全量 superbot tests→提交 `[MUSE-GAP-CONCURRENCY] ...`。

---

### Task 9: 最终回归与验收证据

**Commit ID:** `[MUSE-GAP-ACCEPT]`（由 coordinator 或专用验收 subagent 执行）

**Files:**
- Create: `docs/evidence/superbot-muse-gap/decision.md`（包含计划项 1–4 状态、精确命令/退出码、测试统计、真实模型/桌面结果、限制）
- 可新增 focused real-model ignored tests 或使用既有 `real_model_tests.rs` 模式；不改产品默认开关。
- 可能更新 `docs/superpowers/specs/2026-12-25-superbot-design.md`（如 Task 5 未更新完整）、`docs/superpowers/specs/2026-12-27-superbot-muse-gap-design.md`（如实现细化需同步）。

**验收：**
1. `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration cargo test --locked --offline --workspace` 全 pass（记录 passed/failed/ignored；`--locked --offline` 按实际）。
2. `npm --prefix frontend test` 全 pass；`npm --prefix frontend run build` 退出 0。
3. 真实模型 focused/ignored：使用本机 `http://127.0.0.1:3425/v1`，`magpie/auto/deepseek-v4.1-flash`，覆盖上下文压缩摘要真实响应、save_memory 真实模型结构化意图（如模型工具可调用）、主动回复真实模型输出（若可通过真实 Pi/Reasoner），或至少已有 real_model_tests 与新增 real model tests；结果记录 token/耗时/解析状态（不记录 prompt/补全/思考/凭据）。若某个真实模型用例因 endpoint/合并策略不可用，按项目规则标 BLOCKED 并说明，不能 mock 冒充。
4. 真实桌面验收（若 agent-desktop/授权可用）：按隔离 launch 流程验证 Goals tab、context bar/compact、memory edit/delete/promote、proactive toggle；截图窗口级合成夹具；若 TCC/环境不可用则记录 BLOCKED，不伪造截图。
5. 清理临时产物/进程；不触碰真实 app/`~/.pi`/`~/.anvil`；最终 git status 只剩提交后的干净树。
