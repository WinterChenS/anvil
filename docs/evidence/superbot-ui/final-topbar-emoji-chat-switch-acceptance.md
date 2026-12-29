# Anvi 顶栏拖动/标题 + 实时动态 emoji + 同会话运行中切换模型队列验收

日期：2026-12-29
分支：`integration/pi-superbot-candidate`
验收提交：`6d959ff`（`ANVI-TOP-EMOJI-01`）、`40df55e`（`CHAT-MODEL-SWITCH-02`）
隔离环境：`.tmp/anvi-arch-e2e/AnvilAnviArchE2E.app`（bundle id `app.anvil.desktop.modeltabe2e`，独立 data/home/workspace），真实本地 magpie `http://127.0.0.1:3425/v1` 模型；桌面交互用 `agent-desktop`。未触碰真实 `/Applications/Anvil.app`、真实 PID、`~/.anvil`、`~/.pi` 或真实账户凭证。

## 1. Anvi 顶栏：可见标题与窗口拖动（`ANVI-TOP-EMOJI-01`）

根因：`.sb-topbar` 仅右侧有一个按钮，左侧完全空白；且它缺少普通对话 `.chat-header` 的 `data-tauri-drag-region="deep"`，又位于固定拖拽条（z-index 45）之上（z-index 46），因此既显得空又无法拖动窗口。

实现：
- `.sb-topbar` 加 `data-tauri-drag-region="deep"`（与普通对话 header 相同模式），z-index 46 保持在拖拽条之上；右侧侧栏按钮仍可点击。
- 左侧显示可见 `<h1 className="sb-topbar-title">Anvi</h1>`（复用 `page.superbot.title`，语义 token 样式对齐 `.chat-title`），删除重复 sr-only h1；`justify-content: space-between`；Linux inset 与响应式规则保持。

真实桌面验收（`anvitop` 隔离流程）：
- 顶栏截图可见左侧 `Anvi` 标题与右侧 `显示侧栏` 按钮（`anvi-topbar-drag.png`）。
- 从顶栏空白区域物理拖动窗口：窗口 bounds 从 `x=370, y=84` 移动到 `x=450, y=154`（`agent-desktop drag --headed` 成功），窗口尺寸保持 `1180x820`。证明顶栏空白区域可拖动窗口，按钮仍可交互。
- 截图：`docs/evidence/superbot-ui/anvi-topbar-drag.png`。

## 2. 动态 emoji：本地事件流 + 最短停留 + 流式回复图标（`ANVI-TOP-EMOJI-01`）

根因/回答：emoji 之前并不是由 `anvil://superbot-stream`（流式回复事件）控制，而是靠 `set_busy_operation` 触发 `anvil://superbot-changed`，前端重新拉取整个 snapshot。短工具阶段常常在 snapshot 返回前就回到 `thinking` 🤔；流式回复期间也始终是 🤔，所以“基本不变”。

实现：
- 新增本地 Tauri 瞬态事件 `anvil://superbot-busy`：`set_busy_operation` 变化时立即发 `{"operation": "browser"|...|null}`（固定值、无内部信息、不持久化/不写日志），同时保留 snapshot `busyOperation` 作为兼容兜底。
- 新增第 13 类 `replying` 💬：流式回复的**首个安全 reply delta** 到达时将 busy operation 切到 `replying`，后续 delta 去重不重复发；工具调用/下一模型调用/回复提交/停止按既有逻辑切换或清空。
- 前端 `subscribeSuperbotBusy` 严格解析；`liveBusyOperation` 对实时事件做 **450ms 最短展示停留**（最新待切换值合并，不延长同值停留；null/回合结束/切换会话清空）；工具快速阶段也能被看到；emoji 文本在原 quiet pill 内切换并带轻微 pop 动画（reduced-motion 关闭），不重挂载 pill。
- 13 类映射：🤔 thinking / 🔍 search / 🌐 browser / 🤖 subagent / 📖 read / ✍️ write / 🛠️ tool / ⏰ schedule / 🧠 memory / ✉️ channel / ⏳ approval / 🎙️ meeting / 💬 replying。

真实桌面验收（同一隔离 app，真实本地 magpie）：
- 发送约 300 字长文请求；第 6 秒截图显示等待阶段 🤔 + 三点（`anvi-emoji-thinking.png`）。
- 第 14 秒截图显示回复已逐字流式出现半句（“天还没完全亮，集市就已经醒了。卖葱的阿婆把带着露水的青菜一把把摆好，隔壁”），同时尾部安静 pill 已切换为 💬 + 三点（`anvi-emoji-replying.png`）；最终 336 字正式消息替换草稿。
- 自动化覆盖：13 类 emoji 唯一性、busy 事件解析/订阅、450ms 停留/合并/同值不延长/null 清理、snapshot 兜底即时切换、streaming 草稿期间 💬、browser/approval 等其他类别 dwell 切换、pill DOM 节点不重挂载。
- 截图：`docs/evidence/superbot-ui/anvi-emoji-thinking.png`、`docs/evidence/superbot-ui/anvi-emoji-replying.png`。

## 3. 同会话切换模型：待生效 bug 与运行中队列修复（`CHAT-MODEL-SWITCH-02`）

先核对分支：`CHAT-MODEL-CONTEXT-01`（`2f0a153`、`67cf70d`，经 `ae94263` 合并）**就在本分支历史中**，且已包含在上一版 DMG 里。用该 DMG 在隔离环境复测：
- **空闲时**同一对话切换 `auto/deepseek-v4.1-flash`（1M）→ `auto/gpt-6.1-sol`（922K）：gauge 立即从 `上下文 1M · 0% · 已用 4,582 / 1M tokens` 变成 `上下文 922K · 0% · 已用 4,582 / 922K tokens`，toast `已切换模型：这条会话的下一条消息会使用新模型。`，picker 选中 B。说明原修复在空闲切换路径有效。

