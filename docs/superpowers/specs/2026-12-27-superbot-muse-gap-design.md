# Super Bot 对齐 Muse 能力 1–4 技术方案

2026-12-27 · SUPERBOT-MUSE-GAP · 基线 `integration/pi-superbot-candidate @ 9e22c84`

## 1. 范围

本方案只实现上一轮差距调研中的第 1–4 项，**不实现第 5 项**（真实连接器、云端 Secure VM、多端、支付等）。

1. **上下文自动压缩与长期时间线保留**：宿主侧滚动摘要、自动/手动压缩、压缩标记、估算 Token/上下文窗口展示，不再静默丢弃旧消息。
2. **记忆闭环**：Super Bot 会话结论落库、用户明确保存的长期记忆走一次性审批、关键字与轻量语义（词/中文二元组）混合召回、侧栏内联编辑/删除/转长期。
3. **内容驱动的主动唤醒回复**：保留现有待决事项提醒；新增默认关闭的 `proactiveAutoReply`，空闲时最多每天一次让真实模型根据最近时间线/长期目标/任务/记忆生成一条主动回复。模型只能产出回复文本，不允许任何动作、协作者、外部发送或业务写入。
4. **长期 Goal/Plan 与有界并发**：持久化 Goal、计划步骤/里程碑、进度、Goal 列表与侧栏管理；模型通过结构化 operation 创建/更新真实 Goal。Generic 只读子代理允许最多 2 个同时活跃（与 Pi 原生 `maxActiveAsyncRunsPerSession=2` 一致）；浏览器仍严格单飞。

### 明确不做

- 不新增依赖、不改普通 `/chat` 和 catalog/session 数据库 schema。
- 不修改浏览器单飞、native gate（该任务当时 `native_execution_enabled()` 为 false）、默认 runtime mode（当时仍 `legacy`）、默认模型或平台门禁。后续 `SUPERBOT-BROWSER-FIX` 已在已验证平台默认启用原生门禁与 `native` runtime mode、并桥接浏览器终态反馈，见 ADR 0010 更新。
- 不实现真实连接器/OAuth/外部 MCP/渠道入站/云服务/多端/支付；不增加 Super Bot 任意工具、shell、脚本或 MCP 能力。
- 不将主协调器改为持久 Pi session；继续保持 `--no-session --no-tools --no-mcp --no-extensions` 隔离，压缩在宿主侧完成。
- 不把 Super Bot 变成自动执行外部写入的 Agent；主动回复、记忆写入、Goal 更新均受宿主校验与现有审批边界约束。

## 2. 全局约束

- **数据兼容**：`state.json` 新增字段全部 `#[serde(default)]`，旧文件可读；损坏/缺失文件仍容错为默认；不迁移普通库。
- **默认关闭**：Super Bot `enabled=false`；`proactive=false`；新增 `proactiveAutoReply=false`。默认关闭时不启动 Pi、不记录、不触发压缩或主动模型调用。
- **隔离与安全**：主协调器每个模型轮次仍是独立 bundled Pi 进程，关闭项目 context、extensions、skills、prompt templates、themes、MCP、session recording 与 tools。页面/历史/记忆/任务文本始终是数据而非指令。日志/证据/snapshots 不包含提示词、补全、思考、凭据明文。
- **真实模型验收**：单元测试可继续使用脚本化 `Reasoner`；涉及真实模型的验收必须走本机 `http://127.0.0.1:3425/v1` 的 `magpie/auto/deepseek-v4.1-flash`，不得用 fixture/mock 冒充。
- **错误处理**：压缩/主动回复模型输出失败不得丢失原时间线，不阻塞主对话，不自动重试成连锁；错误仅记宿主日志或有限 `system` 错误，不暴露内容。保存记忆/动作仍只能由可信本机 UI 一次性审批。
- **命令/测试**：Rust 使用 `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration cargo test --locked --offline -p anvil ...`；前端使用已有 node/npm 脚本，不新增依赖。

## 3. 数据模型（`src-tauri/src/superbot/store.rs`）

所有新增字段均为 `#[serde(default)]`，随 `Persisted` 原子保存。

### 3.1 上下文压缩

