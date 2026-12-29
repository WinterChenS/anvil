# LOADING-REPLACE-01 — Anvi 处理中追问时旧处理框退出 / 新 loading 进入动效

日期：2026-12-28（工作树 `/Volumes/work/anvil-wt/loading-replace-animation`，分支 `feature/loading-replace-animation`，base `3c06d8c`）

## 用户反馈与目标

用户反馈（Muse 体验）：**Anvi 正在 loading/处理中，用户继续输入并发送补充内容时，原来的处理框应当消失（有动效），随后为新的用户输入开启一个新的 loading（并继续显示当前 busy emoji + 三 dots），处理完成后正常消失**。本任务只做前端处理框的替换/进入/退出动效与 Vitest 回归；后端 turn-interrupt/取消/队列语义由 `TURN-INTERRUPT-01` 负责，不改 Rust/后端。

## 实现前行为

- `SuperbotPage.tsx` 中 `showThinking` 是单一布尔值（`enabled && busy && !readFailure && lastUserIndex >= 0 && !assistantAfterUser`），在时间线尾部渲染一个固定的 `.sb-message-thinking` 行（`.sb-thinking-bubble` + `.sb-thinking-emoji` + 三个 `.sb-thinking-dot` + SR-only `superbot.thinking`）。
- busy 中再发送一条用户消息时，`snapshot.messages` 增加一条 user 消息、`showThinking` 仍为 true，但旧的 thinking DOM 节点原样保留：没有退出、没有重新进入，emoji/dots 像同一个处理框一直挂着，用户看不出旧目标已被新输入取代。

## 实现后行为（时序 / 动画 / key / 清理）

### 1. 处理框状态机（`frontend/src/pages/superbot/SuperbotPage.tsx`）

- 新增导出常量 `THINKING_REPLACE_EXIT_MS = 160`（ms，落在 120–220ms 区间，略大于退出动画 140ms，确保旧框完全离开后再切换）。
- 新增 `ThinkingFrame = { key: string; phase: 'entering' | 'leaving' }` 状态与 3 个 ref（`thinkingDisplayedRef` 当前在屏 key、`thinkingPendingRef` 待进入 key、`thinkingTimerRef` 唯一退出 timer）。
- **key 规则**：`thinkingTargetKey` = 最新一条 `role === 'user'` 消息的 `id`（`lastUserIndex` 指向的 `snapshot.messages[lastUserIndex].id`）；极旧宿主若给出空 id，退化为稳定的 `user-<index>-<at>`。新 loading 永远带 `data-processing-key=<最新用户消息 id>`，并且渲染节点以 `key={thinkingFrame.key}` 挂载，切换时是全新 DOM 节点，CSS 进入动画必然重放而不是复用旧节点。
- **状态转换**（`useLayoutEffect`，依赖 `[showThinking, thinkingTargetKey]`，在绘制前完成，避免旧框闪一帧 entering）：
  1. `showThinking === false` 或没有 user 消息：清除唯一 timer、重置 displayed/pending ref、`thinkingFrame` 置 null；节点立即隐藏（与原有“回复到达 / busy=false / disabled / readFailure 立即消失”一致）。
  2. 当前没有 displayed（首次进入 thinking，或普通非 busy 发送后新回合开始）：直接 `entering` 最新 key，无退出阶段。
  3. displayed 存在且 `latest user id` 未变（同一回合的普通快照刷新）：保持原 frame，不重放动画。
  4. displayed 存在且 `latest user id` 变化（busy 中收到新用户消息）：旧 key 的 frame 标为 `leaving`（渲染 `is-leaving` + `data-phase="leaving"`），并把最新 key 记为 pending；若没有 pending timer 则启动唯一的 160ms timer；timer 到期后把 displayed 换成 pending 的最新 key 并置 `entering`（渲染 `is-entering` + `data-phase="entering"`）。
  5. **连续追问**：退出动画尚未结束时又发一条新消息，只更新 `thinkingPendingRef` 为最新 key，复用同一个 timer（不新建第二个、不重复渲染双框）；timer 到期直接进入最新 key，被越过的中间 key 永不渲染成新框，也不会有延迟 timer 在之后把它覆盖回来。
  6. **完成后清理**：assistant 回复到达 / busy=false / disabled / readFailure → 分支 1 清 timer + 置 null；组件卸载由单独的 `useEffect` cleanup 清除 timer。
