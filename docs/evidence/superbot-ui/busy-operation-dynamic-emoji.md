# BUSY-EMOJI-DYNAMIC-01 — Anvi 处理中 emoji 按当前操作类型动态切换

日期：2026-12-29
工作树：`/Volumes/work/anvil-wt/busy-emoji-dynamic`，分支 `feature/busy-emoji-dynamic`，base `a032105`（已包含 `MODEL-DSML-01`）。
提交：`[BUSY-EMOJI-DYNAMIC-01] Switch Anvi busy emoji by the active operation type`（见最终回复 commit hash）。

## 用户反馈与根因

用户：**“我发现emoji表情永远都是只有一个，我希望如果思考就用🤔；调用工具就用工具图标，搜索使用搜索的；操作浏览器使用浏览器图标；其他的也要，不能一直一个，应该动态根据操作类型不一样切换的”**

根因（代码）：
- 前端 `frontend/src/pages/superbot/busyOperation.ts` 的 `busyOperationEmoji(snapshot)` 只从 `snapshot.tasks` 的 live tasks 排名分类；没有 live task 时固定返回 `thinking` 🤔。
- 新架构的主 Agent 循环（`src-tauri/src/superbot/agent_loop.rs`）直接执行 `browser.open/observe/text/html/act/close`、`workspace.*`、`plan.*`、`task.*`、`memory.search`、`agent.*`、`schedule.*`、`ask_user` 等工具，**不再为每次模型调用/直接工具调用创建 legacy live Task 记录**。只有旧 action/browser/subagent 任务才会进 `snapshot.tasks`，所以新架构下 `snapshot.tasks` 基本为空/无 live task → emoji 永远是 🤔。
- `busyOperation.ts` 本身已有完整 12 类 emoji 映射和 legacy task 关键词分类，缺的是 host 把当前直接工具/推理操作类型作为动态字段提供给 snapshot。

## 目标行为

1. Host 在 session-only 运行态记录当前主 Agent 操作类别（不写 `state.json`），snapshot 输出可选 `busyOperation` 字段（值限定 12 类）；类别变化才 `emit_changed()`，无变化不刷。
2. 模型调用（首轮/工具结果回填后/steering 重问/格式重试）→ `thinking` 🤔；每个 tool_call 执行前按工具名结构 + 非空 `query` 参数切换类别；工具返回后、下一模型调用/下一工具前回到 `thinking`；等待 trusted-UI 审批卡期间显示 `approval` ⏳，审批通过恢复该工具自身类别；turn 结束/停止/禁用/shutdown/模型错误经 RAII guard 清理为省略（`None`）。
3. 前端 `busyOperationEmoji` 优先使用 host `busyOperation`，缺失/无效回退 legacy tasks 分类（再回退 `thinking`）；仅在原 pill 内更新 emoji 文本，quiet pill（emoji + 三个静态动画 dots、无工具/过程文字、ARIA 只读“正在处理…”）、`LOADING-REPLACE-01` leave/enter 动画、自动跟随、`taskDebug` 行为不变。
4. 旧 hosts 缺少 `busyOperation` 的 snapshot、以及 present `null` 继续兼容；present 非法值由 strict parser 拒绝。

## 类别映射（structural，不写死站点关键词）

Host `agent_loop::busy_operation_for_tool(name, arguments)` 顺序：

| 操作类别 | Emoji | 规则（工具名 namespace/verb 或显式 query 参数） |
|---|---|---|
| `thinking` | 🤔 | 模型调用进行中（首轮、工具结果回填后、steering 重问、格式重试） |
| `search` | 🔍 | 名字 token 含 `search/find/query/grep/lookup`（`memory.search`、`search_docs`、`query_records`…），或 `arguments.query` 非空（含 `workspace.list` 带 `query`） |
| `browser` | 🌐 | `browser.*`（`open/observe/text/html/act/close/operator.*`，无论动作/页面） |
| `subagent` | 🤖 | `agent.*`（`spawn/send/wait/stop`） |
| `read` | 📖 | `workspace.read` / `workspace.list`（无 query）/ `task.*` / `plan.get` / 名字 token `read/list/get/show/open/view` |
| `write` | ✍️ | `workspace.write` / `plan.update` / 名字 token `write/edit/create/update/save` |
| `tool` | 🛠️ | 其他任意 host 工具（含未知/通用工具名） |
| `schedule` | ⏰ | `schedule.*` |
| `memory` | 🧠 | `memory.*` 非搜索 / 名字 token `memory/remember` / `save_memory` |
| `channel` | ✉️ | legacy channel/消息类名字 token `channel/mail/send/message`（如 `list_channels`、`send_message`） |
| `approval` | ⏳ | `ask_user` / `approval.*`，以及 RequireApproval 等待 trusted-UI 审批卡期间 |
| `meeting` | 🎙️ | legacy meeting/录音类名字 token `meeting/record/audio`（如 `record_meeting`、`audio.record`） |

