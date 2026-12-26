# SUPERBOT-BROWSER-04 真桌面 / 真实 deepseek / 本地 fixture 验收记录

日期：2026-12-26（UTC+8）
工作树：`/Volumes/work/anvil-wt/pi-superbot-integration`（分支 `integration/pi-superbot-candidate`）
验收时集成 HEAD：`ca4d7e3`（`[SUPERBOT-BROWSER-04] Fix dedicated browser tab readiness and in-app blur cancellation`）
临时构建工作树：`/Volumes/work/anvil-wt/anvil-browser-b4`（detached，仅临时 2 行 gate-open 补丁，**未提交**，验收后已移除）

## 1. 结论摘要

| 项目 | 结果 | 证据 |
|---|---|---|
| 临时 gate-open 测试构建（2 行 diff 不提交；生产源 `native_execution_enabled()==false` / 默认 `legacy` 不变） | **PASS** | `temp-build.diff`、`metadata.json`、`.tmp/browser-b4/build-final.log`（exit 0，二进制/前端 SHA 见 metadata） |
| 真实桌面隔离 App + bundled Pi 1.11.0 + pi-subagents 0.91.0 + 真实本机 magpie `deepseek-v4.1-flash` + `/superbot` | **PASS** | `metadata.json`、`anvil.log` 启动断言 `executionEnabled=true`、截图/AX 摘要 |
| 真实浏览器成功流程（真实主 Bot 派发浏览器任务 -> 原生 `browser-operator` 多轮调用 `browser` 工具填写非敏感备注、点击继续、读取完成页 -> `structured_output outcome=done` -> 完成/队列回主 Bot/关闭专属标签） | **PASS** | 截图 `01`–`04`、`metadata.json`（task-3 completed、binding `49c74b53…` ownerSession `superbot:browser`、持久化 `outcome=done`、1 条 host_wake ledger） |
| 登录页强制 handoff + 凭证请求卡/动态弹窗（密码框页由宿主立即停止子代理，保留自有标签，不自动填/提交；截图弹窗字段为空） | **PASS** | 截图 `05`–`07`、`metadata.json`（task-7 handoff、`credential_request` site `http://127.0.0.1:18471`、fields email/password、resolvedAt null；binding `34ba49ea…` cancelled） |
| 真实 live steer（UI 任务补充要求经宿主可信控制写入 PI-07 文件 inbox；2 次 `subagent.steer.requested/routed/queued/delivered`，`status.json` `steering.recent` target delivered，模型继续到完成） | **PASS** | 截图 `08`–`10`、`metadata.json`（run `a05a79a0…` 2 次 delivered、source `anvil-host-ui`、task-10 completed、`outcome=done`） |
| 停止任务（UI 停止按钮；PI-07 stop inbox / verified-termination；任务停止、自有标签关闭、无迟到结果） | **PASS** | 截图 `10`–`11`、`metadata.json`（task-16 stopped、binding `8439beed…` cancelled）、`.tmp` control artifacts |
| UI “交还给我” handoff（有界停止子代理、保留自有标签、任务等待接管、无主 Bot 结果队列） | **PASS** | 截图 `12`–`13`、`metadata.json`（task-19 handoff、binding `3930e12e…` cancelled） |
| 应用重启恢复与不自动重放（重启前运行中任务绑定被标 `interrupted`，持久化任务 `failed` “interrupted by restart”，重启后历史/侧栏恢复，不自动恢复/重放/wake，不自动重开旧标签/浏览器面板） | **PASS** | 截图 `14`–`15`、`metadata.json`（task-22 failed、binding `40eae7c8…` interrupted、无 delivery ledger） |
| 重启后新浏览器任务 | **PASS（有限范围）** | 截图 `16`–`17`、`metadata.json`（task-25 stopped step 0；未持久化新 binding/runner；清理干净） |
| 运行结束清理 | **PASS** | `metadata.json` `generated_browser_files_absent_after_run=true`；`anvil.log` 无 `B4-SUCCESS-7319` / 备注 / `password` / `superbot-browser/` / `Authorization` / `apiKey` 模式；自有 App/子 Pi/fixture 进程已退出 |
| 真实桌面发现的产品 bug 修复 + 回归 | **PASS** | `ca4d7e3`：1) WKWebView `about:blank` 不注入页面 runtime -> 使用隔离数据目录下宿主自有 `dedicated-blank.html`（`file://`，拒绝符号链接/越界）作为初始专属标签文档；2) 页面内焦点移到右栏浏览器 pane 时触发的 `visible:false` 被误判为离开前台取消任务 -> 主窗口仍 focused/visible/非 minimized 时忽略该伪信号，真实切后台/隐藏/最小化仍透传。新增测试 host browser 7 passed、host superbot 2 passed；全 workspace 与前端全量通过 |
| 生产门禁/平台 | **未改** | 生产源仍 `native_execution_enabled()==false`、默认 `legacy`、平台门禁仅 macOS arm64；`temp-build.diff` 仅存在临时工作树，未提交 |

