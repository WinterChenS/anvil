# PI-SUBAGENT-09 决策记录：集成门禁、全回归、跨平台与文档

2026-12-26（UTC+8）· 分支 `feature/pi-subagents`（基线 `a7dfd3f`；代码修复提交 `5e2cbae`；此前 01–07：`b7e63d1`、`4f46156`、`647a7a4`、`d8c8439`、`8234db3`、`ba85592`、`a7dfd3f`）· **仅 macOS arm64 自动化验证；真实隔离桌面验收、真实模型/凭据、Windows 10 22H2/19045 与 Linux 真机均未通过（BLOCKED/NOT_RUN）；未合并/推送/tag；未改默认 legacy，未开启 native 执行门禁，未新增依赖/前端技术栈。**

> **2026-12-26 更新（macOS GUI 解锁后）：** 真实隔离桌面验收的 macOS GUI 阻塞已解除；PI-SUBAGENT-06/07/09 的**macOS arm64 隔离桌面验收已完成**（提交构建门禁关闭 fail-closed 检查 + 临时 gate-open 构建的 sync/async UI、模型证据分层、默认/显式能力控制、中英文、草稿/缩放、旧面板隔离；fixture provider）。详见 `docs/evidence/pi-subagent-desktop/acceptance.md` 与 `docs/evidence/pi-subagent-09/desktop/`。发现并修复 `3431bf0`（过滤 pi-subagents async TUI snapshot widget JSON，真桌面复验）；发现 native async rail 重复行/`seal_open_subagents` 误封口缺陷（随后在代码/测试修复：`docs/evidence/pi-subagent-desktop/async-rail-fix.md`；真实桌面复验 NOT_RUN）。**仍未验证：**真实模型/凭据、Windows 10 22H2/19045、Linux/macOS x64、真实桌面旧功能全回归；PI-SUBAGENT-08 仍待用户决定；`native_execution_enabled()==false`、默认 `legacy`、未合并/推送/tag 均不变。

> **2026-12-26 更新（真实模型桌面验收）：** 在 macOS arm64 隔离桌面以临时 gate-open TEST build（基线 `81fa202`，2 行补丁未提交）连接真实本地 magpie 端点 `http://127.0.0.1:3425/v1` 的 `magpie/auto/deepseek-v4.1-flash`（无 fixture/mock、无真实用户凭据；隔离 `.tmp` data/HOME/TMP/webview）完成 sync/async 单 child 桌面验收：requested/effective/resolved/observed 模型均 `magpie/auto/deepseek-v4.1-flash`、thinking `low`、核对一致/已回报；异步严格 1 行 rail（无匿名重复、无 `interrupted`/`the run ended before the agent reported back`）、唯一 `host_wake` delivery ledger 与 1 条 wake run、无自动续跑；`81fa202` async rail 修复与同步 `前景回执` 标签获真桌面复验。详见 `docs/evidence/pi-subagent-desktop/real-model-acceptance.md` 与 `docs/evidence/pi-subagent-desktop/real-model/`。**仍未验证/边界：**真实生产门禁 `native_execution_enabled()==false`、默认 `legacy`、`policy.json executionEnabled:false` 未改，临时补丁未提交；真实用户凭据、Windows 10 22H2/19045、Linux/macOS x64、真实桌面旧功能全回归、PI-SUBAGENT-08 仍 NOT_RUN/待用户决定；隔离 catalog 需 custom 行 `magpie/auto/deepseek-v4.1-flash`（`native_model_catalog` provider 前缀观察，见验收文档 §4）。

## 0 · 结论摘要

