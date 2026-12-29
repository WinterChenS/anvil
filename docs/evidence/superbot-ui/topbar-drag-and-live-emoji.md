# ANVI-TOP-EMOJI-01 — Anvi 顶栏拖动/可见标题 + 事件驱动实时 busy emoji（含流式 `replying` 💬）

日期：2026-12-29
工作树：`/Volumes/work/anvil-wt/anvi-topbar-emoji`，分支 `feature/anvi-topbar-emoji`，base `cea679e`（已包含 `BUSY-EMOJI-DYNAMIC-01`、`STREAMING-01`、`TURN-STEER-01` 与 `ANVI-FINAL`）。
提交：`[ANVI-TOP-EMOJI-01] Fix Anvi top bar drag and make busy emoji visibly live`（见最终回复 commit hash）。

## 用户反馈与根因

用户反馈两条：

1. 「超级bot上方空白总感觉很奇怪，并且没办法拖动窗口，普通对话窗口上面是可以拖动的」
2. 「emoji 是不是通过 sset 流式控制的？感觉 emoji 不怎么变。」

根因（代码）：

1. 顶栏：普通对话 `ChatPage.tsx` 的 `<header className="chat-header" data-tauri-drag-region="deep">` 有原生窗口拖动区并显示可见标题（`.chat-title`）；Anvi 的 `SuperbotPage.tsx` 里 `.sb-topbar` 没有 `data-tauri-drag-region`，唯一标题是 header **外**的 `<h1 className="sb-sr-only">Anvi</h1>`（视觉不可见），header 内只有右对齐的侧栏按钮，且 `.sb-topbar` 是 `justify-content: flex-end`。结果：52px 顶栏看上去整条空白，且没有拖动区；macOS 上顶栏虽 `z-index: 46` 压在 `.window-drag-strip`（`z-index: 45`）之上，自身却不能拖。
2. busy emoji 不活：host `Superbot::set_busy_operation` 只改 session-only `busy_operation` 并 `emit_changed()`，前端靠整份 snapshot 重读。`workspace.read` / `browser.open` 这类工具阶段可能只有约 20ms，而相邻模型调用约 12s，snapshot 回来时多半已回到 `thinking` 🤔；`anvil://superbot-stream` 只带回复文本，流式输出阶段 host 仍停留在 `thinking`，用户几乎只看得到 🤔，缺少流式 `replying` 阶段与事件级瞬时切换。

## 实现

### A. 顶栏：复用普通对话的拖动/标题模式

- `frontend/src/pages/superbot/SuperbotPage.tsx`
  - `<header className="sb-topbar" data-testid="superbot-topbar" data-tauri-drag-region="deep">`，与 `ChatPage` 的 `chat-header` 完全同一拖动模式；header 内的原生按钮（右侧 `superbot-sidebar-toggle`）保持可点击。
  - header 内左侧渲染可见 `<h1 className="sb-topbar-title">{t('page.superbot.title')}</h1>`（沿用既有 i18n 键，zh/en 都是 `Anvi`，无新增文案）；删除 header 外重复的 `.sb-sr-only` h1，保证整页只有一个 h1 且可见。
  - 右侧侧栏按钮位置/行为不变（`justify-content: space-between` 布局）。
  - 未改 `ChatPage.tsx` / `chat.css` / 路由标记 / `taskDebug`。
- `frontend/src/pages/superbot/superbot.css`
  - `.sb-topbar`：`justify-content: space-between`（原 `flex-end`）；保留 `position: relative; z-index: 46; height: 52px`，始终位于 `.window-drag-strip`（`z-index: 45`）之上；Linux `html[data-window-chrome="linux"] .sb-topbar` 的 `--window-top-inset` padding/高度规则保持不变；`max-width` 断点未改。
  - 新增 `.sb-topbar-title`，镜像 `.chat-title` 的排版语义令牌：`font-family: var(--font-display)`、`font-size: var(--text-md-plus)`、`font-weight: 560`、`line-height: 1.35`、`letter-spacing: -0.005em`、单行省略（`overflow: hidden; text-overflow: ellipsis; white-space: nowrap`）；无原始颜色。

### B. Busy emoji：本地瞬时事件 + 最小停留 + 流式 `replying`