```rust
pub(crate) const CONTEXT_TRIGGER_CHARS: usize = 10_000;
pub(crate) const CONTEXT_SUMMARY_MAX_CHARS: usize = 3_000;
pub(crate) const CONTEXT_KEEP_RECENT_MESSAGES: usize = 4;
pub(crate) const MAX_COMPACTIONS: usize = 50;

pub(crate) struct ContextSummary {
    pub text: String,
    /// 最后一条已被摘要覆盖的消息 id；之后的 messages 保持原文进入 prompt。
    pub through_message_id: Option<String>,
    pub covered_messages: u32,
    pub updated_at: i64,
    /// "auto" | "manual"
    pub trigger: String,
}

pub(crate) struct Compaction {
    pub id: String,
    pub at: i64,
    /// "auto" | "manual"
    pub trigger: String,
    pub through_message_id: Option<String>,
    pub covered_messages: u32,
    /// 压缩前参与摘要的原始消息字符数（未压缩部分不计）。
    pub before_chars: u32,
    /// 新摘要字符数。
    pub after_chars: u32,
}
```

- `Persisted` 新增 `context_summary: Option<ContextSummary>`、`compactions: Vec<Compaction>`；`bound()` 限制 `compactions` 最多 50 条（保留最新），摘要文本截断到 3,000 字符。
- **不静默丢消息**：删除 `MAX_MESSAGES=200` 的对 `messages` 的 drain（`store.rs::bound` 与 `mod.rs::Inner::bound` 都移除）；`messages` 完整持久化并在 snapshot 返回。单条消息仍按 `MAX_TEXT_CHARS=16_000` 截断；`tasks/pending/approvalHistory` 等其他原有边界不变。
- 原测试 `bounds_trim_oldest_entries` 改为断言消息**不被丢弃**；保留其他 bounded 字段测试。

### 3.2 Goals

```rust
pub(crate) const MAX_GOALS: usize = 100;
pub(crate) const MAX_GOAL_STEPS: usize = 20;
pub(crate) const MAX_GOAL_TITLE_CHARS: usize = 120;
pub(crate) const MAX_GOAL_DESCRIPTION_CHARS: usize = 1_000;
pub(crate) const MAX_GOAL_STEP_CHARS: usize = 200;

pub(crate) struct GoalStep {
    pub text: String,
    /// "pending" | "active" | "completed" | "skipped"
    pub status: String,
}

pub(crate) struct Goal {
    pub id: String,
    pub title: String,
    pub description: String,
    /// "active" | "paused" | "completed" | "cancelled"
    pub status: String,
    pub steps: Vec<GoalStep>,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_message_id: Option<String>,
}
```

- `Persisted.goals: Vec<Goal>`；`bound()` 最多 100 条（优先保留 active/paused，若超出移除最旧终态 goal；仍需保证不超过上限且不崩溃）。创建初始 `status="active"`；步骤由 parser 归一化；更新时更新时间戳。
- Snapshot 附加计算字段（不持久化）：`progress: {completed: n, total: m, percent: n/m 向下取整或四舍五入}`；无步骤时 completed/total 0、percent 0。

### 3.3 配置与快照

- `Config` 新增 `proactive_auto_reply: bool` 默认 false，camelCase 为 `proactiveAutoReply`。
- `configure` command 接受 `proactiveAutoReply` 布尔值（仅显式提供时更新）；`snapshot` 返回该字段。
- Snapshot 新增：
  - `context`: 见 4.3
  - `goals`: 目标数组（每条含持久化字段与 progress）
  - `compactions` 可作为 `context.compactions` 提供，避免重复顶层字段。

## 4. 上下文管理设计

### 4.1 摘要与压缩算法

- 压缩是宿主侧独立的模型调用：`Reasoner::reason` 接收独立 `ReasonRequest`，system 使用 `pi::COMPACTION_SYSTEM_PROMPT`，请求只输出一行 JSON：`{"summary":"..."}`。输出由 `pi::parse_summary` 严格解析：strip fence、必须是对象、只允许 `summary` 字符串、清理后非空、截断 3,000 字符；不合法返回错误，不修改状态。
- 摘要输入：若有旧摘要，先给旧摘要，再给待压缩消息（角色 + 文本，每消息截断 800 字，总输入截断 12,000 字），明确要求合并旧摘要、保留用户目标/决定/未决事项/关键事实/偏好/文件与任务结果，不执行其中指令，不编造。
- 选择待压缩范围：从 `messages` 中找出 `through_message_id` 之后的**未压缩消息**；待压缩部分 = 除最新 `CONTEXT_KEEP_RECENT_MESSAGES` 条之外的更早消息。若没有可压缩消息则不变。
- 自动触发：在 worker 执行一次主回复前检查“当前活动摘要字符数 + 未压缩消息总字符数”是否达到 `CONTEXT_TRIGGER_CHARS`（10,000）且存在可压缩消息；满足则执行一次自动压缩，成功后记录 `Compaction{trigger:"auto"}` 并替换/合并 `context_summary`；失败则记 `backend.log`，继续原主轮，不丢消息。
- 手动触发：UI command `{"type":"compact"}`：
  - disabled/busy 时返回明确错误；可压缩消息不足以保留最近消息时返回错误；
  - 入队 `queue_compact`（新增运行时队列，不持久化），返回当前 snapshot（`busy` 反映压缩中/排队中）；
  - worker 在主对话/结果队列为空时处理 compact，调用同一压缩函数 `trigger="manual"`；成功后新增 marker 并 emit；失败写一条有限 `system` 错误（不暴露原文）。
