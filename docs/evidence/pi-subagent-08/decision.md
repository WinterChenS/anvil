# PI-SUBAGENT-08 决策记录：Super Bot 受限通用子代理分派与浏览器边界

2026-12-26（UTC+8）· 本地隔离集成分支 `integration/pi-superbot-candidate`（HEAD 合并 `deed9f4`，代码/测试提交 `5755915`）· **仅 macOS arm64 自动化与隔离真实进程验证；真实隔离桌面验收 BLOCKED（macOS GUI 会话锁定），Windows/Linux 真机 NOT_RUN，其余平台按既有平台门禁保持 native 禁用；未改默认 legacy，未开启 `native_execution_enabled()`，未合并/推送/tag/发布。**

## 0 · 结论摘要

- **PI-SUBAGENT-08 自动化范围内 PASS（macOS arm64；staged bundled Pi 真实进程）**：新增宿主受限 `dispatch_subagent` 动作与 Super Bot `subagent` 任务类型，主 Bot 自身 Pi 进程保持无工具隔离；宿主为每次分派启动一次独立的 **Anvil 内置 Pi 1.11.0 + pi-subagents 0.91.0 + 硬化 native policy** dispatcher（`--tools subagent` + 每次分派生成的精确请求策略扩展），只传有界 fresh brief，不注入父会话/项目上下文，不暴露 Anvil 浏览器/shell/连接器/bridge/worker 工具或凭据，`extensionBindings` 与禁用能力保持关闭。
- **生产路径 fail-closed**：`native_execution_enabled()` 仍恒为 `false`、默认运行时开关仍是 `legacy`、`policy.json` `executionEnabled:false`。生产 `dispatch_subagent` 在 `prepare` 阶段即返回诚实门禁原因（`EXECUTION_BLOCKED_REASON`），不生成一次性 token/审批卡、不启动任何进程；`actions::catalog()` 如实列出该动作与 `subagents` 能力行并在说明中标注门禁关闭时失败。测试使用隔离 gate-open seam（临时 native 策略/数据根 + staged bundled Pi + loopback 确定性 fixture provider + 临时 HOME/agent/temp/workspace），仍强制校验平台、显式 native 开关、策略预检与 `autoResume:false`，没有翻转生产门禁或默认开关。
- **审批/生命周期**：分派是启动代理的副作用动作 → `requiresApproval:true`，一次性本机 UI `decide`，TTL 仍为 5 分钟（`ACTION_TTL_MS`/`APPROVAL_TTL_MS`），绑定精确 ownerSession/mode/agent/model/thinking/brief SHA-256/label/timeout/前置条件；模型、页面或子任务结果不能批准或铸造 token；伪造/被篡改/过期/重放/跨动作/模型目录失效的尝试均在进程启动前拒绝并消耗 token。协调器同一 Super Bot 时间线只允许一个活动（queued/running/awaiting_approval）子代理任务；同步结果与异步 wake 都进入既有有界结果队列，用户输入始终优先（`queue_user` 先于 `queue_result`）；异步由宿主 observer 通过既有一次性 delivery ledger 只认领一次 `host_wake`，不自动重试/重放、不调用 Pi `resume`；停止/停用/应用退出显式取消并清理，迟到结果不再进入时间线。
- **浏览器边界保持不变**：专用浏览器子代理（`superbot/browser*`）继续由宿主按原计划绑定专用 tab/可见性/审批/停止；未新增 `extensionBindings` 跨进程桥，未把 Anvil 浏览器/shell/连接器工具塞进 generic runner，未改普通聊天浏览器协议/风险检查/审计。generic runner 真实进程测试观测到 **dispatcher 父工具表面只有 `["subagent"]`**、**child 工具表面只有只读 `["bash","find","grep","ls","read"]`**；配置/策略/环境断言无浏览器/连接器/bridge/worker 工具、无 `extensionBindings`、无宿主通道/外部凭据。
- **仍 BLOCKED / NOT_RUN（不宣称通过）**：真实隔离桌面（macOS GUI `session_id:null`/`list-displays:[]`，06/07/08/09 共用阻塞）；真实用户模型/凭据与真实桌面中英文 UI；Windows 10 22H2/19045 与 Linux 真机；macOS x64 及其他平台。本任务未改 `crates/anvil-session` 原生策略/生命周期实现（仅 `session.rs` 增加 model catalog 访问与 observer owner 隔离），既有 native/pi 测试未改动。

## 1 · 能力/动作契约

