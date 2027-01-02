# SUBAGENT-ACCEPT-06 最终真实验收报告

- 验收时间：2027-01-01 20:29–20:36（Windows 10 Pro 22H2 build 19045 x64 / win-x64，真实交互桌面会话）
- 验收工具：agent-desktop 1.0.2（`status`：platform=windows，accessibility=granted，automation=not_required）
- 验收对象：`D:\anvil-accept\app\anvil.exe`（SHA256 `0339780700c8b34a902200d5120663bbfb32e4c129b896057e147df04a1c21a3`，大小 602,955,070 bytes，文件时间 2027-01-01 20:27:49）
- 环境（全新隔离，未重建、未改源码、未提交 git、未触碰真实 `C:\Users\Administrator\.anvil`）：
  - 前端 dist：`D:\anvil-accept\app\frontend\dist`
  - 官方 Pi 运行时：`D:\anvil-accept\runtime\pi`（manifest schema 2，Pi 1.11.0，pi-subagents 0.91.0，Node 24.16.0，target=win-x64）
  - 隔离数据目录：`D:\anvil-accept\data`（启动前仅 `auth.json`、`catalog.sqlite`、`models.json`、`preferences.json`；`setup_done=2027-01-01T12:28:01Z`）
  - 隔离 WebView 数据：`D:\anvil-accept\webview2`
  - 模型：`auto/deepseek-v4.1-flash`
- 启动命令：`powershell -NoProfile -ExecutionPolicy Bypass -File D:\anvil-accept\launch.ps1`
  - 首次启动输出 `PID=17072`（StartTime 2027/1/1 20:29:03，窗口 `Anvil` / `w-6031568`）
  - 重启启动输出 `PID=404`（StartTime 2027/1/1 20:34:46，窗口 `Anvil` / `w-10880980`）
- 收尾：已分别 `Stop-Process -Id 17072 -Force`（2027-01-01 20:34:42）与 `Stop-Process -Id 404 -Force`（2027-01-01 20:35:55）；最终检查 `NO_ANVIL`、`NO_ANVIL_WEBVIEW2`，无残留。
  - 说明：首次停止后 2s 检查时仍有 4 个 `anvil-accept` WebView2 子进程处于退出中（27360/21960/21548/19060），随后按场景 4 重新启动；最终停止后等待 2s 检查已无 anvil 与 anvil-accept WebView2 进程。
- 命令流水：`D:\anvil-accept\evidence\commands.log`
- 结构化脱敏事实：`D:\anvil-accept\evidence\host-facts.json`（已去除 commandToken / key / token 字段）
- 日志关键行：`D:\anvil-accept\evidence\log-key-lines.txt`

## 1. 总体结论

| 场景 | 结果 | 说明 |
|---|---|---|
| 1. 启动与普通对话 | **PASS** | 真实回复“联通测试成功”；无旧提示；session `project_path = D:\anvil-accept\data\workspace`。 |
| 2. 同步官方 subagent + bash | **PASS** | 真实回复含 `PI_BASH_OK`、数字 `2`、隔离路径 `/d/anvil-accept/data/workspace` 与 `D:\anvil-accept\data\workspace`；UI 显示 `子 Bot 共 1`，详情为 `scout / 同步 / 已完成 / 第 2 轮 / 3 个工具调用 / magpie/auto/deepseek-v4.1-flash`；binding `mode=sync,state=completed,parent` 非空，cwd 隔离。 |
| 3. 异步官方 subagent + bash + 宿主唤醒 | **PASS** | 立即回复“已安排”且立即回复 turn `completed`（无 UV_HANDLE_CLOSING / ledger failed）；`04-async-running.png` 显示 `1 运行中 共 2`；后台 runner（pid 21944）存活并完成（exitCode 0），宿主通过 `host_wake` 唤醒主会话，后续真实回复含 `ASYNC_BASH_OK` 与 `4`；完成后 UI 无运行中/正在生成残留；binding `mode=async,state=completed,deliveryChannel=host_wake,deliveredAtMs` 非空，parent 非空，cwd 隔离；sessions.sqlite 记录 wake turn 与成功结果；日志两次 turn completed，`UV_HANDLE_CLOSING` 计数 0，无 `turn failed`。 |
| 4. 重启持久化 | **PASS** | 停止 PID 17072 等待 2s 后重启为 PID 404；历史会话 8 条消息、同步/异步 2 条已完成子代理条目均可见，无运行中/正在生成残留；再次停止无残留。 |
| 5. 无自研 worker / 旧扩展 | **PASS** | `data\extensions` 仅 `anvil-shell` 两文件；前端 dist 扫描 `background_worker` / `worker_overview` / `anvil-background` 0 命中；日志含 Pi 1.11、startup assertions passed、runtime mode=native、legacy extension install skipped；session tools 为 `read,write,edit,bash,grep,find,ls,subagent`。 |

