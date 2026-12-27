# SUPERBOT-BROWSER-FIX：原生浏览器 operator 默认启用、终态反馈与瞬态观察重试

日期：2026-12-27
分支/工作树：`/Volumes/work/anvil-wt/pi-superbot-integration`
基线：`1cc3127`（`[SUPERBOT-ATTACH-UI] Add plus menu, paste and drag-drop attachments to Superbot composer`）
范围：Rust 后端 + 文档/证据；未改前端、附件逻辑、浏览器页面运行时 JS 或策略白名单；无新增依赖；无外部服务/账号/凭据；所有测试使用隔离临时目录与 fake/scripted doubles。

## 1. 根因分析

用户反馈的三类现象对应代码中的三处根因：

1. **生产默认仍走旧 planner，原生引擎被门禁关闭。**
   - `crates/anvil-session/src/native_subagents.rs` 的 `native_execution_enabled()` 恒为 `false`，`read_mode()` 在 `runtime-mode.json` 缺失时恒为 `Legacy`，`preflight_native_policy` 强制 `executionEnabled=false`。
   - `src-tauri/src/superbot/browser.rs::run` 因此总走 `run_legacy`（旧自研 planner，180 秒预算、逐轮 JSON 规划、易碎裂），B1–B4 已接线的原生 `browser-operator`（ADR 0010）在打包应用里从未启用。
2. **主 Bot 只收到 `completed` 浏览器结果，`handoff`/`failed` 静默结束。**
   - `src-tauri/src/superbot/mod.rs::finish_browser_task` 仅在完成路径构造 `queue_result` 文本并唤醒 worker；`handoff` 只改任务状态，`failed` 只改任务状态。
   - 主 Bot 因此不知道终态发生，用户追问时模型可能对已结束任务再发 `steer`/`stop`，出现重复前缀且噪声大的系统错误（如 `superbot: 无法补充任务：superbot: 任务 task-12 已结束（handoff）`）。
3. **原生浏览器 operator 对瞬态页面观察失败零容忍。**
   - `src-tauri/src/superbot/browser/operator.rs` 每次 `host.observe`（生产 `AppHost::observe` snapshot）一次失败即调用 `observation_failure` → `force_handoff`；页面加载中、导航切换、快照超时、页面到宿主通道暂时沉默都会立即交接/失败，没有有界重试或宽限。
4. **主 Bot 提示缺少终态处置与汇报约束。**
   - `pi.rs::SYSTEM_PROMPT` 与 `build_prompt` 未明确「仅 queued/running 可 steer/stop、终态不得 steer/stop/声称仍在运行、收到终态结果必须向用户汇报结果与下一步」，也未约束不要无新理由循环重派同一任务。

## 2. 变更内容

### 2.1 原生门禁 / 默认运行时 / 后端选择

- `crates/anvil-session/src/native_subagents.rs`
  - `native_execution_enabled()` 返回 `true`。
  - 新增 `default_runtime_mode()`：`native_platform_supported()`（macOS arm64）上为 `Native`，其他平台 `Legacy`。
  - `read_mode()`：`runtime-mode.json` 缺失时返回 `default_runtime_mode()`；不可读/损坏/错误 schema/未知值仍 fail-closed 到 `Legacy`；显式 persisted `{"schema":1,"mode":"legacy"}` 继续被尊重。
  - `policy.json` 生成元数据：`executionEnabled` 跟随 `native_execution_enabled()`（`true`），`blockedBy: []`，`POLICY_VERSION` 升至 `2026-12-27.8`；`preflight_native_policy` 校验 `executionEnabled` 与常量一致。
  - 更新过期注释与 `EXECUTION_BLOCKED_REASON`：现在描述「需要已验证平台 + 有效宿主 policy + lifecycle gate；显式 legacy 被尊重，不支持平台 fail-closed 到 legacy，native 模式下失败不静默回退 legacy；`autoResume:false` 与默认关闭高级能力仍强制」。
  - `native_platform_supported()` / `native_platform_policy()` / `ensure_native_platform_supported()` 保持只允许 macOS arm64、其余平台 fail-closed。
