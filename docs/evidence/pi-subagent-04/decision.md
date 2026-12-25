# PI-SUBAGENT-04 决策记录：宿主拥有的同步/异步生命周期、进程归属与只一次唤醒

2026-12-26（UTC+8）· 分支 `feature/pi-subagents`（基线 `647a7a4`）· **仅 macOS arm64 本机验证；Windows 10 22H2/19045 与 Linux NOT_RUN；未改前端、未加依赖、未合并/推送/tag。**

## 0 · 结论摘要

- **PI-SUBAGENT-04 范围内 PASS（受下列边界限制）：** 新增宿主生命周期模块 `crates/anvil-session/src/native_lifecycle.rs`：持久 run 绑定、权威快照观察（`status.json` 为主，completion-replay/result 为次，process-terminal/events 仅提示）、一次性 delivery ledger（按 run 身份/owner 持久化，先落盘后投递）、只一次唤醒路径（父 Pi 存活时让给原生 `subagent-notify`；父进程消失后宿主 claim 并生成非用户 wake）、身份校验的 runner 终止（唯一命令 token + 启动时间 + 进程表匹配，无原始 PID kill）、宿主硬期限、应用退出清理与重启对账（旧 running 标 interrupted、绝不自动 resume/replay/spawn），以及受信 UI 控制 `stop/interrupt/resume` 校验与 `resume` 新 child/配额/期限重验。
- **已纳入并验证的真实设备/事件修复：**
  1. PI-SUBAGENT-03 生成的 `agent/settings.json` 里 `agentOverrides.<role>.tools` 是逗号字符串，真实 `pi-subagents 0.91.0` 启动子代理时拒绝（`invalid 'tools'; expected an array of strings, "inherit", or false`）。已改为字符串数组并在 `validate_settings_value` 严格校验；真实同步/异步单 child 均能启动。
  2. 0.91.0 在 `workflow-scripts` 关闭时仍用内部 workflow 运行时执行 `tasks`/`options.chain`，会调用内部审批工具 `subagent_launch`。03 的 allowlist 把该工具也拦掉导致同步并行/chain 全部失败。04 仅对 **内部 workflow launch offer** 做窄例外（要求 `workflowRunId`/`key` 非空、agent 在 capability ceiling 内、禁止 worktree/gate commands/resume、校验 model），模型侧 `tool_search`/`subagent_resume`/ambient/MCP 仍被阻断；同步并行与 chain 真实运行成功。
  3. 前景同步超时（`async:false, timeoutMs:800` 且 child 延迟 2.5s）真实返回 `isError:true`、`details:{}`，run id 只出现在错误文本/artifact 路径中；解析器从文本提示提取 UUID 并标记 `timed_out`，绑定记为 `timed_out`，未重试。
  4. **异步 composite/workflow（`tasks`/`options.chain` 且 `async:true` 或省略 async）在本配置下不是 detached runner：** 上游在父 Pi 进程内/其子进程 `workflow-script-process.cjs` 运行（`status.pid` = 父 Pi、pgid 与宿主共享、命令无本次 run 的唯一 token，且上游 composite async 顶层可无总时限）。宿主无法安全归属/终止 → 04 在策略层拒绝（composite 必须显式 `async:false`）并在绑定层再次拒绝异步 composite；真实进程证明被拒（0 child、0 workflow child、绑定拒绝）。该能力留待 PI-SUBAGENT-07 设计安全的 workflow child 归属。
  5. 捆绑 Pi 1.11.0 会把父进程标题改为 `pi`（`ps` 只见 `pi`），父身份仅用于存活判断（标题 + 启动时间，从不用于发信号）；detached runner 保留完整命令（`async-cfg-<runId>.json` + `subagent-runner-bootstrap.js`），身份校验与终止只在验证后发信号。
- **策略版本/门禁：** `POLICY_VERSION=2026-12-26.3`；`policy.json` 新增 `lifecycleEnabled:true`、`lifecycleVersion:1`，`blockedBy=["PI-SUBAGENT-05","PI-SUBAGENT-06"]`，`executionEnabled` 保持 `false`；`EXECUTION_BLOCKED_REASON` 更新为剩余 05/06；**默认开关仍为 legacy，真实对话在 native 模式下继续 fail-closed（05 适配器归一化/06 UI 未完成）。**
- **未开放/未宣称：** 真实对话 native 执行（05/06 未接）、真实后台观察线程自动绑定/唤醒（生命周期服务与 `SessionState::deliver_native_wake`、退出清理已接，真实对话仍 fail-closed）、异步 composite/workflow（07）、steer/resume 的真实上游控制（目前仅宿主受信校验与 stop/interrupt 执行路径）、真实模型/思考证据、UI、桌面验收、Windows/Linux。