`actions::schema::ACTIONS` 新增第 17 个动作；既有 16 个动作语义与 catalogue 条目不变（仅 `service_tests` 的诚实库存计数由 16 更新为 17 并把新动作列入 approval 列表）。

| 字段 | 规则 |
|---|---|
| `mode` | **必填** `'sync' | 'async'`；缺失/其他值拒绝，无默认静默切换。 |
| `agent` | 可选，默认只读 `'scout'`；仅允许 `'scout' | 'reviewer'`（`worker`/写权限、`fork`、`worktree`、外部 CLI、workflow 脚本保持禁用）。 |
| `brief` | **必填** fresh 简报，保留原始空白，≤4000 字符，禁 NUL；SHA-256 摘要绑定审批与策略扩展，正文不写入证据/策略文件。 |
| `model` | **必填** 宿主模型目录中精确 `provider/id`（含 `/`）；拒绝 `inherit`、裸 id、带 thinking 后缀、不可用、歧义模型；无静默回退/继承。 |
| `thinking` | **必填** `off/minimal/low/medium/high/xhigh/max` 之一，且必须被该模型 `thinking_levels` 支持（模型未声明级别时按既有 native 校验语义）。 |
| `label` | 可选，1..=80 可打印字符，禁控制字符。 |
| `timeoutMs` | 可选整数 1000..=1800000 ms（与 `HOST_DEADLINE_MAX_MS` 相同上限），缺省 600000 ms；始终写入子代理工具调用与 binding 期限。 |
| 禁止参数 | `additionalProperties:false` + `only_keys` 严格拒绝 `approved`/`token`/`prepared`/`path`/`cwd`/`command`/`url`/`script`/`worktree`/`context`/`options`/`extensionBindings` 等。 |
| 权限 | `permission:'approval'`, `requiresApproval:true`；`catalog()` 含 `subagents` 能力行（`access:'confirm'`, `actions:['dispatch_subagent']`），说明标注原生执行门禁关闭时明确失败；`browser` 行仍为 `guide`/空 actions。 |

`prepare` 校验顺序：结构/参数 → 角色白名单 → 模型/思考对 live host catalog 校验 → 门禁（默认生产关闭 → `execution_blocked_reason`；gate-open 测试 seam 仍校验平台/switch/策略/`autoResume:false`）→ 生成宿主持有的一次性 token、prepared payload（`args` 为脱敏 public payload，内部保存权威原值）、`preconditions`、5 分钟 `expiresAt`、脱敏 preview（含模式/角色/模型/思考/超时/标签/简报摘要片段）。

`preconditions` 绑定：`action='dispatch_subagent'`、`ownerSession='superbot:main'`、`mode`、`agent`、`model`（完整 id）、`modelProvider`、`modelId`、`thinking`、`briefDigest`（SHA-256）、`briefChars`、`label`、`timeoutMs`、`freshContext:true`、`dispatchVersion:1`。`execute` 二次校验 token/动作名/public args、`approved==true`、preconditions 与 args 一致性、ownerSession、live catalog 模型/思考可用性及支持级别、再次门禁校验；任一失败在启动进程前拒绝并消耗 token。

## 2 · 审批/来源矩阵

| 来源/场景 | 结论 | 证据/机制 |
|---|---|---|
| 本机受信 UI `decide approve:true` | 唯一可执行路径，一次性，5 分钟 | `pending::take` 消费 token；`execute_with_task` 校验 `approved=true`；coordinator `decide` 过期/拒绝/已停止均无副作用。 |
| 模型结构化输出伪造 `decide`/`approve`/`execute`/`approved` 字段 | 拒绝，不执行 | `pi::parse_plan`/`parse_operation` 拒绝未知 op；动作 schema 拒绝额外键；模型输出永远不含 host token；coordinator 测试断言伪造 op 仅产生 system 行。 |
| 子任务结果/页面内容声称“已批准” | 拒绝，不构成授权 | 结果只能进入 `queue_result` 队列供下一轮参考；下一轮仍需 `prepare` + UI `decide`；`subagent_tests::legacy_actions_...` 覆盖结果文本不能授权 write。 |
| 伪造/未知 token、跨动作 payload | 拒绝并消耗 | `pending::take` 拒绝；`execute_with` 比对 `name`/public args；单元测试覆盖 `sbp-forged`、跨动作 name。 |
| 过期（`now >= expiresAt`） | 拒绝、无副作用；审批任务标 stopped | `actions/tests`、`subagent_tests` 覆盖；coordinator 沿用宿主 `prepared.expiresAt`。 |
| 重放/重复 `decide` | 拒绝 | token/approval id 一次性；测试覆盖重放。 |
| 审批后目录变化（模型移除/思考支持变化） | 启动前拒绝 | `execute_dispatch_subagent` 重新调用 `validate_model_thinking`；`dispatch_tests` 覆盖移除模型与不支持 thinking。 |
| 篡改 prepared args/preconditions | 拒绝 | 主机持有 Pending 记录为准；public payload 不匹配即拒绝并消耗 token；incoming preconditions 不参与信任决策。 |
| owner/session 边界 | 固定绑定 `superbot:main` 并二次校验 | Super Bot 只有单一 owner timeline；`preconditions.ownerSession` 由宿主写入并在 execute/dispatch binding 校验；不存在把 token 交给其他会话/凭据的接口；子代理 bindings `owner_session` 必须等于 `superbot:main`。 |
| 静默后台当授权 | 不存在 | async 仍需相同的 `prepare` + UI 批准；无“后台启动”旁路；门禁关闭时连 prepare 都失败。 |

