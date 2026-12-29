# CHAT-ACTIVITY-SIMPLIFY-01 — 子 Bot / 后台任务 行简化为「任务 + 模型 + 状态」

日期：2026-12-29
工作树：`/Volumes/work/anvil-wt/chat-activity-simplify`，分支 `feature/chat-activity-simplify`，base `e95e17a`。
提交：`[CHAT-ACTIVITY-SIMPLIFY-01] Simplify sub-agent and background-task list rows`（commit hash 见最终回复）。

纯前端 UI 精简 + 测试 + 证据，无 Rust 改动、无新增依赖、无全局格式化；未 merge/push/tag，未启动真实 GUI/DMG，未接触真实 `~/.anvil`、`~/.pi`、账号/凭证/数据。

## 反馈与改动前后

用户截图反馈：**子 Bot / 后台任务** 弹层行里塞了太多不需要的东西。

| 位置 | 改动前 | 改动后 |
| --- | --- | --- |
| 子 Bot 行主行 | `子 Bot` 标签 + 模式标签（`未指定模式`/`同步`/`异步`）+ agent 名 + `第 N 步` | **任务名**（`task \|\| result \|\| error \|\| name \|\| 子 Bot`）一行截断，完整文本在 `title` |
| 子 Bot 行模型行 | `请求模型：未指定 · 实际模型（上游回报）：magpie/auto/deepseek-v4.1-flash` | **一个具体的运行模型 id**（font-mono，如 `magpie/auto/deepseek-v4.1-flash`），无任何 `请求模型：` / `实际模型（上游回报）：` / `未指定` 文案 |
| 子 Bot 行元信息 | `运行中 · 运行时事件` + `第 N 轮` | **状态**（`statusLabel`，如 运行中/已完成/失败），左侧状态点保留 |
| 后台任务行 | `后台任务` 标签 + `异步` 标签 + `worker` + 模型 + 任务 + `已运行 1m 5s` | 任务名（`title` 全文）+ 模型（有具体 model 才显示）+ 状态 |
| 原生运行行 | `子 Bot` + 模式标签 + agents + 请求/实际模型行 + `宿主状态：… · 宿主绑定` | 任务名（`label \|\| agents.join(', ') \|\| 子 Bot`）+ 模型 + 状态；证据面板与 `NativeRunControls` 收进一个 `<details>` 折叠（`控制与证据`） |
| 弹层本身 | 触发按钮/计数、空态、归档已完成、点行开抽屉 | 全部保留，未改动 |

保留并仍然可见的功能：

- 触发按钮与 running/failed/total 计数、旋转图标、失败色；空态文案；`归档已完成`；行内归档图标按钮；外部点击 / Esc 关闭；打开时不抢输入框焦点。
- 点击子 Bot 行仍打开 `SubAgentDrawer`：模式标签、layered evidence（请求模型 / 实际模型（上游回报）/ 上游解析模型 / 子进程助手元数据 / 思考级别 / 核对 / 来源 / 冲突 / 迟到）、任务与结果折叠、工具步骤、native 控件均原样保留。
- 原生运行行的停止/中断/续跑/插话/重新连接按钮与回执、错误提示都在该行的折叠里，仍可操作。

## 模型 id 解析顺序（`rowModel`，`frontend/src/pages/chat/SubAgents.tsx`）

1. 上游回报的有效模型 `reportedModelId(resolved.effectiveModel)`（如 `fixture/family/model-b`）→ `data-tier="effective"`
2. 上游解析模型 `reportedModelId(resolved.resolvedModel)` → `resolved`
3. 具体请求模型（`concreteModelValue(resolved.requestedModel)`；`explicit_inherit` / `parent_inheritance` / 无值视为不具体）→ `requested`
4. 记录自身 `view.model`（原生运行即 `run.requested.model`）→ `model`
5. 都没有时显示诚实的 `尚未确认` → `unconfirmed`