## 1 · 实现内容（新增/修改文件）

| 文件 | 内容 |
|---|---|
| `crates/anvil-session/src/native_lifecycle.rs`（新） | 生命周期/绑定/观察/ledger/supervisor/期限/重启对账/控制/门禁；11 个单元测试 |
| `crates/anvil-session/src/native_subagents.rs` | `tools` 数组格式修复；内部 `subagent_launch` offer 窄例外与 composite 异步/未显式 `async:false` 阻断；policy `.3` 与 `lifecycleEnabled/Version`；`ProcessIdentity/Snapshot` 可序列化；若干辅助函数 `pub(crate)`；测试断言更新 |
| `crates/anvil-session/src/lib.rs` | 导出 `native_lifecycle` |
| `crates/anvil-session/tests/native_subagent_lifecycle.rs`（新） | 10 个 ignored 真实进程测试（见 §3/§4） |
| `src-tauri/src/session.rs` | native 分支初始化时执行重启对账（失败只记日志、不阻断历史读取）；新增 `deliver_native_wake`（仅 live+idle 才走既有 `send_wake` 非用户 wake）；native 阻断原因断言更新；新增 2 个单测 |
| `src-tauri/src/desktop.rs` | `RunEvent::Exit` 调用 `native_lifecycle::shutdown_owned_runs(now, 1500ms)`，终止并校验宿主已绑定的 runner，记录摘要后继续既有退出路径 |

关键 API/数据形态：