## 2. 隔离环境与真实依赖

- 临时 gate-open 补丁（`temp-build.diff`，2 行）：`crates/anvil-session/src/native_subagents.rs` `native_execution_enabled()` `false -> true`；`preflight_native_policy` 的 `executionEnabled` 检查匹配 `native_execution_enabled()`。生产代码/提交未包含该 patch。
- 构建：`CARGO_TARGET_DIR=/Volumes/work/anvil-target-browser-b4 RUSTUP_AUTO_INSTALL=0 cargo build --locked --offline -p anvil`，exit 0（`Finished dev profile in 9.51s`）；临时 `.app` wrapper 位于 ignored `.tmp/browser-b4/AnvilDeskBrowser.app`；未触碰 `/Applications/Anvil.app`。
- 启动环境：`env -i` 隔离 `HOME/TMPDIR/ANVIL_DATA_DIR/ANVIL_WEBVIEW_DATA_DIR`；`ANVIL_FRONTEND_DIST=<temp-worktree>/frontend/dist`；`ANVIL_BUNDLED_PI_DIR=<shared staged bundle-final>`；`ANVIL_INITIAL_URL=/superbot`；无真实用户目录/账户/桥/连接器/外部网络。
- 真实模型端点：本机 `http://127.0.0.1:3425/v1`（验收前只读 `GET /v1/models` HTTP 200）；隔离 `<data>/models.json` provider `magpie` / model `auto/deepseek-v4.1-flash` / dummy 本地 key；`<data>/settings.json` defaultProvider `magpie` / defaultModel `auto/deepseek-v4.1-flash` / defaultThinkingLevel `medium`；`<data>/pi-subagents/runtime-mode.json` native。
- 隔离 catalog 种子（沿用 PI-09 做法，仅隔离测试数据，产品 catalog 逻辑未改）：首次启动发现裸模型名后，在隔离 `catalog.sqlite` 写入 provider-qualified custom 行 `pi → magpie/auto/deepseek-v4.1-flash`（enabled/is_default=1，thinking levels 含 medium/low 等），并禁用裸重复行；因此 B3 host model resolver 与 `native_model_catalog` 精确匹配通过。
- 本地 fixture server（测试自有 Python HTTP，`127.0.0.1:18471`，无外部网络）：`/start`（非敏感备注输入、继续链接）、`/done`（完成页标题与结果代码）、`/login`（邮箱/密码合成登录页，提示不要填真实凭证）、`/slow?n=`（多步慢速页面，用于 steer/stop/UI handoff/重启在途）。所有文本为合成测试数据，无真实凭据。

## 3. 真桌面时间线（agent-desktop，单实例隔离 App）

