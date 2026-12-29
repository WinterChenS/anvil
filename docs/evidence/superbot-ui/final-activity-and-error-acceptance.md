# 子 Bot/后台任务面板精简 + 模型错误/429 可见性验收

日期：2026-12-29
分支：`integration/pi-superbot-candidate`
验收提交：`a709c66`（`CHAT-ACTIVITY-SIMPLIFY-01`）、`6773a09`（`CHAT-ERROR-SURFACE-01`）
隔离环境：`.tmp/anvi-arch-e2e/AnvilAnviArchE2E.app`（bundle id `app.anvil.desktop.modeltabe2e`，独立 data/home/workspace），桌面交互 `agent-desktop`。未触碰真实 `/Applications/Anvil.app`、真实 PID、`~/.anvil`、`~/.pi`、真实账户凭证。

## 1. 子 Bot / 后台任务面板精简（`a709c66`）

根因：列表行同时展示 kind/mode 徽标、worker 名称、长任务行、`请求模型：未指定 · 实际模型（上游回报）：…` 证据行、turn/step、`状态来源：运行时事件` 与 elapsed，信息过载；用户只需要任务名称、运行模型 id、状态。详细证据本来就在点击打开的 `SubAgentDrawer` 里。

实现：
- `SubAgentRow` 改为两行紧凑结构：主行任务名称（单行省略、title 完整），次行状态点 + 实际模型 id（优先 upstream reported/effective → resolved → 具体 requested → view.model → `尚未确认`）+ 本地化状态（运行中/已完成/失败）。
- 移除列表行中的 `子 Bot`/mode 徽标、step/turn 计数、`请求模型`/`实际模型（上游回报）` 冗长证据行、`运行时事件`/`host_binding` 来源、elapsed；保留点击进入抽屉（完整模型证据/思考档/步骤等仍在）、归档按钮和已归档展开。
- 背景任务行同样只保留任务名 + 模型 id（存在时）+ 状态；NativeRunRow 保留任务/模型/状态，原有证据面板和 `NativeRunControls` 收进可展开的“控制与证据” `<details>`，功能不丢失。
- 新增 i18n key `chat.native.row.details`（zh/en 同步），CSS 改为紧凑语义 token 样式。

真实桌面验收（`panelvis` 隔离流程，真实本地 magpie 模型，提示模型用 subagent 工具并行启动两个子代理）：
- 面板截图 `docs/evidence/superbot-ui/chat-activity-panel-simplified.png`：每行仅见任务名称（如“只回复一个词：beta…”）、模型 id（如 `magpie/auto/deepseek-v4.1-flash`）或 `尚未确认`、状态（运行中/已完成/失败）；不再出现 `请求模型`/`实际模型（上游回报）`/`未指定模式`/`同步`/`运行时事件`/elapsed 等噪音。
- 自动化：`subagent.test.tsx`/`subagentNative.test.tsx` 覆盖紧凑行、模型回退链、点击行打开抽屉仍显示完整证据、原生控制仍可用；新增 `chat-activity-simplify` 6 个断言；全量 153 files/1490 tests（合并前 worker 运行）。

## 2. 模型错误 / 429 不再静默消失（`6773a09`）

根因（已先复现/追溯）：
1. Pi RPC 将 provider 错误（含 HTTP 429）作为 assistant message（`stopReason:"error"`, `errorMessage:"..."`）返回；重试耗尽后发出 `auto_retry_end {success:false, finalError}` 与 `agent_settled`，进程以 0 退出。`crates/anvil-session/src/adapters/pi.rs` 只把 `turn_end` 转成 `MessageCompleted`，从不把最终 `stopReason:error` 记为运行失败，于是 `RunOutcome` 是 `Completed`、无 error、无 assistant 文本；宿主 ledger 里 run 标记 completed 且没有消息，UI 什么都没有/回复消失。
2. `auto_retry_start` 只作为 `{type:"auto_retry",...}` 未知事件用于清除流式草稿；`auto_retry_end` 掉进通用 unknown 丢掉 `finalError`。
3. 前端 `useChatSession.send` 的 `Promise.race([sendPromise, terminal.then(()=>null)])` 在终态事件先到时只拿 `report=null`，忽略 `turn_completed {status:'failed', error}`；`turnFailure` 被置空。
4. 失败的 run 的 `runs[].error` 从未在 transcript 渲染；页面切换/重启后失败记录完全不显示。