- **绑定** `<data_dir>/pi-subagents/lifecycle/bindings/<runId>.json`（schema 1，tmp+rename，0700/0600）：`runId, ownerSession, mode(sync|async), operation(single|parallel|chain), agents(校验角色), requested{model,thinking,timeoutMs}, cwd, label?, taskDigest(仅摘要), asyncDir?(仅 async，必须在隔离 temp 根且 `<temp>/pi-subagents-uid-*/async-subagent-runs/<runId>`), createdAtMs, hostDeadlineAtMs, hostDeadlineCapMs, deadlineSource(requested|host-capped|host-default), parent{pid,startTime,commandToken}, runner{pid,startTime,commandToken(`async-cfg-<runId>.json`)}, state(pending|running|completed|failed|cancelled|timed_out|interrupted|unknown), stateReason, requiresUserAction, nativeNotifyObservedAtMs, deliveryChannel, deliveredAtMs`；不持久化任务正文、thinking 文本或 child 输出。
- **期限**：宿主硬上限 `HOST_DEADLINE_MAX_MS=30min`；请求 `timeoutMs` 超过上限标 `host-capped`；未给出用 `host-default`（上游 composite async 默认无总时限，宿主绝不放任）。超时：同步 → `SyncCancelTurn`（绑定 `timed_out`，取消所属 turn，无重试）；异步单 child → 身份校验终止 runner、保留 partial artifact、绑定 `timed_out`、不重试/不切模式；无 runner 可归属 → `AsyncNoRunner` 记 `timed_out`。
- **权威观察** `observe_run`：`status.json` 快照优先（校验 runId、`lifecycleArtifactVersion`、steps/results 退出码）；`completion-replay`/result 文件仅在快照缺失/不可解析时作为次权威；`process-terminal.json` 与 `events.jsonl`（仅尾部 64KiB）只产生 hints/conflicts；快照 running + replay/result 完成 → 冲突记录但快照优先；快照归属其它 run → 忽略并记冲突；部分写入 → `statusPartial`、不得判终态；`observe_and_update` 单调（终态不降级；`interrupted` 后迟到完成只记冲突，不翻状态/不唤醒）。
- **一次性 ledger** `<...>/lifecycle/deliveries/<runId>.json`：`OpenOptions::create_new(true)` 原子认领 + `sync_all`，持久化后才允许投递；记录 `runId, ownerSession, mode, channel(parent_native_notify|host_wake), state, claimedAtMs`；重复/并发认领返回 `AlreadyDelivered`；损坏 ledger 返回 `AlreadyDelivered(None)`（fail closed 不再投递）；不同 owner 不返回内容且不再认领。
- **唤醒决策** `decide_delivery`：同步 run 永远 `DeferToParent`（内联结果，不 host wake）；`interrupted`/`cancelled` 不自动投递；非终态 `WaitNotTerminal`；父 Pi 存活 → `DeferToParent` 且不写 ledger（原生 `subagent-notify` 拥有）；父已消失且 owner session 关闭 → `Blocked`；父消失且 session 开放 → 原子认领 `HostWake` 并 `build_wake_report`（`WakeReport{id=runId,status,...}`，非用户 wake 由 `SessionService::send_wake` 走既有 `wake` meta 路径）。
- **supervisor/归属**：`ps -axo pid=,ppid=,pgid=,lstart=,command=`；runner 唯一定位 = 命令含 `async-cfg-<runId>.json` 且含 `subagent-runner-bootstrap.js`；终止前复用 03 的 `validate_process_ownership`（pid + 启动时间 + 命令 token，拒绝父进程与弱 token）再发 SIGTERM，宽限后**重新校验**才 SIGKILL，轮询至消失；错误启动时间/外来 token/父进程均返回 `refused to signal` 且不发任何信号。每个已绑定 runner 进入进程级 registry；`shutdown_owned_runs_for/ all`（`RunEvent::Exit`）终止并校验消失，绑定非终态标 `interrupted(requires_user_action)`、绝不投递/重放。
- **重启对账** `reconcile_after_restart`：仅当存在绑定时校验 config `autoResume===false`；`pending/running/unknown` → `interrupted + requires_user_action + reason host-restart`；`completed/failed/cancelled/timed_out` 保留；malformed 记 malformed 并绝不 spawn；`auto_resume_blocked=true`；幂等。`SessionState::ensure` 在 native 分支调用（失败仅日志，不阻断历史读）。
- **受信控制** `evaluate_control`：必须 `ApprovalSource::UserUi` 且 `has_trusted_ui=true`、同一 session、未过期、一次性 `ApprovalLedger`；模型/child result/file artifact/autoResume 一律拒绝；stop/interrupt 仅限 `pending/running/unknown`；resume 仅限 `interrupted/cancelled/timed_out/failed`，必须给出新的 runId（复用旧 id 拒绝）、角色重新校验、`maxActiveAsyncRunsPerSession` 与 `maxSubagentSpawnsPerSession` 配额、新期限按宿主上限重算；`execute_stop_or_interrupt` 对已绑定 runner 走身份校验终止后更新状态。
- **门禁** `lifecycle_gate(bundle,data_dir)`：显式 native 开关 + `preflight_native_policy`（02/03 策略、隔离参数）+ policy 记录 `lifecycleEnabled:true` + `autoResume:false`；默认 legacy 直接拒绝。

## 2 · 关键真实时序（脱敏；完整输出见 `.tmp/pi-subagent-04/evidence/real_suite.log`）

> 所有真实场景仅用 `.tmp/pi-subagent-02/bundle-final` 的 bundled Node 24.16.0 / Pi 1.11.0 / pi-subagents 0.91.0 + 宿主生成的 native 策略；临时 `data`/`HOME`/`TMPDIR`/workspace + loopback 确定性 OpenAI-compatible SSE provider；无真实模型、无用户 `~/.pi`/外部 Pi/凭据。PID 为本次运行的合成/临时值；runId 为 upstream 合成 UUID（workflow 同步 receipt 的 runId 在本 fixture 下等于 toolCallId `call_fixture_1`，已记录给 05）。