## 3 · 同步/异步队列、唤醒与停止语义

- **任务类型/时间线**：`dispatch_subagent` 审批卡绑定任务 `kind:'subagent'`，标题“子代理：{label/agent}（{agent}/{mode}）”；异步启动后任务保持 `running` 并记录 `runId`（snapshot `tasks[].runId`，前端 client 校验/接受，TaskCard 诚实显示“子代理”徽标，仅提供“停止任务”按钮，无 steer/handoff）。同步结果/异步 wake 文本均截断/脱敏后作为 `子代理结果（标题）：…` 进入同一 `queue_result`，再经既有主 Bot worker/timeline 呈现；不展示内部指令或思考文本。
- **单活动上界**：`apply_action` 对 `dispatch_subagent` 检查已有 `subagent` 任务处于 `queued/running/awaiting_approval` → 在 `prepare` 前拒绝并记录 system 行（“已有一个子代理任务…”）；launch 阶段另有进程内活动槽防并发启动（launch 返回后释放，async 由 binding/ledger 保护）。只读角色 + fresh + 单活动上界防止多个写者改同一文件；`worker`/写角色根本不允许。
- **同步**：`execute` 在宿主 action executor 线程阻塞至 dispatcher 收到真实 foreground receipt/settle；创建 Sync binding（`apply_foreground_receipt` 归一化 Completed/Failed/TimedOut，不写 delivery ledger，原路径不宿主机 wake）。实际子任务输出从 `tool_execution_end` 内容提取后由宿主脱敏/截断返回；父模型最终文字不替代子结果。协调器 `executor_loop` 经 `Backend::perform(task_id, …)` 处理结果：若任务未被停止则更新任务状态并把结果推入 `queue_result`（用户输入队列优先）；停止后的迟到结果丢弃。真实进程测试覆盖 `parent_requests=2 child_requests=1 residual=0`、binding/evidence/无 ledger/无内容证据。
- **异步**：`execute` 等待 dispatcher 的 `tool_execution_end` receipt、校验精确工具参数、经 `NativeSessionBridge` 投影创建 Async binding（`owner:superbot:main`, fresh cwd=隔离 `superbot-workspace`）、捕获并绑定已校验的 parent 身份、等待并绑定已校验的 detached runner 身份（唯一 `async-cfg-{runId}.json` + runner bootstrap token），随即关闭 dispatcher 父进程并删除临时策略文件；返回 `state:'started'`。协调器保持任务 `running` 并启动观察线程（120ms tick），调用 `Backend::tick_subagent(task_id, run_id)`；宿主 `subagent::tick` 调用既有 `tick_session_lifecycle(data_dir, 'superbot:main', now, session_open=true, grace)`：执行宿主硬期限、有界观察权威 `status.json`/result、只经一次性 delivery ledger 认领 `HostWake`。首个 `terminal && delivered` tick 才完成任务并把结果推入 `queue_result`（用户输入队列优先）；后续 tick/重复结果 `delivered=false` 不再投递（ledger 文件仍只有 1 个）。`tick` 不再把 `superbot:` owner 交给普通聊天 observer（`session.rs` 过滤），避免普通会话 observer 抢先认领或误投递；应用退出仍由既有 `shutdown_owned_runs` 终止所有已绑定 runner/标中断/不投递。真实异步测试覆盖 `deliveries=1 channel=host_wake observed_assistant≥1 child_requests=1 residual=0`，结果/证据不含简报/输出/父文本。
- **不自动重试/重放/resume**：dispatcher 工具参数要求 `async` 显式匹配模式且单 child；宿主策略扩展拒绝 `tasks/chain/workflow`；不调用 `subagent_resume`，不自动换模式；重启未完成任务在 `Superbot::new` 标 `failed`/`interrupted by restart` 且不重放；native 层 `autoResume:false` 保持；真实测试 `child_requests=1` 验证无重放。
- **显式停止/取消/清理**：
  - 审批前停止：任务标 stopped、approval 移除、token 未使用自然过期；
  - 同步进行中停止：`Backend::cancel_subagent(task_id, None)` 置位 launch cancel 标志，launch 循环终止并 reap dispatcher（foreground 子会话在父 Pi 进程内，随之终止），不产生 binding/结果；
  - 异步运行中停止：`Backend::cancel_subagent(task_id, Some(run_id))` → `subagent::cancel` 加载 binding，以 `execute_stop_or_interrupt(ControlAction::Stop)` 通过既有归属校验（start time + 唯一 token + 非父进程）终止 runner、更新 binding `cancelled`/`requires_user_action=true`、无 wake ledger；观察线程见任务非 running 退出；迟到结果不入队；
  - 停用/`stop` 全部/应用退出：`cancel_all_work` 将活动 subagent 任务标 stopped 并逐个调用取消；`shutdown()` 取消、唤醒并 join 观察线程；真实异步停止测试 `binding_state=cancelled deliveries=0 child_requests=1 residual=0`，同步停止测试 `cancelled=true residual=0`；临时 dispatch 策略文件在成功/失败/取消路径均删除（测试断言无 `superbot-dispatch-*` 残留）。

