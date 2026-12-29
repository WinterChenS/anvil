# UI-PROCESS-SCROLL-01 — 过程卡片开关 + Anvi 时间线跟随滚动 / 回到最新

日期：2026-11-10（工作树 `/Volumes/work/anvil-wt/anvi-process-scroll`，分支 `feature/anvi-process-scroll`，base `641f21a`）

## 用户反馈与根因

1. **主对话输出大量过程性内容，设置里“显示任务调试信息”关掉也无效**
   - `SuperbotPage` 把 `selectTimelineCollabEvents(anviEvents)` 的结果无条件传给 `buildSuperbotTimeline`，因此 `browser_page_report` / `browser_auth_required` / `browser_blocked` / `task_status` / `workspace_change` / `audit` / `tool_call` / `tool_result` 等协作事件卡全部进入主时间线，和 `PREF_SUPERBOT_TASK_DEBUG`（默认 off）无关。
   - 协作事件原本只应属于调试/排查细节：右侧“协作记录/审计”面板读取同一份 `anvi.snapshot.events`，主对话默认不应塞入这些过程卡。

2. **新内容不自动滚到底，“回到最新”后仍卡在中间区间**
   - 旧实现只在 `snapshot.messages.length/tasks.length/approvals.length/pending.length/pendingHistory.length` 变化时写 `stream.scrollTop = stream.scrollHeight`；thinking 占位、流式文本、任务详情、富内容/图片加载、协作卡片、浏览器/侧栏开合或宽度拖动都不会触发。
   - `.sb-stream` 带 `scroll-behavior: smooth`，程序写 `scrollTop` 会异步动画并产生中间 scroll 事件；旧 `onStreamScroll` 只看 80px 距离就把 `stickToBottomRef` 置 false，且 `jumpToLatest` 只写一次 scrollTop，后续布局增长/异步 scroll 事件会把 follow 再次关掉，按钮闪回，卡在非底部区间。
   - 旧代码没有 ResizeObserver / rAF 布局跟随，和普通 Agent `ChatPage`/`threadScroll.ts` 的成熟实现不一致。

## 变更

### 1. 过程卡片纳入 task-debug 开关

- `frontend/src/pages/superbot/SuperbotPage.tsx`
  - `allCollabEvents` 仍从 `anvi.snapshot.events` 经 `selectTimelineCollabEvents` 读取并在侧栏保留完整事件；新增 `timelineCollabEvents = taskDebug ? allCollabEvents : []`，只把可见过程事件传给 `buildSuperbotTimeline`。
  - `taskDebug` 来自既有 `useBoolPreference(PREF_SUPERBOT_TASK_DEBUG, false)`（localStorage `anvil.superbot.taskDebug`，默认 off）；`useBoolPreference` 监听 `anvil:preference` 与 `storage` 事件，设置页切换后已挂载的 Anvi 页面即时更新。
  - `showEmptyWelcome` 改用 `timelineCollabEvents.length === 0`：只有隐藏过程事件时显示空欢迎，不会出现空时间线；消息、审批/待决策卡、凭证卡、富附件卡（file/html/image/schedule/credential_request）保持显示，任务卡继续只在 `taskDebug` 打开时显示完整调试壳。
  - 隐藏仅发生在显示层过滤，不改 host snapshot/事件/模型/任务状态/审批与凭证卡行为；右侧“协作记录/审计”面板仍从 `anvi` 读取全部事件。
- `frontend/src/i18n/catalogue.ts` / `frontend/src/i18n/CATALOGUE.md`
  - 保留旧 key `superbot.taskDebug.label` / `superbot.taskDebug.hint`，中英文同步改为“显示任务调试与处理过程 / Show task debug details and process steps”，hint 明确默认关闭时隐藏任务卡及协作/处理过程卡、保留消息/富附件/审批/待决策卡，协作事件仍可在“协作记录”面板查看。

### 2. Anvi 时间线 follow-scroll 与“回到最新”

- 新增 `frontend/src/pages/superbot/streamScroll.ts`
  - 复用/对齐普通 Agent `pages/chat/threadScroll.ts` 的底部距离/阈值/自身 scroll 判定（`bottomOffset`、`isNearBottom`、`isOurScroll` 等）。
  - `SUPERBOT_FOLLOW_THRESHOLD = 80`；`shouldShowJump(node, following)` 只在不再 follow 且流可滚动时显示“回到最新”。
  - `streamScrollIntent`：自己的程序写不改 follow；用户上滚停止 follow；布局收缩时浏览器钳制 scrollTop 到新底部（仍在底部且无用户手势）不误判为用户离开；following 下无位移的陈旧/布局 scroll 事件不会因内容增长而中断跟随。