- **渲染**：仍只在尾部渲染单个 `.sb-message sb-message-assistant sb-message-thinking` 行，新增 `is-leaving` / `is-entering` class、`data-phase`、`data-processing-key` 属性；内部结构不变（`.sb-thinking-bubble[role="status"]`、`.sb-thinking-emoji[aria-hidden]`、`.sb-thinking-dots` 三个 `.sb-thinking-dot`、SR-only 文案仍为 `superbot.thinking`，不读动画细节）。`busyOperationEmoji(snapshot)` 逻辑、dots 动画、quiet pill 文案、过程卡 `taskDebug` 过滤都未改。
- **滚动跟随**：`streamContentKey` 增加 `thinkingFrame ? key:phase : 'none'`，旧框离开 / 新框进入时 `useStreamFollowScroll` 仍会把跟随者贴到底部；“回到最新”与读者上滚行为不变。
- 发送失败（`sendCommand` 返回 false，snapshot 未变化）不会改变 key，因此不会误触发替换。

### 2. CSS 动效（`frontend/src/pages/superbot/superbot.css`）

- 新增 `@keyframes sb-thinking-leave`（`opacity:1; transform:none` → `opacity:0; transform:translateY(4px) scale(0.92)`，收起 + 轻微下移淡出）与 `@keyframes sb-thinking-enter`（`opacity:0; transform:translateY(6px) scale(0.94)` → `opacity:1; transform:none`，淡入 + 上移 + 轻微放大）。
- `.sb-message-thinking.is-leaving .sb-thinking-bubble { animation: sb-thinking-leave var(--motion-base) var(--ease-standard) both; }`（`--motion-base` = 0.14s）。
- `.sb-message-thinking.is-entering .sb-thinking-bubble { animation: sb-thinking-enter var(--motion-slow) var(--ease-emphasized) both; }`（`--motion-slow` = 0.2s）。
- 只使用 `opacity`/`transform`，无布局高度变化、无 `will-change`，composer 不跳动；基础 `.sb-thinking-bubble` 规则保持静态；三个 `.sb-thinking-dot` 的 `sb-thinking-dot-pulse` 仍持续运行（整框淡出时随父级一起退出）。
- `@media (prefers-reduced-motion: reduce)` 规则块新增上述两个 phase 选择器的 `animation: none`，降低/禁用位移动画但保留 160ms 后的 key 切换与状态更新；`scroll-behavior: auto`、dots 降级规则保持。

## 测试（`frontend/src/pages/superbot/__tests__/thinking.test.tsx`，+5 tests）