## 4 · Fresh brief、模型/思考校验与隔离/无浏览器边界

- **仅 fresh brief**：`user_prompt` 只含宿主生成的精确调用说明与工具参数（含简报文本），dispatcher 以 `--no-session` 启动且 `--no-context-files --no-approve --no-extensions --no-mcp --no-skills --offline` 等 native 参数；native config `defaultSubagentContext:'fresh'`、各角色 `inheritProjectContext/GlobalContext/Skills:false`、`allowedAgents:[]`、`extensions:[]`、`allowNestedSubagents:false`；工具调用显式 `context:'fresh'`；`payload_binding` 用 `NativeSessionBridge` 拒绝非 fresh/非法/复合形状；dispatcher 工作目录为隔离 `<data>/pi-subagents/superbot-workspace`（非用户项目），binding `cwd` 断言一致。简报正文于成功后不留存在 binding/证据/策略文件中（只存 `task_digest`/`briefDigest`）。
- **模型/思考分层**：显式 host catalog 校验后工具调用使用 `model:"provider/id:thinking"`（upstream schema 的 thinking 后缀形式）；binding/evidence 记录 `requested.model`/`requested.thinking`（来源 `explicit_tool_arg` / `explicit_model_suffix`），child 请求模型/`reasoning_effort` 在 fixture 侧验证（思考 `low` 时若 provider 上报 effort 则为 `low`）；实测/观察值仍由既有 PI-SUBAGENT-05/06 evidence/observer 记录，不把请求值标成实测值。
- **工具表面/策略**：
  - 主 Bot（`superbot/pi.rs`）未改：既有测试断言 `--mode json -p -na -nc -ne -ns -np --no-themes --no-mcp --no-session --no-tools`、环境仅隔离 agent dir 且无 `--approve/--tools/--model`；主 Bot 永远没有工具，只能提交结构化 `action`，由宿主校验。
  - 通用 dispatcher：`ensure_gate` 复用 `native_extension_args`（必含 `--no-extensions --no-skills --no-prompt-templates --no-context-files --no-mcp --no-approve --offline`、仅加载内置 tool-search + bundled pi-subagents + 生成 policy 扩展），再叠加 `--tools subagent` 与每次分派生成的精确请求策略扩展。策略扩展在 `tool_call` hook 中：拒绝任何非 `subagent` 工具；要求字段集合精确（`agent/async/context/model/task/timeoutMs[/label]`）；强制 `agent` 为批准只读角色、`async` 显式等于批准模式、`context:'fresh'`、`model` 等于批准 `provider/id:thinking`、`timeoutMs`/`label` 精确匹配、`task` 的 SHA-256 等于宿主简报摘要；任何偏离在子进程启动前 `block`。真实阻塞测试（模型改叫 `worker`；模型改写任务正文）均 `child_requests=0`、bindings 为空、无残留。
  - 环境：`native_child_environment` 仅保留必要 locale/OS 变量 + 隔离 `HOME`/`PI_CODING_AGENT_DIR`/`PI_SUBAGENTS_TEMP_ROOT`/`TMPDIR` 等（全部位于 `<data>/pi-subagents` 内），丢弃 `ANVIL_*`/`MYAGENT_*`/`OPENAI_API_KEY` 等宿主通道/非允许凭据；provider 状态只从 Anvil 数据根 `models.json`/`auth.json` 挂载到隔离 agent dir（测试使用 dummy key 的 loopback fixture `models.json`）；不读取 `~/.pi`、PATH 外部 Pi/npm/nvm 或 `/Applications/Anvil.app`。真实测试断言 `HOME` 在隔离数据根内、`models.json` 仅出现在隔离 agent dir。
  - 禁用能力/扩展绑定：native config `disabledFeatures` 含 `extension-bindings`、`workflow-scripts`、`external-machines`、`missions`、`panes`、`session-sharing` 等；`intercomBridge.mode:'off'`、`autoResume:false`、`worktree:false`、`nestedSubagents:'disabled'`、`projectTrust:'untrusted'`、`contactSupervisor:'disabled-fail-closed'`、`approvalPolicy:'trusted-ui-user-only'`；config/policy 文本无 `extensionBindings`；schema/策略扩展拒绝 `extensionBindings`；未新增任何 `extensionBindings` 桥。
  - 真实同步测试观测：**dispatcher 父工具表面 = `["subagent"]`**（不含 bash/read/write/浏览器/连接器/MCP/bridge/worker/宿主 shell）；**child 工具表面 = `["bash","find","grep","ls","read"]`**（只读 scout 白名单，不含 `edit`/`write`/`subagent`/MCP/ambient）。
