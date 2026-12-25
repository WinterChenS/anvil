# PI-SUBAGENT-03 决策记录：权限、隔离与工具表面硬化

2026-12-26（UTC+8）· 分支 `feature/pi-subagents`（基线 `4f46156`）· **仅 macOS arm64 本机验证；Windows/Linux、真实模型、真实子代理运行与异步 runner NOT_RUN。**

## 0 · 结论摘要

- **PI-SUBAGENT-03 范围内 PASS（受下列边界限制）：** 宿主生成并校验真实的 `pi-subagents 0.91.0` 策略扩展（capability ceiling + `tool_call` 阻断 + fail-closed），策略配置/设置/启动参数硬化，子进程环境彻底清洗，隔离子目录 0700/0600、路径约束与保留清理，均通过单元测试与一个隔离真实 bundled-Pi 加载检查。
- **`native_execution_enabled()` 仍恒为 `false`；真实对话在 native 开关下继续 fail-closed**（`execution_block_reason` 仍含 `PI-SUBAGENT-03`/`PI-SUBAGENT-04`）；本任务没有开启任何 native 同步/异步执行、后台 runner、唤醒或 UI。
- **未改前端、未加依赖、未改技术栈。** 没有读写外部 Pi（`~/.pi`、PATH `pi`、nvm/npm、`/Applications/Anvil.app`）、用户真实配置/会话/凭据；所有测试使用临时目录、隔离数据根与 staged bundle（`.tmp/pi-subagent-02/bundle-final`，仅 bundled Pi 1.11.0 + `pi-subagents 0.91.0`）。未合并、推送、打 tag。

## 1 · 0.91.0 实际支持的机制（已核对源码/文档，不是假设）

| 能力 | 0.91.0 实际机制 | 用途 |
|---|---|---|
| Capability ceiling | `pi-subagents/capability-ceiling` 导出的 `registerSubagentCapabilityCeiling({sessionId, source, ceiling:{allowedAgents, allowedTools, denyExtensions}})`；多个注册取交集、`denyExtensions` OR；`subagent_agents` 仍可见但不可执行受限角色 | 策略扩展真实注册会话级 ceiling |
| `denyExtensions` | 抑制 ambient/配置/MCP provider 扩展；后台 child 不再加载 ambient 扩展；与 required extensions 冲突时启动前拒绝 | 默认 `true` |
| 会话配置 | `<PI_CODING_AGENT_DIR>/extensions/subagent/config.json`：`disabledFeatures` 全 16 项、`intercomBridge.mode:"off"`、`authorityPolicy` 高危动作 `forbid`、`autoResume:false`、`asyncByDefault:false`、`forceTopLevelAsync:false`、`defaultSubagentContext:"fresh"`、`worktree:false`、`maxSubagentDepth:1`、隔离目录 | 关闭危险 feature/默认值 |
| 设置级覆盖 | `<PI_CODING_AGENT_DIR>/settings.json`：`subagents.defaultExtensions:[]` 与 `subagents.agentOverrides.<role>`（`tools`、`allowNestedSubagents:false`、`allowedAgents:[]`、`extensions:[]`、上下文继承全 `false`） | 逐角色工具上限与禁止嵌套/ambient |
| 项目信任 | Pi CLI `--no-approve` 令 `ctx.isProjectTrusted()===false`；上游忽略项目 agents/settings/packages，显式 `project` scope 被拒绝；另有 `--no-extensions`、`--no-skills`、`--no-prompt-templates`、`--no-context-files`、`--no-mcp`、`--offline` | 未信任项目注入不生效；不连 MCP、不联网启动 |
| 权限/审批 | 上游 `permissions.ask` 由 child watchdog 模型（非受信 UI）裁决；`authorityPolicy` 的 `confirm` 在无 UI 时 fail closed；`contact_supervisor` 需 bridge 激活 | 宿主在配置白名单直接拒绝 `permissions`/`toolBudget`/`usageBudget`/`control`/`forkContext`/`runnerLaunchers`/`machines` 等键；bridge `off` 使无 UI 提问/审批不可发生 |
| 工具表面 | 9 个核心工具 + `contact_supervisor`；`disabledFeatures` 移除 feature 工具/字段，但 `subagent_child_command`/`subagent_dismiss` 上游「always registered」为 deferred rare tools，`tool_search` 可延迟加载 | 宿主策略扩展在 `tool_call` 阻断 `tool_search`、rare tools、`subagent_resume`（模型发起）、ambient/MCP/background/shell/codemode 工具与禁用 launch options |