- 新增 `frontend/src/pages/superbot/useStreamFollowScroll.ts`
  - `useLayoutEffect` 在可见内容/布局 key 或 timeline revision 变化时：follow 中写 `scrollTop = bottomOffset(node)`；用户已上滚则只同步按钮；disabled 时回到顶部 0。
  - ResizeObserver 观察 `.sb-stream` 和 `.sb-stream-inner`（容器/列宽/浏览器面板/侧栏/窗口/富内容/图片/详情展开引起的高度变化），经 rAF 合并后 follow 贴底或刷新按钮；卸载/禁用时断开并取消帧。
  - 记录程序写入的预期 `scrollTop`（`isOurScroll`），用户 wheel/touch/pointer 手势清空预期并停止/恢复 follow；按钮状态只随跟随状态与可滚动性变化，程序写事件到达于内容增长之后也不会闪回。
  - `jumpToLatest` 强制 follow、写入新底部并隐藏按钮；之后 ResizeObserver/rAF 持续贴底，不依赖一次性的 `scrollTop = scrollHeight`。
- `frontend/src/pages/superbot/SuperbotPage.tsx`
  - 移除旧 `streamContentKey` effect / `onStreamScroll` / `jumpToLatest` / `stickToBottomRef`，改用上述 hook；给 `.sb-stream` 挂 wheel/touch/pointer 事件和 `.sb-stream-inner` ref；`streamContentKey` 包含 enabled/busy/thinking/taskDebug/layoutClass/railWidth，`revision` 传 `timeline`。
- `frontend/src/pages/superbot/superbot.css`
  - `.sb-stream` 的 `scroll-behavior: smooth` 改为 `auto`，确保程序贴底即时生效、不产生中间 scroll 事件导致误判（与普通 Agent `.chat-thread` 一致）；`@media (prefers-reduced-motion: reduce)` 仍保持 `auto`。

### 3. 测试

- `frontend/src/pages/superbot/__tests__/streamScroll.test.ts`（新增）：纯函数测试——底部距离/jump chip 条件、自身写入不改 follow、上滚停止、回底部恢复、布局收缩钳制不误判、无位移布局事件保持 follow。
- `frontend/src/pages/superbot/__tests__/scrollFollow.test.tsx`（新增）：jsdom 集成测试——首次加载贴底、ResizeObserver/rAF 内容高度增长跟随、新快照消息+thinking 贴底、用户 wheel+scroll 上滚后不再被拉走且“回到最新”出现、点击“回到最新”后再经历内容增长/乱序 scroll 事件/重复 resize 仍贴底且按钮不闪回、侧栏与浏览器面板开合改变容器尺寸时遵循 follow 状态、taskDebug 打开时可见协作卡片增长仍跟随。
- `frontend/src/pages/superbot/__tests__/anviTrustedUi.test.tsx`：适配默认关闭——开启 `PREF_SUPERBOT_TASK_DEBUG` 时保留原有协作卡片/边界/脱敏/高频过滤测试；新增默认关闭时截图类事件（`browser_page_report` / `browser_auth_required` / `browser_blocked` / `task_status` / `workspace_change` / `audit` / `tool_call` / `tool_result`）不渲染在主时间线但审批卡保留、右侧审计面板仍有事件、设置页 `writeBoolPreference` 切换即时生效；新增仅隐藏过程事件时显示空欢迎。
- `frontend/src/pages/superbot/__tests__/superbot.test.tsx`：jump-to-latest 断言改为真实底部 `scrollHeight - clientHeight = 800`（旧断言 1200 是直接写 `scrollHeight` 的虚假值）。
- `frontend/src/pages/superbot/__tests__/thinking.test.tsx`：CSS 断言改为 `.sb-stream` 的 `scroll-behavior: auto`。
- `frontend/src/pages/settings/__tests__/superbotSettings.test.tsx`：更新开关可访问名称为新 label。

## 验证命令与结果

```text
npm --prefix frontend test -- --run
  Test Files 151 passed (151)
  Tests      1442 passed (1442)
  Duration   139.33s

npm --prefix frontend run build
  tsc -b && vite build -> passed
  (vite build: 456 modules transformed, built in 209ms)

git diff --check -> clean
```

基线（base `641f21a`）为 149 files / 1431 tests；本任务 +2 files/+11 tests（streamScroll 5 + scrollFollow 4 + anviTrustedUi 2）。

## 限制

- jsdom 无真实布局/合成器；滚动测试用受控 `scrollTop`/`scrollHeight`/`clientHeight` 描述符、Fake ResizeObserver 和 rAF 队列复现布局增长与竞态，不覆盖真实 WebView2 合成滚动、惯性滚动和浏览器面板原生 webview 遮挡。
- 按任务边界未运行真实 GUI/agent-desktop/真实 app/网络/凭证流程；真实桌面复验（Anvi 主时间线默认不出现过程卡、设置开关即时切换、发送/流式输出/浏览器面板开合时自动贴底、上滚与“回到最新”稳定性）由后续真机验收补证。
- 未修改 Rust/后台、普通 Agent 页面行为/样式、package.json 或依赖；未 merge/push。