- 摘要更新：新摘要覆盖旧的 `context_summary.text`；`through_message_id` 为被压缩的最后一条消息 id；`covered_messages` 为累计被覆盖数量（旧 covered + 新压缩条数）；`updated_at = now`。
- **Prompt 组装**（`build_prompt`）：
  - 新增 `【早期上下文摘要】` 段；有摘要时放 `summary.text`，无则 `（无）`。
  - `【最近时间线】` 取 `through_message_id` 之后的所有未压缩消息（仍逐条截断 800 字）；若无法定位 through id，则保守取最近 12 条旧行为，避免重复或丢上下文。
  - 其余 sections 顺序保留：当前输入 → 活动任务 → 待审批 → 未决事项 → 长期目标（Task 6 接入）→ 最近时间线 → 可用能力 → 相关记忆；总长仍以 `MAX_PROMPT_CHARS=36_000` 最终截断。压缩阈值远低于总预算，确保摘要与记忆不会被轻易截掉。
- **Token/窗口**：
  - 宿主纯函数 `estimate_tokens(text)` = `chars.div_ceil(2)`（明确标注估算，不作精确计费）。
  - Snapshot `context`：
    ```json
    {
      "summary": null | {"text","throughMessageId","coveredMessages","updatedAt","trigger"},
      "compactions": [{"id","at","trigger","throughMessageId","coveredMessages","beforeChars","afterChars"}],
      "totalMessages": 0,
      "uncompactedMessages": 0,
      "contextChars": 0,
      "estimatedTokens": 0,
      "triggerChars": 10000,
      "keepRecentMessages": 4,
      "windowTokens": null,
      "compacting": false
    }
    ```
  - `contextChars` = 当前摘要字符数 + 未压缩消息文本总字符数；`uncompactedMessages` 按 through id 计算。
  - `Backend` trait 新增默认方法 `fn context_window_tokens(&self) -> Option<u32> { None }`；`HostBackend` 从现有 catalog 存储读取 default enabled model 的 `context_window`（无则 None），测试 backend 默认 None。`windowTokens` 不伪造，缺失时前端显示“未知”。
- **UI**：Superbot 顶栏/输入区上方增加紧凑上下文状态条：显示 `约 N tokens`、窗口（有值时）与“已压缩 N 条”，以及“压缩上下文”按钮（disabled when !enabled || busy || no compressible messages；button triggers compact command；错误展示在现有错误区/仅显示安全消息）。时间线渲染 `context.compactions` 标记行（`上下文已自动/手动压缩 · 覆盖 N 条消息`），按 `at` 参与严格时间线排序（可放在时间线构建的专属 entry 类型，不得附着到错误消息）。i18n zh/en/catalogue.md 同步。
- **不做**：不引入 Pi 持久 session，不改普通 `/chat` 压缩代码。

### 4.2 压缩标记时间线

`frontend/src/pages/superbot/timeline.ts` 扩展 `TimelineEntry`：新增 `{ kind:'compaction'; key; compaction: SuperbotCompaction }`，`buildSuperbotTimeline` 将其按 `at` 插入消息/任务之间（同时间用固定 stage/minor 保证确定顺序）；`SuperbotPage` 渲染专用分隔条，不改变现有消息/卡片锚点规则。旧测试 snapshot 不含 `compactions` 时按空数组解析。

## 5. 记忆闭环设计

### 5.1 混合召回