后台任务行只在 `worker.model` 为非空字符串时显示模型元素，不虚构 `尚未确认`。

## 变更文件

- `frontend/src/pages/chat/SubAgents.tsx`
  - 新增 `concreteModelValue`、`RowModel` 接口与 `rowModel(t, resolved, view)`；删除不再使用的 `workerDuration`。
  - 新增 `WorkerRow`（`chat-worker-item`：任务 + 模型（可缺）+ 状态）；`SubAgentRow` 重写为两行（任务 / 模型 + 状态），移除 kind 标签、模式标签、步数、模型分层行、回合号与状态来源；`NativeRunRow` 重写为同款两行，证据 + `NativeRunControls` 收进 `<details data-testid="chat-native-run-details">`。
  - 保留 `data-kind`/`data-mode`/`data-status-source`（行属性，不进入可见文案）与状态点；新增 testid：`chat-subagent-row-model`（`data-tier`）、`chat-subagent-row-status`、`chat-worker-row-model`、`chat-worker-row-status`、`chat-native-run-model`（`data-tier`）、`chat-native-run-status`、`chat-native-run-details`。
  - 头部注释与 `AgentActivityButton` 注释改为描述新的紧凑行；删除会误导的旧「row badge」描述。
- `frontend/src/pages/chat/chat.css`
  - `.chat-subagent-item-task` 变为主行（`--fg`、`--text-xs-plus`、500、单行省略）；`.chat-subagent-item-meta` 改为 flex 基线对齐（`--muted`、`--text-2xs`）；新增 `.chat-subagent-item-model`（等宽、省略）与 `.chat-subagent-item-status`。
  - 删除已无列表行使用的 `.chat-subagent-item-tag.is-subagent` / `.is-worker` 与 `.chat-subagent-item-name`（含 `small`）；保留 `.chat-subagent-item-tag` 与 `.is-mode`（抽屉仍在用）。
  - 新增 `.chat-native-run-item` 内边距/对齐、`.chat-subagent-native-evidence` 间距；`.chat-subagent-list` 的 `max-height: 320px` 滚动、hover/active、归档图标、状态点颜色、点击态与抽屉样式全部保持不变；只使用语义 token，无原始颜色。
- `frontend/src/i18n/catalogue.ts` + `frontend/src/i18n/CATALOGUE.md`
  - 新增一个键 `chat.native.row.details`：zh `控制与证据` / en `Controls & evidence`（原生运行行折叠的 summary），两份语言同步、CATALOGUE.md 补两行。
  - 其余沿用既有键（`chat.subagent.status.*`、`chat.subagent.model.unconfirmed`、`chat.activity.badge.worker`、`chat.subagent.unnamed` 等）；未删除旧键（`chat.worker.elapsed`、`chat.subagent.model.requested` 等仍被其它界面/抽屉使用或保留）。
- `frontend/src/pages/chat/__tests__/subagent.test.tsx`（+1 条，改写 1 条）
  - 改写 `lists both kinds in one panel as task, model and status, without badge or evidence noise`：子 Bot 行显示任务名（`title`）、`尚未确认` 模型、`运行中`、点击仍 `onOpen('a')`；行内无 `chat-activity-kind`、无 `chat-subagent-row-mode`、无 `子 Bot`/`未指定模式`/`请求模型`/`实际模型（上游回报）`/`运行时事件`。后台任务行显示任务、`provider/model`、`运行中`，无 kind/mode 标签、无 `后台任务`/`异步`/`已运行`；已完成 worker 仍不列出。
  - 新增 `leaves the model off a worker row that has no concrete model id`（`model: null` 时不渲染模型元素，状态仍显示）。