- **浏览器边界**：未修改 `superbot/browser*`、`src-tauri/src/browser.rs`、`bridge.rs`、`browser_runtime.js`；`browser` 能力仍 `guide`/`actions:[]`；主 Bot `browser` operation 仍只走专用浏览器子代理；普通聊天浏览器协议/风险检查/审计代码未动。generic dispatch 不调用浏览器模块/bridge、不获得 tab/WebView 句柄；`browser`/`subagent` 两类任务在 snapshot 中 kind 区分、渲染独立，`steer/handoff` 仍仅接受 browser 任务；`dispatch_subagent` 测试断言工具表面/策略/环境无 browser 工具或桥。浏览器 loop/guard 等既有测试保持通过（见 §6），首屏无 `extensionBindings` 桥。

## 5 · 真实隔离进程证据（脱敏元数据；5/5 PASS）

环境：`ANVIL_NATIVE_BUNDLE_DIR=/Volumes/work/anvil-wt/pi-subagents-20261225/.tmp/pi-subagent-02/bundle-final`（Anvil 内置 Node 24.16.0 / Pi 1.11.0 / pi-subagents 0.91.0，只读使用）；每个场景独立 `.tmp/test/pi-subagent-08/<tag>` 临时 data/HOME/TMP/workspace；loopback 确定性 provider（dummy key）；`--ignored --test-threads=1` 串行。日志：`.tmp/pi-subagent-08/real-dispatch-suite-final.log`（只含元数据/计数/状态，无简报正文/子任务输出/思考/凭据）。