| 场景 | 真实证据（相对本次测试起点 ms / 进程） | 断言 |
|---|---|---|
| 同步单 child（`async:false`, child 300ms） | runId `9e98dcdf-…`、parent pid 45102；settle 1050ms，child 完成 995ms，parent exit 1365ms；child 请求 1 | tool `details{mode:single,runId,results[exitCode 0]}`；绑定 `completed`，`DeferToParent`，无 ledger；child 完成早于父退出；残留 0 |
| 同步超时（`async:false, timeoutMs 800`, child 2500ms） | runId `725c6b8c-…`、parent 45155；`isError:true`、`timedOut=true`、`exitCodes=[]`；绑定 `timed_out`，child 请求 1，parent exit 0 | 不伪装成功、不重试、不切模式；残留 0 |
| 同步并行（`tasks`, `async:false`, 两个 700ms child） | runId `call_fixture_1`、parent 44971；child 请求 2；first 771..1500，second 771..1500（overlap=true）；一次较早运行观察到顺序执行（774..1498 vs 2779），上游内部 workflow 调度无并发保证 | `details.mode=workflow`、agents scout+reviewer、成功；绑定 `parallel/completed`（operation 来自 tool args）；残留 0 |
| 同步 chain（`options.chain`, `async:false`, 两步） | runId `call_fixture_1`、parent 45036；child 请求 2；agents scout+reviewer；`details.mode=workflow` | 绑定 `chain/completed`；残留 0 |
| 异步单 child，父存活 | runId `1e4b5c06-…`、parent 44433、runner 44442（pgid 44442=pid，ppid 44433）；receipt 527ms，第一 settle 546ms，watcher 见到终态 2639ms，notify 3687ms，第二 settle 3705ms，parent exit 3928ms；parent 模型请求 3；watcher 在 notify 前终态观察并 `DeferToParent` 17 次 | **host wake 0、native wake 1**；ledger 仅 `parent_native_notify`；notify 触发唯一新 turn（请求 3 次而非 4）；runner 自行退出；残留 0 |
| 异步单 child，父先退出后完成 | runId `8859714c-…`、parent 44681、runner 44689；第一 settle 2561ms，**parent exit 2822ms < child 完成 5027ms**；终态观察 5181ms，runner 消失 5095ms；`process-terminal=pending`、result 文件在、replay 不在 | 宿主读取权威 `status.json`（completed, success true）→ 认领 **HostWake 1 次**并生成非用户 report（含 child 输出标记）；重复决策/迟到 notify 均 `AlreadyDelivered`；ledger 1 条；child 请求 1（runner 未重放）；残留 0 |
| 异步并发投递竞态（真实 run + 两线程认领） | runId `66405086-…`、parent 44845；host 认领线程与 native notify 线程并发，仅一方 `Claimed`（本次 host_wake 先得） | 恰好 1 条 ledger、总投递 1；二次并发均 `AlreadyDelivered`；残留 0 |
| 应用退出与 runner 同时收尾 | runId `e61da63f-…`、parent 44257、runner 44274；父退后 runner 仍运行（状态 `running`），调用 `shutdown_owned_runs_for`（模拟 `RunEvent::Exit`） | 终止 `terminated=[runId]`、`residual_pids=[]`、runner 进程消失；绑定 `interrupted + requires_user_action`（原因 host-exit）；**deliveries=0**；错误启动时间/外来 token/父进程目标均 `refused to signal` 且 runner 未被触碰；二次 shutdown no-op；残留 0 |
| 异步宿主硬期限（单 child 请求 60s，宿主 cap 4s，child 延迟 6s） | runId `465fee30-…`、parent 44362、runner 44370；`deadlineSource=host-capped`；enforce 于 4784ms 终止 runner | `AsyncTerminated{partial_preserved:true}`；绑定 `timed_out`、mode 仍 async；partial 目录保留；child 请求前 1 后 1（不重试）；run 目录集合不变；残留 0 |
| 异步 composite 被拒（`tasks` + `async:true`） | parent 44350；tool `isError:true`（“blocks async composite/workflow runs”）；child 请求 0；workflow child 0 | 策略阻断先于启动；绑定层对 async+parallel 同样拒绝；残留 0 |
| 重启/重开不自动续跑 | runId `3e9b1df7-…`、parent1 44902、reopen 44943、旧 runner 44910；父退出后旧 runner 仍运行；`reconcile_after_restart` 标 interrupted（`requires_user_action`，无 ledger）；同隔离目录重开 Pi 并等待 2s | reopen 前后 child 请求 1→1、parent 请求仍 2、reopen 无 notify、run 目录仍 1；二次对账幂等；随后显式 `terminate_owned_runner` 清理旧孤儿成功、残留 0（`autoResume:false` 且无自动续跑） |

## 3 · 验证命令与退出码（本机 macOS arm64；全部 `--locked --offline`，`CARGO_TARGET_DIR=/Volumes/work/anvil-target-pi`）