1. 启动临时 App（窗口仅窗口截图 / `snapshot --compact` AX；`--headed type` 输入合成无引号 prompt，语义 click 提交）。`anvil.log` 记录 bundled 1.11.0/node 24.16.0、pi-subagents 0.91.0、`executionEnabled=true`、native 启动断言通过；`/superbot` 启用。
2. **成功流程**：真实主 Bot 输出 `browser` 操作 -> 原生 `browser-operator` 异步 child（ownerSession `superbot:browser`，agent `browser-operator`，model `magpie/auto/deepseek-v4.1-flash:medium`，timeout 600000ms）调用宿主 `browser` 工具，填写备注并点击继续，读取 `/done` 标题与结果代码，提交 `structured_output {outcome:"done"}`；任务 `task-3` completed（step 11，tab t1），专属标签关闭，结果回主 Bot 后助手总结回复；持久化结果 `outcome=done`，host_wake ledger 1 条（`49c74b53…`）。截图 `01`–`04`。
3. **登录强制 handoff**：真实主 Bot 派发 `/login` 浏览器任务；子代理加载页面后宿主观察密码输入框，立即停止自有 child（binding `34ba49ea…` cancelled，无 result），保留自有标签 t2 打开，任务 `task-7` handoff，生成宿主派生 `credential_request` 附件（site `http://127.0.0.1:18471`，字段 email/password，无值，`resolvedAt:null`）；点击凭证卡打开动态弹窗，字段为空、未输入/提交任何值。截图 `05`–`07`。
4. **live steer + 完成**：`/slow?n=0` 多步任务 `task-10` 运行中（step 6）；通过任务卡输入补充要求并点击补充，UI 记录 2 次 host-trusted steer 请求；`events.jsonl` 出现 `subagent.steer.requested/routed/queued/delivered` 各 2 次，`status.json` `steering.recent` 2 条 target 均 `delivered`（source `anvil-host-ui`），child 继续完成 0..6 步并 `structured_output outcome=done`，`task-10` completed（step 21），结果 `outcome=done`，ledger 1 条（`a05a79a0…`）。截图 `08`–`10`。
5. **停止任务**：新 `/slow` 任务 `task-16` 运行后在 UI 点击停止；宿主经 PI-07 stop inbox / verified termination 结束 child（binding `8439beed…` cancelled，reason upstream stop inbox），自有标签关闭，`task-16` stopped，无迟到结果。截图 `10`–`11`。
6. **UI 交还**：新 `/slow` 任务 `task-19` 运行中点击“交还给我”；宿主有界停止 child（binding `3930e12e…` cancelled，upstream stop inbox），保留标签 t5，`task-19` handoff，不排主 Bot 结果。截图 `12`–`13`。
7. **重启在途中断**：`/slow?n=1` 任务 `task-22` 运行到 step 4 时终止 App 并重启同一隔离数据；重启前 binding `40eae7c8…` 被 reconcile 为 `interrupted`（reason host-restart、requiresUserAction=true），持久化任务 `task-22` failed “interrupted by restart”，UI 显示“上次运行在重启时中断，未自动重放。”；历史消息/任务/侧栏恢复，无自动恢复/重放/wake/新 binding，不自动重开旧标签或浏览器面板；该 run 的 result 文件在宿主被杀前已呈现 `outcome:"blocked"`（上游 complete），但宿主绑定仍按重启中断处理且无 delivery。截图 `14`–`15`。
8. **重启后新任务**：重启后派发新浏览器任务 `task-25` 后立即停止；`task-25` stopped（step 0，tab t1），未持久化新 binding/runner，浏览器面板关闭，清理干净。截图 `16`–`17`。

## 4. 验证命令与结果

| 验证 | 命令（关键） | 退出码 | 结果 |
|---|---|---|---|
| 临时 gate-open 构建 | `CARGO_TARGET_DIR=/Volumes/work/anvil-target-browser-b4 RUSTUP_AUTO_INSTALL=0 cargo build --locked --offline -p anvil` | 0 | Finished dev 9.51s；二进制 SHA `1bf6858b…e9bb6` |
| bug fix focused tests | `cargo test --locked --offline -p anvil --lib superbot::browser::host` / `superbot::host` | 0 / 0 | 7 passed / 2 passed |
| 修复后全 Rust workspace | `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline --workspace` | 0 | **1258 passed; 0 failed; 47 ignored**（28 suites，含 1 个并行待决策测试稳定性等待修复） |
| 修复后全前端 | `cd frontend && ./node_modules/.bin/tsc -b && ./node_modules/.bin/vite build && ./node_modules/.bin/vitest run --maxWorkers=2` | 0 | tsc/build 通过；**140 files / 1297 tests passed** |
| 真实模型 Superbot 协调器回归 | `cargo test --locked --offline -p anvil --lib superbot::real_model_tests -- --ignored --nocapture` | 0 | **4 passed**（真实端点 `magpie/auto/deepseek-v4.1-flash`，6.35s） |
| 真实模型 native 通用 dispatch 回归 | `ANVIL_NATIVE_BUNDLE_DIR=<bundle-final> cargo test --locked --offline -p anvil --lib superbot::actions::dispatch_real_tests -- --ignored --nocapture --test-threads=1` | 0 | **8 passed**（50.74s；并行运行时因既有“单 active dispatch”全局锁互相干扰出现 6 failed，但串行全过，非产品失败；见限制） |
| 真实模型 native lifecycle 回归 | `ANVIL_NATIVE_BUNDLE_DIR=<bundle-final> cargo test --locked --offline -p anvil-session --test native_subagent_lifecycle -- --ignored --nocapture --test-threads=1 real_magpie_model_evidence_layers real_model_native` | 0 | **3 passed**（81.67s） |
| 真桌面验收 | agent-desktop 隔离 App（见 §3） | — | 成功/登录 handoff/凭证弹窗/steer×2 delivered/stop/UI handoff/重启中断不重放/重启后停止 全部通过 |

日志与原始产物保存在 ignored `.tmp/browser-b4/`（未提交：原始 prompt/completion 文本、raw AX、raw meta、隔离 DB、临时 `.app`、构建日志）。已提交证据：`screenshots/01..17-*.png`（仅窗口截图，含合成 fixture/UI 文本）、`metadata.json`（仅状态/计数/哈希/哈希校验，无自由文本）、`ax-summary.json`（仅允许列表 UI 词频统计，无原始 AX 文本）、`temp-build.diff`。