说明：
- 名称按分隔符切片为 token 后整词匹配（单复数 `s` 容错），不用子串匹配，避免 `widget`/`target` 误判成 `get`；只看工具名/结构参数，不读页面文本或站点关键词。
- Legacy 旧 action/browser/subagent 任务仍可运行；主循环不在时 host `busyOperation` 省略，前端既有 `tasks` 分类与关键词表继续兜底（对旧 snapshot/旧路径兼容）。

## 实现变更

### Rust backend

`src-tauri/src/superbot/mod.rs`
- 新增 `pub(crate) enum BusyOperation`（12 类 + `as_str()` 与前端 allowlist 同名）。
- `Inner` 新增 session-only `busy_operation: Option<BusyOperation>`；`from_persisted` 初始化为 `None`，`to_persisted`/`Persisted` 不含该字段 → 不持久化、重启不复活。
- 新增 `Superbot::set_busy_operation(operation)`：仅当类别变化时写字段并 `emit()`，无变化不重复通知；不写 `state.json`。
- `snapshot()` 新增可选 `"busyOperation"` 字段：`Some(op)` 才写入字符串，`None` 省略（与旧 host 的缺字段语义一致）；不改任何既有 snapshot 字段/协议格式。

`src-tauri/src/superbot/agent_loop.rs`
- `run_turn` 顶部创建 `BusyOperationGuard`，在所有退出路径（最终回复、上限、stop/disable/shutdown、模型错误、unwind）统一清为 `None` 并 emit。
- `reason_call` 每次模型调用前设置 `Thinking`（覆盖首轮、工具结果回填、steering 重问、格式重试）。
- `execute_tool_call` 入口按 `busy_operation_for_tool(name, args)` 设置工具类别；`PreparedCall::RequireApproval` 进入 `gate.decide` 前设为 `Approval`，审批 AllowOnce 后、`run_handler` 前恢复该工具类别（Pending/Deny/Expired 返回后由 `run_turn` 转回 `Thinking`）；工具处理器失败/策略拒绝同样保留结构化结果语义不变。
- `run_turn` 每次 `execute_tool_call` 返回后设置 `Thinking`，满足“工具结束→下一模型调用/下一工具前回到 thinking”；多工具批次逐工具切换。
- Steering 期间不清/不误报：模型调用中到达保持 `thinking`；工具阻塞中到达保持工具类别；工具自然完成进入下一次模型调用时回到 `thinking`；真实 stop/disable/shutdown/error 路径仍由 guard 清理。
- 新增纯函数 `busy_operation_for_tool`、`name_tokens`、`has_name_keyword`、`has_query_argument`；不改安全/审批/凭证/浏览器工具语义、不改普通 Agent 页面/浏览器。

### Frontend

`frontend/src/pages/superbot/busyOperation.ts`
- 新增 `BUSY_OPERATIONS` 常量（12 类 allowlist）与 `BusyOperation = (typeof BUSY_OPERATIONS)[number]`；保留 `BUSY_OPERATION_EMOJI` 映射和已有 legacy live task 排名/关键词分类。
- `busyOperation(snapshot)` 优先返回合法 host `snapshot.busyOperation`；缺失/未知值回退 legacy tasks 分类，再回退 `thinking`。`busyOperationEmoji` 复用同一逻辑，`Pick<SuperbotSnapshot, 'tasks' | 'busyOperation'>` 保持对旧调用点/缺字段对象兼容。