1. Rust host
   - `src-tauri/src/superbot/mod.rs`
     - `Backend` trait 新增默认 no-op `fn emit_busy(&self, _operation: Option<&str>) {}`（旧测试替身/无事件宿主保持兼容）。
     - `BusyOperation` 新增 `Replying` → `"replying"`（共 13 类）；新增 `BusyOperation::from_name(&str)` 仅接受固定 13 个操作名，拒绝其它字符串。
     - `Superbot::set_busy_operation`：类别实际变化时先 `self.backend.emit_busy(operation.map(BusyOperation::as_str))`，再既有 `emit_changed()`；仍只在变化时发、仍为 session-only，不写 `state.json`/workspace events/audit/prompt/日志。
   - `src-tauri/src/superbot/host.rs`
     - 新增 `pub const SUPERBOT_BUSY_EVENT: &str = "anvil://superbot-busy";`（与 `anvil://superbot-stream` 同一本地 Tauri 事件族，不是网络 HTTP/SSE）。
     - `HostBackend::emit_busy` 通过纯函数 `busy_event_payload(operation)` 发出 `{"operation": "browser"}` 或 `{"operation": null}`：payload 只有 `operation` 一个键；只有 `BusyOperation::from_name` 认可的固定名才原样携带，其余降级为 `null`，不透传自由文本/URL/工具参数。
   - `src-tauri/src/superbot/agent_loop.rs`
     - `StreamSession` 新增 `replying: bool`；`delta()` 在第一个被接受的安全 reply delta（实际有新增文本且未超单次调用事件上限）时先 `set_busy_operation(Some(BusyOperation::Replying))`，再发 `anvil://superbot-stream` 事件；同一次模型调用后续 delta 不再重复设置（`replying` 标记 + setter 自身去重）。
     - 既有清除/工具/下一轮模型/最终 settle 语义不变：`tool_calls` 回合清草稿后由工具类别（browser/search/read…）接管，工具返回与下一次 `reason_call` 回到 `thinking`，turn 退出/停止/禁用/错误由 `BusyOperationGuard` 清理为 `None`。
     - `tool_calls` 空 reply / 非流式路径不产生 delta，因此不会进入 `replying`。

2. Frontend 订阅与严格解析（`frontend/src/pages/superbot/client.ts`）
   - 导出 `SUPERBOT_BUSY_EVENT = 'anvil://superbot-busy'`、`SuperbotBusyEvent = { operation: BusyOperation | null }`。
   - `parseSuperbotBusyEvent(raw)` 严格校验：必须是对象（非数组/字符串/null），必须有 `operation`，值只能是 `null` 或 `BUSY_OPERATIONS` 固定值；未知字段丢弃（只返回 `{ operation }`）；畸形 payload 返回 `null` 被忽略。
   - `subscribeSuperbotBusy(handler)`：非 Tauri 返回已 resolve 的 no-op unsubscribe；Tauri 用 `listenHost(SUPERBOT_BUSY_EVENT)` 订阅，只回调合法解析事件，卸载/退订调用 `unlisten`。
   - snapshot `busyOperation` 解析保持既有严格/向后兼容行为（缺失/`null` 容忍，非法值抛错）。

3. Frontend 可见切换逻辑
   - `frontend/src/pages/superbot/busyOperation.ts`：`BUSY_OPERATIONS` 追加 `replying`，`BUSY_OPERATION_EMOJI.replying = '💬'`（13 类、13 个唯一 emoji）；`busyOperation(snapshot, override?)` / `busyOperationEmoji(snapshot, override?)` 新增可选 live override（旧调用/旧测试兼容）；legacy live task 排名/关键词分类不变。
   - 新增 `frontend/src/pages/superbot/liveBusyOperation.ts`：纯状态机 + `useLiveBusyOperation(resetKey, snapshotOperation)` hook。
     - `BUSY_OPERATION_MIN_DWELL_MS = 450`；首个合法非空事件立即切换 🆕 操作；450ms 内到达的不同操作只记作最新 pending，到点后应用（中间被覆盖的 pending 不显示）；相同值重复事件不延长 dwell、不重复触发；`null` 事件清除 override 与定时器并回到 snapshot。
     - 事件 override 在 busy turn 内优先于 snapshot `busyOperation`；snapshot 追平（等于当前显示）时标记 mirrored、由 snapshot 接管同一值（保留 dwell 锚点，避免下一次快操作因立即 refetch 而丢帧）；snapshot 越过显示值/在 dwell 外变化时清除 override，交回 snapshot；pending dwell 不被 snapshot 取消。
     - `resetKey`（当前最新 user message 的 processing key；不 busy/已回复/禁用/读取失败时为 `null`）任意变化即清 override 与定时器：snapshot `busy=false`、assistant 回复落地、最新 user 消息/steering 换轮、disable、读取失败都会让下一轮从 snapshot 干净开始；页面卸载时退订并清定时器。
     - 仅 snapshot 更新的旧 host / 既有测试路径不经过 dwell：没有 busy 事件时 override 始终为 `null`，snapshot `busyOperation` 仍立即切换。
   - `frontend/src/pages/superbot/SuperbotPage.tsx`：在 `showThinking` / `thinkingTargetKey` 计算后调用 `useLiveBusyOperation(showThinking ? thinkingTargetKey : null, showThinking ? busyOperation(snapshot) : null)`，用 `busyOperationEmoji(snapshot, liveBusyOverride)` 计算 pill emoji；pill 外层 DOM 节点/`data-processing-key`/`data-phase` 与 follow-up leave/enter 替换逻辑不变，只更新内部 emoji。
   - pill 标记：`.sb-thinking-emoji` 容器保持静态；其内新增按 emoji 文本 keyed 的 `.sb-thinking-emoji-glyph`（`superbot.css` 新增 `sb-thinking-emoji-pop` 动画，只动 `opacity`/`transform`，时长 `var(--motion-base)`），`prefers-reduced-motion: reduce` 下 `animation: none`；pill 仍只有 emoji + 三个静态 CSS dots，不显示任何操作/进程文字。