## 2. 场景 1（启动与普通对话）— PASS

- 发送：`你好，请只回复：联通测试成功`
- 真实回复：`联通测试成功`（assistant seq 2，2027-01-01T12:29:41Z）
- 无旧 subagent / 后台任务 / 已停用 worker 提示，初始界面为空白新会话。
- Session ledger（`data\sessions.sqlite`）：
  - id：`pi-1798806571559-0`
  - `project_path = D:\anvil-accept\data\workspace`
  - `model = auto/deepseek-v4.1-flash`
  - `tools = read,write,edit,bash,grep,find,ls,subagent`
  - 初始 2 条消息（user seq 1 / assistant seq 2）
- 日志：`2027/01/01 12:29:41 session: pi-1798806571559-0 turn completed in 9438 ms (4 events)`
- 截图：
  - `D:\anvil-accept\evidence\01-chat-initial.png`
  - `D:\anvil-accept\evidence\02-chat-reply.png`

## 3. 场景 2（同步官方 subagent `async:false` + bash）— PASS

- 发送指令：要求官方 subagent 工具显式 `async:false` 同步派发 scout，必须用 bash 执行 `pwd && echo PI_BASH_OK && printf $((1+1))`，原样返回输出与当前目录，不要用 background_worker。
- 最终回复（assistant seq 4，2027-01-01T12:30:41Z）包含：
  ```
  /d/anvil-accept/data/workspace
  PI_BASH_OK
  2
  ```
  并说明 Windows 当前工作目录 `D:\anvil-accept\data\workspace`，与会话 cwd 一致。
- UI 验证：`03-sync-subagent.png` 显示 `子 Bot 共 1`；`03a-sync-running.png` 捕获主 turn 运行中；`03d-sync-panel-open.png` 打开子代理面板；`03e-sync-panel-detail.png` 显示 `scout`、`同步`、`已完成`、`第 2 轮`、`3 个工具调用`、实际模型 `magpie/auto/deepseek-v4.1-flash`。
- Binding（`data\pi-subagents\lifecycle\bindings\49a421d1-2e76-41e6-8384-b16b376adc71.json`，脱敏）：
  - `runId = 49a421d1-2e76-41e6-8384-b16b376adc71`
  - `mode = sync`，`state = completed`
  - `cwd = D:/anvil-accept/data/workspace`（隔离）
  - `ownerSession = pi-1798806571559-0`
  - **`parent = { pid: 6336, parentPid: null, startTime: "win-01dd99ebda175c56" }`（非空）**
  - `runner = null`，`deliveryChannel = null`，`deliveredAtMs = null`（同步前景回执）
  - `stateReason = foreground receipt: isError=Some(false), timedOut=false, cancelled=false, exitCodes=[0]`
- 日志：`2027/01/01 12:30:41 session: pi-1798806571559-0 turn completed in 26939 ms (165 events)`
- 截图：
  - `D:\anvil-accept\evidence\03a-sync-running.png`
  - `D:\anvil-accept\evidence\03-sync-subagent.png`
  - `D:\anvil-accept\evidence\03d-sync-panel-open.png`
  - `D:\anvil-accept\evidence\03e-sync-panel-detail.png`

## 4. 场景 3（异步官方 subagent `async:true` + bash + 宿主唤醒）— PASS

发送指令：要求官方 subagent 工具显式 `async:true` 异步派发 scout，必须用 bash 执行 `echo ASYNC_BASH_OK && printf $((2+2))`，回答真实输出和结果；调用后立即回复“已安排”，不要等待、不要用 background_worker。