`frontend/src/pages/superbot/client.ts`
- `SuperbotSnapshot` 新增可选 `busyOperation?: BusyOperation`。
- 新增 strict 校验：缺失/`null` → `undefined`（旧 host 兼容）；present 必须为 allowlist 中字符串，否则 `superbot snapshot: busyOperation must be one of ...`。
- `parseSuperbotSnapshot` 仅在有值时写入可选属性，不破坏既有字段校验/旧 snapshot 测试。

`frontend/src/pages/superbot/SuperbotPage.tsx`
- 无需结构改动：现有 thinking pill 已调用 `busyOperationEmoji(snapshot)`，key 仍为 `thinkingFrame.key`（最新用户消息）；host 类别变化只更新 `.sb-thinking-emoji` 文本，不重挂载 pill、不重放 `is-entering/is-leaving` 动画，不影响 quiet pill、三个 dot spans、自动滚动和 `taskDebug`。

## 新增/更新测试

Rust（`src-tauri/src/superbot/agent_loop_tests.rs`，全部 fake/scripted reasoner、controlled channel、FakeBrowser、FakeScheduleService、临时目录；无真实 GUI/站点/凭证/网络/真实模型）：
1. `busy_operation_for_tool_maps_structural_names_and_query_argument` — 单元覆盖 12 类结构映射：全部 `browser.*` → `browser`；`workspace.list` 有/无/空 `query`；`memory.search` + search/find/query/grep；`ask_user`/`approval.request`；`agent.*`；`schedule.*`；`workspace.write`/`plan.update`；`workspace.read`/`task.*`/`plan.get`；`save_memory`；legacy channel (`send_message`/`list_channels`/`channel.post`/`mail.send`) 与 meeting (`record_meeting`/`meeting.start`/`audio.record`)；通用/未知工具 → `tool`；`widget` 不被误判为 `read`。
2. `busy_operation_switches_live_for_each_tool_and_clears_after_the_turn` — 单批次 8 个真实 host 工具（`browser.open`、`memory.search`、`workspace.write`、`workspace.read`、`agent.wait`、`schedule.list`、`ask_user`、未知通用工具）通过测试 backend 在每次 `emit_changed` 观测，断言去重后操作序列严格为 `None → thinking → browser → thinking → search → thinking → write → thinking → read → thinking → subagent → thinking → schedule → thinking → approval → thinking → tool → thinking → None`；emit 次数有界（≤60）；结束 snapshot 省略字段；`state.json` 不含 `busyOperation`/`busy_operation`；重启 snapshot 无该字段。
3. `busy_operation_keeps_tool_category_while_blocked_and_returns_to_thinking` — 阻塞的 `browser.open` 执行期间 snapshot `busy=true`、`busyOperation="browser"`；工具阻塞中发送 steering 后快照仍为 `browser`；释放工具后进入阻塞的下一次模型调用期间变为 `"thinking"`；turn 结束省略字段且保留 steering/工具真实结果。
4. `busy_operation_shows_approval_while_waiting_then_restores_tool_category` — `test.sensitive_write` RequireApproval 等待真实 trusted-UI 审批卡期间 snapshot `busyOperation="approval"`；批准后恢复 `write` 类别执行，turn 结束清空并最终回复正常。
5. `busy_operation_clears_on_stop_disable_and_model_error` — 模型调用阻塞期间 `stop`、`configure enabled=false`、以及模型错误（无脚本 reasoner 返回错误）三种结束路径都清理 `busyOperation` 并无残留 system/assistant 异常。