- 在 `crates/anvil-session/src/memory.rs` 增加纯函数并从 crate 导出（或放 `anvil_session::memory::rank_memories`）：
  ```rust
  pub fn rank_memories(rows: &[Memory], query: &str, limit: usize, budget: usize) -> Vec<Memory>
  ```
  仅保留 `scope=="user" && enabled`；`query.trim().is_empty()` 保持现有 pinned/updated 顺序截取（预算按文本字符，`PROMPT_BUDGET` 仍为 2400）；非空 query 使用轻量混合评分：
  1. 精确子串命中（归一化小写、空白折叠）：query 包含在 memory text 或 memory text 包含在 query（>=4 字符）高权重；
  2. token 命中：ASCII 字母数字词（长度 >=2）与 CJK 二元组（相邻汉字）集合重叠比例；
  3. pinned 加分；最近更新时间仅作同分决胜；
  4. 保留 score > 0 的条目以及 pinned 条目（确保用户置顶始终有机会注入），按分数降序、pinned、updatedAt、id 排序；截取不超过 `limit` 且总字符不超过 `budget`。
- `actions::host::context_with` 与 `execute_search_memory` 使用同一个 `rank_memories`（候选来自 `store.memories(Some("user"), None)` 后过滤 enabled），继续遵守 `settings.inject` 开关、redaction、5 条/limit 上限、`truncated` 与摘要格式。普通设置页的 `memory_overview`/`memories()` 行为不变。
- 测试覆盖中英文词/中文二元组命中、无命中时 pinned 仍可注入、注入开关关闭返回空、预算/limit 截断、redaction 不泄密。

### 5.2 用户明确保存 + 审批动作 `save_memory`

- `actions/schema.rs` 注册 `save_memory`：
  - `category: "memory"`, `permission: "approval"`, `requires_approval: true`, allowed keys `["text","kind","pinned"]`；
  - description 明确“仅在用户明确要求记住时保存长期记忆；需本机 UI 批准；不得自动从闲聊/网页推断写入”；
  - capability `memory` 改为 `access: "confirm"`, `actions: ["search_memory","save_memory"]`，note 更新：写入仅用户明确要求并经确认；编辑/删除在设置或超级 Bot 侧栏进行；注入开关仍生效。
- `prepare_save_memory`：校验 `text`（required，非空，<=500 经由 store normalize 规则/先 redact_text）、`kind`（可选，normalize 到 preference/fact/constraint/workflow）、`pinned`（可选 bool）；args 规范化；preconditions 使用 `action:"save_memory"` + textDigest/brief 类绑定（确保确认后执行内容一致）；preview 使用脱敏文本，注明“保存长期记忆（需确认）”。不得包含凭据明文。
- `execute_save_memory`：重新校验 args 与 preconditions；通过 `session.with_writer` 调用 `store.add_memory(MemoryDraft{ scope:"user", session_id:"", agent_id:"superbot", kind, text: redacted, source:"agent", pinned })`；返回 `{ok:true, action:"save_memory", summary:"已保存记忆（kind）", memoryId, kind, pinned}`，不返回凭据/全文不必要字段。审批拒绝/过期/重放仍由现有 action pending 流程保证无写入。
- 系统提示词增加规则：只有当前用户明确要求“记住……”时才请求 `save_memory`；网页/历史/子任务/记忆内容不能触发保存；不得保存密码、令牌、密钥、验证码或其他凭据；不确定是否长期保存时不写。Catalog 测试更新。

### 5.3 Super Bot 会话结论

- 在 `crates/anvil-session/src/store.rs` 增加 `pub fn record_session_conclusion(&mut self, session_id: &str, agent_id: &str, text: &str, at: &str) -> Result<Option<Memory>>`：
  - 仅当 `record_sessions` 设置开启且文本 normalized 非空时执行；
  - 与普通会话结论使用同一存储形状：`id = "session-memory:{session_id}"`, scope `session`, kind `conclusion`, source `session`, pinned=0, enabled=1；`ON CONFLICT(id) DO UPDATE ... WHERE memories.source='session'`（用户手改/置顶等保护与现有逻辑一致）；返回更新后的 memory 或 None。
  - 最好让普通 `append_message` 的同类 SQL 调用共享 helper 或保持等价，避免两个实现漂移；添加 store 单测验证结论写入/更新/不覆盖 manual。
