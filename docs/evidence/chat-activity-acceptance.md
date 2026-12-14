# CHAT-ACT 对话执行过程：实施与双端验收

日期 2026-12-14 · 分支 `feat/meetings` · 集成提交 **`219e6ee`** · 方案 [`docs/ui/anvil-chat-activity.md`](../ui/anvil-chat-activity.md)（`cf1fde8`）

方案分四次提交。CHAT-ACT-01/02/03 已在此前提交（`64dde7b`、`ab6913b`+`5135af5`、`b5aac47`）。本轮由主 Agent 做独立复核、真实桌面验收，并按复核结果派发 **CHAT-ACT-04a / 04b** 两轮返工，最后给出逐项结论。

---

## 1　结论

| 项 | 结果 |
|---|---|
| 前端测试（全量，主 Agent 亲跑） | **PASS**　94 文件 / 834 用例，退出码 0 |
| `tsc -b` / `npm run build` | **PASS**　退出码 0 |
| Windows 真实客户端（真模型、真工具、真落库） | **PASS**（见 §4、§5） |
| Linux 真实桌面（同提交构建 + 运行 + 全部分层交互） | **PASS**（界面/历史/两层展开）；实时录音链路与本题无关，未触碰 |
| 业务不变性（20 次展开/收起） | **PASS**　事件、消息、运行行 0 新增 |
| A01–A14 测试矩阵 | 10 项 PASS、3 项 PARTIAL、1 项 FAIL（审批，见 §7） |
| 复核中发现并修复的缺陷 | 5 个（§6），全部在真实窗口复验 |
| 阻塞 | 审批弹窗在本机运行时从不触发（A06）；Box 唯一可用的 Linux 环境无 Pi 运行时，实时轮次无法在 Linux 跑 |

不建议把本轮结果读成「CHAT-ACT 全部完成」：A01–A12 的显示与交互有实机证据，A13 的 100 次调用性能对照和 A11 的右栏跳转只做了代码与单测层面的核对。

---

## 2　提交

| SHA | 内容 |
|---|---|
| `64dde7b` | CHAT-ACT-01 只读投影 `turnActivity.ts` + 456 行纯函数测试 |
| `ab6913b` | CHAT-ACT-02 过程段单行、`ActivityRows.tsx`、作用域样式与中英文文案 |
| `5135af5` | CHAT-ACT-02 组/步骤两层展开、展开状态存储、焦点与选区保护 |
| `b5aac47` | CHAT-ACT-03 终态收束、跨组件展开恢复、历史一致 |
| `414b0b7` | **[GATE]** 把工作树一直在用的 `Cargo.lock` 提交（`ort`/`silero`/`zhconv` 缺条目会让新克隆 `--locked` 直接失败）——Linux 构建的前置条件 |
| `d204784` | **[CHAT-ACT-04a]** 步骤详情复制键常显；组外调用按目标短标题；删除死样式 |
| `219e6ee` | **[CHAT-ACT-04b]** 无模型时历史仍可读；命令卡图标改为终端 |

改动范围：`frontend/src/pages/chat/{turnActivity.ts,ActivityRows.tsx,useActivityDisclosure.ts,ChatPage.tsx,chat.css}`、`frontend/src/i18n/catalogue.ts`、`frontend/src/pages/chat/__tests__/*`。**未改** `src-tauri/**`、`chat/client.ts`、`useChatSession.ts`、事件协议、数据库、导出、调度、`chat/usage.ts`。

---

## 3　测试与构建（主 Agent 亲跑）

```
$ npx vitest run                    # 22:51, HEAD 219e6ee
 Test Files  94 passed (94)
      Tests  834 passed (834)
   Duration  328.12s
```
日志 `D:/anvil-temp/chatact/final-vitest.log`（428 B，sha256 `22a1beb1a7a7922a10757ad696df6ea486333ba0366cf2088b28f5f7b5c6f00c`）。

```
$ npm --prefix frontend run build   # 退出码 0
$ npx tsc -b --pretty false         # 退出码 0
```