日志：`.tmp/pi-subagent-04/evidence/`（忽略目录）。

| 命令 | 退出码 | 结果 / 日志 |
|---|---|---|
| `cargo check --locked --offline -p anvil-devtools -p anvil-catalog -p anvil-session -p anvil` | 0 | `check.log` |
| `cargo test --locked --offline -p anvil-session --lib native_lifecycle` | 0 | **11 passed**, 0 failed（292 filtered）`native_lifecycle.log` |
| `cargo test --locked --offline -p anvil-session --lib native_subagents` | 0 | **20 passed**, 0 failed（283 filtered）`native_subagents.log` |
| `cargo test --locked --offline -p anvil-session --lib extensions` | 0 | **22 passed**, 0 failed `extensions.log` |
| `cargo test --locked --offline -p anvil-session --lib adapters::pi` | 0 | **41 passed**, 0 failed `adapters_pi.log` |
| `cargo test --locked --offline -p anvil --lib` | 0 | **390 passed**, 0 failed, 7 ignored `anvil_lib.log` |
| `ANVIL_NATIVE_BUNDLE_DIR=$PWD/.tmp/pi-subagent-02/bundle-final cargo test --locked --offline -p anvil-session --test native_subagents_load -- --ignored` | 0 | **1 passed**（03 隔离加载基线仍绿）`native_subagents_load.log` |
| `ANVIL_NATIVE_BUNDLE_DIR=$PWD/.tmp/pi-subagent-02/bundle-final cargo test --locked --offline -p anvil-session --test native_subagent_lifecycle -- --ignored --nocapture --test-threads=1` | 0 | **10 passed**, 0 failed（44.11s）`real_suite.log` |
| `cargo test --locked --offline -p anvil --lib "session::tests::the_native_switch"` | 0 | 2 passed `session_native_switch.log` |
| `cargo test --locked --offline -p anvil --lib "session::tests::native_wake_refuses"` | 0 | 1 passed `session_native_wake.log` |

说明：真实套件要求串行 `--test-threads=1`（原因不是共享数据冲突，而是每个场景都做 `ps` 进程表扫描/退出清理验证，串行便于可重复计时）；每个场景使用独立临时 data/HOME/TMP/workspace 和独立 loopback 端口。

## 4 · 判定矩阵

| 要求 | 状态 | 证据 |
|---|---|---|
| 真实同步单、异步单、并行/chain（可行范围） | **PASS（macOS，fixture provider）** | §2 表；同步并行/chain 已打通内部 `subagent_launch` offer 窄例外；异步 composite 被策略/绑定门禁阻断（见 §5） |
| 三个临界时序（父退出前/后完成、watcher 与 notify 并发） | **PASS** | 同步/异步 live 在父退出前完成；parent-exit 父 2822ms 退出、child 5027ms 完成，宿主单次 host wake；watcher 在 notify 前 17 次终态观察全部 Defer，native notify 唯一 claim；独立并发线程竞态 ledger 仅 1 claim |
| 一次性 delivery ledger（run 身份，不按文本/前缀） | **PASS** | `<runId>.json` create_new+fsync；单元测试 8 线程并发恰 1 `Claimed`、损坏 ledger fail closed、不同 owner 不再认领/不泄露；真实重复决策/迟到 notify 均 AlreadyDelivered |
| 进程归属/安全终止/不杀未拥有进程 | **PASS（macOS）** | 唯一 `async-cfg-<runId>.json` + `subagent-runner-bootstrap.js` + 启动时间 + pid；真实拒绝错误启动时间/外来 token/父进程且不触碰 runner；仅验证后 SIGTERM/复核后 SIGKILL；0 残留 |
| 宿主硬期限（同步/异步单；composite 见限制） | **PASS（同步超时上游+宿主 gate；异步单真实终止）；PARTIAL（异步 composite 被阻断）** | 同步 800ms 超时真实 `timed_out` 不重试；异步单 cap 4s 终止 runner、`timed_out`、partial 保留、无新 run/无重试；同步/异步 composite 期限计算与 `SyncCancelTurn` 单测；async composite 被拒（§5） |
| 应用退出清理（`RunEvent::Exit`） | **PASS（代码接线+真实进程模拟）** | desktop.rs 调用 `shutdown_owned_runs`；真实 app-exit 场景终止并标 interrupted、deliveries=0、residual=0；无 GUI 进程真实退出测试（`_exit` 路径未在桌面实测，见限制） |
| 重启 old running → interrupted、不自动 resume/replay | **PASS** | `SessionState::ensure` 接线 + 单测；真实重启/重开场景 child 请求不增、无新 run、无 notify、显式清理旧孤儿成功；`autoResume:false` 严格校验 |
| 控制 `stop/interrupt/resume` 受信校验 | **PASS（宿主校验/执行）；PARTIAL（真实 resume/steer 未测）** | 单测覆盖模型/child result/file/autoResume 拒绝、无 UI、跨 session、过期、一次性、状态/配额/新 runId/期限；`execute_stop_or_interrupt` 复用身份终止；真实 resume 上游行为留待 07 |
| native 默认关闭/legacy 不变 | **PASS** | 默认开关缺省/损坏为 legacy；`executionEnabled=false`；native 真实对话 fail-closed 原因更新为 05/06；legacy 扩展/worker/旧 config 未改（extensions 22 passed；无前端改动） |
| 真实对话 native 执行/自动观察线程/05 事件模型归一化 | **未开启** | 无 adapter 自动绑定/notify 归一化；`native_execution_enabled()` 仍 false；05/06 未做 |
| Windows/Linux | **NOT_RUN** | 仅 macOS arm64；非 Unix `list_processes` 返回错误，native async 在非 Unix 保持禁用；Windows Job Object 未实现（09） |