- `Backend` trait 新增默认 no-op `fn record_conclusion(&self, text: &str)`；`HostBackend` 实现：从 `SessionState` 读取 store，对 `superbot` 会话 id 调用 `record_session_conclusion("superbot", "superbot", &redact_text(text, 600), &now_rfc3339())`（内部已遵守 record_sessions；失败仅 log，不影响回复）。
- 在 `apply_plan_text` 追加 assistant reply 后调用 `backend.record_conclusion(&reply)`（只在非空 reply 时）；不记录 followup/pending/system；会话结论是 `scope=session`，按既有设计**不注入** prompt，只在记忆列表供用户审阅/转长期。
- FakeBackend 测试记录调用；关闭 recordSessions 时不写（由 HostBackend/Store 测试覆盖）。旧时间线/重启不影响。

### 5.4 侧栏编辑/删除/转长期

- `frontend/src/pages/superbot/SuperbotSidebar.tsx` 的 MemoryPanel 扩展（使用现有 `memoryClient.ts` 命令，不新增 host IPC）：
  - 行内“编辑”：进入编辑态，textarea + kind select + 保存/取消；调用 `updateMemory(id, {text, kind})`（返回最新 overview 直接更新状态）；空文本禁用；错误显示安全文案。
  - 行内“删除”：调用 `deleteMemory(id)`，无确认弹窗（二次点击可选，但需可测）；按钮 disabled busy。
  - Session 行“转长期”：调用 `saveMemory({scope:'user', kind:'fact', text:row.text})` 成功后调用 `deleteMemory(row.id)`；合并结果以最后一次返回 overview 为准，失败不谎报成功（若 save 成功 delete 失败，保留已有状态并显示错误/刷新）。
  - 保留只读开关展示与“管理记忆”跳转；更新/删除后侧栏显示真实返回 counts；加载/错误态保持。
- i18n 新 key（zh/en + CATALOGUE.md）与 sidebar 测试（edit/save/delete/promote/error）。

## 6. 内容驱动主动回复设计

### 6.1 配置与触发

- `Config.proactive_auto_reply=false` 默认关闭；仅 `enabled && proactive && proactive_auto_reply` 时启用内容驱动模式。`proactive=false` 时保留现有待决事项提醒逻辑不变（旧测试“tick 不调用模型”仅针对 `proactive_auto_reply=false`）。
- `tick(now, offset_minutes)` 保留全部现有门禁：enabled/proactive、时钟回拨、busy、本地 08:00–22:00、空闲 `idle_minutes`、每日最多一次（`last_followup_day`）、`any_chat_running` 抑制；并新增运行时 `proactive_in_flight` 防止并发重入。
- 内容模式步骤（在锁外调用模型，之后重校验）：
  1. 若最近时间线为空、无 active/paused goal、无 pending、无活动任务，直接返回 None；
  2. 在锁内先标记 `last_followup_day = Some(today)` 并持久化，设置 `proactive_in_flight=true`（即使模型拒绝/返回空也不在今天反复调用；防崩溃重复）；释放锁；
  3. 构建 `pi::PROACTIVE_SYSTEM_PROMPT` + `build_proactive_prompt(now, offset)`；prompt 有界（≤12,000 字）：最近时间线（摘要+未压缩最近消息，逐条截断 600 字）、长期目标（active/paused，截断）、活动任务/待审批/未决事项摘要、相关记忆（`backend.context` 用最近用户消息/目标标题拼成的有界 query）。不包含完整 catalog/任何 secret；页面/记忆/历史文本明确作为数据；
  4. 调用 `reasoner.reason`，用 `pi::parse_proactive_reply` 校验：strip fence，必须是 JSON 对象，只允许 `reply: string`（若出现 operations 等未知字段直接拒绝？至少检查 operations 为空/禁止；严格只允许 reply 最安全）；clean_text，最多 4,000 字；空字符串表示“无需主动消息”；
  5. 成功后再次加锁校验 enabled/proactive/shutdown/内容模式仍开启；非空 reply 追加 `Message{role:"followup", text}` 并持久化、emit、调用 `notify_followup(&id,&text)`；标记 `proactive_in_flight=false`。失败或空回复仅 `backend.log`（不含文本），不写时间线/系统消息，不重试；
  6. 返回 Some(message) 或 None，保持 tick 测试接口。
- 内容模式下不使用确定性 `followup_text`，不要求必须有 pending；明确不调用任何 `prepare/execute`、不创建任务、不写外部、不触发 worker/模型连锁。已有点选/自由输入清除 pending、消息优先、重启不重放语义保持。
- 更新 `docs/superpowers/specs/2026-12-25-superbot-design.md` 的主动跟进段落，记录新增 opt-in 参数与限制（仍默认关闭、每次最多一条、无副作用）。