复测发现真实边界问题（`CHAT-MODEL-SWITCH-02` 前）：
- 在该会话的回合**正在生成时**选择另一个模型，前端 `chooseModel` 先把 picker 改成了新模型，随后因 `live.running` 提前返回，既没有 toast 也没有调用 `session_set_model`（宿主也拒绝运行中的 `set_model`）。结果是：运行中的回合仍使用旧模型（正确），但回合结束后 picker 还显示未绑定的新模型，gauge/压缩阈值仍是旧模型，下一条消息仍跑旧模型——表现为“同一个对话切换不同的模型，上下文大小不变动 + 压缩阈值不变动”。

实现（`40df55e`）：
- 运行中选模型改为**下一回合队列**：不调用宿主 `set_model`；picker 可显示选择并即时 toast `已选择新模型，当前回合结束后自动切换`（新 i18n key `chat.live.modelQueued` zh/en）；运行中回合继续使用旧模型窗口，不额外探测 Pi。
- 回合结束（running true→false）自动按序保存最新一次选择（快速多选合并为最后一次），成功走既有 `setSessionModel` → `applySessionModel` → `已切换模型` toast → `refresh` + 一次有界 `refreshContext`；失败回滚 picker 到真实绑定模型并 toast 失败；切换会话/新建/离开页面丢弃待切换并恢复 picker。
- 防竞态：直接发送下一条消息与队列中的排队消息都会先等待待切换保存完成，再调用 `session_send`，保证下一轮使用新模型；`ChatHistoryProvider` 队列 drain 与页面共用一个 gate；模块内 `modelSwitchQueue.ts` 仅页面挂载期间注册。
- `refreshContext` 优先标注缓存中会话当前绑定模型，避免回合结束的迟到读取把切换后的 gauge 清空。

真实桌面验收（`chatq` 隔离流程，真实本地 magpie）：
- A（1M）下发送长文请求；运行中打开模型选择器选 B（GPT-6.1 Sol）：立即出现 toast `已选择新模型，当前回合结束后自动切换`，gauge 保持 `上下文 1M · 0% · 按 1M 模型窗口估算`，无“已切换模型” toast，无提前保存（截图 `chat-model-switch-queued.png`）。
- 回合结束后自动出现 `已切换模型：这条会话的下一条消息会使用新模型。`，picker 选中 `pi · auto/gpt-6.1-sol`，gauge 更新为 `上下文 922K · 1% · 已用 4,974 / 922K tokens`（截图 `chat-model-switch-applied.png`；刚完成瞬间先显示 922K 窗口估算，随后有界 stats 返回 used tokens）。
- 在该对话发送下一条短消息后，隔离 Pi JSONL 的 assistant 元数据确认新回合实际 `model=auto/gpt-6.1-sol`；未重建会话/未丢历史。
- 说明：如果切换的两个模型在目录中声明的上下文窗口本来就相同（例如 `auto/deepseek-v4.1-flash` 与 `group/gpt-6.3-astra-codex` 都是 1,000,000），窗口分母和压缩触发点按定义不会变化；应切换到窗口不同的模型验证。

## 4. 自动化验证

- Rust workspace（integration HEAD `40df55e`）：
  `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline --workspace --no-fail-fast`
  → exit 0；**1784 passed / 0 failed / 52 ignored**（日志 `/tmp/final2-rust.log`）。
- Frontend：integration 全量 **153 files / 1484 tests passed**（日志 `/tmp/final3-fe.log`）。首次全量曾遇到无关既有 flake `paste.test.ts`（`File.lastModified` 同毫秒导致 clone 去重失败），该文件隔离重跑 4 passed，随后全量复跑通过。
- Frontend build：`npm --prefix frontend run build` exit 0（tsc + vite，只有既有 chunk-size 提示）。
- 普通 Agent 浏览器回归：`node scripts/browser-runtime-check.mjs` exit 0（`{"ok":true,...}`）。
- `git diff --check`：exit 0。

## 5. 限制

- 真实桌面已覆盖：顶栏可见/拖动、等待 🤔 → 流式 💬、运行中选模型排队 → 回合结束自动切换 1M→922K → 下一轮 Pi 实际模型 B；其他工具类别（🌐/📖/🔍 等）的 450ms 停留与切换由自动化测试覆盖，未逐一截图。
- 队列中的模型选择保存在页面内存：切换会话/离开页面会丢弃并恢复真实绑定；保存被拒绝会回滚并提示，不自动重试。
- `CHAT-MODEL-SWITCH-02` 为前端修复，宿主仍然拒绝运行中 rebind；运行中的回合保持启动时模型。
- Windows/Linux/macOS x64 真机未验证；macOS 上使用隔离 app 与本地 magpie 验证。

## 6. 最新 DMG

- 路径：`/Volumes/work/anvil-target-integration/release/bundle/dmg/Anvil_0.1.53_aarch64.dmg`（96.87 MiB）
- SHA-256：`772c9c3cccb1aaa4ade52f17ea023f63a6b902bb9865576175142ac52546f1e8`
- `hdiutil verify` VALID；`codesign --verify --deep --strict` 通过（ad-hoc 未公证）；bundle id `app.anvil.desktop`
- 打包前端资产：`SuperbotPage-BFutms70.js` / `SuperbotPage-mBYYL68p.css`、`main-Do4guGkT.js`、`client-BxXAUvHx.js`；已确认包含 `chat.live.modelQueued` 文案与 `anvil://superbot-busy`/顶栏新代码；bundled Pi `1.11.0` + Node `v24.16.0`。