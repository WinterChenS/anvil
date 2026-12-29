# CHAT-MODEL-SWITCH-02 — 运行中的对话切换模型改为“下一回合生效”的排队切换

日期：2026-12-29
工作树：`/Volumes/work/anvil-wt/chat-model-switch`，分支 `fix/chat-model-switch-queue`，base `6d959ff`（已包含 `ANVI-TOP-EMOJI-01`）。
提交：`[CHAT-MODEL-SWITCH-02] Queue a model switch made during a running turn`（见最终回复 commit hash）。

前端修复 + 前端测试，无 Rust 改动、无新增依赖；未启动真实 GUI/DMG、未接触真实 `/Applications/Anvil.app`、`~/.anvil`、`~/.pi`、账号/凭证/站点。

## 真实问题（coordinator 在最新 DMG 上复现）

- 空闲时同一会话切换模型正常：`auto/deepseek-v4.1-flash`（1M）→ `auto/gpt-6.1-sol`（922K），gauge 变成新窗口、toast `已切换模型：这条会话的下一条消息会使用新模型。`。
- **缺陷**：该会话回合仍在运行时选择另一个模型，界面给出新模型但实际什么都不发生：
  - `ChatPage.chooseModel` 先调用 `currentLive.chooseModel(choice)`（picker 显示新模型），随后因 `currentLive.running` 为真直接 `return`：既不 `setSessionModel`，也没有任何提示。
  - host `SessionService::set_model` 在会话状态 Running 时拒绝（`has a run in flight`）；运行中的回合仍用旧模型（这是对的），但回合结束后 picker 停在一个未绑定的模型上，gauge / 会话绑定仍是旧模型，下一条消息仍跑旧模型，上下文窗口与压缩阈值永远不变。即用户报告“同一个对话切换不同的模型，上下文大小不变动+压缩阈值不变动”。
- 旧测试 `keeps the running turn on its bound model window and does not probe on stream ticks` 把这个“picker 显示 B、绑定仍是 A、gauge 用 A 窗口”的半状态固化成了期望行为。

## 实现（全部前端）

### 1. 排队切换（`frontend/src/pages/chat/ChatPage.tsx`）

- `chooseModel`：运行中的会话不再丢弃选择。
  - 仍调用 `currentLive.chooseModel(choice)` 让 picker 立即显示该选择（UI 确认），但不调用 `setSessionModel`：运行中的回合继续用它的旧模型与旧窗口，不触发任何额外 `session_context` 探测。
  - 记录 `pendingModelSwitch = { sessionId, choice, epoch }`（最新一次选择覆盖前一次：运行中连点合并为最后一次）。
  - 立即 toast `chat.live.modelQueued`：`已选择新模型，当前回合结束后自动切换`（zh）/ `New model selected: it switches automatically when this turn ends.`（en）。
  - 若选中的正是运行中回合当前绑定的模型，则清掉等待项且不发任何 host 调用。
- `applyModelSwitch`：把原来的保存流程抽成可等待的 `useCallback`（逻辑不变：按会话串行、序号去重、`setSessionModel` → `applySessionModel` → toast `modelChanged` → `refresh()` → 一次有界 `refreshContext(sessionId, modelId)`；失败时 `restoreBoundPicker` 回滚 picker 到实际绑定模型 + toast `modelChangedFailed`），返回整条保存链的 Promise（保存完成后即 resolve）。
- `flushModelSwitch(sessionId)`：把等待中的选择保存一次。回合结束 effect、`sendLive` 与消息队列 drain 共用同一个在途 Promise（`modelSwitchApply`），谁先到谁保存，其余等待同一个 Promise，因此 `setSessionModel` 恰好调用一次，且一定早于任何下一次 `session_send`。会话已切走（`epoch` 变化）时不再应用。
- 回合结束（`live.running` true→false 且有待保存选择）：effect 调用 `flushModelSwitch(currentId)` → 保存成功即 `applySessionModel` + toast `已切换模型` + `refresh()` + 一次有界 `refreshContext(sessionId, modelId)`，gauge / 上下文窗口 / 压缩阈值随之切到新模型；失败则 picker 回到实际绑定模型 + `模型切换失败：{message}`，等待项清空，可再次选择重试。
- 归属与清理：等待项只属于选择的那个会话。打开别的会话 / 新建对话（`live.epoch` 变化）或当前会话 id 变化时丢弃等待项，并把 picker 恢复为该会话实际绑定的模型（含再次点击当前运行会话行的情形），不会出现“静止时 picker 停在未绑定模型”。
- 发送与队列抢占：`sendLive` 先 `await flushModelSwitch(sessionId)` 再 `live.send`；`frontend/src/chat/ChatHistoryProvider.tsx` 的队列 drain 在 `sendTurn` 前 `await flushPendingModelSwitch(sessionId)`（运行中写下的排队消息可能早于保存被发出）。两条路径都保证 host 账本的新模型绑定先落地，下一条 `session_send` 不会跑旧模型。

### 2. 保存与队列之间的门（`frontend/src/chat/modelSwitchQueue.ts`，新文件）

- 一个极小的模块级 gate：`registerPendingModelSwitch(handler)` / `flushPendingModelSwitch(sessionId)`。`ChatPage` 挂载时注册 `flushModelSwitch`、卸载时注销；`ChatHistoryProvider` 的队列 drain 在启动下一回合前询问该门。没有等待中的选择或 ChatPage 未挂载时是 no-op。