- `src-tauri/src/superbot/browser.rs`
  - 纯函数 `browser_backend(native_enabled, platform_supported, mode)`：仅当 `native_execution_enabled() && native_platform_supported() && read_mode == Native` 时选 `Native`；未验证平台与显式 persisted `legacy` 保留 `Legacy` planner fallback。
  - `run` 读取 `<data_dir>/pi-subagents/runtime-mode.json` 选择后端；native 路径的 preflight 仍逐次校验 `ensure_gate`（平台、switch、policy、`lifecycle_gate`、`autoResume:false`、宿主 bundle/catalog/model/thinking），任何失败 fail-closed，不静默回退 legacy。
- `src-tauri/src/superbot/subagent.rs`、`actions/host.rs`、`actions/schema.rs`、`session.rs`、`desktop.rs`
  - 只更新与已启用状态一致的注释/描述文案（原生门禁不再恒关闭，平台未验证/显式 legacy/策略或生命周期失败时明确失败关闭）；未放宽 `ensure_gate` 的平台、switch、policy、lifecycle、`autoResume:false` 校验，未改 `subagent` 动作白名单（通用仍仅 `scout`/`reviewer`；`browser-operator` 仅浏览器 scope）。
- `crates/anvil-session/src/native_lifecycle.rs`
  - `create_binding` / `lifecycle_gate` 仍要求当前 runtime switch 为 `Native`（错误文案从「默认 legacy」更新为「当前 switch 为 legacy」，不再失实）；`lifecycle_gate` 先校验 mode，再校验平台、policy、lifecycle 标记与 `autoResume:false`。
  - `autoResume:false`、审批/审批 TTL、`NATIVE_ROLE_TOOLS`（`browser-operator` 仅 `browser`）、`denyExtensions:false` 补偿控制、隔离目录/权限、`browser` 单飞 `BrowserTaskGuard`、PI-07 浏览器控制台账与审批均保持不变。

**gate / 平台 / 默认语义一览**

| 状态 | `read_mode` | 浏览器后端 | 原生 browser 任务 |
|---|---|---|---|
| 已验证平台（macOS arm64），`runtime-mode.json` 缺失 | `Native` | `Native` | 走原生生命周期/policy 校验；通过则运行，失败 fail-closed |
| 已验证平台，显式 `{"mode":"native"}` | `Native` | `Native` | 同上 |
| 已验证平台，显式 `{"mode":"legacy"}` | `Legacy` | `Legacy` | 旧 planner fallback（显式回滚）；原生 generic/lifecycle 控制拒绝 |
| 未验证平台（Windows/Linux/macOS x64 等），任意 | 缺失 -> `Legacy`；损坏/未知 -> `Legacy`；显式 native 也被平台策略拒绝 | `Legacy` | 继续 legacy planner fallback |
| 损坏/不可读/未知 mode/错误 schema 的 switch | `Legacy`（绝不因损坏启用 native） | `Legacy` | 旧 planner fallback（generic native 入口 fail-closed） |

### 2.2 主 Bot ↔ 浏览器终态反馈

- `src-tauri/src/superbot/mod.rs`
  - `finish_browser_task`：`completed`、`handoff`、`failed` 均写入有界 `queue_result` 并唤醒 `wake_worker`（上限 32，同子任务结果语义）；用户主动 `stopped` 提前返回，迟到结果永不交付、不重复。
  - 安全：`title`/`summary`/`error` 以及最终入队文本均经 `bounded_prompt_text` / `actions::redact_output` 脱敏与 `MAX_TASK_DETAIL_CHARS` 截断；handoff 的 `credentialRequest` 继续只经 `credential::sanitize_runner_request` 生成净化附件（`cred-<taskId>`，丢弃任何 `value` 字段），文本说明「交由用户接管 + 接管页面/填写凭证卡」，从不含凭证值、页面正文或 secret；failed 文本为「子任务结果（title）：浏览器任务失败：<有界脱敏原因>」。
  - `steer_task` / `handoff_task` / `stop_task` 对终态任务返回清晰安全错误（如 `任务 task-12 已结束（handoff），不能补充要求；请向用户说明当前结果`）；`apply_operations` 通过 `operation_system_error` 避免 `superbot: 无法补充任务：superbot: ...` 重复前缀；终态任务无副作用（状态不变、无入队/唤醒）。
