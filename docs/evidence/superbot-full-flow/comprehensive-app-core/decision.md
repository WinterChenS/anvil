# CR2A 全面软件核心能力回归（真实桌面 + 真实 deepseek）

日期：2026-12-27（UTC+8）· 工作树 `/Volumes/work/anvil-wt/pi-superbot-integration` · 分支 `integration/pi-superbot-candidate`
代码 HEAD：`b54ffc0`（含 `[CR2A] Surface bounded read-only action results in Superbot task detail`）· 证据提交：本记录 + metadata/screenshots
隔离临时构建：detached `anvil-app-core` @ `b54ffc0`，仅 2 行临时 gate-open 补丁（`temp-build.diff`，不提交；生产 `native_execution_enabled()==false` / 默认 `legacy` 不变）；临时 worktree/target/.app/进程已清理。

## 1. 环境与范围

- macOS arm64 解锁 GUI + `agent-desktop`；隔离 `env -i` HOME/TMPDIR/ANVIL_DATA_DIR/ANVIL_WEBVIEW_DATA_DIR/FRONTEND_DIST/BUNDLED_PI_DIR/INITIAL_URL=/superbot。
- Bundled Pi 1.11.0 + pi-subagents 0.91.0（staged `bundle-final`）；真实本机 magpie `http://127.0.0.1:3425/v1`，全部模型步骤真实模型 `magpie/auto/deepseek-v4.1-flash`（settings defaultProvider magpie / defaultModel auto/deepseek-v4.1-flash / thinking medium），无 fixture/mock provider/脚本模型覆盖；真实交互均由真实模型产生。
- 隔离 catalog：首次发现裸模型行，另加 provider-qualified custom 行 `pi|magpie/auto/deepseek-v4.1-flash`（默认/enabled，thinking levels off..high，1,048,576/384,000）；保留裸行用于 `create_schedule` 的 default Agent 绑定。`Default Agent` 为默认 Bot；synthetic Bot/schedule/memory 操作后清理。
- `anvil.log` 无 error/failed/panic 行；真实模型主 turns：Chat 6.36s、Bot chat 6.03s、delegate 5.65s、send_existing 10.67s、schedule run-now 105.94s（1061 events）；仅 focused notifications 被 V1 正常抑制记录。
- 原始 prompt/completion/AX 留在 ignored `.tmp/comprehensive-app-core/{raw,logs,shots,run1}`；提交的 `metadata.json` 仅状态/计数/耗时/ID/合成结果码/哈希，无原始正文/凭据；47 张窗口截图均为隔离合成 UI（无真实路径/凭据）。

## 2. 能力矩阵（真实桌面实机结果）