实现：
- **Rust Pi adapter**：`auto_retry_start` payload 增加 `phase:"start"`（保留 type/message/attempt/maxAttempts）；新增 `auto_retry_end` → `{type:"auto_retry", phase:"end", success, attempt, finalError}`；RPC 循环跟踪最终 `turn_end` 的 `stopReason/errorMessage`（重试后成功会清除；`auto_retry_end success:true` 清除；失败保留 `finalError`/`retry_error`），结束时若无其他 failure 且最终 assistant 为 error，则返回 `RunStatus::Failed` 并带经过脱敏/截断（600 字符、Bearer/key 前缀遮蔽）的 provider 错误文本，即使 Pi 以 0 退出。成功重试仍为 Completed；`length` 截断仍 Completed；用户 abort 仍 Aborted。
- **Frontend live failure**：`send` 捕获终态 ledger event，结合 send report / terminal payload / 最终 `session_detail.runs[].error` 得出 failure；终态先到也不会丢失错误；stop/abort 不算失败。真实错误卡显示 `本轮失败`/`本轮未能完成` + 完整 provider 错误文本 + 重试按钮，页面不再空白或回复消失。
- **Persisted failure**：从 `live.current.runs` 读取失败 run 的 `error`，在 transcript 中渲染持久失败卡（`chat-run-failure`，即使没有 assistant 文本/parts），刷新/切换会话/重启后仍可见；与 live 卡按 runId 去重。
- **Retry notice**：运行中最新 `auto_retry phase:start` 时显示 `模型请求失败，正在重试（attempt/maxAttempts）` + provider 错误文本；重试成功/后续回答出现后隐藏，重试耗尽则由最终失败卡显示错误。
- 新增 zh/en i18n `chat.live.retrying` / `chat.live.retryingPlain`，同步 CATALOGUE。

真实桌面错误注入验收（隔离 app，错误注入端点为本机 HTTP 429 stub，**不是**模型成功 mock；真实模型路径仍打本地 magpie）：
- 发送「测试 429」后，HTTP 端点对每次请求返回 429；界面依次显示 `模型请求失败，正在重试（1/3）`、`（2/3）`、`（3/3）` 及 429 错误文本（截图 `chat-429-retrying.png`）。
- 重试耗尽后显示 danger 失败卡「本轮未能完成」+ `429: {"message":"Rate limit exceeded: too many requests (HTTP 429)",...}` +「重试」按钮；用户消息保留，不再无提示消失（截图 `chat-429-failure-card.png`）。
- 关闭并重启隔离 app 后会话自动恢复，失败卡仍显示「本轮未能完成」和同一 429 错误（截图 `chat-429-persisted-after-restart.png`）；证明失败写入 `runs.error` 并持久显示。
- 请求日志确认 Pi 实际发起 4 次请求（首次 + 3 次自动重试）均到达 429 端点。

## 3. 自动化验证（integration HEAD `6773a09`）

- Rust workspace：
  `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline --workspace --no-fail-fast`
  → exit 0；**1790 passed / 0 failed / 52 ignored**（`/tmp/final4-rust.log`）。新增 6 个 adapter/translate/假 Pi RPC 脚本失败与重试测试。
- Frontend：`npm --prefix frontend test -- --run` → exit 0；**154 files / 1497 tests passed**（`/tmp/final4-fe.log`）。新增 `errorSurface.test.tsx` 6 个 + `answerReconcile` 1 个 + 活动面板 6 个。
- Frontend build：exit 0（`/tmp/final4-build.log`）。
- 普通 Agent 浏览器回归：`node scripts/browser-runtime-check.mjs` exit 0（`{"ok":true,...}`）。
- `git diff --check`：exit 0。

## 4. 最新 DMG

- 路径：`/Volumes/work/anvil-target-integration/release/bundle/dmg/Anvil_0.1.53_aarch64.dmg`（96.89 MiB）
- SHA-256：`386b3378a1f727d80b1a316751fc9eae2948d777f23621cdc6fd71aa6182fd78`
- `hdiutil verify` VALID；`codesign --verify --deep --strict` 通过（ad-hoc 未公证）；bundle id `app.anvil.desktop`
- 打包前端资产：`SuperbotPage-DuNvxE4e.js` / `main-CV3F03I7.js` / `client-BIPwCygd.js` / `main-DtxHrJeY.css`；已确认包含重试/失败文案与精简活动面板 testids；bundled Pi `1.11.0` + Node `v24.16.0`。

## 5. 限制

- 错误路径桌面验收使用本地 HTTP 429 注入端点（明确披露），不是真实模型配额/限流；正常模型与子代理验收使用真实本地 magpie。
- 持久失败卡只显示错误文本，不提供重试按钮；重试按钮在 live 失败卡上（最后一次失败重试/新消息可重试）。
- NativeRunRow 的控制与证据收进折叠 disclosure，需展开后操作；SubAgentDrawer 详细证据保持不变。
- 未展示的模型 id 用 `尚未确认` 表示（旧事件缺少上游模型回报时诚实显示，不猜测）。
- Windows/Linux/macOS x64 真机未验证。