- `src-tauri/src/superbot/pi.rs::SYSTEM_PROMPT`
  - 明确活动任务控制范围：浏览器仅 `queued/running` 可 steer/stop（动作/子代理可含 `awaiting_approval`）；绝不对 `handoff/completed/failed/stopped` 终态任务 steer/stop。
  - 明确终态结果汇报：收到 `completed/handoff/failed` 子任务结果后向用户简述真实结果与下一步，不得声称仍在运行；handoff 说明用户接管页面/填写凭证卡（不索要或复述凭证值）；failed 说明简短原因与可行下一步；无用户要求或实质新方案不循环重复派发同一任务。
- `src-tauri/src/superbot/mod.rs::build_prompt` / `TASK_PROMPT_GUIDANCE`
  - 在【活动任务】列表后加入有界静态任务说明（仅 queued/running 可 steer/stop；终态不得 steer/stop/声称仍在运行；终态结果汇报与不重复派发约束）；终态 task id/status 仍出现在有界【活动任务】上下文中，detail 经 `bounded_prompt_text` 脱敏截断。

### 2.3 瞬态观察有界重试

- `src-tauri/src/superbot/browser/operator.rs`
  - 纯分类器 `classify_observation_failure(error) -> ObservationFailureClass`：
    - 瞬态类别：`PageNotLoaded`（`has not finished loading` / `not finished loading yet`）、`SnapshotTimeout`（`did not answer \`snapshot\` in time` / snapshot timeout）、`ChannelSilence`（`page-to-host channel is broken` / `answer never reached the app`）、`NavigationInProgress`（`navigation in progress` / `navigation_in_progress` / `navigation interrupted` / `page is navigating` / `still navigating`）。
    - `Permanent`：安全/丢失/隐藏/tab-gate/策略/权限/过期 guard/密码/验证码/凭证/敏感/风险/已关闭/已隐藏/不可用/无法归属/未知文本（`no longer attached`、`target_lost`、`hidden`、`lost`、`policy`、`stale`、`guard`、`password`、`credential`、`captcha`、`sensitive`、`risk`…）；空串也为 `Permanent`。
  - `observe_with_pointer` 对瞬态 `host.observe` 错误最多额外重试 `MAX_OBSERVATION_RETRIES = 2` 次，间隔 `OBSERVATION_RETRY_DELAY_MS = 600` ms（最坏 3 次 observe、2 次等待 = 1.2s 额外睡眠，总等待有界；观察成功后仍照旧重开 persistent pointer）；每次重试前后重查 `host_block_reason()`，`Lost`/`Hidden` 立即中止不重试；`Permanent` 错误立即返回并走既有 `observation_failure` → `force_handoff`；失败后主 Bot 反馈由 2.2 处理。
  - 未调整 snapshot 超时（默认 bridge 命令超时沿用既有值），未放宽 page-guard/stale-ref/敏感动作/凭证复用/清理语义。

## 3. 测试与验证

所有命令在 `/Volumes/work/anvil-wt/pi-superbot-integration` 执行，使用隔离临时目录；`CARGO_TARGET_DIR=/Volumes/work/anvil-target`（worktree 外共享构建目录）。