**0.91.0 不能单独强制、由宿主补齐的切口（fail closed）：**

1. `tool_search` 仍可由模型调用并加载 always-on rare tools（`subagent_child_command`/`subagent_dismiss`）——0.91.0 无配置移除；宿主策略扩展 `tool_call` 拒绝 `tool_search`、两者及全部 rare/ambient 工具、`subagent_resume`。
2. `context:"fork"`、`worktree:true`、`options.sessionDir`、`options.agentScope:"project"`、绝对/`..` 的 `output` 不被 disabledFeatures 全部拒绝——宿主策略扩展逐调用阻断；`autoResume` 非布尔上游只告警回退默认 true——宿主严格白名单校验拒绝且执行阻断。
3. capability ceiling 不是恶意代码沙箱，也不清理环境/路径/进程——宿主新增环境清洗、私有权限、路径约束、保留策略、审批与进程所有权校验。
4. 项目 agents/settings 是否加载依赖 `isProjectTrusted`——宿主强制 `--no-approve` 并保留为未信任默认；项目路径不得进入 isolation 根。

## 2 · 宿主新增硬化清单

实现文件：`crates/anvil-session/src/native_subagents.rs`；真实加载测试：`crates/anvil-session/tests/native_subagents_load.rs`。

- **版本化策略**：`POLICY_VERSION="2026-12-26.2"`；`prepare_native_state` 生成并校验 `config.json`、`policy.json`、`agent/extensions/subagent/config.json`、`agent/settings.json`、`policy/anvil-native-policy.mjs`；拒绝覆盖已有差异文件（不静默迁移）；`policy.json` 记录 `capabilityCeiling`、`allowedAgents/Tools`、`denyExtensions:true`、`intercomBridge:"off"`、`projectTrust:"untrusted"`、`retention`、`policyExtensionSha256`、`executionEnabled:false`、`blockedBy:["PI-SUBAGENT-03","PI-SUBAGENT-04"]`。
- **固定角色/工具目录**：`NATIVE_ALLOWED_AGENTS=["reviewer","scout","worker"]`（排除 external CLI、web 工具角色、`delegate`、fork 导向 `oracle`）；`NATIVE_ALLOWED_TOOLS=["bash","edit","find","grep","ls","read","write"]`；`validate_native_role`/`validate_native_tool` 拒绝未知、别名（developer/advisor 等）、提权工具（`subagent*`/`contact_supervisor`/`mcp*`/`background_worker`/`anvil-shell`/`tool_search`）；`validate_capability_ceiling` 拒绝 `denyExtensions:false`、重复项；`intersect_capability_ceilings` / `narrow_capability_ceiling` 仅交集/更严格，任何越界（escalation）报错且永不扩大。
- **真实策略扩展**：`native_policy_extension_source` 生成 ESM，在 `session_start` 校验 bundle 路径/模块存在与 sessionId 后调用 `registerSubagentCapabilityCeiling`；失败会抛出并记录 failure，`tool_call` 对 launch 工具阻断；`validate_policy_extension_source` 校验内嵌 ceiling、注册 API、`tool_call`/阻断与无 legacy/ANVIL 路径；`preflight_native_policy` 校验 bundle capability-ceiling 模块存在、参数隔离旗标、策略文件/设置/config、`executionEnabled=false`。
- **工具/配置/设置 fail closed**：`CONFIG_KEYS` 严格 19→20 键白名单（新增 `intercomBridge` 并要求精确 `{"mode":"off","resultDelivery":false}`）；拒绝 `permissions`、`forkContext`、`runnerLaunchers`、`worktreeSetupHook`、`agentOverrides`、`defaultExtensions`、`subagentOnlyExtensions`、`machines`、`tools`、凭据样式键与 0.91 已移除键；`validate_settings_value` 仅允许 `subagents.defaultExtensions:[]` 与三角色精确 override，拒绝 `permissions`、扩权工具、ambient 扩展路径、嵌套开关、未知角色/键。`autoResume` 严格 `false`；`assert_auto_resume_disabled` 拒绝中断 run 自动续跑。
- **启动参数**：`native_extension_args(bundle, data_dir)` 追加 `--no-mcp`、`--no-approve`、`--offline`，仅显式 `-e builtin:tool-search`、`-e <validated pi-subagents entry>`、`-e <validated host policy extension>`（共 3 个 `-e`）；不引用 legacy `examples/extensions/subagent`。
- **环境清洗**：`native_child_environment(bundle, data_dir, parent_env, provider_allowlist)` 仅保留最小 PATH（bundle node bin + 系统目录）、隔离 HOME/TMP、locale/OS 必需项与显式 allowlist 的 provider 变量；丢弃所有 `ANVIL_*`/`MYAGENT_*`/`PI_*`（再写入白名单隔离值）/`NPM_*`/`nvm`/`MCP_*`/`BROWSER_*`/`CONNECTOR_*`/`LD_*`/`DYLD_*`、`NODE_OPTIONS`/`NODE_PATH` 及未 allowlist 的 `GITHUB_TOKEN`/`ANTHROPIC_API_KEY` 等；provider allowlist 拒绝上述保留/宿主前缀；`native_environment` 增加隔离 `HOME/USERPROFILE/XDG_*`、`PI_OFFLINE=1`。
- **文件系统隔离/保留**：`ensure_private_dir`（Unix 0700）与 `write_private_file`（0600）；`prepare_native_state` 为根、policy、agent、sessions、artifacts、tmp、schedules、missions、home 建私有目录；`confined_join`/`canonicalize_with_missing` 拒绝绝对路径、`..`、NUL、空路径、符号链接逃逸；`validate_run_id`/`confined_run_artifact_path` 拒绝跨 run/遍历/孤儿路径；`apply_retention_policy` 仅清理隔离 artifacts（7 天）与 tmp（24 小时），不跟随符号链接、不删 root 外目标；策略记录保留配置。
- **审批/所有权 groundwork**：`evaluate_approval`/`ApprovalLedger` 仅接受受信 UI 用户来源；拒绝 model/child result/file artifact/autoResume、跨会话、过期、过旧（TTL 10 分钟）、未来签发、重复消费；`FORBIDDEN_APPROVAL_ACTIONS`（discardWorktree/destructiveCleanup/spawnBudgetGrant/scheduleCreate/inspectorOpen/projectOpen/contactSupervisorAsk/autoResumeContinue）即使有受信 UI 也拒绝；无受信 UI 的 `ToolAsk`/`ContactSupervisorAsk` 等 fail closed，绝不视为 allow。`validate_process_ownership` 要求 pid+start time+唯一 command token（≥8 字节）+ parent 校验，拒绝 PID 复用、外来 token、父进程与弱 token；不执行任何 kill。04 的 lifecycle/runner/watch/wake 未实现。
- **执行门禁未解锁**：`native_execution_enabled()` 返回 `false`；`startup_check`/`preflight_native_policy` 固定要求 `executionEnabled=false`；`workspace`/`src-tauri` 未开启 native 对话路径。