- 扩展 `installHost` 可选 `onCommand` 回调，新增 `installFollowUpHost`（收到 `send` 时加入 `msg-user-N` 用户消息并保持 `busy: true`，模拟宿主开启新回合）。
- 新增 describe `processing pill replacement on a busy follow-up`：
  1. **旧框退出 → 新框进入 → 回复后消失**：初始 busy + `u1` 时 thinking 为 `data-processing-key="u1"` / `data-phase="entering"` / `is-entering`（emoji 🤔、3 dots）；通过真实 composer 输入并点击发送第二条后，新用户消息出现、草稿清空，唯一 thinking 为 `key=u1` / `phase=leaving` / `is-leaving` 且仍 `role="status"`；等待退出窗口（真实 timer，`waitFor`）后出现 `key=msg-user-2` / `phase=entering` / `is-entering` 的全新节点（`not.toBe(leaving)`），仍只有一个 thinking、3 dots、可见文本仅 emoji、不含用户输入文本；assistant 回复到达 `busy=false` 后 thinking 消失且无“回到最新”按钮残留。
  2. **退出动画期间再发第三条（fake timers）**：发送第二条进入 leaving 后推进 60ms（仍 leaving），再发送第三条：始终只有一个 thinking、仍显示旧 key `u1` leaving；推进剩余退出时间后直接进入 `msg-user-3` entering，`msg-user-2` 从未作为新 loading 出现；再推进 1s 确认无陈旧 timer 把 `msg-user-2` 复活。
  3. **完成后清理 timer（fake timers）**：追加第二条处于 leaving 时宿主提前 settled（assistant 回复 + `busy=false`）→ thinking 立即消失；随后新的 busy 回合（`u3`）直接以 `u3` entering 出现，推进 1s 后仍为 `u3`（被丢弃的 `msg-user-2` 退出 timer 不会接管新回合）。
  4. **普通非 busy 发送**：已回复会话（无 thinking）发送新消息后直接 `entering` 新 key、无 `is-leaving`；回复后消失并显示新 assistant 消息。
  5. **静态 CSS 断言**：leave/enter keyframe 与选择器存在、分别引用 `--motion-base` / `--motion-slow`，两个 keyframe 只含 `opacity`/`transform` 属性，`THINKING_REPLACE_EXIT_MS` 在 120–220ms 之间，基础 `.sb-thinking-bubble` 仍无 animation/transform，`prefers-reduced-motion: reduce` 块包含两个 phase 选择器与 `animation: none`。
- 既有 thinking/dots/emoji/CSS/reduced-motion/disabled/readFailure/过程卡隐藏/滚动跟随/时间线顺序测试全部保持通过。

## 变更文件

- `frontend/src/pages/superbot/SuperbotPage.tsx`：`THINKING_REPLACE_EXIT_MS`、`ThinkingPhase`/`ThinkingFrame`、3 个 ref + `useLayoutEffect` 替换状态机 + 卸载清理、`streamContentKey` 增加 frame key/phase、thinking 渲染节点 key/class/data-phase/data-processing-key。
- `frontend/src/pages/superbot/superbot.css`：`sb-thinking-leave` / `sb-thinking-enter` keyframes、phase 动画规则、reduced-motion `animation: none`。
- `frontend/src/pages/superbot/__tests__/thinking.test.tsx`：host mock 扩展 + 5 个新回归测试。
- `docs/evidence/superbot-ui/loading-replace-animation.md`：本证据。

## 验证命令与结果

```text
npm --prefix frontend test -- --run
  Test Files  151 passed (151)
  Tests       1447 passed (1447)
  Duration    138.45s
  EXIT:0

npm --prefix frontend run build
  tsc -b && vite build -> passed
  (vite build: 456 modules transformed, built in 223ms)

git diff --check -> clean (no whitespace errors)
```

基线（base `3c06d8c`）全量前端测试为 151 files / 1442 tests；本任务 +5 tests（均在 `thinking.test.tsx`，该文件 7 → 12 tests），文件数不变。另单独运行 `npx vitest run src/pages/superbot`：17 files / 207 tests 全通过；`thinking.test.tsx` 单文件 12 tests 全通过。

## 限制

- 仅前端改动：未修改 Rust/后端、普通 Agent 页面、i18n、package.json 或依赖；未 merge/push。
- jsdom 不渲染真实 CSS 动画/合成器：测试验证的是 key/phase/class 状态机、DOM 节点替换、fake timer 清理以及 CSS 静态规则（keyframes/时长变量/reduced-motion），不覆盖真实 WebView2 中动画的视觉观感、帧率与 `animationend` 时序（实现用 JS timer 160ms + `animation-fill-mode: both` 而非依赖 `animationend`，避免 jsdom/后台标签页不触发动画事件的问题）。
- reduced-motion 下仅关闭 CSS 位移动画；旧框仍会停留 `THINKING_REPLACE_EXIT_MS`（160ms）后切换到新框（保留 key 切换与无障碍状态更新）。
- 后端 `TURN-INTERRUPT-01` 的取消/队列/历史过滤语义与真实桌面复验（隔离 app + 合成站点 + 本地模型，busy 中发送“算了，关掉这个页面吧”观察旧框退出动效、新 loading、新回复顺序）由 coordinator 后续完成，不在本任务范围内。