- **PI-SUBAGENT-09 自动化范围内 PASS（macOS arm64）**：legacy 基线、native 新增单元/契约/宿主/隔离真实进程套件、前端 `tsc/vitest/vite`、全 workspace `cargo test --locked --offline` 全部实际重跑通过；旧测试无删除/放宽（见 §2 基线对比）。真实进程套件仅使用 `.tmp/pi-subagent-02/bundle-final` 的 **Anvil 内置** Node 24.16.0 / Pi 1.11.0 / pi-subagents 0.91.0 + 临时 data/HOME/TMP/workspace + loopback 确定性 provider；未读取/触碰用户 `~/.pi`、`~/.anvil`、PATH 外部 Pi、nvm/npm、`/Applications/Anvil.app`、真实凭据/桥/连接器或未拥有进程。
- **发现并修复一个真实平台门禁缺口（提交 `5e2cbae`）**：此前代码只在 `list_processes`/`send_signal` 的 `#[cfg(not(unix))]` 分支返回运行时错误，`lifecycle_gate`、session adapter 选择、observer 启动和 `PiAdapter::native_command` 没有显式平台策略；若将来翻转 execution 门禁，Windows（无 Job Object）或未验证平台可能进入 native 配置/启动路径。新增显式 fail-closed 平台策略：**只允许已验证的 macOS arm64**；Windows、Linux、macOS x64 与其他平台在 `lifecycle_gate`、session native 分支、observer 启动和 native Pi 启动处一律拒绝并保持 legacy（纯逻辑矩阵单元测试覆盖 Windows x64/arm64、Linux x64/arm64、macOS x64、FreeBSD；非 Unix 运行时分支在本机不可执行，标 NOT_RUN）。
- **保持安全默认与门禁 fail-closed**：`native_execution_enabled()` 仍恒 `false`；默认运行时开关仍是 `legacy`（缺失/损坏读取为 legacy）；`policy.json` `executionEnabled:false`；高级能力六开关默认全 `false`；`workflowScripts:true` 被校验拒绝；危险能力列表继续禁用；ACL 未新增/未放宽（仅 06 已有的两个最小权限，`host_contract` 32 passed）。
- **仍 BLOCKED / NOT_RUN（不宣称通过）**：PI-SUBAGENT-06/07 真实隔离桌面验收（macOS GUI 会话不可安全启动）；真实用户模型/凭据与真实桌面中英文 UI 验收；PI-SUBAGENT-08 超级 Bot/浏览器边界接入待用户决定；Windows 10 22H2/19045 与 Linux 真机验收全部 NOT_RUN（native 在 Windows/Linux 保持禁用/legacy）。

## 1 · 需求逐项矩阵

| 计划要求（PI-SUBAGENT-09 / 任务清单） | 状态 | 证据 |
|---|---|---|
| 先复核 1995baf 既有基线不是回归：`tsc -b`、vitest、`vite build`、`cargo test --locked --workspace --offline` | **PASS（macOS arm64 自动化）** | 见 §2 命令表与基线对比；实际读数均高于 1995baf 基线（127 files/1169 tests → 130/1192；950 passed/11 ignored → 1033 passed/33 ignored），0 failed；无测试文件删除（`git diff --diff-filter=D 1995baf..HEAD -- frontend/**/__tests__/* crates/**/tests/*` 为空） |
| 旧测试不得删减或放宽 | **PASS** | 旧 ignored 11 项仍为原 7 `anvil` + 4 live；新增 ignored 22 项全部是新 native 真实进程测试（21 lifecycle + 1 load）；旧前端测试文件全保留，新增 3 文件/23 测试 |
| 跑 native 新增单元/契约/宿主/隔离真实进程套件 | **PASS（macOS arm64，fixture provider/真实内置进程）** | §2 focused 套件 + §3 真实进程 21/21 + 加载 1/1 |
| 每个 Task 记录实际命令、退出码、模型、提交和未测项；日志无凭据/正文/思考 | **PASS（文档审查）** | `docs/evidence/pi-subagent-01..07/decision.md` 均存在并记录命令/退出码/提交/限制；本 Task 日志位于忽略目录 `.tmp/pi-subagent-09/logs/`，仅元数据/计数；真实测试设计只输出 runId/parent/runner/状态/计数等元数据，不含任务/输出/thinking 文本 |
| 默认开关/门禁：legacy 默认、native 执行 fail-closed、旧扩展/旧 worker/旧历史/安装更新路径不变 | **PASS** | §4；`the_native_switch_fails_closed_while_legacy_remains_the_default` 等 2 passed；`native_execution_stays_blocked_even_with_a_valid_policy` 1 passed；`extensions` 模块 19 passed（filter 22 passed）与 `worker` 6 项通过；运行后回滚 legacy 已测 |
| 高级能力默认关闭、`workflowScripts` 拒绝、危险能力禁用 | **PASS** | `native_advanced_capabilities` 2 passed（六开关默认 false、`workflowScripts:true` 拒绝、banned 8 项）；`native_subagents` 22 passed（`dangerous_features_and_removed_keys_are_rejected`、`policy_extension_real_enforcement_and_preflight_are_fail_closed`）；`native_lifecycle` 28 passed |
| 平台 fail-closed：Windows Job Object 未实现、Linux 未验证 → native 禁用；不宣称 Windows/Linux 通过 | **PASS（代码逻辑+纯函数单元测试）；Windows/Linux 真机 NOT_RUN** | §5；代码修复 `5e2cbae`；`platform_policy_allows_only_verified_macos_arm64_and_fails_closed_elsewhere` passed；`lifecycle_gate` 分支测试通过（本机为已验证平台） |
| 无 ACL 放宽/回归 | **PASS** | `host_contract` 32 passed；`1995baf..HEAD` 权限差异仅 06 已记录的 `allow-native-subagents-status`/`allow-native-subagents-control`，且仅 `webviews:["main"]`；本 Task 无权限改动 |
| 真实验收包含开关关闭和开启两种状态（旧聊天/队列/草稿/流式/停止/通知/历史、旧 `background_worker`/面板、模型切换、连接器/渠道/会议/定时/浏览器回归；native 同步/异步、父进程退出、只唤醒一次、重启不续跑、退出清理、权限拒绝、密钥/目录边界、中英文 UI） | **部分 PASS（自动化）；真实桌面/真实模型 BLOCKED** | 自动化：前端 130 文件/1192 tests（含 native 中英文/控制/旧面板隔离），workspace 1033 passed（含旧 worker/渠道/会议/定时/浏览器/模型契约测试）；native 真实进程 21 passed（见 §3）。真实桌面/真实模型/真实用户凭据/实际 UI 交互：**BLOCKED**（§5） |
| macOS 隔离实例必须有真实桌面和真实模型证据；`agent-desktop` 权限未获时记录阻塞，不能以 jsdom/单元测试代替 | **BLOCKED（06/07/09 相同 macOS GUI 会话阻塞）** | §5 只读探测：`agent-desktop status` `session_id:null`；`list-displays` `data:[]`；未启动真实 Tauri 窗口、未做桌面截图；未把 jsdom/真实进程夹具冒充桌面验收 |
| Windows 10 22H2/19045 真机：内置 Node 资源路径（含空格）、runner/Job Object 清理、升级/回退 | **NOT_RUN（本机为 macOS arm64，无 Windows 真机；native 在 Windows 禁用）** | §5 列出精确待办；`bundle_pi` 19 passed / `bundled_pi` 1 passed 仅证明 macOS 本机打包/资源布局检查，不代替真机 |
| Linux 真机验证（CI 编译不等于真机验证） | **NOT_RUN；native 在 Linux 禁用** | 平台策略明确拒绝 Linux；无真机证据 |
| 未通过平台保持 native 关闭并写限制，不默认发布 | **PASS** | `native_execution_enabled()==false`、默认 `legacy`、policy `executionEnabled:false`；Windows/Linux/macOS x64 平台策略拒绝；本 Task 未合并/推送/tag/发布 |
| 全部通过后由用户决定是否切换默认；本计划不自动合并/tag/发布 | **PASS（未自动切换/合并/发布）** | 默认开关/门禁未改；§6 记录未来翻转与默认切换的精确步骤（仅用户决定后） |
| PI-SUBAGENT-08 超级 Bot/浏览器边界接入 | **NOT_RUN（待用户决定）** | 不在本 Task 范围；未改超级 Bot 代码；需用户决定后再实施（§6） |