## 3 · 威胁矩阵（威胁 → 测试 → 强制执行点 → 残余风险）

| 威胁 | 测试 | 强制执行点 | 残余风险 |
|---|---|---|---|
| 未信任项目注入 `.pi/agents` / `.pi/settings.json` / `.pi/extensions` / `AGENTS.md` | `untrusted_project_agents_settings_and_context_are_inert`；真实加载测试注入全部 4 类并断言 probe `trusted:false`、模型请求/ stderr 无 marker、项目文件字节未变 | `--no-approve` + `--no-extensions`/`--no-skills`/`--no-context-files`；上游 `isProjectTrusted=false` 忽略项目 agents/settings；宿主拒绝项目路径进入 config | 若未来允许 trusted project，需单独审批与重验（当前恒为 untrusted） |
| 工具/角色提权、未知/别名角色、工具超 ceiling | `capability_ceiling_enforces_fixed_roles_tools_and_deny_extensions`、`capability_ceiling_intersection_is_stricter_and_never_expands` | 宿主目录校验 + `registerSubagentCapabilityCeiling` 交集 + `agentOverrides.tools` + 策略扩展 `subagentPolicyReason` | Capability ceiling 是 same-process 策略，不是恶意代码沙箱；未验证项目/用户篡改 `agent/settings.json` 的哈希签名（目录 0700/0600 限制写者） |
| Ambient extension / shell / MCP / `background_worker` 泄漏 | `native_launch_is_isolated_from_legacy_and_ambient_extensions`、`custom settings rejection`、真实加载测试（throwing `anvil-shell` + legacy copy + `evil.ts`，断言 registry 无 `anvil-shell`/`background_worker`/`mcp`/`codemode`/`subagents_enable`） | `--no-extensions --no-mcp` + `denyExtensions:true` + `defaultExtensions:[]` + `agentOverrides.extensions:[]` + 策略 hook 拒绝 ambient/MCP/tool_search | 0.91.0 后台 runner 默认 `disableAmbientExtensions=false` 的路径需 04 在宿主 runner 启动参数再次验证；本次不启动 runner |
| `ANVIL_WORKER_DIR` / 宿主通道 / bridge/skill/channel 凭据 / ambient 凭据进入 child | `child_environment_strips_anvil_channels_and_ambient_credentials`；真实加载 probe 断言环境无任何 `ANVIL_*`/`MYAGENT_*`/`NODE_OPTIONS`/`LD_PRELOAD` | `native_child_environment` allowlist 重建环境；`native_environment` 白名单隔离路径；provider allowlist 拒绝宿主/ambient 前缀 | 真实 provider 凭据挂载（`auth.json`/models.json）与逐 provider env allowlist 由 04/05 接；未 allowlist 的 provider key 会被丢弃（预期 fail closed） |
| 危险 feature / 禁止动作 / 高危 `authorityPolicy` | `config_and_settings_reject_permission_override_and_bridge_escalation`、`dangerous_features_and_removed_keys_are_rejected`、`forbidden_actions_headless_ask_and_auto_resume_fail_closed` | `disabledFeatures` 全 16 项、`authorityPolicy` forbid、`intercomBridge:off`、宿主配置/设置白名单与 `FORBIDDEN_APPROVAL_ACTIONS` | 上游 `authorityPolicy` 覆盖子集动作；管理界面 slash/RPC 路径在 04+ 需结合宿主执行前 preflight 再验 |
| `autoResume` 自动续跑或非布尔回退 true | `auto_resume_must_be_strictly_false_and_never_falls_back_to_true`、`forbidden_actions_headless_ask_and_auto_resume_fail_closed` | 宿主 `validate_config_value`/`assert_auto_resume_disabled` 严格 `false`；策略 `authorityPolicy` + 审批 `AutoResumeContinue` 拒绝；`executionEnabled=false` | 行为级重开/真实进程 autoResume 续跑测试仍属 04/09（本次不启动真实 run） |
| 过期/跨会话审批、结果/模型冒充用户授权、无 UI `ask` | `approvals_reject_stale_expired_cross_session_and_masquerading_sources`、`forbidden_actions_headless_ask_and_auto_resume_fail_closed` | `evaluate_approval`/`ApprovalLedger`（user UI only、same session、TTL、过期、一次性）；`permissions` 与 `ask` 被配置白名单拒绝；`intercomBridge:off` | 一次性 ledger 持久化与真实 UI 审批桥由 04/06 接入；本次仅纯函数 groundwork |
| 孤儿/遍历/越界路径与符号链接逃逸 | `isolated_roots_have_private_modes_and_confined_paths`、`retention_cleanup_removes_expired_only_inside_isolated_roots`、`untrusted_project_agents_settings_and_context_are_inert` | `confined_join`/`canonicalize_with_missing`/`validate_run_id`/`confined_run_artifact_path`；config 路径隔离校验；retention 只清理内部且跳过 symlink | 真实 runner 产物路径与 `options.cwd`/项目内文件写入边界需 04 在启动与终态回收入口用同一 `confined_*` 复核 |
| PID 复用/误杀未拥有进程 | `process_ownership_rejects_pid_reuse_mismatch_foreign_token_and_parent` | `validate_process_ownership` 要求 pid+start time+唯一 command token+parent；无任何 kill 实现；`status.json.pid` 不可单独信任（01 已记录） | 04 supervisor/launcher 与平台进程组/Job Object 仍待实现与真实进程验证 |