| 能力 | 结果 | 实测证据（截图/状态/数据） |
|---|---|---|
| 普通对话 `/chat` | **PASS** | 真实 deepseek 回复 `CR2A-CHAT-OK`（turn 6.36s）；模型菜单/思考级别菜单（切 low）可操作；历史会话搜索过滤；重启后打开会话 transcript 恢复（screenshots 01/03/32/34/35；sessions/runs） |
| Agents 普通 Bot `/agents` | **PASS** | 通过真实 UI 创建 synthetic Bot（`CR2A` 巡检助手 / `cr2a-inspect`），填写 prompt/模型/thinking low，保存后列表出现；用该 Bot 开新对话真实回复 `CR2A-BOT-OK`（6.03s）；编辑 name/prompt/thinking 再保存（raw agents-after-edit/after-save）；清理删除 synthetic Bot 后仅剩 `Default Agent`（screenshots 02/03/44；gathered agents） |
| Superbot `create_bot` / `list_bots` / `delegate_to_bot` | **PASS** | 真实模型依次触发 create_bot / list_bots / delegate_to_bot，审批卡在气泡内，点击批准后任务 completed；`create_bot` 创建 `CR2A 动作 Bot`；`list_bots` 真实返回 3 个 Bot 摘要；`delegate_to_bot` 审批后独立会话真实完成返回 `CR2A-DELEGATE-OK`（turn 5.65s，session `pi-1798309423527-2`）；screenshots 04–08；approvalHistory approved |
| 会话创建/读取/搜索/发送 | **PASS** | `search_sessions`/`read_session` 只读动作返回真实匹配（`CR2A-CHAT-OK` 会话 2 条消息）；`create_session` 审批创建新空会话 `CR2A 新会话`；`send_existing_session` 审批向该会话真实发送并返回 `CR2A-EXIST-OK`（turn 10.67s，消息 2 条）；screenshots 09–12；修复后 `search_sessions`/`read_session` 任务详情直接显示 bounded 摘要（screenshots 36–38；tasks task-57/58） |
| 子代理任务分派 `dispatch_subagent`（gate-open 临时构建） | **PASS** | 审批 `scout` sync + `magpie/auto/deepseek-v4.1-flash:low`，真实 child 返回 `CR2A-SUBAGENT-OK`；task-26 completed，runId `6591bcde-…` owner `superbot:main` mode sync state completed；evidence requested/effective model+thinking 均 match；dispatch meta exitCode 0 / duration 6826ms / toolCount 0 / usage input 2128 output 260；screenshots 13–14；gathered bindings/evidence。第二个在途 sync 子代理 task-48 在重启时被正确标 `failed`（interrupted by restart，无重放） |
| 定时任务 `/schedules` 全操作 | **PASS** | UI 创建 `CR2A 定时巡检`（真实 schedule_save），编辑名称/时间（`CR2A 定时巡检·已编辑`）；启用/停用 toggle；立即运行 `run now` 产生真实 session `pi-1798309727819-4` 并 completed（105.94s，结果写入 library，未配置外部通知渠道因此不发送）；非法 cron/空名称内联校验拦截；删除二次确认后列表清空（screenshots 15–20/39/40；raw schedules-*；gathered schedules 0 after cleanup） |
| 定时任务 Superbot 入口 | **PASS** | `list_schedules` 返回 2 个真实任务摘要；`create_schedule` 审批后完成并生成 schedule 附件卡；点击查看原地展开 schedule 内联面板（真实 overview），无路由跳转（screenshots 22–24；task-31/34/54） |
| 记忆 `memory` + `search_memory` | **PASS** | Settings 记忆页添加 synthetic fact（`CR2A 合成事实…`），出现在 Superbot 侧栏记忆 tab；`search_memory` 真实匹配 1 条（task-38/59）；关闭记忆注入后 `search_memory` 返回通知/0 条（task-68，screenshot 41）；删除该记忆后搜索 0 条（task-71，screenshots 42/43）；session 记忆测试行保留为合成回归数据，user 记忆清理 |
| 审批/拒绝/待决策/时间线 | **PASS** | 7 条 approvalHistory：6 approved（create_bot/delegate/create_session/send_existing/dispatch_subagent/create_schedule）+ 1 rejected（第二次 create_session 被拒绝 → task-41 stopped detail `用户拒绝`，screenshots 28–29）；pending card 选择 `仅核心模块` 后 pendingHistory 持久化（screenshots 30–31）；时间线按 anchor/timestamp 顺序渲染，重启后保留 |
| 右侧栏四 tabs / 折叠 | **PASS** | 预定任务/批准记录/人设/记忆四 tab 均读取真实 host 数据；侧栏折叠/展开恢复；真实 persona/runtime facts 显示；browser pane 关闭后侧栏恢复（screenshots 26/27/45–48；raw sb-side-*） |
| 重启恢复 | **PASS** | 带真实会话/审批/待决策/侧栏/Superbot 状态重启：chat transcript、sessions、tasks、approvalHistory、pendingHistory、sidebar tabs 全部恢复；在途子代理 task-48 标 interrupted 不重放；screenshot 33–35 |
| Settings 模型/运行时 | **PASS** | `/settings` 显示隔离 catalog 2 模型（provider-qualified default `pi/magpie/auto/deepseek-v4.1-flash` + bare discovered）、bundled Pi 1.11.0 available；persona/runtime 读取正常；无真实外部 provider 凭据测试（外部能力在 CR2B） |
| 读操作动作结果可见性修复 `b54ffc0` | **FIXED** | 实测发现 `list_bots`/`list_models`/`search_sessions`/`read_session`/`search_memory`/`list_connectors`/`list_schedules`/`list_channels` 等只读动作只显示 `已完成`，真实结果被藏在 payload 里；修复为 bounded/redacted `summary` 并在 task detail 显示（例如 `Bot 列表：匹配 3 个…`、`会话检索：匹配 1 条…`、`[assistant] CR2A-CHAT-OK`），screenshots 36–38；focused service tests 11 passed，全 workspace 回归通过 |