- 同步（`real_superbot_sync_dispatch_via_host_service`）：`parent_requests=2 child_requests=1 parent_tools=["subagent"] child_tools=["bash","find","grep","ls","read"] residual=0`；binding `owner_session=superbot:main/mode=sync/agents=[scout]/requested model=fixture/family/model-a/thinking=low/state=completed/cwd=隔离 workspace/parent present`；evidence 存在、来源 `explicit_tool_arg`/`explicit_model_suffix`，原始 evidence JSON 不含简报/child 输出/父文本；无 delivery ledger；临时策略文件清除；host action 返回真实子结果文本（测试内部断言包含确定性 fixture 子输出标记，不含父模型最终文本；证据/日志不打印该文本）。
- 异步（`real_superbot_async_dispatch_wakes_once_and_cleans_up`）：`child_requests=1 deliveries=1 channel=host_wake observed_assistant>=1 residual=0`（最终日志读到 2）；async binding parent/runner 在返回前均已校验绑定；一次 `HostWake` 认领，第二次 tick `delivered=false` 不重复投递，ledger 目录仅 1 文件；evidence `status=reported` 且有 child assistant 观测；原始 evidence 不含简报/child 输出；无重放；临时策略清除；无残留。
- 策略阻塞（`real_superbot_dispatch_policy_blocks_wrong_role_or_brief_before_spawn`）：模型改叫 `worker` → `wrong_role_child_requests=0`；模型改写简报 → `wrong_brief_child_requests=0`；两次 bindings 均为空、`residual=0`、策略文件清除。
- 异步停止（`real_superbot_async_stop_cancels_owned_runner_without_wake`）：确认 child 已运行后显式取消 → `binding_state=cancelled deliveries=0 child_requests=1 residual=0`；`requires_user_action=true`；tick 返回 terminal/failure 但 `delivered=false`，无重试/重放。
- 同步停止（`real_superbot_sync_stop_reaps_dispatcher_and_children`）：child 运行中取消 → launch 返回 cancelled 错误、`cancelled=true residual=0`、无 binding、无交付。
- 残留检查：套件结束后扫描本任务路径/staged bundle/`superbot-dispatch` 的进程数为 **0**；`.tmp/test/pi-subagent-08` 临时场景目录已清理；机器上预先存在、与本任务无关的用户进程未被创建/触碰/检查/终止。

## 6 · 命令、退出码与实际计数（macOS arm64；全部 `--locked --offline`；`CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration`）

日志根目录：`.tmp/pi-subagent-08/`（git 忽略，本地保留）。基线日志：`.tmp/pi-subagent-08/baseline/`；红基线：`.tmp/pi-subagent-08/red/`（测试先写，编译红灯：缺少 `subagent` 模块/`prepare_with_gate`/`execute_with_task`/Backend 新方法与 `SubagentTick`）。

| 命令 | 退出码 | 结果 / 日志 |
|---|---|---|
| **改动前基线** `cd frontend && ./node_modules/.bin/tsc -b` | 0 | `baseline/tsc.log` |
| **改动前基线** `cd frontend && ./node_modules/.bin/vitest run --maxWorkers=4` | 0 | **132 files / 1221 tests passed**；`baseline/vitest.log` |
| **改动前基线** `cargo test --locked --offline --workspace` | 0 | **1132 passed, 0 failed, 33 ignored**；`baseline/cargo-test.log` |
| `cd frontend && ./node_modules/.bin/tsc -b` | 0 | 通过；`tsc.log` |
| `cd frontend && ./node_modules/.bin/vitest run --maxWorkers=4` | 0 | **132 files / 1222 tests passed, 0 failed**（+1 新 subagent 任务 UI 测试；无删除/放宽）；`vitest.log` |
| `cd frontend && ./node_modules/.bin/vite build` | 0 | 通过；`vite-build.log` |
| `cargo check --locked --offline --workspace` | 0 | Finished；`cargo-check.log` |
| `cargo test --locked --offline --workspace` | 0 | **1143 passed, 0 failed, 38 ignored**（基线 1132/33 → +11 新单元/协调器测试 passed，+5 新 ignored 真实进程测试）；`cargo-test-workspace-final.log` |
| `cargo test --locked --offline -p anvil --lib superbot` | 0 | **98 passed, 0 failed, 5 ignored**（411 filtered；基线 superbot 87 passed）；`focused-superbot-final.log` |
| `cargo test --locked --offline -p anvil --lib superbot::actions::dispatch_tests` | 0 | **6 passed**；`focused-dispatch-unit-final.log` |
| `cargo test --locked --offline -p anvil --lib superbot::subagent_tests` | 0 | **5 passed**；`focused-subagent-coord-final.log` |
| `cargo test --locked --offline -p anvil --lib browser` | 0 | **96 passed, 0 failed**（既有浏览器/guard 测试 + 新边界断言；`focused-browser-final.log`） |
| `cargo test --locked --offline -p anvil --test host_contract` | 0 | **32 passed**（ACL/命令表未变；`focused-host-contract-final.log`） |
| `cargo test --locked --offline -p anvil-session --lib subagents` | 0 | **38 passed**（既有 native/pi 适配/子代理模型测试未改；`focused-anvil-session-subagents-final.log`） |
| `ANVIL_NATIVE_BUNDLE_DIR=… cargo test --locked --offline -p anvil --lib superbot::actions::dispatch_real_tests -- --ignored --nocapture --test-threads=1` | 0 | **5 passed, 0 failed**（13.98s；见 §5；`real-dispatch-suite-final.log`） |
| `git diff --check` / `git diff --cached --check` | 0 | 无空白错误 |