### 立即回复与运行态

- 立即回复（assistant seq 6，2027-01-01T12:32:39Z）：`已安排（异步 scout 子代理已派发，运行 ID 为 c8c160a1-bd8b-4938-a0e9-1feceed873ae，完成后会自动通知）。`
- 立即回复 turn `pi-1798806571559-0:r1798806748079-2`：`status = completed`，`error = null`；错误横幅不存在。
- 日志：`2027/01/01 12:32:39 session: pi-1798806571559-0 turn completed in 11815 ms (81 events)`，无 libuv 断言。
- 运行中截图 `04-async-running.png`（取自 20:32:44 实时抓帧）：显示“已安排”、`1 运行中 共 2`，无错误横幅。

### 后台 runner 存活/完成与宿主唤醒

- 异步 run：`c8c160a1-bd8b-4938-a0e9-1feceed873ae`
- 事件时间线（`...\async-subagent-runs\c8c160a1...\events.jsonl`）：
  - `subagent.run.started` ts=1798806763334（20:32:43），`cwd = D:\anvil-accept\data\workspace`，**runner pid = 21944**
  - `subagent.step.started` ts=1798806763359，`agent = scout`
  - `subagent.step.completed` ts=1798806790406（20:33:10），`exitCode = 0`，`durationMs = 27047`
  - `subagent.run.completed` ts=1798806790412，`status = complete`，`durationMs = 27078`
- 运行产物：`output-0.log` 5183 bytes（含 `ASYNC_BASH_OK` / `4` 与隔离工作目录）、`status.json` state=complete、`runner.stderr.log` 0 bytes、`runner.stdout.log` 0 bytes；无 `run.repaired_stale` / `run.failed`。
- 宿主唤醒：
  - sessions.sqlite user 消息 seq 7（2027-01-01T12:33:10Z）为 wake 报告，`meta.wake = {agent: scout, id: c8c160a1..., status: completed, task: native single run}`，正文包含 `native subagent run ... completed (... success=Some(true), exitCodes=[0])`、`ASYNC_BASH_OK`、`4`、`D:\anvil-accept\data\workspace`。
  - wake turn `pi-1798806571559-0:r1798806790664-3`：`status = completed`，`error = null`。
  - 日志：`2027/01/01 12:33:20 session: pi-1798806571559-0 turn completed in 10192 ms (36 events)`。
- 主会话真实后续回复（assistant seq 8，2027-01-01T12:33:20Z）：
  ```
  后台 scout 子代理已完成（运行 ID c8c160a1-bd8b-4938-a0e9-1feceed873ae，success=true）。

  原始输出：
  ASYNC_BASH_OK
  4

  工作目录：D:\anvil-accept\data\workspace（POSIX：/d/anvil-accept/data/workspace）
  ```
- 完成后 UI 主内容快照检查：`运行中 => False`、`正在生成 => False`、`已安排 => True`、`ASYNC_BASH_OK => True`、`后台 scout 子代理已完成 => True`、`子 Bot => True`、`共 2 => True`。
- 详情面板 `05b-async-panel-detail.png`：`scout`、`异步`、`已完成`、第 3 轮、`magpie/auto/deepseek-v4.1-flash`、模式=异步。

### Binding 与日志事实

- Binding（`data\pi-subagents\lifecycle\bindings\c8c160a1-bd8b-4938-a0e9-1feceed873ae.json`，脱敏）：
  - `runId = c8c160a1-bd8b-4938-a0e9-1feceed873ae`
  - `mode = async`，**`state = completed`**
  - `stateReason = observed terminal state from status-snapshot`
  - `cwd = D:/anvil-accept/data/workspace`（隔离）
  - `ownerSession = pi-1798806571559-0`
  - **`parent = { pid: 24760, parentPid: null, startTime: "win-01dd99ec29a6c068" }`（非空）**
  - `runner = { pid: 21944, parentPid: null, startTime: "win-01dd99ec2ece8406" }`
  - **`deliveryChannel = host_wake`，`deliveredAtMs = 1798806790477`（非空）**
  - `nativeNotifyObservedAtMs = 1798806800739`