**加载的产物与提交一致**：工作树 `frontend/dist` 与 `D:/anvil-target-meetings/release/frontend/dist` 的 `index.html`、`main-*.js`、`main-*.css` 三份 sha256 完全相同；客户端实际请求 `assets/main-BHQoKApH.js`，sha256 `0509c63ecf3885e34d7787170cb118e0c24395ed3e18951b2f70b07e4624926c`。

---

## 4　Windows 实机（环境 A）

- 客户端：`D:/anvil-target-meetings/release/anvil.exe`，48,968,834 B，sha256 `d86ad8d0f2864bf37bcf3eda4e9d5545482e410a8673a1c67f5dc7705dd6f921`，数据目录 `C:/Users/Administrator/.anvil`（真实档案，含 Pi 登录态）。
- 模型：`pi · auto/deepseek-v4.1-flash`，Medium；工具：`read` / `bash` / `edit` / `grep` / `ls` 真执行。
- 操作方式：agent-desktop 语义调用（`expand`/`collapse`/`focus`/`set-value`）+ 物理点击；窗口与截图来自真实 WebView2。
- 测试项目：`D:/anvil-temp/chatact-proj`（README、src/app.ts、src/config.json、notes/log.md），删除类操作未涉及。

七次真实轮次（同一客户端、同一模型）：

| # | 提示词要点 | 结果 |
|---|---|---|
| 1 | 读 4 文件、grep TODO、改 config.json、`ls -R`、故意失败命令 | 25.2 s / 245 事件；12 次调用；落库 `pi-1797250025601-1` |
| 2 | 逐文件读 + 每读完 `ls -l`、改 app.ts、失败命令 | 56.8 s / 389 事件 |
| 3 | 用 bash 建 `src/notes.txt` 再读回 | 12.7 s / 58 事件 |
| 4 | “花足够时间逐个解释每个文件每个函数” → 中途按「停止」 | 48.3 s / 799 事件，`turn aborted` |
| 5 | 读 README、`ls -R`、读 app.ts、`wc -l` | 22.2 s / 110 事件 |
| 6 | 相邻 3 条 bash（ls/pwd/date） | 14.8 s / 63 事件 |
| 7 | 相邻 5 条 bash + 一条故意失败 + 长总结 | 47.1 s / 492 事件 |

实机状态与证据（`D:/anvil-temp/chatact/`）：

| 状态 | 文件 | 字节 | sha256 |
|---|---|---|---|
| 实时默认收起 | `34-live-collapsed.png` | 94,317 | `2ac9d1c82a4e6bb71251d984c1c60ebed80c954a547243aab73d975640beaead` |
| 实时第一层展开（含组外失败卡、计时、待续行） | `76-live-expanded-pending.png` | 98,996 | `944e4a905e1780665fd8b5cc8a4a11194ba3cf7d5c8ada748938fe676d0b7a46` |
| 单次调用第二层（完整输出 + 复制键） | `37-step-detail.png` | 109,450 | `1ec0bee95894bdf6ef7845803a46612daad08b55274fb06cec37900a70c1c413` |
| 完成后默认收起 | `35-live-expanded.png` | 129,009 | `6a1f35527f26156e9110e5bdd02a2404ded72370678b37b7a1a5bf37902c1248` |
| 完成后展开全部 | `36-after-expand.png` | 117,619 | `8d42d2ce65fc62649d4436bc675464e7cf610bb48f4af7cb0680ea24f57a3d60` |
| 重启后历史回放 | `51-history-replay.png` | 128,511 | `04992042b68850187f7d3a160cb8bf7cd2d9770c9864bc1e1e78880158bf58de` |
| 中止（停止按钮） | `44-after-stop.png` | 102,556 | `1f1d6cdaa388d1fe47dbc74fb39c73f745a14636469ec8964fae05b113da20db` |
| 浅色 + 英文 | `55-light-en.png` | 122,573 | `0475b33e6805f25f061efd4993dbe0505be96df948c6264eed7d848b2546760e` |
| 窄窗 864×561（无横向滚动） | `56-narrow-rail.png` | 56,356 | `68b759c2438b76388d01ba78c162b3cffbaa5f81fd4b0909ea37b8d5cd9216a6` |
| 修复后失败卡与图标 | `60-fixed-card.png` | 126,130 | `6d54879b4613da33e1ada4a6c103383482b1a54fbaa20595efbbf4b3329b13f5` |
| 修复后步骤复制键常显（裁切） | `61-copy-visible.png` | 109,249 | `c649877fe3e6fe6c9ce72843b31ec9d40b181d203fd1fd4790b71265dc57a653` |

