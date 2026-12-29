# 最终交互与真实站点验收（流式 / 动态 emoji / steering / 外部路径 / 直连浏览器）

日期：2026-12-29
分支：`integration/pi-superbot-candidate`
验收提交：`a540fa8`（`STREAMING-01`，含此前 `3c06d8c` EXTERNAL-PATH-01、`80bb49b` LOADING-REPLACE-01、`b1ffa07` BROWSER-DIRECT-01、`487a0f4` TURN-STEER-01、`a032105` MODEL-DSML-01、`6e6d4c1` BUSY-EMOJI-DYNAMIC-01）
隔离环境：`.tmp/anvi-arch-e2e/AnvilAnviArchE2E.app`（bundle id `app.anvil.desktop.modeltabe2e`，独立 appData/workspace），真实本地 magpie `http://127.0.0.1:3425/v1` 模型 `auto/deepseek-v4.1-flash`，桌面交互用 `agent-desktop`；未触碰 `/Applications/Anvil.app`、真实运行 PID、`~/.anvil`、`~/.pi`。

## 1. 自动化验证（integration HEAD `a540fa8`）

```text
CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 \
  cargo test --locked --offline --workspace --no-fail-fast
-> exit 0；passed=1783 failed=0 ignored=52
   日志：/tmp/final-stream-rust.log

npm --prefix frontend test -- --run
-> exit 0；152 files / 1459 passed
   日志：/tmp/final-stream-fe.log

npm --prefix frontend run build
-> exit 0；dist 构建成功

node scripts/browser-runtime-check.mjs
-> exit 0；{"ok":true,...}

git diff --check -> exit 0
```

## 2. 真实桌面流式回复（STREAMING-01）

隔离 app 新流程 `streamvis`，发送长文请求（约 300 字，不调用工具）：

- 第 14 秒截图 `streaming-live-desktop.png`：assistant 气泡已实时出现并停在半句「……像有人替」，同时尾部仍显示 🤔 + 三点 loading pill；最终完整回复 314 字符由 snapshot 正式消息替换，无重复。
- 另外两轮长文回复分别 303 / 276 字符，等待模型首 token 约 12–14 秒期间保持 🤔 pill；收到 delta 后逐字增长，最终只保留一条正式 assistant 消息。
- 自动化补充：`pi.rs` 8 个 extractor 测试、2 个真实子进程 streaming/cancel 测试、`agent_loop_tests.rs` 5 个流式/工具/重试/steering/stop 测试；前端 `streaming.test.tsx` 8 个解析/reducer/订阅/渲染/竞态/steering/禁用/滚动跟随测试。
- 截图：`docs/evidence/superbot-ui/streaming-live-desktop.png`（仅窗口内 UI，无凭证）。

## 3. 真实桌面 steering 竞态（TURN-STEER-01 + STREAMING-01）

同一隔离 app，发送长文请求后约 12 秒（流式草稿生成中）发送补充「算了，改成只写一句话：雪山日出很美。」：

- 发送后立即截图 `steering-clears-old-stream-desktop.png`：旧流式草稿消失，新用户消息按时间顺序出现在最新位置，尾部重新显示 🤔 + 三点 pill。
- 最终 state：该轮只新增 1 条 assistant 消息 `msg-9` 长度 15，内容「好，那就一句话：雪山日出很美。」；两条用户消息 `msg-7`/`msg-8` 保留，旧的长文草稿未落盘、未出现系统错误、无重复旧回复。
- 自动化覆盖：无效 JSON 重试前清草稿、模型错误先清草稿、steering 不取消进程且新 streamId 使用 steering messageId、stop/disable 清草稿且不落 state。

## 4. 动态 emoji 与工具分类（BUSY-EMOJI-DYNAMIC-01）

- 后端 `BusyOperation` 分类（thinking/browser/search/read/write/subagent/schedule/memory/approval/tool/channel/meeting）在每次模型调用/工具执行/审批等待更新并通过 session-only snapshot `busyOperation` 下发；前端 12 类 allowlist、未知回退、旧任务回退均有测试。
- 真实桌面流式等待与 steering 重试截图中均可见 🤔 pill；`streaming.test.tsx` 验证 browser 工具执行时 pill 切换为 🌐 且不重挂载、审批等待显示审批类 emoji 后恢复工具类。

## 5. 直连浏览器 + DSML 兼容（BROWSER-DIRECT-01 + MODEL-DSML-01）

- 隔离 app + 合成站点（`/login?next=/logs` SPA、Synthetic Log Hub、`/promo` 注入、`/pay` 计数）：首轮模型返回 DeepSeek DSML 原生工具调用标记，host 归一化为 canonical `tool_calls` 后执行 `browser.open/act/observe/act/text`，成功登录并加载 ILOG-7421，再点击「加载更多」加载 ILOG-7422；无「模型输出无效」系统错误，无 `/pay` 请求。
- 模型回复正常流式出现；已保存凭证由 host-only 注入，未进入模型上下文/事件/日志；普通 Agent `browser-runtime-check` 通过，Anvi 不触碰 `active_tab`。

## 6. 外部路径审批（EXTERNAL-PATH-01）

- 隔离 app 真实桌面：请求读取工作区外目录时出现真实审批卡「允许访问工作区外目录」；批准后 `workspace.list`/`workspace.read` 读取外部只读文件成功，同一根目录再次读取不再弹卡；`approvalHistory` 记录 approved、scopeKey 审计；`workspace.write` 永不写外部路径；重启清空 runtime-only 外部根。

## 7. 真实站点最终复测（隔离 app + 用户授权站点）

- 使用最终 `a540fa8` 版本，向隔离 app 发送用户授权的真实登录请求（凭证仅留在隔离运行内存与加密存储，不打印/不提交/不截图；测试后删除流程目录）。
- 模型通过直连 `browser.*` 完成页面打开/观察/点击 PC 版切换/读取；最终单条 assistant 回复确认已登录并停在「日志管理」页面，可见审计日志列表（登录记录、操作人、结果等）；无「模型输出无效」系统错误，无凭证明文进入 logs/events/audit（脚本检查 `leaks=[]`）。
- 说明：在同一最终版本上首次隔离尝试曾遇到模型连续返回非 JSON 文本触发的通用「模型输出无效」错误（既有单次格式重试未纠正）；重新发起后正常完成。属于本地模型偶发格式偏差，未发现页面/工具/凭证链路失败，后续可作为格式兜底增强项跟踪。

## 8. 产物与 DMG

- 最新 DMG：`/Volumes/work/anvil-target-integration/release/bundle/dmg/Anvil_0.1.53_aarch64.dmg`（96.89 MiB）
- SHA-256：`1c96a841187c720467b3c0c01a9baa0e0147985ddbfa2e1e661ec1ab733f226b`
- `hdiutil verify`：VALID；`codesign --verify --deep --strict`：valid on disk / satisfies its Designated Requirement（ad-hoc，未公证）；bundle id `app.anvil.desktop`；前端产物 `SuperbotPage-DNcCMXQe.js` / `SuperbotPage-CRlee7Ku.css`；bundled Pi `1.11.0`（`@earendil-works/pi-*`）、Node `v24.16.0`。

## 9. 限制与清理

- 流式草稿为瞬态，刷新/重连后等待最终消息；code fence/DSML/纯文本/非字符串 `reply` 不流式；stream 文本 16k 上限。
- Windows 10 22H2 / Linux / macOS x64 真机未验证；原生执行默认仅 macOS arm64。
- 已停止本次隔离 app/fixture 进程并清理含真实输入的临时流程目录与临时调试文件；`caffeinate` 由本流程启动的 PID 结束后清理。