## 5. 发现并修复的问题（`ca4d7e3`）

1. **专属浏览器初始空白页在 WKWebView 不可用**：`new_dedicated_tab` 原以 `about:blank` 打开，macOS 嵌入式 WKWebView 不会运行注入页面 runtime/不报告完成加载，导致首个 observation 超时并强制 handoff；native 浏览器任务无法继续。修复为在隔离数据目录写入宿主自有 `superbot/browser/dedicated-blank.html`（`file://` URL，拒绝符号链接/越界写入）作为专属标签初始页，重写允许且仅由宿主管理；新增测试验证 `file://`、标题、重写、空数据目录拒绝、符号链接拒绝。
2. **右栏焦点导致的伪 `visible:false` 取消**：点击/聚焦右栏嵌入式浏览器 pane 时，页面 `blur` 事件上报 `{type:"visible",visible:false}`，Superbot 误认为用户离开窗口并取消正在运行的浏览器任务（导致首个页面加载后立刻关闭自有 tab）。修复：`superbot_command` 仅在主窗口实际不在前台时处理 `visible:false`；当主窗口仍 `is_focused && is_visible && !is_minimized` 时忽略该伪信号并返回当前 snapshot，真实切后台/隐藏/最小化仍正常透传。新增测试覆盖 4 种组合与其它命令透传。
3. 两项修复均带 focused 测试，随后重新构建临时 gate-open 包并重跑真桌面全部场景与全 workspace/前端/真实模型回归；生产源未带入 gate-open 补丁。

## 6. 限制与未验证

- 仅 macOS arm64 隔离桌面 + 临时 gate-open 测试构建；生产 `native_execution_enabled()` 仍 `false`、默认 `legacy`，Windows 10 22H2/Linux/macOS x64 未测（B2 token 熵在非 Unix fail-closed，需后续平台决定）。
- 真实部署若自定义 provider 的 Pi 自动发现模型 id 为裸名（含 `/`），`native_model_catalog` 需要 provider-qualified 行；本轮按 PI-09 在隔离 `catalog.sqlite` 种子 custom 行验证，未修改生产 catalog 逻辑，需用户/后续任务决定是否补 catalog 发现/校验。
- 重启在途场景中该 run 的 result 文件在宿主 kill 前已呈上游 `complete` + `structuredOutput outcome:"blocked"`；宿主绑定正确按重启标记 `interrupted` 且无 delivery/重放。重启后新任务 `task-25` 在 step 0 被停止，未产生新 binding/runner（停止发生在启动绑定前）；不是完整“重启后新任务跑完”证据。
- 一次真实主 Bot 后续 turn 出现瞬时非 JSON 输出（截图 `11` 顶部 `superbot: 模型输出无效：expected value at line 1 column 1`），既有解析器拒绝后下一次完成该任务；非浏览器子代理失败，未改行为。
- 真实 steer 默认 receipt 等待（3s 级）在本次两次成功；慢网络/高延迟阈值调优与 `httpIdleTimeoutMs` 未调；未测试真实外部网站/真实账号/真实凭据；登录仅验证强制 handoff+凭证卡/空弹窗，未提交值、未测已保存凭证自动填充（后续任务）。
- 旧 Superbot 自研浏览器 planner 的 legacy 真桌面路径未单独复跑（生产 gate 仍 false 保留 fallback；单元测试与全 workspace 通过）；普通 Agent `/chat` 浏览器路径代码未改，本轮未跑其真桌面回归。
- 已提交截图含合成 fixture/UI 文本（无真实 prompt/凭据/API key）；原始 AX/meta 含合成对话文本，保留在 ignored `.tmp`，未提交。

## 7. 清理确认

- 自有临时 App PID（`38511`/`41648`/`49971`）、fixture server PID（`43623`）及子 Pi/node 进程均已退出；`ps` 扫描无 `AnvilDeskBrowser`/`anvil-browser-b4`/fixture 残留；`agent-desktop list-windows --app Anvil` 无本轮窗口。
- 已保存 `temp-build.diff` 并移除临时 detached 工作树 `/Volumes/work/anvil-wt/anvil-browser-b4`、临时 target `/Volumes/work/anvil-target-browser-b4`、临时 `.app`；ignored `.tmp/browser-b4` 仅保留本地日志/原始证据供检查；未触碰 `/Applications/Anvil.app`、真实 `~/.anvil`/`~/.pi`、真实账户/凭据/桥。
- 未推送、未打 tag、未合并 main；生产门禁/默认未改。