## 4 · 红→绿基线与验证记录

- **红基线（实现前）：** 临时加入 `pi_subagent_03_red_baseline_policy_isolation_and_tool_surface` 断言 `--no-approve`/`--no-mcp`/`intercomBridge.mode=off`/`agentOverrides`/策略扩展文件均不存在，运行 `cargo test --locked --offline -p anvil-session --lib pi_subagent_03_red_baseline_policy_isolation_and_tool_surface` → **exit 101，1 failed**，失败信息：`native launch must force untrusted project scope: ["--no-extensions", "--no-skills", "--no-prompt-templates", "--no-context-files", "-e", "builtin:tool-search", "-e", ".../pi-subagents/bundle/index.js"]`。原始日志保留在忽略目录 `.tmp/pi-subagent-03/red-baseline.log`。
- **绿基线（实现后）：** 同一测试及新增 19 个测试全部通过（`native_subagents` 共 20 passed）；真实加载检查（ignored）通过。日志在 `.tmp/pi-subagent-03/evidence/`。

全部命令使用 `CARGO_TARGET_DIR=/Volumes/work/anvil-target-pi`、`--locked --offline`，本机 macOS arm64，退出码原文：

| 命令 | 退出码 | 结果 / 日志 |
|---|---|---|
| `cargo test --locked --offline -p anvil-session --lib native_subagents` | 0 | 20 passed, 0 failed（272 filtered）；`.tmp/pi-subagent-03/evidence/native_subagents.log` |
| `cargo test --locked --offline -p anvil-session --lib extensions` | 0 | 22 passed, 0 failed（270 filtered）；`extensions.log` |
| `cargo test --locked --offline -p anvil-session --lib adapters::pi` | 0 | 41 passed, 0 failed（251 filtered）；`adapters_pi.log` |
| `cargo test --locked --offline -p anvil-catalog --test bundled_pi` | 0 | 1 passed, 0 failed；`bundled_pi.log` |
| `cargo test --locked --offline -p anvil-devtools --lib bundle_pi` | 0 | 19 passed, 0 failed（36 filtered）；`bundle_pi.log` |
| `cargo check --locked --offline -p anvil-devtools -p anvil-catalog -p anvil-session -p anvil` | 0 | Finished；`check.log` |
| `cargo test --locked --offline -p anvil --lib the_native_switch_fails_closed_while_legacy_remains_the_default` | 0 | 1 passed, 0 failed（394 filtered）；`session_native_switch.log` |
| `ANVIL_NATIVE_BUNDLE_DIR=$PWD/.tmp/pi-subagent-02/bundle-final cargo test --locked --offline -p anvil-session --test native_subagents_load -- --ignored` | 0 | 1 passed, 0 failed；`native_subagents_load.log` |