### 3. 读数归属（`frontend/src/chat/useChatSession.ts`）

- `refreshContext` 的读数模型标签优先取缓存 detail 的当前绑定（`details.current.get(sessionId)?.session.model`，`applySessionModel` / `writeDetail` 都同步更新它），回退到当前视图会话模型与传入 `modelId`。回合结束时的收尾读数与排队切换的读数无论谁先返回，都会用会话真实绑定的模型做标签，不会出现“旧模型名标签盖掉新读数”导致 gauge 空白。

### 4. i18n

- `frontend/src/i18n/catalogue.ts` 新增 `chat.live.modelQueued`（zh/en 同步，无阶段/任务码）；`frontend/src/i18n/CATALOGUE.md` 同步该行。

### 5. 未改动

- 空闲切换语义不变（同一保存链，无额外 host 调用/探测；仅 `sendLive` 先等待一个已 resolve 的 gate）。
- 空白新会话的选择仍只改 picker、不调 host；草稿与 transcript 保持；运行中回合继续用其绑定模型窗口；Agent 选项与普通会话行为不变。

## 测试（`frontend/src/pages/chat/__tests__/contextSwitch.test.tsx`，12 → 19 条）

更新的 1 条（原半状态期望改为新的一致行为）：

- `acknowledges a pick made during a running turn and keeps the turn on its bound model window` — 运行中选择 B：toast `已选择新模型，当前回合结束后自动切换`、picker 显示 B、gauge 仍 120 / 200K 不含 1M、`setModelCalls=[]`、host 绑定仍是 `auto/a`、`contextCalls` 仍只有打开时那 1 次、live 卡片仍“生成中”。

新增 7 条（`a pick made during a running turn waits for the turn to end`）：

1. `applies the queued pick once the turn ends so the gauge follows the new model` — 回合结束后恰好一次 `session_set_model`，toast `已切换模型`，`host.models` 变 `auto/b`，gauge 变 1M / 新读数；`contextCalls` 精确为两次 `auto/a`（打开 + 回合收尾）+ 一次 `auto/b`（排队切换），之后 250ms 内不再增长。
2. `keeps only the last pick when the reader picks twice during one running turn` — 运行中连点 B→C：只保存 `auto/c` 一次，`auto/b` 从不保存也从不探测，gauge 跟 C。
3. `rolls the picker back to the bound model when the queued save is rejected, and lets the reader retry` — 排队保存被拒绝：toast 错误信息，picker 回到 `auto/a`，gauge 仍 200K，无 `auto/b` 探测；随后空闲重选成功。
4. `drops the queued pick when the reader opens another conversation` — 在 A 运行中选 B 后切到 B 会话：B 保持自身绑定 `auto/c` 与读数，`setModelCalls=[]`；切回 A 后 picker 是绑定模型 `auto/a`，A 回合结束也不会保存 B。
5. `drops the queued pick and rolls the picker back when the reader re-opens the running conversation` — 点击当前运行会话行（`epoch` 变化）丢弃等待项并把 picker 回滚到 `auto/a`；回合结束后 `setModelCalls=[]`。
6. `saves the queued pick before a queued message can start the next turn` — 运行中写下的排队消息在回合结束由 provider drain 发出：调用顺序 `session_set_model` 早于 `session_send`，`host.models` 为 `auto/b`。
7. `saves the queued pick before a message sent right after the turn ends` — 回合结束后立刻按发送、而排队保存仍在途：`session_send` 不会在保存 resolve 之前出现，resolve 后 `session_set_model` 仍在 `session_send` 之前，`host.models` 为 `auto/b`。

原有 11 条（空闲切换 gauge 更新/绑定模型/空白会话/同窗口刷新/无窗口模型/读取失败回退/保存失败回滚/迟到读数与 A→B→C 顺序/跨会话迟到写/新建会话迟到写）全部保持通过且未放宽断言。

## 验证命令与结果

```text
npm --prefix frontend test -- --run src/pages/chat/__tests__/contextSwitch.test.tsx
  -> Test Files 1 passed (1); Tests 19 passed (19)

npm --prefix frontend test -- --run
  -> Test Files 153 passed (153); Tests 1484 passed (1484)
     （其中 contextSwitch.test.tsx 19 条，本次由 12 条增至 19 条；其余 1465 条在其他测试文件中）

npm --prefix frontend run build
  -> tsc -b + vite build 成功（exit 0）；仅有既有的 >500 kB chunk 体积提示

git diff --check
  -> clean（exit 0）
```

## 限制 / 未完成项

- 本轮只做前端实现与 jsdom/RTL 测试：真实隔离 app + 最新 DMG 上的桌面验收（运行中切换模型后 toast、回合结束后 gauge/上下文窗口/压缩阈值变化、下一条消息确实用新模型、排队消息也用新模型）由 coordinator 用隔离环境和真实本地 magpie 完成，本轮未启动真实 GUI/模型。
- 等待中的选择保存在页面内存里：离开 `/chat`（组件卸载）或切换会话即丢弃，不跨页面持久化；回合结束时宿主拒绝保存则回滚并提示，不重试。
- 只有在回合结束或下一条消息启动前保存成功才算生效；运行中的回合本身永远不换模型（host 仍拒绝运行中改绑），这是有意保留的语义。
- 排队消息 drain 的等待依赖 `/chat` 挂载时注册的 gate；`/chat` 未挂载时本来就没有页面内的等待选择，queue drain 行为不变。
- 未 merge/push/tag；仅提交本任务文件与证据。