## 5 · 未测项、限制与阻塞

- **仅 macOS arm64。** Windows 10 22H2/19045、Linux NOT_RUN：路径/角色数组/runner 归属/Job Object/Windows 清理均未验证；native async 在非 unix 平台 fail closed。
- **真实对话未开启。** `executionEnabled=false`、`native_execution_enabled()` 仍 `false`；SessionState/desktop 没有运行中的 native 观察线程自动创建绑定或调用 `deliver_native_wake`（生命周期 API、`deliver_native_wake` 与 `RunEvent::Exit` 清理已实现并由测试驱动）。这些属于 05（adapter 归一化/自动绑定/模型证据）与 06（UI）；本次不宣称 05/06/桌面 PASS。
- **异步 composite/workflow（`tasks`/`options.chain` + `async:true`/默认 async）被阻断。** 真实证据显示 0.91.0 使用 `workflow-script-process.cjs` 子进程且无唯一 per-run token/独立进程组，`status.pid` 指向父 Pi；宿主无法安全归属与终止，且上游 composite async 默认无总时限。因此策略拒绝（必须显式 `async:false`）且绑定拒绝；需 07 单独设计 workflow child 归属/期限/控制后再开放。同步并行/chain 已可用并真实测试。
- **真实模型与推理证据：** 全部真实进程测试使用 loopback 确定性 fake provider；未调用真实模型，未验证 requested/resolved/child assistant 元数据（05）。
- **桌面 GUI 退出：** `RunEvent::Exit` 接线已编译但未在真实 Tauri 桌面程序中退出验证（05/06/09 真机阶段）；`_exit` 前调用顺序为 session/workers/native lifecycle/channels。
- **真实 resume/steer/interrupt 上游行为、父 Pi 存活时原生 notify 与保留基线：** 上游 `subagent_resume` 仍被策略阻断；宿主 resume 仅产出新 child 计划/校验，不直接调用上游；真实 steer 留待 07。
- **未决风险：** (a) 同步 workflow receipt 的 `details.runId` 在 fixture 中等于 toolCallId（`call_fixture_1`），05 需按真实上游来源区分 workflow runId/toolCallId/child runId；(b) `events.jsonl` 尾部仅 64KiB；`status.json` 采用有界读（1MiB）；(c) `kill` 使用系统 `kill` 命令而非 libc（macOS 实测可用；Linux 未测）；(d) 观察线程/进程表 `ps` 在 Windows 不支持；(e) 嵌套/多 session 并发异步 workflow 未测（已被复合阻断规避）。
- **下一步：** PI-SUBAGENT-05 适配器把真实 tool details/async receipt/`subagent-notify` 归一化并自动创建/观察绑定、区分 requested/effective/resolved/宿主观测模型；06 UI/控制；07 安全 workflow child 归属与异步 composite 期限、steer/resume；09 跨平台与桌面真机。