- `frontend/src/pages/chat/__tests__/subagentNative.test.tsx`（+5 条，改写 2 条）
  - 改写模式用例：行上保留归一化 `data-mode`（sync/async/unspecified，不伪造），行内无模式标签/文案；抽屉仍分别显示 `同步` / `异步` / `未指定模式`。
  - 改写 legacy/native 分区用例：legacy 行 `data-kind="subagent"` + `data-mode="unspecified"` 且无模式标签；worker 行显示任务/模型/状态、无 kind/mode 标签；native 运行仍在独立 `chat-native-runs` 分区且 `data-run-id`/`data-state` 不变。
  - 新增 `simplified activity rows` 组：
    1. `names a sub-agent row by its task and prints only one concrete model id and its status` — 任务名 + `fixture/family/model-b`（`data-tier="effective"`）+ `运行中`；无 `请求模型`/`实际模型（上游回报）`/`未指定模式`/`运行时事件`/`同步`/`子 Bot`/旧标签 testid。
    2. `falls back from reported model to resolved, concrete request, record model and unconfirmed` — 逐级回退 `resolved` → `requested` → `model` → `unconfirmed`（继承值 `parent_inheritance` 不算具体请求）。
    3. `renders a host-owned run as task, model and state with controls behind one disclosure` — 原生运行行只显示 `label`、模型、状态；证据与 `NativeRunControls` 都在 `chat-native-run-details` 折叠内且停止/中断按钮可用，行 meta 行不含 `请求模型`/`实际模型（上游回报）`/`宿主绑定`。
    4. `labels a native run by its label, then its agents, then the unnamed fallback` — `label` → `agents.join(', ')` → `子 Bot`。
    5. `opens the drawer with the full layered evidence when a simplified row is clicked` — 点行打开抽屉，抽屉仍有 `同步` 模式、`请求模型`、`实际模型（上游回报）`、`状态来源` 与 `data-status="reported"` 的证据面板，行本身仍无旧模型分层 testid。

## 验证命令与结果

```text
npm --prefix frontend test -- --run src/pages/chat/__tests__/subagent.test.tsx src/pages/chat/__tests__/subagentNative.test.tsx
  -> Test Files 2 passed (2); Tests 51 passed (51)   （改动前基线 45 条，本次 +6）

npm --prefix frontend test -- --run
  -> Test Files 153 passed (153); Tests 1490 passed (1490)   （改动前 1484 条，+6）

npm --prefix frontend run build
  -> tsc -b + vite build 成功（exit 0）；仅有既有的 >500 kB chunk 体积提示

git diff --check
  -> clean（exit 0，无输出）
```

## 限制 / 未完成项

- 本轮只做前端实现与 jsdom/RTL 测试，**未**在真实桌面应用 / 最新 DMG 上截图验收：弹层的实际像素效果（行高、hover、长任务名截断、模型 id 截断）由 coordinator 用隔离环境和真实数据在桌面端确认。
- 原生运行行把 `NativeRunControls` 移进了 `<details>`：控件仍在 DOM 且在折叠内可用（测试已验证按钮 enabled 与存在），但需要先展开 `控制与证据` 才看到按钮；若 coordinator 认为原生控件应默认可见，可单独调整。
- 列表行不再显示子 Bot 与后台任务的类别徽标（按 brief 要求）：当同一个弹层同时有子 Bot 行和后台任务行时，只能从任务文案、模型与状态区分；原生运行仍有自己的 `原生运行（宿主管理）` 分区标题。
- 未改动 `SubAgentDrawer` 的证据面板、`NativeRunControls` 行为、触发按钮/计数、归档逻辑与 `ChatPage` 的接线；CSS 类 `.chat-subagent-item-tag` 仍被抽屉的模式标签使用。i18n 旧键全部保留未删（其中 `chat.subagent.step`、`chat.worker.elapsed`、`chat.native.state`、`chat.activity.badge.subagent` 在列表行里已不再被引用）。
- 无 Rust 改动，因此未跑 `cargo test` / 桌面构建；未 merge/push/tag，仅提交本任务文件与证据。