- 日志事实：本场景立即回复与 wake turn 均为 `turn completed`；全日志 `UV_HANDLE_CLOSING` 出现次数 **0**，无 `turn failed` 行。
- 截图：
  - `D:\anvil-accept\evidence\04-async-running.png`
  - `D:\anvil-accept\evidence\05-async-completed.png`
  - `D:\anvil-accept\evidence\05b-async-panel-detail.png`

## 5. 场景 4（重启持久化）— PASS

- 2027-01-01 20:34:42 执行 `Stop-Process -Id 17072 -Force`，等待 2s 检查：`NO_ANVIL`；WebView2 子进程 4 个仍在退出中（`WEBVIEW_LEFT: 27360,21960,21548,19060`）。
- 2027-01-01 20:34:45 重新运行 `launch.ps1`，输出 `PID=404`，窗口 `Anvil` / `w-10880980`。
- 重启后加载历史会话：
  - 左侧会话条目显示 `8 条消息`，对话保留“联通测试成功”、同步结果 `PI_BASH_OK`/`2`、异步“已安排”与最终 `ASYNC_BASH_OK`/`4`。
  - 主界面显示 `子 Bot 共 2`；打开子代理面板可见 2 条已完成条目（同步 scout 已完成、异步 scout 已完成）。
  - 快照检查 `运行中 => False`、`正在生成 => False`。
- 截图：
  - `D:\anvil-accept\evidence\06-restart-history.png`
  - `D:\anvil-accept\evidence\06b-restart-subagents.png`（补充：重启后子代理条目列表）
- 2027-01-01 20:35:55 执行 `Stop-Process -Id 404 -Force`，等待 2s 检查：`NO_ANVIL`、`NO_ANVIL_WEBVIEW2`。

## 6. 场景 5（无自研 worker / 旧扩展）— PASS

- `D:\anvil-accept\data\extensions` 文件仅：
  - `data/extensions/anvil-shell/index.ts`
  - `data/extensions/anvil-shell/resolver.ts`
  - 无 `anvil-background` 或旧 examples/subagent 自动安装。
- 前端 dist 全量扫描 `background_worker` / `worker_overview` / `anvil-background`：0 命中（grep 退出码 1）。
- 日志关键行（首次启动与重启均存在）：
  - `pi: bundled 1.11.0 (node 24.16.0) at D:\anvil-accept\runtime\pi`
  - `pi-subagents: startup assertions passed: native pi-subagents policy 2026-12-27.8 prepared and hardened (pi 1.11.0, pi-subagents 0.91.0, ...)`
  - `pi-subagents: runtime mode=native (... legacy extension install skipped)`
  - `shell: installed the runtime shell extension (2 file(s) in D:\anvil-accept\data\extensions\anvil-shell)`
- Session `tools = read,write,edit,bash,grep,find,ls,subagent`，无 `background_worker`。

## 7. 证据文件清单

截图（PNG，均位于 `D:\anvil-accept\evidence\`）：
- `01-chat-initial.png`
- `02-chat-reply.png`
- `03a-sync-running.png`
- `03-sync-subagent.png`
- `03d-sync-panel-open.png`
- `03e-sync-panel-detail.png`
- `04-async-running.png`
- `05-async-completed.png`
- `05b-async-panel-detail.png`
- `06-restart-history.png`
- `06b-restart-subagents.png`

报告与数据：
- `acceptance-report.md`（本文件）
- `host-facts.json`（脱敏结构化事实：environment/processes/session/messages/runs/bindings/wake/asyncRun/logs/checks/screenshots）
- `commands.log`（agent-desktop 命令、只读核对与收尾检查）
- `log-key-lines.txt`（日志关键行摘录）

## 8. 限制与风险

1. 验证范围仅 win-x64 / Windows 10 22H2 build 19045，未覆盖 macOS/Linux。
2. 未验证应用优雅关闭、并发多个异步子代理、取消/超时/失败恢复路径。
3. 首次停止 PID 17072 后 2s 内仍有 4 个 anvil-accept WebView2 子进程处于退出中；随后重启新实例；最终停止 PID 404 后 2s 检查无 anvil / 无 anvil-accept WebView2 残留。
4. `host-facts.json` 与 `commands.log` 已脱敏，不含 API key、auth 内容或 runner commandToken。