## 3. 验证 / 回归

| 检查 | 命令/结果 |
|---|---|
| 修复 focused tests | `cargo test --locked --offline -p anvil --lib superbot::actions::service_tests` → **11 passed / 0 failed**（首次修复迭代 7 passed/4 failed 后修正，最终 log `fix-service-tests2.log`） |
| 修复后构建 | `CARGO_TARGET_DIR=… cargo build --locked --offline -p anvil` exit 0（`build-fix.exit=0`）；frontend build exit 0 |
| 前端类型/构建 | `tsc -b` exit 0；`vite build` exit 0（`regression-tsc.exit`/`regression-vite.exit`） |
| 前端全量 | 第一次 `vitest run --maxWorkers=4` exit 1：仅既有 `chat/__tests__/paste.test.ts` 同毫秒 File signature flake（1 failed/1314 passed；无产品改动）；focused `paste.test.ts` 4/4 通过；重跑全量 exit 0：**141 files / 1315 tests passed** |
| Rust workspace | `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline --workspace` exit 0：**28 suites / 1296 passed / 0 failed / 47 ignored** |
| runtime check | `node scripts/browser-runtime-check.mjs` exit 0 |
| 证据/清理 | 47 张窗口截图 + metadata + temp-build.diff 已提交；`.tmp` raw/logs/DB 不提交；临时 worktree/target/.app 已移除；App PID `88850`、fixture、orphan agent-desktop `82801` 已终止/确认无残留；integration clean |

## 4. 限制与未覆盖

- 仅 macOS arm64 + 临时 gate-open 构建；生产 gate 仍 `false`、默认 `legacy`；Windows/Linux/macOS x64 未测。
- 外部真实连接器账户/OAuth/工具调用、真实 IM 渠道连接/收发、真实会议音频/转写、真实外部 MCP/网络、真实用户凭据/通知中心：CR2B 专项或 **BLOCKED/NOT_RUN**（缺真实账户/硬件/网络，按规则不 mock 冒充）。
- 本次未覆盖 `/skills`、`/mcp`、`/library`、`/meetings`、`/connectors`、`/channels`、全局搜索/工作台、主题/语言/closeToBackground 等页面（CR2B 范围）；设置页仅覆盖模型/记忆/运行时相关，通知 focus gate 已在最终 E2E/V1 证据覆盖。
- 定时任务 run-now 无外部通知渠道（未配置 IM/mail，未发外部通知）；定时任务与 synthetic Bot/记忆在验证后清理，最终 isolated DB 显示 schedules/agents 为空/仅默认属预期。
- 并行执行的 `dispatch_subagent` 第二次任务（task-48）在重启时被中断，符合不自动重放；未做第二次完整同步成功（已有 task-26 成功与 PI-09/真实模型回归）。
- 首轮前端全量 flake 为既有同毫秒测试问题，已单独 focused 与全量重跑通过；未在产品代码放宽测试。
- 真实模型会产生可恢复失败的个别错误（如目标被覆盖/临时 UI 覆盖），本 CR2A 其实例均已成功完成；无真实用户数据/真实外部站点/真实凭据被读写。

## 5. 提交与清理

- 代码修复：`b54ffc0 [CR2A] Surface bounded read-only action results in Superbot task detail`（actions/host.rs + service_tests；其他能力未发现需产品修复）。
- 证据：`docs/evidence/superbot-full-flow/comprehensive-app-core/{decision.md,metadata.json,temp-build.diff,screenshots/01..48（现有 47 张）}`。
- 临时 worktree `/Volumes/work/anvil-wt/anvil-app-core`、专用 target、temp `.app` 已移除；临时 App PID `88850` 等已终止/无残留；orphan `agent-desktop` PID `82801`（cwd `.tmp/comprehensive-app-core`）已终止；未触碰 other worktrees、真实 `/Applications/Anvil.app`、`~/.anvil`、`~/.pi`、真实账户/凭据/桥/连接器。未推送/未合并 main/未打 tag。