## 2 · 命令、退出码与实际计数（macOS arm64；全部 `--locked --offline`；`CARGO_TARGET_DIR=/Volumes/work/anvil-target-pi`）

日志：`.tmp/pi-subagent-09/logs/`（忽略目录）。

| 命令 | 退出码 | 结果 / 日志 |
|---|---|---|
| `cd frontend && ./node_modules/.bin/tsc -b` | 0 | 通过；`tsc.log` |
| `cd frontend && ./node_modules/.bin/vitest run --maxWorkers=4` | 0 | **130 files passed, 1192 tests passed**（基线 1995baf 127/1169；06 130/1186；07 130/1192；无删除/放宽）；`vitest.log` |
| `cd frontend && ./node_modules/.bin/vite build` | 0 | 通过（生成 dist）；`vite-build.log` |
| `cargo check --locked --offline --workspace` | 0 | Finished（9 个既有 dead-code 警告）；`cargo-check-final.log` |
| `cargo test --locked --offline --workspace` | 0 | **1033 passed, 0 failed, 33 ignored**，28 个测试目标（基线 1995baf 950 passed/11 ignored；+83 passed/+22 新 ignored，均来自 01–07 新测试与真实进程测试）；`cargo-test-workspace-final.log` |
| `cargo test --locked --offline -p anvil-session --lib native_lifecycle` | 0 | **28 passed**，309 filtered；`focused/native_lifecycle.log` |
| `cargo test --locked --offline -p anvil-session --lib native_subagents` | 0 | **22 passed**，315 filtered；`focused/native_subagents.log` |
| `cargo test --locked --offline -p anvil-session --test native_advanced_capabilities` | 0 | **2 passed**；`focused/native_advanced_capabilities.log` |
| `cargo test --locked --offline -p anvil-session --lib subagents` | 0 | **38 passed**，299 filtered（含 `subagents` 与 name-matched `native_subagents`）；`focused/subagents.log` |
| `cargo test --locked --offline -p anvil-session --lib adapters::pi` | 0 | **47 passed**，290 filtered；`focused/adapters_pi.log` |
| `cargo test --locked --offline -p anvil-session --lib` | 0 | **337 passed, 0 failed**（07 为 336；+1 平台策略测试）；`focused/anvil_session_lib_final.log` |
| `cargo test --locked --offline -p anvil --lib` | 0 | **392 passed, 0 failed, 7 ignored**；`focused/anvil_lib.log` |
| `cargo test --locked --offline -p anvil --test host_contract` | 0 | **32 passed, 0 failed**（ACL/命令表未变）；`focused/host_contract.log` |
| `cargo test --locked --offline -p anvil-catalog --test bundled_pi` | 0 | **1 passed**；`focused/bundled_pi.log` |
| `cargo test --locked --offline -p anvil-devtools --lib bundle_pi` | 0 | **19 passed**，36 filtered；`focused/bundle_pi.log` |
| `cargo test --locked --offline -p anvil-session --lib extensions` | 0 | **22 passed**，315 filtered（含 19 个 `extensions::tests` + 3 个名称匹配的 native/适配器测试）；`focused/extensions.log` |
| `cargo test --locked --offline -p anvil-session --lib worker` | 0 | **6 passed**，331 filtered（旧 `background_worker` 请求/领取/报告路径）；`focused/worker.log` |
| `cargo test --locked --offline -p anvil --lib the_native_switch` | 0 | **2 passed**，397 filtered（默认 legacy fail-closed + 重启对账）；`focused/native_switch.log` |
| `cargo test --locked --offline -p anvil-session --lib native_execution_stays_blocked` | 0 | **1 passed**，336 filtered（policy `executionEnabled:false`、`blockedBy`、篡改 config fail closed）；`focused/native_blocked.log` |
| `cargo test --locked --offline -p anvil-session --lib platform_policy` | 0 | **1 passed**（平台矩阵测试）；`focused_platform.log` |
| `cargo test --locked --offline -p anvil-session --lib lifecycle_gate_requires` | 0 | **1 passed**（legacy 拒绝/已验证平台 gate；非 macOS arm64 分支在本机不执行）；`focused_lifecycle_gate.log` |
| `ANVIL_NATIVE_BUNDLE_DIR=$PWD/.tmp/pi-subagent-02/bundle-final cargo test --locked --offline -p anvil-session --test native_subagents_load -- --ignored --nocapture` | 0 | **1 passed, 0 failed**（1.37s；真实隔离加载 + 当前策略预检）；`real_load.log` |
| `ANVIL_NATIVE_BUNDLE_DIR=$PWD/.tmp/pi-subagent-02/bundle-final cargo test --locked --offline -p anvil-session --test native_subagent_lifecycle -- --ignored --nocapture --test-threads=1` | 0 | **21 passed, 0 failed, 122.59s**（一次性通过，无重跑/无放宽）；`real_lifecycle.log` |
| `git diff --check` | 0 | 无空白/冲突错误 |