## 测试与结果

### Rust

新增/更新（均为 fake/scripted backend + reasoner + 临时目录，无真实 GUI/Pi/站点/凭证/网络）：

- `src-tauri/src/superbot/host.rs`
  - `event_and_offset_helpers_are_stable` 增加 `SUPERBOT_BUSY_EVENT == "anvil://superbot-busy"`。
  - 新增 `busy_event_payload_is_value_only_and_rejects_unknown_names`：`null`/13 个固定名逐一 round-trip；payload 只有一个 `operation` 键；未知名（含 `browser.open:https://secret.test`）降级为 `null`。
- `src-tauri/src/superbot/agent_loop_tests.rs`
  - `LoopBackend` 实现 `emit_busy` 记录事件 payload；新增 `busy_events()` 与 `busy_event_operations()`（校验每个事件是对象、仅 `operation` 键、值为固定名或 `null`）。
  - `busy_operation_for_tool_maps_structural_names_and_query_argument`：固定名清单补 `Replying`，断言 `as_str() == "replying"`。
  - `busy_operation_switches_live_for_each_tool_and_clears_after_the_turn`：除既有 collapsed 操作序列 `None → thinking → browser → … → approval → thinking → tool → thinking → None` 外，断言瞬时事件序列与之同序有界（`busy_events.len() <= 60`）、payload 全部 value-only、`state.json` 不含 `busyOperation`/`busy_operation`/`anvil://superbot-busy`，workspace events 不含 busy 事件。
  - `stream_emits_safe_reply_deltas_and_clears_on_final_reply`：流事件观察到的操作改为 `replying` ×3；busy 事件 collapsed 恰为 `[thinking, replying, None]` 共 3 条（两个 delta 只触发一次 `replying`，最终 settle 清回 `None`）。
  - `stream_clears_before_tool_calls_and_resumes_on_final_model_call`：流事件观察到 `replying` ×4；busy 事件 collapsed 为 `[thinking, replying, browser, thinking, replying, None]`（工具阶段回到 browser，下一次模型调用首 delta 再回 replying，turn 结束清回 `None`）。

命令（target 目录在工作树外 `/Volumes/work` 下）：

```text
CARGO_TARGET_DIR=/Volumes/work/anvil-target-topbar-emoji RUSTUP_AUTO_INSTALL=0 \
  cargo test --locked --offline --workspace --no-fail-fast
```

结果：完整复跑 exit 0；37 个 test binary / suite 汇总 **1784 passed; 0 failed; 52 ignored**（`anvil` lib：980 passed / 0 failed / 24 ignored）。

说明：在全新 target 目录的第一次全量运行中，既有无关用例 `anvi::runtime_tests::tool_backend_stop_active_operators_keeps_page_and_allows_same_tab_restart`（`src-tauri/src/anvi/runtime_tests.rs:2211`，`stop_active_operators()` 期望 1 实得 0）在并行负载下超时失败一次；该用例单独复跑通过，随后全量复跑 1784/0/52 全绿。该用例只涉及 Anvi runtime 浏览器工具后端，不经过本次改动的 superbot busy 事件/前端；按既有 timing flake 记录，未修改/跳过该用例。

### Frontend

新增/更新（jsdom + fake timers；无真实 app/Pi/账号/站点）：