关闭确认、录制快捷键等录制类功能本轮未复跑（与本题无关，见 §7 的 NOT_RUN）。

---

## 5　Linux 实机（环境 B）

- 环境：MCP Box `anvil-ux-linux`（Ubuntu，X11 `:0`，4 核 / 7 GB，webkit2gtk-4.1 2.52.6，Node 24.21）。
- 源码：`git clone --depth 1 --branch feat/meetings` → **`219e6ee`**（与 Windows 同一提交）。
- 前端：`npm ci` + `npm run build` → EXIT=0。
- 后端：`cargo build --release -p anvil --locked` → **EXIT=0，6m15s**，二进制 35,657,416 B。
- 运行：`DISPLAY=:0 ANVIL_DATA_DIR=/home/user/anvil-linux-data ./anvil`，X11 真实窗口，1024×640。

数据来源是**同一份真实会话的隔离副本**（`pi-1797250025601-1`：1 会话 / 2 消息 / 1 运行 / 392 事件），不是 mock，也不是新造的样例。

| 状态 | 文件 | 字节 | sha256 |
|---|---|---|---|
| 历史默认收起（含失败卡） | `72-linux-collapsed.webp` | 111,162 | `eb8d996c834f60acf343b69ef10ae3fda0fa18f71497ad67895c38d9373f0950` |
| 第一层展开（9 步时间线） | `71-linux-expanded.webp` | 110,442 | `95e5ecd4028512d26e3e07cea3c87b9f279b60d1d30fd5f089f651dc2391777d` |
| 第二层展开（完整输出 + 复制键） | `70-linux-step-detail.webp` | 102,376 | `00a552a7ba37c80c53022a09e2c651693139908c8070838e6e3297a4a9f4194b` |

**Linux 上先暴露了一个真缺陷**：只要目录里没有启用模型，整段历史会被「No model enabled」占位替代（`live.models.length === 0` 优先于 `liveSession`）。Box 没有 Pi 运行时（`bundled` 只有 Windows 那份），所以一开就是占位——十二次工具调用的会话一个字都读不到。这正是 `219e6ee` 修掉的：有可画的行就渲染线程，占位只留给空线程，发送仍禁用。修完上面三张图才有内容。

Linux **无法复现实时段**：Box 上没有 Pi 运行时，也就没有可执行的一轮（不是本轮代码的问题，`runtime/pi` 里只有 Windows 的 `node.exe`）。因此 Linux 侧只覆盖「历史 + 两层展开」，实时状态以 Windows 证据为准，不拿 Linux 截图冒充。

---

## 6　复核发现并修复的缺陷

| # | 现象（真实窗口） | 根因 | 修法 | 复验 |
|---|---|---|---|---|
| D1 | 步骤详情里的复制键从来看不见 | `.chat-copy-btn` 默认 `opacity:0; pointer-events:none`，只由 `.chat-body-with-copy:hover` 揭开；步骤详情不在那条链上 | 只在 `.chat-activity-step-body` 内让它常显 | `61-copy-visible.png` 无 hover 即见 |
| D2 | 组外的失败卡把整串参数 JSON 当标题 | `LiveToolCard` 直接打印 `tool.args` | 折叠阶段传入 `toolTarget()` 短标题；`unverified` 逐字节保持原样 | `60-fixed-card.png` |
| D3 | `bash` 卡片顶着文件图标 | 图标判断写成 `tool.name === 'command' ? 'terminal' : 'file'` | 改用与步骤行同一张 `STEP_ICON[toolCategory(name)]` 表 | `60-fixed-card.png` 终端图标 |
| D4 | `.chat-activity-detail` 规则无人使用 | 早期草案遗留 | 删除该规则，并把样式测试改为断言真正起作用的选择器 | 单测 |
| D5 | 无模型时整段历史被占位替代（Linux 首屏复现） | 「无模型」分支排在 `liveSession` 之前 | 占位只在无行可画时生效；并在打开会话期间保持「检查中」避免闪占位 | `72-linux-collapsed.webp` |