| 命令 | 结果 |
|---|---|
| `cargo test --locked --offline --workspace`（前置一次 `cargo clean -p anvil-devtools` 清理共享 target 中其它 worktree 遗留的旧 devtools 测试二进制后） | **PASS**：anvil lib `698 passed; 0 failed; 24 ignored`；anvil-session lib `359 passed; 0 failed`；anvil-catalog lib `126 passed`；anvil-devtools lib `55 passed`；`host_contract` `32 passed`；`session_contract` `24 passed`；`bundled_pi_status` `6 passed`；其余集成/文档/示例测试全部 0 failed（live/real-model 用例按既有 `ignored`） |
| `cargo test --locked --offline -p anvil --lib superbot::` | **PASS**：`285 passed; 0 failed; 17 ignored`（17 ignored 为既有需真实本地 magpie/真实 Pi 的 live 用例） |
| `cargo test --locked --offline -p anvil --lib superbot::browser::operator_tests::` | **PASS**：`50 passed`（含新增 classifier、瞬态重试成功、重试有界回退 handoff、host-block 不重试安全测试；既有 hidden/lost/captcha/password/credential/stale/loopback/清理测试全通过） |
| `cargo test --locked --offline -p anvil --lib superbot::browser::native_tests::` | **PASS**：`33 passed`（含新增 backend 选择矩阵；native flow/preflight/single-flight/清理/重启/控制测试通过） |
| `cargo test --locked --offline -p anvil --lib superbot::tests::` | **PASS**：`20 passed`（含 completed/handoff/failed 入队+自动回复+脱敏、stopped/late 不入队、终态 steer/stop 清晰单前缀错误与无副作用） |
| `cargo test --locked --offline -p anvil --lib superbot::prompt_tests::` | **PASS**：`7 passed`（含终态提示短语、终态 id/status 可见、detail 脱敏截断、任务说明） |
| `cargo test --locked --offline -p anvil --lib superbot::actions::dispatch_tests` | **PASS**：`6 passed`（平台/switch/policy/bundle 失败关闭、policy `executionEnabled:true`/`blockedBy:[]`、gate seam 校验） |
| `cargo test --locked --offline -p anvil --lib superbot::actions::service_tests` | **PASS**：`14 passed`（服务动作在显式 legacy 夹具上通过） |
| `cargo test --locked --offline -p anvil --lib superbot::actions::` | **PASS**：`26 passed; 0 failed; 8 ignored` |
| `cargo test --locked --offline -p anvil --lib session::tests::` | **PASS**：`20 passed`（native 默认按平台、fail-closed、legacy 回滚与旧控制拒绝） |
| `cargo test --locked --offline -p anvil-session --lib native_subagents::tests` | **PASS**：`22 passed`（平台默认 switch/损坏 fail-closed、policy enabled/tamper、平台策略、隔离/权限/状态断言） |
| `cargo test --locked --offline -p anvil-session --lib lifecycle_gate_requires` | **PASS**：`1 passed`（fresh 平台默认 gate + 显式 legacy 拒绝 + 平台策略） |
| `cargo test --locked --offline -p anvil-session --lib` | **PASS**：`359 passed; 0 failed` |

说明：首次 `cargo test --locked --offline --workspace` 曾因共享 `/Volumes/work/anvil-target` 中 `anvil_devtools` 旧二进制（来自其它工作树，`CARGO_MANIFEST_DIR` 指向缺失的 `src-tauri/runtime-pi`）在 `bundle_pi` 夹具复制阶段失败，与本次源码无关；执行 `CARGO_TARGET_DIR=/Volumes/work/anvil-target cargo clean -p anvil-devtools` 后重建该包，随后完整 workspace 测试全部通过。