**基线对比说明**：1995baf 基线数字采用计划/此前 06/07 已记录读数（未在本工作树 checkout 1995baf 重跑）；本次在当前最终代码实际重跑得到 1033 passed/33 ignored、前端 130 files/1192 tests。旧 ignored 数保持 11 项（7 `anvil` + 4 live），新增 22 项均为新 native 真实进程测试；`git diff --diff-filter=D --name-only 1995baf..HEAD` 为空（整个基线以来无任何文件删除）；前端测试文件/测试数均高于基线记录 127 files/1169 tests。

## 3 · 真实进程套件结果（脱敏元数据；21/21 PASS）

环境：`.tmp/pi-subagent-02/bundle-final`（Anvil 内置 Node 24.16.0 / Pi 1.11.0 / pi-subagents 0.91.0 + 宿主策略）；每个场景独立临时 data/HOME/TMPDIR/workspace；loopback 确定性 provider；无真实模型/凭据/外部 Pi；`--test-threads=1` 串行。完整日志 `real_lifecycle.log`（仅元数据/计数/状态）。

- 同步：单 child（`settle_ms=1077`, `child_finished_ms=960`, `child_requests=1`）；超时（`state=timed_out`, `child_requests=1`, `parent_exit_code=0`, 不重试）；并行/chain 显式开启 `boundedFanout` 后 `child_requests=2`（`SUMMARY overlap=true`，同时记录上游实际调度时序 `PARALLEL_TIMING … overlapped=false` 作为顺带观测）。
- 异步：父存活时 `host_wakes=0 native_wakes=1 ledger_channel=parent_native_notify`；父先退出后完成（`parent_exit_ms=838 < child_finished_ms=5065`）`deliveries=1 host_wake_channel=host_wake child_requests=1`；并发投递竞态 `winner=host_wake ledger_entries=1 duplicate_claims=0 residual=0`；宿主硬期限 `enforced_ms=4871 state=timed_out mode=async child_requests_before=1 after=1 run_dirs_unchanged=true residual=0`；应用退出清理 `terminated=true residual_pids=0 binding_state=interrupted requires_user_action=true deliveries=0`；重启重开 `reconcile_interrupted=1 requires_user_action=true deliveries=0 child_requests_before=1 after=1 reopen_notifies=0 explicit_cleanup_gone=true residual=0`（`autoResume:false` 不续跑）；异步 composite 被策略拒绝 `is_error=true child_requests=0 workflow_children=0 binding_refused=true`。
- 模型/thinking 分层证据：显式 `child_request_model=family/model-b reasoning_effort=high requested_source=explicit_tool_arg effective_model=family/model-b observed_assistant=1`；继承 `requested_source=parent_inheritance effective_model=family/model-a effective_thinking=low observed_assistant=1`；非法 thinking/unavailable model 前置拒绝（`bindings=0 evidence=0 child_requests=0 residual=0`）；异步事件流 `binding_state=completed delivery_channel=parent_native_notify observed_assistant=1 conflicts=0`；`real_magpie_model_evidence_layers_without_content` 仅用 loopback fixture 的 `magpie/auto/deepseek-v4.1-flash` 模型 id 验证分层（`resolved_model=None observed_assistant=4 conflicts=0`），**不是**真实 magpie 登录/真实服务商证据。
- 自动接线：automatic bridge（`parent_exit_ms=873 < child_finished_ms=3579 state=completed wakes=1 delivery_channel=host_wake observed_assistant=1 residual=0`）；native adapter 经 `SessionService`（`owner_session=… state=completed wakes=1 child_requests=1 observed_assistant=1 residual=0`）。
- 高级能力（07 回归）：steer 三模式均 `delivery=delivered`（child_requests 2/3/2, `residual=0`）；targeted stop `upstream_control=upstream-stop-inbox-targeted state=cancelled child_requests=1 residual=0`；interrupt `upstream-interrupt-inbox state=interrupted child_requests=1 auto_resume=none residual=0`；显式 resume 新 run/新 child（`child_requests=2 saw_resume_message=true upstream_control=upstream-resume-rpc residual=0`）及持久父会话路径形式 `session_reference=path`；默认关闭 fanout/超上限拒绝、模型 stop/steer 工具拒绝（全部 `refused=true child_requests=0 residual=0`）。
- 残留检查：真实场景内断言 `residual=0`；套件后 `ps` 扫描本工作树/staged bundle/`async-cfg-`/`subagent-runner-bootstrap` 中属于本 Task 进程为 **0**。机器上另有一个与本 Task 无关、预先存在的用户进程存在，本 Task 未创建、未触碰、未检查其文件/环境。
- 产物：测试内临时 data/HOME/TMP/workspace 均按 scenarios 清理；`.tmp/test/*` 的单元测试 scratch 是既有测试辅助目录（ignored `.tmp`，非交付产物）。