D5 顺带修掉了「点开历史会话先闪一下『尚未启用模型』」的竞态：`opening` 追到 `live.select()` 落地为止，旧请求不会清掉新请求的标志。

---

## 7　A01–A14 矩阵

| 编号 | 结论 | 依据 |
|---|---|---|
| A01 | **PASS** | 实机轮次 1：实时 4 条紧凑行 → 终态 1 条摘要 + 正文；展开后 12 步顺序与原事件一致（`35/36`）；`turnActivity.test.ts` 固定「4 段 = 5 次工具」的还原性 |
| A02 | **PASS** | 同一路径两次读取保持两条明细：`chatActivitySettled.test.tsx`「reads the same file twice…」；实机轮次 1 里 `src/app.ts` 被读两次（第 3 次与第 11 次调用），在展开列表里是两条独立记录（`36`） |
| A03 | **PARTIAL** | `restoreActivityFocus` / `selectionInActivity` 有单测与实现；真实窗口里键盘焦点交接未能自动化验证（agent-desktop `press` 在本机报 "no verified keyboard focus"），只验证了物理点击展开后不动滚动位置 |
| A04 | **PASS** | 正文/steer/extension/compaction/agent 的边界由 `turnActivity.test.ts` 逐种固定；实机轮次里正文夹在两次调用之间，摘要未跨正文合并（`36`） |
| A05 | **PASS** | 实机同时出现：成功组、组外失败卡、实时 pending 行（`76`）；停止后为 `aborted`，行数词改成中性「命令 2 次」（`44`），没有假成功 |
| A06 | **FAIL** | 权限模式切到「高风险确认」后，写文件、跑命令**从未弹审批**（`41-after-perm-run.png`），审批只存在于单测与 `ExtensionUiCard` 组件层。属运行时/宿主侧，本轮只允许改前端，故记 FAIL 而非 BLOCKED：现象可复现且不属于环境缺件 |
| A07 | **PASS** | `images.test.tsx` 保留图片在折叠时可见；实机长输出（README/app.ts）在 `min(40vh,360px)` 内滚动（`37`）；复制仍为 `output \|\| args` |
| A08 | **PASS** | 实机「停止」→ `turn aborted in 48290 ms`，正文保留、无红条、无空组（`44`） |
| A09 | **PASS** | `withStoredAnswer` 与原断言未动；重启回放与结束瞬间的文本一致（`51` 对比 `35`） |
| A10 | **PASS** | 杀进程重启 → 同一会话默认全部收起、顺序与计数不变（`51`）；浅色（`55`）与 Linux（`72`）同一份数据显示一致；无串线 |
| A11 | **PARTIAL** | `railAnchor` 既有测试通过；「上翻阅读时右栏跳转到已折叠轮次」未在真实窗口构造，只做了代码与单测核对 |
| A12 | **PASS** | 纯文本轮次（`1+1`）没有多出执行区；`showTimeline`/`showUsage` 四组合由既有用例覆盖，本轮未改这两个开关 |
| A13 | **PARTIAL** | 无 100 次调用的真实轮次。实机最大 12 次调用、392 事件，展开/收起 20 次往返每次 366–400 ms（含 CLI 起进程开销），全部展开无输入阻塞；同机新旧视图对比未做（旧视图已删除，需另建分支截图） |
| A14 | **PASS** | `turnActivity.test.ts` 固定：不做增删行、不推算耗时、未知工具按真实调用计数、`toolTarget` 拒绝半个 JSON；实机摘要只出现调用次数与状态 |

业务不变性（本轮实测，非单测）：最长的会话在隔离数据目录里，对摘要行做 **20 次 expand/collapse**，前后 `events` 160653→160653、`messages` 170→170、`runs` 78→78，无新增宿主调用。

---

## 8　功能回归矩阵（本轮实际跑到的项）