Frontend（`frontend/src/pages/superbot/__tests__/thinking.test.tsx`）：
1. `prefers the host busyOperation field and falls back to legacy tasks` — 12 类 host 值逐一验证 operation/emoji；host `search` 覆盖 legacy browser task；缺失或未知值回退 legacy tasks 分类/`thinking`。
2. `parses busyOperation strictly while tolerating older snapshots` — 旧 snapshot 缺字段解析成功且 `undefined`；`null` 视为缺失；合法字符串保留；`dancing`/数字抛 `/busyOperation/`。
3. `switches the emoji in place from live host operations without remounting the pill` — DOM 中 host `browser → search → tool → write → approval → thinking` 切换：emoji 更新，元素同一引用（不 remount、不重放动画、`data-phase=entering` 不变）、三个 dots 保持、无工具/过程文字；host 值覆盖 legacy task，移除后回落 legacy browser 🌐。
4. `keeps the follow-up leave/enter replacement while the emoji switches live` — follow-up 触发 `is-leaving` 的旧 pill 在 leaving 阶段由 `browser` 切到 `search` 仅更新 emoji、保持 `data-phase=leaving`/原 key `u1`；退出后新 pill 以 `msg-user-2` entering 并显示 🔍。
5. 既有 legacy task 分类、`LOADING-REPLACE-01` 替换动画、quiet pill/DOM/ARIA/CSS 测试全部保留并通过。

## 验证命令与结果

均显式指定专用 target 目录，无 workspace 外写入、无新依赖：

```text
CARGO_TARGET_DIR=/Volumes/work/anvil-wt/busy-emoji-dynamic/.tmp/cargo-target-busy-emoji \
  cargo test --locked -p anvil superbot::agent_loop_tests::busy_operation
  -> 5 passed; 0 failed (lib test)；其余 test target 0 filtered 通过

CARGO_TARGET_DIR=/Volumes/work/anvil-wt/busy-emoji-dynamic/.tmp/cargo-target-busy-emoji \
  cargo test --locked --workspace
  -> exit 0；37 个 test target 汇总 1768 passed; 0 failed; 52 ignored
     （anvil lib: 964 passed; 0 failed; 24 ignored；新增 5 个均通过）

npm --prefix frontend test -- src/pages/superbot/__tests__/thinking.test.tsx
  -> 1 file / 16 passed; 0 failed

npm --prefix frontend test -- --run
  -> exit 0；151 files / 1451 passed; 0 failed

npm --prefix frontend run build
  -> exit 0；tsc -b && vite build 成功（456 modules transformed，仅既有大 chunk warning）

git diff --check
  -> clean
```

## 限制 / 未完成项

- 本任务仅用 fake/scripted reasoner/backend/browser/approval + jsdom 测试；真实桌面 GUI、真实隔离 app、真实本地模型与合成站点上的视觉动态切换（思考→浏览器→搜索→工具等实时帧）由 coordinator 后续用隔离环境复验。
- 分类为结构性工具名/参数规则，不读取页面文本或站点关键词；若未来新增工具名不含现有语义 token（如自定义动词），会落为通用 `tool` 🛠️，可按需要扩展命名约定或映射表。
- Legacy 旧 action/browser/subagent 任务运行路径未在 host 侧重复设置类别（主循环无活动时字段省略），继续由前端既有 `tasks` 分类兜底；这样不改变旧路径行为。
- Present 非法 `busyOperation` 按 strict snapshot parser 拒绝（与其它 snapshot 字段一致）；旧 host 缺字段/`null` 兼容。
- 未 merge/push/tag，未改 `package.json`/依赖，未改普通 Agent 页面/浏览器，未跑全仓 `cargo fmt`。

## 后续更新（ANVI-TOP-EMOJI-01）

本任务之后，`feature/anvi-topbar-emoji` 分支（base `cea679e`）在不改变上文 snapshot `busyOperation` 兼容语义的前提下补充了事件级实时切换与流式阶段：

- 新增第 13 类 `replying`（`"replying"` → 💬），由 `StreamSession::delta` 在首个被接受的安全 reply delta 时设置；
- 新增本地瞬时事件 `anvil://superbot-busy`（`{"operation": "<固定名>" | null}`，仅变化时发、不持久化），前端 `parseSuperbotBusyEvent`/`subscribeSuperbotBusy` + `useLiveBusyOperation` 做 450ms 最小停留、合并快操作并优先于 snapshot；snapshot `busyOperation` 仍保留为回退与快照路径；
- Anvi 顶栏同时补充 `data-tauri-drag-region="deep"` 与可见标题（与 `chat-header` 拖动模式一致）。

详情、新增/更新测试与验证结果见 [`docs/evidence/superbot-ui/topbar-drag-and-live-emoji.md`](topbar-drag-and-live-emoji.md)。