## 4 · 默认开关、legacy 与安全策略证据

- **默认 legacy**：`SubagentRuntimeMode` `#[default] Legacy`；`read_mode` 对缺失/损坏/未知/错误 schema 返回 `Legacy`；`native_subagents::tests::the_mode_switch_defaults_off_and_round_trips_with_rollback` passed。`native_execution_enabled()` 恒 `false`；`EXECUTION_BLOCKED_REASON` 说明 05/06/07/09 自动化已实现但真实桌面（macOS GUI 会话）、08（待用户决定）、Windows/Linux 跨平台仍未开放，保持 legacy 与关闭门禁。`policy.json` `executionEnabled:false`、`preflight_native_policy` 强制要求 false，篡改 config（如 `autoResume:true`）使 blocked reason 报 `native policy is invalid`（`native_execution_stays_blocked_even_with_a_valid_policy` passed）。
- **默认 legacy 行为/回滚**：`src-tauri` `the_native_switch_fails_closed_while_legacy_remains_the_default`（默认无 native 文件生成；显式 native 后真实会话打开 fail closed 且历史仍可读；写回 legacy 恢复普通路径）与 `the_native_switch_reconciles_old_running_bindings_on_restart` 通过。
- **旧扩展/安装/更新/背景路径**：`extensions` filter 22 passed，包含 `legacy_install_update_and_background_are_unchanged_by_a_native_switch`、`install_is_idempotent_and_upgrades_the_extension_sources`、`an_installed_copy_reports_stale_only_after_the_package_changes`、`the_background_extension_follows_its_dependency`、`install_keeps_a_user_edited_agent_and_counts_it_as_skipped`、`a_subagent_installed_in_any_shape_is_detected`、`installed_agents_lose_the_sample_model_pin_so_they_inherit_the_parent`。旧 worker 路径：`anvil-session --lib worker` 6 passed（请求 round-trip/claim/报告开启 turn），`anvil --lib` 392 passed 含旧历史/会话/worker UI/渠道/会议/定时/浏览器契约。旧前端 `subagent.test.tsx` 等全部保持通过（130 files/1192 tests）。
- **`policy.json` 元数据（`POLICY_VERSION=2026-12-26.6`）**：`mode:"native"`；`executionEnabled:false`；`lifecycleEnabled:true/lifecycleVersion:1`；`adapterNormalizationEnabled:true/Version:1`、`modelEvidenceSchema:1`；`uiEnabled:true/uiVersion:1`；`hostControlCommands:["native_subagents_status","native_subagents_control"]`；`automaticWiringEnabled:true/Version:1`；`blockedBy:["PI-SUBAGENT-06-desktop-acceptance","PI-SUBAGENT-07-desktop-acceptance","PI-SUBAGENT-08","PI-SUBAGENT-09"]`；`advancedCapabilities.defaultsDisabled:true`、六开关默认 false、`workflowScriptsSupported:false`、banned 8 项（fork 跨模型、worktree、外部 CLI/远端/Orca/Herdr、schedule/missions、session-sharing、watchdog、命令 gate 自动化、contact supervisor/UI 审批桥）；`autoResume:false`、`disabledFeatures` 16 项（含 `workflow-scripts`）、`ambientExtensions:"deny"`、`defaultSubagentContext:"fresh"`、`worktree:"disabled"`、`nestedSubagents:"disabled"`、`forkContext:"disabled-by-default"`、`intercomBridge:"off"`、`projectTrust:"untrusted"`、`contactSupervisor:"disabled-fail-closed"`、`approvalPolicy:"trusted-ui-user-only"`。
- **高级能力默认关闭/拒绝**：`native_advanced_capabilities` 2 passed（缺失 capabilities 文件 = 六开关全 false；`workflowScripts:true`/未知键/错误类型/错误 schema/banned 键全部 fail closed；限制值不超过宿主固定上限）；`native_lifecycle` 28 passed 含默认关闭拒绝、steer/targetedStop/resume 在开关关闭时拒绝、`workflow` 同步收据与异步 composite 拒绝。
- **ACL**：`host_contract` 32 passed（`capability_grants_only_the_main_window_and_the_host_commands`、`every_registered_command_is_listed_in_the_acl_table` 等）；本 Task 未改 `permissions/anvil.toml`、`capabilities/main.json`、`src-tauri/src/lib.rs` 命令表。