- `frontend/src/pages/superbot/__tests__/thinking.test.tsx`
  - host 操作清单补 `replying: '💬'`；CSS 测试补 `.sb-thinking-emoji-glyph`、`@keyframes sb-thinking-emoji-pop`、reduced-motion 条目与 keyframe 仅 opacity/transform 断言。
  - 新增 `live busy operation events` 6 个用例：
    1. 瞬时 busy 事件立即切换 emoji，450ms 最小停留内多次不同操作只保留最新 pending，到点应用；相同值重复事件不延长 dwell；pill DOM 节点不变。
    2. `null` 事件清除 override 与 pending 定时器，回退 snapshot；越过 dwell 不再有迟到切换。
    3. 新 user 消息/steering、assistant 回复落地、`busy=false` settle 均清 override + 定时器；下一轮从 snapshot 干净开始。
    4. 仅 snapshot 更新路径仍即时切换（不被 450ms 延迟）。
    5. 畸形 busy 事件（null/字符串/数组/数字/缺字段/未知操作/非字符串/带点工具名）全部忽略；合法事件额外字段被丢弃且不进入 pill 文本。
    6. 挂载订阅 `anvil://superbot-busy`，卸载退订。
- `frontend/src/pages/superbot/__tests__/liveBusyOperation.test.ts`（新文件）
  - 13 类操作各唯一 emoji + `replying` 💬；live override 优先于 snapshot/legacy；`parseSuperbotBusyEvent` 接受 13 类与 `null`、丢弃额外字段、拒绝 14 种畸形 payload；非 Tauri `subscribeSuperbotBusy` 返回 resolved no-op；纯 reducer 验证 dwell 时序、同值不延长、pending 取消、snapshot 追平接管（mirrored）、snapshot 越过清除。
- `frontend/src/pages/superbot/__tests__/superbot.test.tsx`
  - 更新原 chat-first redesign：topbar 有 `data-tauri-drag-region="deep"`、可见 h1 `Anvi` class `sb-topbar-title`（非 `sb-sr-only`）、全页仅 1 个 h1、topbar 内无 `.sb-sr-only`；CSS 断言 `justify-content: space-between`、`z-index: 46`、`.sb-topbar-title` 字体/省略、Linux inset。
  - 新增 `topbar drag and visible title` 2 个用例：header 语义 + deep 拖动属性 + 可见标题在首位 + 点击 topbar 内 sidebar toggle 仍可打开侧栏；CSS 回归（header `position: relative; z-index: 46; height: 52px`，高于 `shell.css` `.window-drag-strip` 的 `z-index: 45`，与 `.chat-header` macOS `z-index: 46` 对齐，`.sb-topbar-title` 文案令牌）。
- `frontend/src/pages/superbot/__tests__/streaming.test.tsx`
  - 新增 `streaming replying busy emoji`：busy `replying` 事件 → pill 立即 💬；流式 draft 与 💬 同屏出现且 pill 节点不变；流 clear + `browser` 事件后先保持 💬 满 dwell 再切 🌐；`null` 事件回退 snapshot 🤔。

命令：

```text
npm --prefix frontend test -- --run
npm --prefix frontend run build
```

结果：

- 前端全量：**153 test files passed (153)；1477 tests passed (1477)**；`0 failed`。
- `npm --prefix frontend run build`：exit 0（`tsc -b && vite build` 成功，458 modules transformed；仅既有 >500kB chunk size warning）。
- `git diff --check`：clean（exit 0）。

## 限制与后续

- 本工作树**未**启动真实桌面 app、未触碰真实 `/Applications/Anvil.app`、真实运行中 PID、`~/.anvil`、`~/.pi`、外部 Pi、真实账号/连接器/站点，也未构建 App/DMG；真实桌面验收（拖动窗口、可见标题、流式/浏览器/工具阶段 emoji 过渡）与 DMG 重建由 coordinator 在 cherry-pick 到 `integration/pi-superbot-candidate` 后执行。
- 450ms 最小停留与 emoji pop 动画只在 jsdom/fake timers/CSS 断言层面验证；真实 macOS/Linux/Windows 的拖动手感、标题排版与平台 inset 需实机确认（CSS 与 `chat-header` 同构、z-index 已高于 drag strip）。
- `replying` 仅由真实安全 reply delta 触发；`tool_calls` 空 reply 与非流式路径不会显示 💬；busy 事件为本地 Tauri 瞬时事件（非网络/SSe），不持久化、不审计。
- 未 merge / push / tag；未改普通 Agent 页面/浏览器/策略/凭证/提示词；无新增前端依赖；未跑全仓 `cargo fmt`（仅保持既有风格，格式化检查仅针对新增片段人工对齐）。