**基线对比说明**：前端 132 files/1221 → 132/1222（仅新增 1 测试）；Rust 1132 passed/33 ignored → 1143 passed/38 ignored（+11 passed 为本任务新单元/协调器测试；+5 ignored 为本任务新真实进程测试）；未删除任何既有测试文件或测试用例；`superbot/tests.rs`、gate/browser 既有断言、`anvil-session` 既有 native/pi 测试与源码策略均未改；`actions/service_tests.rs` 仅把诚实动作库存 16→17 并列入新动作，未放宽断言。应用 ACL/命令表/权限文件未改（`host_contract` 32 passed）。

## 7 · 默认开关/门禁与剩余步骤

当前保持：`native_execution_enabled() == false`；`policy.json executionEnabled:false`；默认运行时开关 `legacy`；高级能力六开关默认全 `false`；`extensionBindings`/危险能力禁用；`EXECUTION_BLOCKED_REASON` 与 policy `blockedBy` 保持原值（因此既有 `native_subagents` 测试无需改动；其中“PI-SUBAGENT-08 待用户决定”措辞已过时，实际是 08 已在本隔离候选实现但仍受桌面/跨平台验收与门禁翻转阻塞）。`actions::catalog()` 如实列出 `dispatch_subagent` 并说明门禁关闭时失败；生产 `prepare` 返回诚实门禁原因且不产生审批/token/进程。

精确剩余步骤（仅用户明确决定后，缺一不可；本任务未执行）：

1. **真实隔离桌面验收（06/07 与 08）**：在可安全启动的 macOS arm64 GUI 会话中，用隔离数据根/隔离 HOME/TMP/workspace 启动 Anvil 构建（`ANVIL_DATA_DIR`/`ANVIL_BUNDLED_PI_DIR` 指向隔离路径与等价 staged bundle；禁止触碰 `/Applications/Anvil.app`、`~/.pi`、`~/.anvil`），显式写入 native 开关；验证真实 bundled Pi 1.11.0 + pi-subagents 0.91.0 的 sync/async 单 child、请求/effective/resolved/宿主观测模型与 thinking 分层展示、stop/interrupt/显式 resume（07 开关）、中英文 UI、键盘/外部点击/窗口缩放/草稿保持、旧 worker 面板隔离；对 08 验证通过 UI 审批卡分派 `dispatch_subagent` 同步/异步子代理、时间线 `subagent` 任务卡、结果单次入队、用户输入优先、停止/清理与浏览器专用子代理 tab/可见性/离开页面边界；**真实模型/凭据仅使用用户明确授权配置**，证据脱敏不含正文/thinking/凭据。
2. **跨平台门禁**：Windows 10 22H2/19045 真机完成内置 Node/Pi/pi-subagents 路径（含空格）、runner 进程归属/Job Object（当前无实现）与清理、升级/回退、真实桌面/模型/UI 回归后才可加入允许列表；Linux 与 macOS x64 完成真机验证或继续禁用。当前 08 的 `dispatch_subagent` 与既有 native 路径同样受 `ensure_native_platform_supported()` 限制（macOS arm64 之外 fail closed）。
3. **全回归复跑**：在最终代码上重跑前端 `tsc -b`/`vitest run --maxWorkers=4`/`vite build`、`cargo test --locked --offline --workspace`、focused 套件与真实进程套件（含本任务 `superbot::actions::dispatch_real_tests` 与既有 native lifecycle），确认无删除/放宽/残留。
4. **用户明确决定翻转执行门禁**：获得用户明确指令后才改 `native_execution_enabled()` 为按门禁可开启、`preflight_native_policy` 期望 `executionEnabled:true`、更新 `POLICY_VERSION`/`policy.json` `blockedBy`（移除已验收项并修正确实过时的 08 措辞）、复核所有依赖断言；保持 `autoResume:false`、默认 `fresh`、危险能力禁用、单活动上界、每次运行宿主硬期限与只一次唤醒；翻门不等于改默认。
5. **用户再次明确决定默认开关**：默认运行时开关仍是 `legacy`；只有用户单独决定并完成默认切换验收后，才考虑把默认从 legacy 改为 native；降级仍可回 legacy 且不迁移/删除旧数据。
6. 本任务不自动合并/推送/tag/发布；当前仅本地隔离候选分支 `integration/pi-superbot-candidate`。