## 5 · 跨平台与真实桌面阻塞（不宣称通过）

### 5.1 平台 fail-closed 代码修复（`5e2cbae`）

- 新增 `native_subagents::native_platform_supported()`（仅 `cfg!(all(target_os = "macos", target_arch = "aarch64"))`）、`native_platform_policy(os, arch)`、`ensure_native_platform_supported()` 与 `NATIVE_PLATFORM_BLOCKED_REASON`。
- 强制执行点：`native_lifecycle::lifecycle_gate`（session 选择 bundled-native adapter 前的唯一准入）；`src-tauri/src/session.rs` native adapter 分支条件与 `spawn_native_observer` 循环；`src-tauri/src/desktop.rs` observer 启动条件；`PiAdapter::native_command`（真正启动 bundled Pi 前的最后一道 fail closed）；`execution_block_reason` 在不支持平台附加平台原因。
- 既有 `#[cfg(not(unix))]` 的 `list_processes`/`send_signal` 错误分支保持：无 Unix 进程表/信号即返回错误，绝不按 PID 杀进程。Windows 无 Job Object 实现；Linux（以及 macOS x64、其他平台）未验证，因此 native 在 Windows/Linux **保持禁用**，仅保留 legacy 运行时。
- **精确测试覆盖**：单元测试 `native_subagents::tests::platform_policy_allows_only_verified_macos_arm64_and_fails_closed_elsewhere` 对 `macos/aarch64` 通过，对 `windows/x86_64`、`windows/aarch64`（含 `Job Object` 原因）、`linux/x86_64`、`linux/aarch64`、`macos/x86_64`、`freebsd/x86_64` 全部 fail closed；`native_lifecycle::tests::lifecycle_gate_requires_explicit_native_mode_and_validated_policy` 在 legacy 拒绝后：已验证平台走正路径，其他平台断言 `disabled on this platform`（其他平台分支在本机 macOS arm64 不执行）。`PiAdapter::native_command` 与 `session.rs/desktop.rs` 守卫的平台拒绝分支无法在本机触发（仅本机编译通过/代码审查；Windows/Linux 目标未编译未运行），Windows/Linux 编译与运行时尚未验证，标 **NOT_RUN**。

### 5.2 真实隔离桌面验收 BLOCKED

只读探测记录于 `.tmp/pi-subagent-09/logs/desktop_status.log`（未启动任何用户应用/桌面会话）：