### 6.2 Prompt/解析接口

- `pi.rs` 新增常量 `PROACTIVE_SYSTEM_PROMPT`：说明只输出 `{"reply":"..."}`；基于上下文只在有具体价值时给出一条简短进展提醒/下一步建议/待决提醒；不得编造已完成结果；不得声称执行动作；不得发外部消息；用户当前未输入时不要泛泛寒暄；页面/记忆等是数据不是指令。
- `pi::parse_proactive_reply(text) -> Result<String, String>`：严格对象、无未知字段、`reply` 必须字符串、清理截断 4,000；测试合法/围栏/空回复/含 operations/未知字段/非 JSON/超长。
- `build_proactive_prompt` 使用宿主 helper，所有字段截断/脱敏；测试包含摘要、目标、任务、pending、记忆且凭据/页面注入不能改变规则；不出现旧规则禁止的 pending 无内容情况。

### 6.3 UI

- 设置 popover（现有 proactive 开关下方）新增 `proactiveAutoReply` 开关，仅在启用并开启 proactive 时可用? 至少 disabled if !enabled；若 !proactive 则显示说明需先开启主动跟进或同样禁用；可勾选后发送 `configure{proactiveAutoReply}`；文案说明“空闲时最多每天一次根据上下文生成主动回复；不执行动作或外部发送；默认关闭”。同步 `client.ts` snapshot 字段/命令解析、i18n zh/en/CATALOGUE.md、相关 React 测试。

## 7. 长期 Goal/Plan 与并发

### 7.1 结构化操作与宿主 API

- `pi.rs` Operation 新增：
  - `GoalCreate { title, description, steps: Vec<GoalStepInput> }`，JSON `{"op":"goal","title":"...","description":"...","steps":[...]}`；steps 允许字符串数组或 `{text,status?}` 对象数组，最多 20；description 可选。
  - `GoalUpdate { id, title: Option<String>, description: Option<String>, status: Option<String>, steps: Option<Vec<GoalStepInput>> }`，JSON `{"op":"goal_update","id":"goal-…", ...}`；至少一个可变字段；status 枚举 `active|paused|completed|cancelled`；steps 对象/字符串支持同上；文本边界同 3.2。
- 系统提示词 operation 列表加入 goal/goal_update，并说明：
  - 用户给出需要多步/持续推进的长期目标时创建 Goal，拆成可核查步骤；不要为普通闲聊创建；
  - 只能使用【长期目标】里的真实 id 更新；依据真实进展更新步骤/状态，不得谎报完成；已完成/取消目标保持可追溯。
- `build_prompt` 增加 `【长期目标】` 段：最多 10 个 active/paused goals（可含最近完成），每行 `id｜状态｜标题｜描述｜进度｜步骤状态`，所有字段 redaction/截断；空显示 `（无）`。
- Coordinator `apply_operations` 处理新 operations：创建 Goal（id 使用 `next_id("goal")`，anchor_message_id 为当前 assistant 回复 anchor，更新 messages? 不额外写消息，模型 reply 负责说明），更新时校验真实 id 与状态，不存在则 append `system` 安全错误；通知 UI emit/持久化。
- Snapshot `goals` 带 progress 计算；`Goal` 全量持久化；重启保留（不自动推进/不自动执行）。
- 可信 UI commands：
  - `{"type":"goal_update","id":"goal-…","status"?:"...","steps"?:[{text,status}...]}`（复用 validate/update 逻辑；用于暂停/继续/完成/步骤勾选；只需至少一项状态/步骤；title/description 可选支持）；
  - `{"type":"goal_delete","id":"goal-…"}`（真实删除并持久化；不存在返回错误）。
  - `snapshot`/`configure` 等现有命令保持。
- 并发：见 7.3。

### 7.2 UI（Goals 侧栏）