**真实隔离加载检查内容（仅 bundled Pi 1.11.0 + pi-subagents 0.91.0；无真实模型调用、无子代理运行、无异步 runner）：** 使用 `.tmp/pi-subagent-02/bundle-final`（staged bundle）；临时 Anvil data 根、隔离 HOME/TMP、`native_child_environment` 构建的环境（注入 `ANVIL_WORKER_DIR`/`ANVIL_ACCEPTANCE_CREDENTIAL`/`ANVIL_SKILL_ROOT`/`NODE_OPTIONS`/`MCP_TOKEN` 哨兵）与 loopback 确定性 fake provider。注入 legacy 扩展副本、抛错的 `anvil-shell` ambient 扩展、未信任项目目录 `.pi/agents/evil.md`/`.pi/settings.json`/`.pi/extensions/evil.ts`/`AGENTS.md`。结果：Pi exit 0；`get_state`/`get_commands` 成功；扩展命令恰为 0.91.0 的 19 条；模型请求工具恰为既定 14 工具、仅 1 个 `subagent`、schema 12 字段；probe 扩展证实 `isProjectTrusted()===false`、capability ceiling `allowedAgents=["reviewer","scout","worker"]`、`allowedTools=["bash","edit","find","grep","ls","read","write"]`、`denyExtensions:true`、`sources:["anvil-native-policy"]`；进程环境无 `ANVIL_*`/`MYAGENT_*`/`NODE_OPTIONS`/`LD_PRELOAD`；registry 无 `anvil-shell`/`background_worker`/`mcp`/`codemode`/`subagents_enable`；模型请求与 stderr 无项目/ambient marker；`async-subagent-runs`/`async-subagent-results` 仅空目录、无任何 run 条目；项目文件字节未变。