新增/更新的测试覆盖点：
- `native_subagents`：`the_mode_switch_defaults_by_platform_and_round_trips_with_rollback`、`native_execution_is_enabled_with_a_valid_policy_and_fails_closed_on_tamper`、policy `executionEnabled:true`/`blockedBy:[]`、`POLICY_VERSION` 更新；保留损坏/未知/错误 schema fail-closed、平台拒绝、`autoResume:false`、tamper 拒绝。
- `native_lifecycle`：`binding_requires_the_native_switch_valid_roles_and_a_bounded_deadline`、`lifecycle_gate_requires_explicit_native_mode_and_validated_policy`（fresh 默认 native + 显式 legacy 拒绝 + 平台拒绝）、`status_views_are_owner_scoped_sanitized_and_legacy_safe`（显式 legacy 夹具）。
- `superbot::browser::native_tests`：`native_backend_selection_requires_enabled_platform_and_native_mode`、`preflight_native_browser_requires_gate_policy_bundle_and_settings`（explicit legacy 不能经 seam 绕过）、`browser_dispatch_rejections_fail_before_any_process_or_gate_bypass`。
- `superbot::tests`：`browser_terminal_outcomes_queue_safe_results_and_wake_main_bot`、`terminal_browser_task_steer_and_stop_are_rejected_with_clear_single_prefix_errors`、`browser_tasks_are_owned_steerable_stoppable_and_hand_off_safely`（stopped/late 不入队断言）。
- `prompt_tests`：系统提示新约束、终态任务上下文可见/脱敏、任务说明。
- `operator_tests`：分类器矩阵、瞬态重试成功、重试有界 handoff、host-block 不重试安全。
- `actions/dispatch_tests`、`actions/service_tests`、`session::tests`：替换旧「gate=false/default legacy」假设为平台默认、显式 legacy 失败关闭、tamper/bundle 失败关闭，未删除安全覆盖。

## 4. 限制

- 本次按任务范围**未做真实桌面/真实模型验收**（需真实 App/WebView2 或 WKWebView + 本机 Pi + 真实页面；后续任务以 `agent-desktop` 复验默认原生浏览器、handoff/failed 主 Bot 自动回复与瞬态加载重试）。所有验证为隔离单元/集成测试与 fake host/backend/reasoner。
- 未验证平台（Windows 10 22H2 / win-x64、win-arm64、linux-x64/arm64、macos-x64）仍按 `native_platform_policy` fail-closed 并保留 legacy 浏览器 fallback；未在此机器验证这些平台。
- 瞬态重试保持既有 snapshot 命令超时（默认值）与最多 2 次 600 ms 间隔；极慢页面仍会最终 handoff 并经主 Bot 反馈，符合有界等待设计。
- 旧 `superbot/browser/pi.rs` / `plan.rs` / `runner.rs` 等 legacy planner 保留为未验证平台与显式 legacy 回退，未删除；后续真桌面验收后再决定是否移除。

## 5. 涉及文件

- `crates/anvil-session/src/native_subagents.rs`
- `crates/anvil-session/src/native_lifecycle.rs`
- `src-tauri/src/superbot/browser.rs`
- `src-tauri/src/superbot/browser/native_tests.rs`
- `src-tauri/src/superbot/browser/operator.rs`
- `src-tauri/src/superbot/browser/operator_tests.rs`
- `src-tauri/src/superbot/mod.rs`
- `src-tauri/src/superbot/pi.rs`
- `src-tauri/src/superbot/subagent.rs`
- `src-tauri/src/superbot/tests.rs`
- `src-tauri/src/superbot/prompt_tests.rs`
- `src-tauri/src/superbot/actions/host.rs`
- `src-tauri/src/superbot/actions/schema.rs`
- `src-tauri/src/superbot/actions/dispatch_tests.rs`
- `src-tauri/src/superbot/actions/service_tests.rs`
- `src-tauri/src/session.rs`
- `src-tauri/src/desktop.rs`
- `docs/adr/0010-native-superbot-browser-operator.md`
- `docs/superpowers/specs/2026-12-25-superbot-ipc.md`
- `docs/superpowers/specs/2026-12-27-superbot-muse-gap-design.md`
- `docs/evidence/superbot-full-flow/browser-fix.md`

---

# SUPERBOT-BROWSER-MODEL：浏览器 operator 复用 Superbot 主 Bot 的 Pi 有效默认模型（无需额外配置）

日期：2026-12-27
分支/工作树：`/Volumes/work/anvil-wt/pi-superbot-integration`
范围：Rust 后端 + 测试 + 文档/证据；未改前端/UI 设置；无新增依赖；无外部服务、账号或凭据；所有测试使用隔离临时目录与 fixture/scripted doubles。