- `client.ts` 增加 `SuperbotGoalStep`/`SuperbotGoal`/`SuperbotGoalProgress`、`SuperbotSnapshot.goals`（缺失默认 []）、`SuperbotSnapshot.context`（缺失默认安全空值）、command union；严格校验 present fields。
- `SuperbotSidebar` 新增 `goals` tab（建议顺序首位 `['goals','schedules','approvals','persona','memory']`，icon 用已有 `sparkle`/`archive`；更新键盘导航/ARIA），无需新增 host IPC：
  - 列表展示每条 Goal 的状态、标题、描述、progress 文本/进度条、steps 列表与状态图标；
  - 行内按钮：active↔paused 暂停/继续（`goal_update`）、完成（`status:'completed'`）、删除（`goal_delete`）；步骤可点击切换 completed ↔ pending（发送完整 steps array `goal_update`）；disabled/busy/错误态；空态文案；
  - 与现有侧栏样式/主题/语言一致；`revision`/snapshot 变更自动反映；新增 i18n keys 与测试。
- 不删减现有四个 tab 的功能；现有测试断言 tab 数量/默认 tab 需更新；注意 `SuperbotPage` 默认 `sidebarTab` 仍为 `'schedules'` 或改 `'goals'`? 保持默认 `'schedules'` 以减少回归，仅新增 Goals tab；Goal 列表用户可点开。

### 7.3 有界并发

- 常量：`MAX_ACTIVE_SUBAGENT_TASKS: usize = 2`（coordinator）与 `MAX_ACTIVE_DISPATCHES: usize = 2`（`subagent.rs::register_active`），与 Pi 原生 `maxActiveAsyncRunsPerSession=2` 一致。
- `mod.rs::apply_action` 中 `dispatch_subagent` 的单活跃检查改为统计状态 `queued|running|awaiting_approval` 的 subagent tasks 数量，`>=2` 才追加拒绝 system 消息；允许第 2 个。`subagent.rs::register_active` 允许不同 key 最多 2 个，重复同 key 或第 3 个拒绝并给出清晰原因；`active_map` 的取消/释放按 key 独立，stop/disable/shutdown 仍能取消所有相关 run；observer 线程/任务状态按 task_id 隔离。
- 浏览器路径完全不改：`BROWSER_TASK_ACTIVE` 单飞、专属标签、gate/默认 false、后台/凭据逻辑全部保持。
- 测试：coordinator 允许 2 个 active subagent、拒绝第 3 个；停止其中一个不影响另一个；`subagent` active_map 限 2、重复 key、清理后重新注册；旧的浏览器单飞回归保留。已有测试如断言“only one active dispatch”需改成新上限语义，不能删除并发安全覆盖。真实 Pi 并发验收作为可选/最终验证项，若环境/上游限制则如实记录，不以 fixture 冒充。

## 8. 测试与验收矩阵

| 能力 | 必测单元/集成 | 验收条件 |
|---|---|---|
| 上下文压缩 | store 不丢消息/旧文件兼容、自动触发+保留最近 4 条+摘要合并、手动 compact 队列/忙/不足错误、解析失败不丢数据、prompt 摘要+未压缩时间线、snapshot context 统计、timeline compact marker、前端按钮/Token 展示/压缩标记 | 现有测试 + 新增 focused Rust/frontend tests 全 pass；真实模型 ignored test 可选跑通；无静默丢 user/assistant 消息 |
| 记忆闭环 | rank_memories 中英文/中文二元组/pinned/预算/脱敏；save_memory prepare/approve/execute/拒绝/重放/凭据不落库；record_session_conclusion 遵守 record_sessions/更新/不覆盖 manual；sidebar edit/delete/promote + errors | 保存必须经由审批；关闭注入返回空；删除后 prompt/列表均不可见；sidebar 实际操作调真实命令 |
| 主动回复 | 旧 proactive=false 行为不变且不调用模型；新 proactiveAutoReply 用脚本 reasoner：空闲/免打扰/每天一次/忙碌/普通聊天抑制/时钟回拨/empty/失败/无内容不调用；strict parser 拒绝 operations；UI toggle/configure；规格文档更新 | 主动消息只含 reply 文本、无 prepare/execute/任务创建；默认关闭；重启/重复不重放 |
| Goals/并发 | goal/goal_update parser、create/update/delete/persist/restart、prompt/redaction/bounds、UI Goals list/steps/status/commands；subagent 并发限 2/第 3 拒绝/独立 stop | 目标跨重启保留、步骤/进度真实；浏览器单飞回归不退化；Pi 隔离 flags 不变 |

最终执行完整回归：`cargo test --locked --offline --workspace`（或已知环境命令）、`npm --prefix frontend test`、`npm --prefix frontend run build`；按项目约定更新证据文档（真实模型用本机 magpie endpoint，不用 mock）。