## 5 · 限制与未测项（不宣称通过）

- **仅 macOS arm64。** Windows 10 22H2/19045 与 Linux **NOT_RUN**：目录/文件 0700/0600 检查在 Unix 上执行（Windows 未验证 ACL/权限），`--offline`/`--no-mcp`/`--no-approve` 与 bundled Node 路径含空格等在 Windows 真机仍需 09 验证；native 继续默认关闭。
- **真实模型、真实同步/异步子代理、detached runner、`subagent-notify`/wake、应用退出清理、`autoResume` 行为级重开真进程：NOT_RUN**，属 04/05/06/09。`native_execution_enabled()` 恒 `false`，真实会话在 native 开关下 fail-closed。
- **上游限制/残余风险：** capability ceiling 是同进程策略，不是恶意代码沙箱；`tool_call` 阻断由策略扩展实现，若未来加载顺序/第三方扩展可绕过需复核（当前 `--no-extensions` 下仅加载 bundled pi-subagents、tool-search 与策略扩展）；`permissions`/watchdog 模型裁决未启用，宿主配置白名单拒绝该键；`tool_search` 仍在 14 个声明工具中，但调用被策略 hook 阻断；provider 状态/凭据挂载到隔离 agent dir 与真实 provider env allowlist 留给 04/05；retention 清理只在宿主 helper 单元测试验证，尚未接入 04 生命周期回收；进程所有权验证是纯校验函数，未执行任何 kill（无 PID 误杀实现）。
- **下一步：** 只有 03 证据通过后，**PI-SUBAGENT-04** 才能打开 native 同步/异步执行并实现宿主绑定、supervisor/launcher 进程归属与只一次唤醒/重启不续跑；在此之前保持开关默认 `legacy`、native 执行 fail closed、不合并/推送/tag。