## 1. 根因

- 主 Bot 启动 bundled Pi 时不传 `--model`，由 Pi 自身按 `settings.json` + `models.json` 解析有效默认模型（例如仅有 `defaultProvider: "magpie"` 时，models.json 的 `magpie` 首模型 `auto/deepseek-v4.1-flash` 即为有效默认）。
- `src-tauri/src/superbot/browser/native.rs::preflight_native_browser` 之前只读 `settings.json` 的 `defaultProvider/defaultModel/defaultThinkingLevel`，并要求在已启用 `pi` catalog 行中唯一匹配；无 `defaultModel` 且 catalog 为空/多个/歧义时直接失败，并提示用户在模型设置里另选默认模型。
- 浏览器任务与主 Bot 实际运行的是同一个本地 Pi 与同一份配置；浏览器不应要求第二份默认模型配置，也不应因为 host-selected Pi 模型没有已启用 catalog 行而拒绝启动。

## 2. 实现（复用主 Bot 的有效默认，不新增 UI 配置）

- `src-tauri/src/superbot/browser/native.rs`
  - 安全读取 `bundle.agent_dir/models.json`（≤8MB，拒绝符号链接/非普通文件，与 `settings.json` 共用 bounded reader）；`parse_pi_models_config` 只保留 `providers[*].models[*].id`，忽略且不记录 `apiKey`/endpoint 等字段；对 provider id / model id 做非空、trim、无控制字符、长度边界校验。
  - `resolve_host_model_thinking` 按主 Bot/Pi 有效默认顺序解析，并始终产出 provider-qualified full id（如 `magpie/auto/deepseek-v4.1-flash`）：

    | 优先级 | 本地 Pi 输入 | 解析结果 |
    |---|---|---|
    | 1 | 显式 `defaultProvider` + `defaultModel` | 规范化 `provider/model`；若 model 已带同一 provider 前缀则去重一次；显式主机选择即使无 catalog 行也接受 |
    | 2 | 仅 `defaultModel`（无 provider） | 先按 provider-qualified 精确匹配、再 bare id 匹配 `models.json`（多个 provider 同 id 则歧义失败），否则同样在启用 catalog 行中唯一匹配 |
    | 3 | 仅 `defaultProvider`（无 defaultModel） | 取该 provider 在 `models.json` 中声明的首个模型（Pi 行为）；无则回退启用 catalog 的 default（`is_default && enabled` runtime `pi`）或唯一 enabled pi 行 |
    | 4 | 无显式默认 | 若 `models.json` 有配置模型：确定性取字典序 provider 的首个声明模型；否则回退启用 catalog default，再否则唯一 enabled pi 行 |
    | 5 | catalog 重复（provider-qualified / bare） | 优先 provider-qualified 精确匹配，不因重复行失败 |

  - thinking：显式 `defaultThinkingLevel` 必须在支持的 thinking 级别内；缺省沿用 `"off"`；若解析到的模型在启用 catalog 中有对应行且声明 `thinking_levels`，所选级别不支持则失败；无 catalog 行或行未声明 levels 则允许。
  - `preflight_native_browser` 现在读取 `settings.json` + `models.json` + `session.native_model_catalog()` + `session.native_model_catalog_default()`，并用 browser-scope 宿主选择校验。
- `src-tauri/src/superbot/subagent.rs`
  - 抽取共享模型格式/边界校验与 thinking 语法校验；新增 `validate_host_browser_model`：要求精确 `provider/id`、非空、无控制字符/thinking 后缀/`inherit`、长度边界有效、thinking 在允许列表内；若存在匹配启用 catalog 行则强制其 `thinking_levels`，否则接受 host-selected 模型；不从主 Bot 输出、页面或 child 文本取模型。
  - `dispatch_with_scope`：Browser scope 走 `validate_host_browser_model`；Generic scope 继续走原有严格 `validate_model_thinking`（要求 enabled catalog 精确行），安全要求不变。
  - `dispatch_browser` 的 async/agent/label/owner session/精确请求策略/角色与工具白名单/隔离不变。