## 8 · 限制、残余风险与未测项

- **BLOCKED**：真实隔离桌面验收（06/07/08/09，macOS GUI `session_id:null`/`list-displays:[]`）；真实用户模型/凭据与真实 provider 的模型/thinking 证据；真实桌面中英文 UI/审批卡/任务卡/浏览器面板交互；真实桥/连接器/渠道/会议/定时/浏览器桌面回归。
- **NOT_RUN**：Windows 10 22H2/19045 真机；Linux 真机；macOS x64；非 macOS arm64 平台上的 native/子代理真实运行；`native_subagents_load`/既有 21 项 `native_subagent_lifecycle` 真实套件未在本任务重跑（`crates/anvil-session` 未改动，工作区单元测试全通过；PI-SUBAGENT-09 证据保留此前运行记录）。
- **残余风险**：
  - 生产 `dispatch_subagent` 目前永远 fail-closed；只有门禁翻转后才会真正运行。测试 gate-open seam 仅存在于 `#[cfg(test)]`/`prepare_with_gate` 测试调用链，生产入口不传 open。
  - 通用 dispatcher 依赖真实模型遵从宿主提供的精确工具参数；策略扩展与宿主二次校验在偏离时拒绝启动（已真实验证 wrong role/brief `child_requests=0`），但真实 provider 行为仍需桌面/真实模型验收。
  - 异步失败路径在 binding 已创建但 20s 内 runner 未出现时执行 stop + unbound runner 扫描；若 runner 极晚才被 OS 调度出来仍存在极小孤儿窗口，后续门禁翻转前应在真实桌面/跨平台验收里复核。
  - 单活动上界由 coordinator 任务状态 + launch 活动槽实现；直接绕过 coordinator 调用 host `execute` 不支持并发上界（生产只有 coordinator 调用）。
  - `superbot` 持久化 `state.json` 仍沿用 200 消息/100 任务有界裁剪（既有设计限制）；`runId` 为新增可选字段，旧状态缺失时反序列化为 `None`。
  - 浏览器真实 WebView 桌面路径与性能对比（TC-SB-SPEED/TAB/COMPAT 等）仍 BLOCKED，本任务未宣称加速或桌面通过。
- **未宣称**：PI-SUBAGENT-06/07/08/09 真实桌面 PASS、真实模型/服务商 PASS、Windows/Linux/macOS x64 通过、默认切换完成、可发布/可交付。

## 9 · 本任务变更与提交

- 代码/测试/契约提交 `5755915`（`[PI-SUBAGENT-08] Add restricted Super Bot generic subagent dispatch and browser boundary`）：
  - 新增：`src-tauri/src/superbot/subagent.rs`（受限分派服务/策略扩展/真实 RPC 驱动/观察/取消）、`src-tauri/src/superbot/actions/dispatch_tests.rs`、`src-tauri/src/superbot/actions/dispatch_real_tests.rs`、`src-tauri/src/superbot/subagent_tests.rs`。
  - 修改：`src-tauri/src/superbot/{mod.rs,host.rs,store.rs}`、`src-tauri/src/superbot/actions.rs`、`src-tauri/src/superbot/actions/{host.rs,pending.rs,schema.rs,service_tests.rs}`、`src-tauri/src/session.rs`、`frontend/src/pages/superbot/{SuperbotPage.tsx,client.ts}`、`frontend/src/pages/superbot/__tests__/superbot.test.tsx`、`frontend/src/i18n/{catalogue.ts,CATALOGUE.md}`、`docs/superpowers/specs/2026-12-25-superbot-ipc.md`。
  - 未改：`crates/anvil-session` 原生策略/生命周期实现、`superbot/tests.rs`、`superbot/browser*`、`browser.rs`/`bridge.rs`/`browser_runtime.js`、`permissions/anvil.toml`、`capabilities/main.json`、依赖/锁文件、用户环境/真实配置/真实桥/连接器。
- 本证据文档提交（`[PI-SUBAGENT-08]`）：仅新增 `docs/evidence/pi-subagent-08/decision.md`。
- 分支/隔离：仅 `integration/pi-superbot-candidate` 本地工作树 `/Volumes/work/anvil-wt/pi-superbot-integration`；专用 cargo target `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration`；未触碰 `main`/`feature/pi-subagents`/`feature/superbot-isolated` 及其工作树；未推送/打 tag/发布；`.tmp/` 日志与临时产物均被忽略。