- `uname`：`Darwin … arm64`；`sw_vers`：macOS 15.4.1（24E263）。
- `agent-desktop status`：`ok:true`、`platform:"macos"`、`permissions.accessibility:"granted"`、`permissions.screen_recording:"granted"`、`permissions.automation:"unknown"`、`ref_count:27`、`session_id:null`、`version:"1.0.2"`（tool 2.5）。
- `agent-desktop list-displays`：`{"command":"list-displays","data":[],"ok":true,"version":"2.5"}` —— 无可用显示器；与 06/07 记录的 `list-windows` `TIMEOUT`/`global_window_inventory_unstable`/`APP_UNRESPONSIVE` 一致，macOS GUI 会话不可安全启动。
- 因此 **未启动真实 Tauri 桌面窗口、未做真实桌面截图、未做真实用户模型/凭据验收、未与真实桥/连接器/渠道/会议/定时/浏览器交互**；不把 jsdom/单元/真实进程夹具当作桌面或真实服务商 PASS。PI-SUBAGENT-06/07 的桌面验收仍 BLOCKED，并连带阻塞 PI-SUBAGENT-09 的“真实桌面 + 真实模型”项。

### 5.3 Windows 10 22H2/19045 与 Linux 真机 NOT_RUN

Windows 10 22H2（build 19045）与 Linux 真机在本机无法执行；**native 在 Windows/Linux 保持禁用/legacy**。真机待办（必须逐项取证后才可讨论开放）：

- Windows：内置 Node/Pi/pi-subagents 资源路径含空格与 UTF-8；`bundle` 资源布局/升级与回退（legacy 恢复）；runner 进程归属与清理（需先实现并经真实进程验证 Windows Job Object/子进程树 supervisor；当前无实现）；同步/异步真实运行、父进程退出后宿主唤醒只一次、重启不续跑、应用退出清理；真实桌面 UI（sync/async、控制、模型/思考显示、中英文）；真实获授权 provider 模型/thinking 证据；连接器/渠道/会议/定时/浏览器回归；TC/QA 验收。
- Linux：真机验证进程表/信号归属、路径/权限、runner 清理、桌面/真实模型/回归；在此之前 native 禁用，Linux CI 编译不视为真机验证。
- macOS x64：当前平台策略同样禁用（未验证），需单独验证后才可加入允许列表。

## 6 · 未来翻转门禁与默认切换步骤（仅用户决定后；本 Task 未执行）

当前保持：`native_execution_enabled()==false`、`policy.json executionEnabled:false`、默认运行时开关 `legacy`，不自动合并/推送/tag/发布。

精确剩余步骤（顺序执行，缺一不可）：

1. **真实隔离桌面验收（06/07）**：在可安全启动的 macOS arm64 GUI 会话中，用隔离数据根/隔离 HOME/TMP/workspace 启动 Anvil 构建（`ANVIL_DATA_DIR`/`ANVIL_BUNDLED_PI_DIR` 等指向隔离路径与 `.tmp/pi-subagent-02/bundle-final` 等价 staged bundle；禁止触碰 `/Applications/Anvil.app`、`~/.pi`、`~/.anvil`），显式写入 native 开关；完成真实 bundled Pi 1.11.0 + pi-subagents 0.91.0 sync/async 单 child、请求/effective/resolved/宿主观测模型与 thinking 分层展示、stop/interrupt/显式 resume 计划/steer 不可用（或启用后受控）、中英文 UI、键盘/外部点击/窗口缩放/草稿保持/旧 worker 面板隔离截图与证据；**真实模型/凭据仅使用用户明确授权配置**，证据脱敏不含正文/thinking/凭据。
2. **PI-SUBAGENT-08 用户决定与验收**：确认是否接入超级 Bot 受限 subagent service 与浏览器专用子代理边界；若实施，单独提交并验证主 Bot 不继承 ambient tools/不读 `~/.pi`、单时间线/用户输入优先/不自动 resume/不把静默重试当授权、浏览器 tab/可见性/审批边界；浏览器专用子代理仍按独立计划，不混入 generic runner。
3. **跨平台门禁**：Windows 10 22H2/19045 真机完成 §5.3 全部项（含先实现并验证 Job Object/进程树所有权与清理；仅验证通过后才把 Windows 加入平台允许列表）；Linux 与 macOS x64 完成真机验证或继续禁用；更新 `native_platform_supported()`/策略及对应证据。
4. **全回归复跑**：在最终代码上重跑前端 `tsc -b`/`vitest run --maxWorkers=4`/`vite build`、`cargo test --locked --offline --workspace`、focused 套件与真实进程套件（含 `native_subagents_load`、`native_subagent_lifecycle`），并确认无残留进程/产物、旧测试无删除/放宽。
5. **用户明确决定翻转执行门禁**：获得用户明确指令后，才修改 `native_execution_enabled()` 为按门禁可开启、`preflight_native_policy` 期望 `executionEnabled=true`、更新 `POLICY_VERSION` 与 `policy.json` `blockedBy`（移除已验收项），保留 `autoResume:false`、默认 `fresh`、危险能力禁用、每次运行宿主硬期限与只一次唤醒；翻门本身不等于改默认。
6. **用户再次明确决定是否切换默认开关**：默认运行时开关仍是 `legacy`；只有用户单独决定并完成默认切换验收后，才考虑把默认从 legacy 改为 native；任何降级仍可回 legacy 且不迁移/删除旧数据。
7. 本 Task 不自动合并/推送/tag/发布；若后续发布，遵守用户决定与 release 流程。