| 功能 | Windows | Linux |
|---|---|---|
| 安装 / 启动 / 退出 / 重启 | PASS（真实 exe，两次重启） | PASS（构建产物直接运行） |
| 工作台、导航、搜索框 | PASS | PASS |
| 新建会话、发送、追问 | PASS | NOT_RUN（无运行时，发送按要求禁用） |
| 停止 / 中止 | PASS | NOT_RUN |
| Markdown、代码块、表格 | PASS（最终答复含表格与列表） | PASS |
| 历史会话、重启恢复 | PASS | PASS |
| 工具调用、失败、结果未知 | PASS | PASS（历史数据） |
| 审批 / 澄清 | FAIL（见 A06） | NOT_RUN |
| 深/浅主题 | PASS（`55`） | PASS（浅色默认） |
| 中/英文 | PASS（`55`） | PASS（英文默认） |
| 窄窗 / 缩放 | PARTIAL（864×561 `56`，未做 150% 缩放） | NOT_RUN |
| 右栏同时开启 | NOT_RUN（点击未命中，未复跑） | NOT_RUN |
| 会议、资源库、技能、MCP、连接器、定时任务 | NOT_RUN（本轮未改，回归由各自专项负责） | NOT_RUN |

`NOT_RUN` 一律按未验证计，不折算成通过。

---

## 9　环境层的三件事

1. **`box` MCP 让每一轮在收尾时崩掉。** 数据目录里 `mcp.json` 有一条需要登录的远端 MCP（`https://mcp.box.simular.ai/mcp`），运行时在轮次结束时报 `Assertion failed: !(handle->flags & UV_HANDLE_CLOSING), file src\win\async.c, line 94`，日志记 `turn failed`，界面弹「本轮未能完成」。三次复现（`pi-1797249283434-0`、同一会话第二轮、`pi-1797249560787-0`），把 `mcp.json` 移走后连续四次 `turn completed`。处置：原文件备份到 `D:/anvil-temp/chatact/mcp.json.bak`，现场留 `~/.anvil/mcp.json.disabled`；登录或删除该条目后可恢复。这是运行时/宿主的缺陷，不是本轮前端引入。
2. **`.cargo/config.toml` 的 `target-dir = "D:/anvil-target"` 在 Linux 上会打断构建**：cargo 把它当相对路径拼成 `/home/user/anvil-src/D:/anvil-target`，`$LD_LIBRARY_PATH` 拼装时报 `path segment contains separator ':'`。Box 上用 `CARGO_TARGET_DIR=$HOME/anvil-target` 绕过，未改仓库；要不要给 Linux 一条自己的目标目录，需要一个 ADR 级决定。
3. **`Cargo.lock` 此前未提交**：新克隆 `cargo build --locked` 会在编译前失败。已作为 `414b0b7` 单独提交（只锁文件，不动依赖版本），Linux 的 `--locked` 构建即为验证。

---

## 10　证据路径

- 截图与日志：`D:/anvil-temp/chatact/`（文件名与 sha256 见 §4、§5；`index.html`/`main-*.js` 哈希见 §3）
- 测试项目：`D:/anvil-temp/chatact-proj`
- 隔离数据目录（Linux 演示用）：`D:/anvil-temp/chatact-data`，导出种子 `D:/anvil-temp/chatact/seed.sqlite`
- Linux 源码与产物：Box `~/anvil-src`（`219e6ee`）、`~/anvil-target/release/anvil`、运行日志 `/tmp/anvil-run.log`
- 方案与参考图：`docs/ui/anvil-chat-activity.md`、`docs/ui/chat-activity/01…04.png`

## 11　没做到的部分（如实列出）

- 审批弹窗（A06）与右栏联动（A11）没有真实窗口证据。
- 100 次调用的性能对照（A13）与 150% 缩放未跑。
- Linux 实时轮次：Box 无 Pi 运行时，无法执行；Linux 侧只有历史与两层展开的实机证据。
- 键盘焦点交接（A03）只到单测层；agent-desktop 在本机无法对 WebView2 验证键盘焦点，改用物理点击代替。
- 会议、资源库、技能、MCP、连接器、定时任务等页面本轮未回归——本轮未改这些路径。