- `src-tauri/src/session.rs`
  - 新增 `native_model_catalog_default()`：从启用 `pi` catalog 取 `is_default && enabled` 行的 provider-qualified id，作为浏览器模型解析的最后 fallback。

## 3. 测试与验证

| 命令（`CARGO_TARGET_DIR=/Volumes/work/anvil-target`） | 结果 |
|---|---|
| `cargo test --locked --offline -p anvil --lib superbot::browser::native_tests::` | **PASS**：39 passed; 0 failed |
| `cargo test --locked --offline -p anvil --lib superbot::actions::dispatch_tests` | **PASS**：6 passed; 0 failed |
| `cargo test --locked --offline -p anvil --lib superbot::subagent_tests` | **PASS**：6 passed; 0 failed |
| `cargo test --locked --offline -p anvil --lib session::tests::native_model_catalog` | **PASS**：1 passed; 0 failed |
| `cargo test --locked --offline -p anvil --lib superbot::` | **PASS**：291 passed; 0 failed; 17 ignored |
| `cargo test --locked --offline --workspace` | **PASS**：anvil lib 704 passed / 24 ignored；anvil-session lib 359 passed；anvil-catalog lib 126 passed；anvil-devtools lib 55 passed；host_contract 32 passed；session_contract 24 passed；catalog_contract 42 passed；bundled_pi_status 6 passed；全部集成/示例/文档测试 0 failed（live/real-model 按既有 `ignored`） |

新增/更新的覆盖点：
- 用户场景回归：`settings.json` 仅 `defaultProvider: "magpie"`（以及无 settings 默认） + `models.json` 自定义 magpie 模型 + catalog 空/多个无关模型 → preflight 解析 `magpie/auto/deepseek-v4.1-flash` + `off`，无 “defaultModel not configured” 失败；dispatch validation 接受 host-selected 模型。
- 解析矩阵：显式 provider+model 优先（含已前缀 model 去重）、仅 defaultModel 匹配 models.json/catalog、仅 defaultProvider 取 provider 首模型、无显式取 models.json 确定性首模型、无 models.json 时 catalog default / 唯一 enabled 行、provider-qualified 与 bare 重复行优先 qualified、显式 host model 无 catalog 行接受、无效 setting/model 与歧义清晰失败。
- 安全与边界：`models.json` 符号链接拒绝、>8MB 拒绝、control char/超长/畸形 JSON/provider/entry 拒绝、错误与解析结果不泄露 `apiKey`；browser dispatch 继续拒绝 malformed model/句柄 thinking suffix/`inherit`/unsupported thinking；Generic `dispatch` 仍拒绝无 enabled catalog 行的 host-selected 模型；policy/role/tool/isolation 测试维持通过。
- `session::tests` 覆盖 enabled default catalog id 提取；preflight 测试覆盖 `models.json` 优先于无关 catalog 行、settings 缺省走 models.json 首模型、以及无 models.json 时回退 catalog default。

## 4. 限制

- 未在本任务运行真实桌面或真实模型端点（无外部服务/凭据约束）；验证为隔离 Rust 单元测试与 fixture/scripted reader。真实本机 Pi + 桌面复验留待后续任务。
- Provider 限定沿用宿主既有 `provider/id` 约定（首个 `/` 前为 provider，model id 可保留后续 `/`）；provider id 自身含 `/` 的 Pi 自定义 provider 不在本仓库 catalog 表达范围内，未单独支持。
- 已启用 catalog 行存在且声明 `thinking_levels` 时仍严格拒绝不支持的 thinking（不静默切换）；缺省 thinking 仍为 `off`。
- 本次未改前端、legacy planner、Generic subtree/catalog 严格校验、策略/角色/工具白名单与隔离机制；未新增依赖。