## 7 · 本 Task 变更文件

- 代码修复提交 `5e2cbae`（`[PI-SUBAGENT-09] Fail closed native execution on unverified platforms`）：`crates/anvil-session/src/native_subagents.rs`（平台策略/原因/测试）、`crates/anvil-session/src/native_lifecycle.rs`（gate 检查+测试分支）、`crates/anvil-session/src/adapters/pi.rs`（native launch 检查）、`src-tauri/src/session.rs`（native 分支/observer 守卫）、`src-tauri/src/desktop.rs`（observer 启动守卫）。
- 文档/证据提交（`[PI-SUBAGENT-09]`）：`docs/evidence/pi-subagent-09/decision.md`（本文件）。
- 未改前端、依赖、ACL、旧扩展/旧 worker/旧数据、用户环境；未合并/推送/tag。

## 8 · 未测项与残余风险

> **2026-12-26 真桌面验收更新：** §5.2 的“真实隔离桌面验收 BLOCKED（agent-desktop session_id:null/list-displays:[]）”已被本日用户解锁 GUI 后的真实桌面验收取代；macOS arm64 隔离桌面（fixture provider；临时 gate-open 构建未提交）完成了 06/07 UI/控制/模型证据与门禁关闭 fail-closed 检查，证据见 `docs/evidence/pi-subagent-desktop/acceptance.md`、`docs/evidence/pi-subagent-09/desktop/`。新增修复提交 `3431bf0`（`[PI-SUBAGENT-06] Filter pi-subagents async snapshot widget notices`，不翻门）。
>
> **当前仍 BLOCKED/NOT_RUN：** (1) 真实用户模型/凭据与真实服务商模型/thinking 证据；(2) 真实桌面旧功能全回归（旧聊天队列/流式/停止/通知、真实 `background_worker` 活动行、连接器/渠道/会议/定时/浏览器、迁移/回滚）；(3) Windows 10 22H2/19045、Linux、macOS x64 真机；(4) PI-SUBAGENT-08 待用户决定。
>
> **产品缺陷（随后已在代码/测试修复）：** native async 运行在父 turn 结束时被 `seal_open_subagents` 封成 `interrupted`/`the run ended before the agent reported back`，面板出现重复 2 行（匿名 `子 Bot`）且与宿主绑定状态并存；已在独立提交 `[PI-SUBAGENT-06] Fix async native rail sealing/duplication` 修复（`docs/evidence/pi-subagent-desktop/async-rail-fix.md`；后端 `anvil-session --lib` 345 passed、前端 130 files/1197 passed、tsc/vite build 通过；真实桌面复验 NOT_RUN）。`modeSource=foreground_receipt` UI 映射同提交补齐；explicit resume 新 binding 无独立 evidence 文件观察仍为未修复残余项。
>
> **门禁/默认未改：** `native_execution_enabled()==false`、`policy.json executionEnabled:false`、默认运行时开关 `legacy`；本 Task 未合并/推送/tag/发布。

- **BLOCKED**：真实隔离桌面验收（06/07/09，macOS GUI 会话 `session_id:null`/`list-displays:[]`）；真实用户模型/凭据与真实 provider 的模型/thinking 证据；真实桌面中英文 UI 与交互截图；真实桥/连接器/渠道/会议/定时/浏览器桌面回归。
- **NOT_RUN**：Windows 10 22H2/19045 真机（路径含空格/Node 资源/Job Object/升级回退/真实桌面与模型）；Linux 真机；macOS x64；PI-SUBAGENT-08 超级 Bot/浏览器边界接入（待用户决定）；非 macOS 平台上的 `#[cfg(not(unix))]` 分支编译/运行。
- **残余风险**：Windows Job Object/子进程树归属仍未实现（当前 Windows 强制 legacy）；平台策略把 macOS x64 也暂时排除（需验证后才可放开）；真实 provider 凭据挂载仅支持 Anvil 数据根 `models.json`/`auth.json`，环境变量型 provider 凭据在 native child 环境清洗下会 fail closed（需后续 provider allowlist 评审）；父 Pi 身份捕获失败时 observer 保守 defer（无 host wake，不重复投递），需真机复核；native execution 门禁与默认开关均未翻转，真实用户对话不进入 native 路径。
- **未宣称**：PI-SUBAGENT-06/07/09 真实桌面 PASS、真实模型/真实服务商 PASS、PI-SUBAGENT-08 PASS、Windows/Linux/macOS x64 通过、默认切换完成、可发布/可交付。
