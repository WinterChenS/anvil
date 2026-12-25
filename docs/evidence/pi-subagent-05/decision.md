# PI-SUBAGENT-05 决策记录：适配器事件归一化、模式/模型实测证据与旧数据兼容

2026-12-26（UTC+8）· 分支 `feature/pi-subagents`（基线 `d8c8439`）· **仅 macOS arm64 本机验证；Windows 10 22H2/19045 与 Linux NOT_RUN；未改前端、未加依赖、未合并/推送/tag。**

## 0 · 结论摘要

- **PI-SUBAGENT-05 范围内 PASS（受下列边界限制）：** 在 `crates/anvil-session/src/subagents.rs` 新增共享归一化层，解析真实 `pi-subagents 0.91.0` 工具请求/前景进度与终态 `details`/异步收据/`subagent-notify`（`details.runs[]`），并保持旧 1.8.0 扩展 `details.results`（`exitCode`/`messages`）与其他旧事件/历史可读；`adapters/pi.rs` 把这些形状翻译成绑定的 `SubAgent` 宿主事件，`subagent-notify` 永不进入普通用户气泡或 transcript；未知新事件仍是 `Unknown` 行，不污染普通聊天。
- **分层模型/推理证据已落地：** 分别保存并持久化（`<data_dir>/pi-subagents/lifecycle/evidence/<runId>.json`，schema 1）`requestedModel`/`requestedThinking`（`explicit_tool_arg` / `explicit_task_arg` / `explicit_inherit` / `explicit_model_suffix` / `role_default` / `parent_inheritance` / `unknown`）、上游 effective（`upstream_result` / `upstream_status` 的 `model`/`launchModel`/`thinking`/`launchThinking`）、上游 `resolvedModel`（仅来自下游自身 assistant 元数据，不当作服务端独立模型证明）以及宿主观测到的首个及后续 child assistant `{provider, model}` 元数据（`events.jsonl` 包装的 `child_assistant_message` 或隔离子会话文件的 `child_session_assistant`，按 turn/source/time 保存）。冲突/迟到保留历史并置 `conflict`/`late`，不任意覆盖；不从任务正文、父模型、混合日志或 UI 文案推断实际模型；证据文件不存 prompt、child 输出或 thinking 文本。
- **宿主生命周期接线：** `NativeEventProjector` 把真实 RPC 记录（工具 start/update/end + `subagent-notify`）绑定到 `NativeRunBinding`（runId/owner/mode/operation/agents/requested/deadline/cwd/parent）并更新 `ModelEvidenceDocument`；`observe_and_update` 在证据存在时自动增量刷新证据（仅新字节 + offset 上限 256 KiB/次），`refresh_model_evidence` 可单独调用；workflow 收据的 `runId == toolCallId` 与 child/session 身份分开记录（`identityKind=workflow_receipt`、`workflowReceiptRunIdEqualsToolCallId=true`、child 按 index/agent/session digest 归属），不把 workflow 收据 runId 当 child UUID。
- **模型请求前置校验：** `validate_requested_model` / `NativeEventProjector::project` 在任何 binding/证据创建前拒绝 unavailable / ambiguous / 非法或不支持的 thinking，绝不静默回退到父模型、另一 provider 或另一 thinking 级别；优先级显式、模式显式（缺失 `async` 记 `unspecified`，不从工具名/卡片推断）。
- **门禁保持 fail-closed（未宣称 06）：** `POLICY_VERSION=2026-12-26.4`，`policy.json` 记录 `adapterNormalizationEnabled:true`、`adapterNormalizationVersion:1`、`modelEvidenceSchema:1`、`blockedBy:["PI-SUBAGENT-06"]`、`executionEnabled:false`；`native_execution_enabled()` 恒 `false`，`EXECUTION_BLOCKED_REASON` 仍明确 native 对话禁用且默认开关保持 `legacy`。没有打开 native 用户对话、UI 或默认开关。

## 1 · 归一化形状与宿主事件

实现：`crates/anvil-session/src/subagents.rs`（归一化 + 证据 + 校验 + 有界扫描/持久化）、`crates/anvil-session/src/adapters/pi.rs`（`translate`/`subagent_*`）、`crates/anvil-session/src/native_lifecycle.rs`（`NativeEventProjector`/`refresh_model_evidence`/`observe_and_update` 接线）、`crates/anvil-session/src/native_subagents.rs`（策略版本/门禁字段）、`src-tauri/src/session.rs`（仅注释，不改行为）、`crates/anvil-session/tests/native_subagent_lifecycle.rs`（4 个新 ignored 真实进程测试）。

### 1.1 `subagent` 工具请求（0.91.0 schema + legacy）

- 解析 0.91.0 顶层字段 `agent/async/context/cwd/label/model/options/task/tasks/timeoutMs/worktree`（`options.chain` 为 chain）；兼容旧顶层 `chain`、单 `{agent,task}`；记录 `workflow`/`action`/`args` 标记为 `legacyShape`，`workflow` 请求归 `operation=workflow`，`action` 不伪装成支持形状；`worktree` 记录显式请求标志。
- 输出：`mode`（`sync`/`async`/`unspecified`，仅在 `args.async` 显式布尔时定 sync/async）、`operation`（`single`/`parallel`/`chain`/`workflow`/`unspecified`）、每 child `{index, agent, requestedModel, requestedThinking}`、`timeoutMs`、`label`、`cwd`、`context`、`taskDigest`（仅 SHA-256，不存任务正文）。`model` 后缀 `:off|minimal|low|medium|high|xhigh|max` 仅在已知级别时剥离为 requested thinking（其他冒号如 `llama3:latest` 保留）；`inherit` 记录为 `explicit_inherit`。
- `adapters/pi.rs` 的 `tool_execution_start` 仍为每个 child 发射 `SubAgent` 事件（`agentId=toolCallId#index`、旧 `name/task/step/model` 字段保留），并附带 `mode/operation/requestedModel/requestedThinking/toolCallId/modelEvidence`；未知/未识别工具保持普通 ToolCall 卡片。

### 1.2 前景进度与终态（0.91.0 新 `details` + legacy）

- `tool_execution_update`：新形状 `details.mode/results[]/progress[]` 不再含 legacy `messages`；从有界的 `toolCalls`/`progress.recentTools`/`progress.recentOutput`/`progress.progressText` 生成 snapshot steps（每个文本/工具字段裁剪，总量上限 20k 字符），保留旧 `messages_to_steps` 路径给 legacy 形状。状态映射 `failed→failed`、`interrupted→interrupted`，其余 progress 为 `running`。
- `tool_execution_end` 新形状：`details.mode/runId/timeoutMs/results[]`；每 child 解析 `agent/exitCode/success/status/timedOut/stopped/cancelled/interrupted/error/model/thinking/launchModel/launchThinking/resolvedModel/sessionFile/sessionName/requestedModel/usage`。完成仅当 `isError=false`、无 timeout/cancel/stop、无错误且 `exitCode==0`/`success=true`/状态 completed；timeout、cancel、stop、failure、`success:false`、非零退出码都不标 `completed`。
- 异步收据：`details.asyncDir/asyncId/runId/toolCallId/mode/results:[]/deadlineAt/timeoutMs` 识别为 `asyncReceipt=true`、`mode=async`、phase/status 保持 `running`（即使 `results` 非空也不在收据处标 completed）。收据事件 `agentId=runId`（绑定 run 身份），并保留 `toolCallId/asyncId/asyncDir/deadlineAt/timeoutMs/modelEvidence`。
- 前景超时：`isError=true` 且 `details:{}`（run id 只在错误文本里）时从文本提取 RFC-4122 run id（`extract_run_id_from_text`），生成 failed 行并带 `timedOut=true`、`runId`，不再留下悬空 running 卡片；`timeoutMs` 文本本身不再被误判为 timeout 信号（只匹配 `timed out`/`timed-out`/`timed_out`/`timedout`/`timeout exceeded`/`deadline exceeded`）。
- Legacy 1.8.0 形状 `results[].exitCode/messages/errorMessage/stderr/usage` 保持原完成/失败映射与 `messages_to_steps` 展示；`details.results` 无 `runId`/`mode` 时判为 legacy。

### 1.3 `subagent-notify`（`message_start`/`message_end` custom message）

- 归一化 `message.role=custom, customType=subagent-notify, details.runs[]`（`runId/agent/status/asyncDir/durationMs/sessionValue`），`message_start` 与 `message_end` 都解析出同一 hint；`adapters/pi.rs` 仅在 `message_end` 发射一条绑定 `runId` 的 `SubAgent` 事件（`notification:true`、`source=subagent_notify`、`mode=async`、`modeSource=subagent_notify`），`message_start` 不产生重复 ledger 行；`status` 映射 completed/failed/interrupted/running；其他 custom message 与普通 `message_start/message_end` 仍不进入 transcript；未知新事件保留 `Unknown`（仅 `{type}`），不生成用户/assistant 气泡。
- 宿主投影对 `message_start`/`message_end` 均处理，但一次性 delivery ledger（按 run 身份，`create_new`+fsync）保证 native notify 只 claim 一次；重复/并发 hint 返回 `AlreadyDelivered`。若 binding 已 `interrupted/timed_out/cancelled`，迟到 notify 不 claim ledger，只记录 `late_notify` + `lateObservations`/`conflicts`。

### 1.4 旧数据与存储兼容

- 不删除/迁移旧库、旧 worker 记录、旧扩展文件或 agent 文件；`subagents` 既有 agent 文件扫描/写入语义不变。
- 旧 1.8.0 请求/进度/终态与 legacy `details.results` 可继续解析：新增的 `mode` 字段在 legacy 请求为 `unspecified`（终态收据为 `sync` + `legacy_foreground_receipt`），无新证据文件也能工作。旧历史回放由既有 `anvil-session` 全部 321 个库测试继续覆盖（未改 store/schema/旧 payload 形状）。

## 2 · 分层模型/推理证据语义（稳定后端值，UI 无关）

持久文件 `<data_dir>/pi-subagents/lifecycle/evidence/<runId>.json`（schema `1`，0600，tmp+rename；owner session/损坏文件 fail closed，不静默覆盖）；不含 prompt/child 输出/thinking 文本/凭据。字段：

| 层 | 字段 | 来源值（稳定） | 说明 |
|---|---|---|---|
| 请求模型 | `requestedModel.{value,source,raw}` / 每 child 同名 + 顶层 | `explicit_tool_arg` · `explicit_task_arg` · `explicit_inherit` · `role_default` · `parent_inheritance` · `unknown` | 仅来自工具参数或上游 `requestedModel`；`inherit` 不伪造具体模型值；上游 `requestedModel` 在参数未显式指定时归 `role_default`；上游省略 `requestedModel` 且无显式参数时标 `parent_inheritance`（value 保持 null） |
| 请求 thinking | `requestedThinking.{value,source,raw}` | `explicit_tool_arg` · `explicit_task_arg` · `explicit_model_suffix` · `unknown` | 与模型后缀/显式参数分开；不把有效级别当请求值 |
| 上游 effective | `effectiveModel` + `effectiveHistory[]`（provider/model/source/time）；`effectiveThinking` + `effectiveThinkingHistory[]`；`launchModel/launchThinking` | `upstream_result` · `upstream_status` · `legacy_foreground_receipt` | 来自前景结果/status 快照的 `model`/`thinking`/`launchModel`/`launchThinking`；`model` 保留 `/`（`provider=fixture, model=family/model-b`；`provider=magpie, model=auto/deepseek-v4.1-flash`） |
| 上游 resolved | `resolvedModel` + `resolvedHistory[]` | `upstream_resolved_model` | 仅来自下游自身最新 assistant 元数据的 `status.steps[].resolvedModel`（foreground 结果按 01 观察无此字段 → 保持未回报）；不与 effective/请求混写，来源不同或值变化时留历史并记冲突 |
| 宿主 child assistant 观测 | `observedAssistant[]`（`{provider,model,thinking,assistantTurn,source,observedAtMs,firstObserved}`） | `child_assistant_message`（async `events.jsonl` 包装，要求 `subagentSource=child` 且 `subagentRunId` 匹配）· `child_session_assistant`（前景/无 events 时的隔离子会话 jsonl） | 首个观测 `firstObserved=true`，后续按 turn 递增；同 turn 冲突保留两行并记 conflict；混合日志/父事件/别的 run 被过滤；只在隔离根内对常规文件做有界增量读取 |
| 状态 | 顶层/child `status`、`requestedVsReported`、`thinkingVsRequested`、`conflicts[]`、`lateObservations[]`、`late` | `unknown` · `requested_only` · `reported` · `changed` · `conflict`；`match`/`mismatch`/`unknown` | 请求与实测相同也保留不同来源；请求≠实测标 `changed`；互相矛盾/迟到标 `conflict` 并保留历史；`lateObservations` 可追查 |
| 增量游标 | `offsets.eventsBytes` / `offsets.sessionFiles[sha256(path)]` | — | 每次只读新增字节，单文件单次上限 `256 KiB`；无完整日志扫描；超限/截断记录 hint/conflict 并下 tick 继续 |

真实语义（来自 `pi-subagents 0.91.0` 源码/01 证据）：`status.steps[].resolvedModel.{provider,model}` 是 runner 从 child assistant `message.provider/model` 直接记录的值；`step.model`/`launchModel` 是 qualified 观测/初始候选；foreground result 无 `resolvedModel`。`resolvedModel` 对真实 magpie 回报的是所选模型 id（`magpie/auto/deepseek-v4.1-flash`），01 已记录上游 HTTP raw response model 可不同，因此本 Task 不把 `resolvedModel` 当独立服务端模型证明，分层展示请求/effective/resolved/宿主观测。

### 2.1 前置模型校验（spawn 前 fail-closed）

`validate_requested_model(model, thinking, parent_model, catalog)`（由 `NativeEventProjector::project` 在记录 pending 或创建 binding/证据之前调用）：

- thinking 值必须是 `off|minimal|low|medium|high|xhigh|max` 之一；模型目录给出 `thinkingLevels` 时，显式 thinking 必须在列表内；非法/不支持直接返回错误（如 `invalid requested thinking` / `not supported`）。
- 精确 `provider/id` 优先（保留 id 中 `/`，如 `fixture/family/model-b`、`magpie/auto/deepseek-v4.1-flash`）；已知 provider 查询只在同名 provider 内匹配，不静默切 provider；裸 id 跨 provider 多匹配 → `ambiguous`；0 匹配/未知 provider → `unavailable`；空目录 → 无法验证 fail closed。`inherit`/未指定模型按父会话继承来源处理，仅用于 requested 来源与父模型 thinking 校验，绝不填充 reported/measured 值。

## 3 · 测试与夹具矩阵

### 3.1 单元/夹具（库测试，全部通过）

| 覆盖 | 测试（文件） |
|---|---|
| 01 真实夹具：foreground-tool-details / async-tool-receipt / subagent-notify-message / status-complete-parent-exit / async-result-file / completion-replay 归一化、receipt 不标完成、resolvedModel 分层 | `subagents::native_tests::fixtures_from_pi_subagent_01_normalize_into_layered_evidence`（`subagents.rs`，`include_str!` 固定 01 夹具） |
| 0.91 请求 schema（single/tasks/options.chain/legacy chain/workflow/action/inherit/model suffix/timeout/label/context/worktree）+ task 级 model/thinking 覆盖 + provider/id 含 `/` | `subagents::native_tests::request_normalization_parses_0_91_and_legacy_schema_variants` |
| failure/cancel/stop/timeout/`success:false`/error 永不标完成；空 `details` timeout 从文本提取 runId；legacy 1.8 完成/失败/进度语义 | `subagents::native_tests::outcome_normalization_marks_failure_cancel_timeout_stop_never_completed` |
| workflow 收据 `runId==toolCallId` 与 child/session 身份分离（`workflowReceiptRunIdEqualsToolCallId`）、parallel/chain child 独立归属 | `subagents::native_tests::workflow_receipt_distinguishes_tool_call_and_child_identity` |
| 分层证据：A+继承 A（`parent_inheritance`）、A+pinned role B（`role_default`）、A+显式 B（`explicit_tool_arg`，含 `/`）、请求≠实测 `changed`、effective/resolved 冲突保留历史、late 可见不覆盖 | `subagents::native_tests::evidence_layers_requested_effective_resolved_observed_and_conflicts` |
| host-observed child assistant 首/后续 turn、混合日志/父事件/错 run 过滤、同 turn 冲突、会话文件扫描、增量 offset 不重读、证据序列化无正文/thinking 文本 | `subagents::native_tests::host_observed_child_assistant_metadata_is_incremental_bounded_and_attributed` |
| 证据持久化/重启完整读取/owner mismatch/corrupt fail closed/无任务与输出文本 | `subagents::native_tests::evidence_persistence_and_restart_read_are_complete` |
| unavailable/ambiguous/invalid thinking/不支持级别/空目录/含 `/` provider-id/inherit 校验 | `subagents::native_tests::model_request_validation_rejects_unavailable_ambiguous_and_invalid_thinking_before_spawn` |
| 适配器：0.91 前景进度 bounded snapshot（无 `messages`）、显式 mode/operation、failure/cancel/timeout/stop 不 completed、legacy 1.8 形状、notify 仅 `SubAgent` 且 `message_start` 不重复、未知 custom/普通 message 不污染、未知事件 `Unknown`、receipt async、空 details timeout | `adapters::pi` 新增 4 测试（`a_real_0_91_foreground_async_and_notify_shape_is_normalized` 等）；原有 41 个适配器/事件测试保持 |
| 宿主投影：前景绑定/证据/会话扫描/无文本标记；前置拒绝不产生 pending/binding/evidence；failure/cancel/timeout/stop 不 completed + late 不覆盖；异步 receipt→自动观察→events 增量→notify 重复幂等→重启完整→interrupted late notify 不 claim；workflow sync 绑定与 async composite 策略拒绝；legacy 1.8 前景投影 | `native_lifecycle` 新增 6 测试（`projector_*`），原有 11 个保持 |
| 策略门禁：`blockedBy=["PI-SUBAGENT-06"]`、`adapterNormalization*`、`modelEvidenceSchema=1`、`executionEnabled=false`、reason 保留 05/06/legacy 说明 | `native_subagents::tests::native_execution_stays_blocked_even_with_a_valid_policy` 等 20 个通过 |

### 3.2 隔离真实进程证据（bundled Pi 1.11.0 + pi-subagents 0.91.0，`.tmp/pi-subagent-02/bundle-final`；临时 data/HOME/TMP/workspace；无外部 Pi/用户 `~/.pi`/凭据）

| 场景 | 真实证据（脱敏，仅元数据/状态/时序；不记录 prompt/模型正文/thinking） | 断言 |
|---|---|---|
| fixture loopback 父 A（`fixture/family/model-a`）+ 显式 B（`model: fixture/family/model-b:high`，provider/id 含 `/` + 显式 thinking 后缀） | `real_fixture_events_bind_explicit_and_inherited_model_evidence`：child 请求 `model=family/model-b`、`reasoning_effort=high`；binding sync/single/completed，requested `fixture/family/model-b`/thinking `high`；evidence requested source `explicit_tool_arg`、thinking source `explicit_model_suffix`；effective `fixture/family/model-b` source `upstream_result`；observed assistant 来自 child session（1 行）；`conflicts=0`；parent exit 0；残留 0 | 显式 B 与显式 thinking 未被静默回退；来源分层正确 |
| fixture 父 A + 继承 child A（无 model/thinking 参数） | 同测试第二场景：child 请求 `model=family/model-a`；binding requested model None；evidence requested source `parent_inheritance` value null；effective/observed `fixture/family/model-a`、effective thinking `low`（scout 默认）；`conflicts=0`；残留 0 | 继承不把父模型填成实测证明；分层来源可见 |
| fixture 异步单 child（`async:true`, `fixture/family/model-a:low`） | `real_fixture_async_event_flow_binds_and_observes_evidence`：receipt 创建 async/single binding；`observe_and_update` 读取权威 `status.json` 到 `completed`；evidence requested `explicit_tool_arg` / thinking `explicit_model_suffix`，effective `fixture/family/model-a`（`upstream_status`），resolvedModel `fixture/family/model-a`，observed assistant `child_assistant_message`（events.jsonl，`offsets.eventsBytes=28954`）；真实 `message_start`+`message_end` notify（2 条记录）只 claim 1 条 `parent_native_notify` ledger；二次 settle；`conflicts=0`；残留 0 | 异步收据/通知归一化、有界增量读取、一次性投递幂等 |
| fixture 非法/不可用请求（`thinking:"turbo"`；`model:"missing/provider"`） | `real_fixture_invalid_thinking_and_unavailable_model_reject_before_spawn`：真实 Pi 父进程发出工具调用 record；投影器在 start 即 `rejected`（reason class `invalid requested thinking` / `unavailable`）；`pending=0`、bindings=0、evidence=0、`child_requests=0`、残留 0 | 不可用/非法 thinking 在 binding/spawn 前拒绝，无静默回退（真实进程另由上游 schema fail closed 印证） |
| **真实 magpie**（`http://127.0.0.1:3425/v1`，临时 `models.json` literal dummy key，无用户凭据）：父 `magpie/auto/deepseek-v4.1-flash` 调 scout async:false | `real_magpie_model_evidence_layers_without_content`（约 40s）：bind sync/completed；requested model source `parent_inheritance`（真实父模型选择省略 model/thinking 的 scout 调用，故具体请求值保持 null）；effective provider `magpie`、model `auto/deepseek-v4.1-flash`、effective thinking `low`；foreground result 无 `resolvedModel` → `resolvedModel=null`（01 caveat）；observed assistant 4 行全部 `provider=magpie, model=auto/deepseek-v4.1-flash`、source `child_session_assistant`；`requested_vs_reported=unknown`、`thinking_vs_requested=unknown`、`conflicts=0`；证据 JSON 无任务句/无 `content` 字段；parent exit 0；stderr 0；残留 0 | 真实模型/推理证据分层来自真实元数据，不存正文/thinking；真实模型父代理调用参数不可控，pinned role B 由夹具+合成证据验证 |

- 真实 magpie 端点可达性在测试前用 `TcpStream::connect_timeout(127.0.0.1:3425, 2s)` 探测；不可达时打印 `REAL_MAGPIE_UNAVAILABLE ... reason=connect_failed` 并如实记录（本次可达并实际运行通过，日志见 `.tmp/pi-subagent-05/evidence/real_magpie_05_final.log`）。测试不打印 prompt、模型输出或 thinking 文本；只输出 provider/model/thinking/source/计数/耗时等元数据。
- 01 夹具/上游限制：foreground real magpie result 无 `resolvedModel`；`resolvedModel` 对真实 magpie 回报所选模型 id 而非上游 raw response model（01 §4.6），故不当作独立服务端身份证明；pinned role B 真实运行受当前 native policy settings 白名单限制（不允许 `agentOverrides.<role>.model`），以 01 status/result 形状 + 归一化/投影/校验测试覆盖（不修改策略白名单以避免越权）。

### 3.3 真实模型/思考/模式边界与限制

- 模式显式：`async:false` 绑定 sync；`async:true` 收据绑定 async；省略 `async` 为 `unspecified`；请求 async:false 但收据 asyncDir 冲突时投影器拒绝并记 evidence conflict；async composite/workflow 仍被 04 绑定策略拒绝（`binding_rejected`，证据保留拒绝原因，无 binding）。
- 父进程先退出场景的异步观察由 04 测试继续覆盖（`real_async_parent_exits_before_completion_then_host_wakes_exactly_once` 等）；本 Task 的 `NativeEventProjector`/`observe_and_update` 证据刷新不改变 04 投递策略。合并运行的 04 全量套件曾出现一次 `real_async_parent_alive_notify_once_and_host_watcher_defers` 进程表捕获超时（`runner did not appear`），未改 04 runner/supervisor 代码，单独重跑该测试通过（`regression_04_async_live.log`，4.14s）；记为残余 flake 待 09 全回归复核。
- 不宣称：PI-SUBAGENT-06 UI/控制交互、真实对话 native 执行（仍 fail-closed）、07 高级编排/异步 composite workflow 归属/steer/resume、08 超级 Bot/浏览器接入、真实桌面验收、Windows/Linux。

## 4 · 验证命令与结果（本机 macOS arm64；`--locked --offline`，`CARGO_TARGET_DIR=/Volumes/work/anvil-target-pi`）

日志目录：`.tmp/pi-subagent-05/evidence/`（忽略目录，不含凭据/正文/thinking）。

| 命令 | 退出码 | 结果 / 日志 |
|---|---|---|
| `cargo test --locked --offline -p anvil-session --lib adapters::pi` | 0 | **45 passed**, 0 failed（276 filtered）`adapters_pi_final.log` |
| `cargo test --locked --offline -p anvil-session --lib subagents` | 0 | **36 passed**, 0 failed（285 filtered；含 `subagents::native_tests` 与 `native_subagents` 全部）`subagents_final.log` |
| `cargo test --locked --offline -p anvil-session --lib native_lifecycle` | 0 | **17 passed**, 0 failed（304 filtered；11 既有 + 6 新增）`native_lifecycle_final.log` |
| `cargo test --locked --offline -p anvil-session --lib native_subagents` | 0 | **20 passed**, 0 failed（301 filtered）`native_subagents_final.log` |
| `cargo test --locked --offline -p anvil-session --lib` | 0 | **321 passed**, 0 failed `session_lib_final.log` |
| `cargo test --locked --offline -p anvil --lib` | 0 | **390 passed**, 0 failed, 7 ignored（含 `the_native_switch_fails_closed_while_legacy_remains_the_default`、`the_native_switch_reconciles_old_running_bindings_on_restart`、`native_wake_refuses_a_closed_session_without_touching_the_runtime`）`anvil_lib_final.log` |
| `ANVIL_NATIVE_BUNDLE_DIR=$PWD/.tmp/pi-subagent-02/bundle-final cargo test --locked --offline -p anvil-session --test native_subagent_lifecycle real_fixture_ -- --ignored --nocapture --test-threads=1` | 0 | **3 passed**, 0 failed（10.47s；真实 fixture 同步显式/继承/异步/前置拒绝）`real_fixture_05_final.log` |
| `ANVIL_NATIVE_BUNDLE_DIR=... cargo test ... real_magpie_model_evidence -- --ignored --nocapture --test-threads=1` | 0 | **1 passed**, 0 failed（40.20s；真实 magpie）`real_magpie_05_final.log` |
| `ANVIL_NATIVE_BUNDLE_DIR=... cargo test ... real_async_parent_alive_notify_once_and_host_watcher_defers -- --ignored --nocapture --test-threads=1` | 0 | **1 passed**, 0 failed（4.14s；04 回归单测）`regression_04_async_live.log` |
| 红基线：`cargo test ... --lib adapters::pi::tests::a_real_0_91_foreground_async_and_notify_shape_is_normalized -- --exact` | 101（预期红） | 失败断言 `mode` 缺失：`left: Null right: "sync"` `red-baseline.log` |
| `git diff --check` | 0 | 无空白/冲突错误 |
| 残留进程扫描（本 worktree/bundle/staged token） | 0 | `ps` 过滤本 worktree/`.tmp/test/pi-subagent`/`anvil-target-pi`/`bundle-final` 无进程；未触碰外部进程 |

说明：在合并运行全部 ignored 套件（04+05，14 个测试）时，本机会话超时中断了 magpie 场景（已清理/无残留）；其中 04 `async-live` 出现一次进程表捕获超时，随后单测重跑通过；05 四个真实测试分别在上述最终日志中独立通过。未重跑/改动 04 runner/supervisor 逻辑。

## 5 · 判定矩阵

| 要求 | 状态 | 证据 |
|---|---|---|
| 解析 0.91 工具 schema/前景进度终态/异步收据/`subagent-notify`，归一化为绑定 run/child 的宿主事件 | **PASS** | `subagents.rs` 归一化 + `adapters::pi` 45 passed + 01 夹具测试 |
| `subagent-notify` 永不作为普通用户气泡/transcript；未知新事件不污染普通聊天 | **PASS** | 适配器测试：notify 仅 `EventKind::SubAgent`，`message_start` 不重复，未知 custom/普通 message 为空，未知事件 `Unknown`；已有普通消息/Unicode/steering 测试 41 个保持 |
| legacy 1.8.0 形状、旧 `details.results`/旧事件/存储历史可读，不静默迁移/删除 | **PASS** | 适配器 legacy 测试、投影器 legacy 测试、`anvil-session` 321 passed、旧库/store 测试未改 |
| 模式显式记录，不静默切换 | **PASS** | request `mode` sync/async/unspecified；收据 mode 与请求冲突拒绝；async composite 仍拒绝；测试覆盖 |
| 分层模型/thinking 证据（requested/effective/resolved/observed + source/time）、多 child 归属、冲突/迟到可见不任意覆盖 | **PASS（macOS 夹具+真实 magpie）** | 7 个 native_tests + 投影器测试 + 4 真实 fixture/magpie 场景；证据 JSON 无正文/thinking |
| 前置 unavailable/ambiguous/invalid thinking fail before spawn | **PASS** | `validate_requested_model` 9 类拒绝测试 + 投影器拒绝 start + 真实进程 `child_requests=0` |
| failure/cancel/timeout/stop 不标 completed | **PASS** | 归一化/适配器/投影器测试 + 真实 timeout 形状 |
| 有界增量读取（不每 tick 扫全日志，不存正文） | **PASS** | events/session offset 测试、256 KiB 上限、真实 async `offsets.eventsBytes=28954`；证据 raw 无任务/输出/thinking 文本 |
| 接入宿主生命周期 binding/observation（runId/owner/mode/params/deadline） | **PASS** | `NativeEventProjector` + `refresh_model_evidence` + `observe_and_update` 自动刷新；投影器/真实异步测试 |
| 默认开关/门禁仍安全，未宣称 06 | **PASS** | `POLICY_VERSION=2026-12-26.4`、`blockedBy=["PI-SUBAGENT-06"]`、`executionEnabled=false`、`native_execution_enabled()=false`；`anvil --lib` 390 + `native_subagents` 20 passed |
| 旧测试不删除/不放宽 | **PASS** | 原有测试均保留并通过（41→45 pi；11→17 lifecycle；等）；无修改旧断言削弱 |
| Windows/Linux | **NOT_RUN** | 仅 macOS arm64；Windows 10 22H2/19045 与 Linux 真机未测 |
| 真实对话 native 执行、06 UI、07 高级编排、桌面 | **未做** | 门禁真值 false；默认 legacy；无前端改动 |

## 6 · 未测项、限制与下一步

- **仅 macOS arm64。** Windows 10 22H2/19045、Linux NOT_RUN；路径/runner/Job Object/跨平台真实测试留 09；native 继续默认关闭。
- **native 真实对话未开启。** `native_execution_enabled()` 仍 false；`executionBlockedReason` 仍明确 fail closed 至 06；`SessionState` 在 native 模式下仍注册 `PiAdapter::unavailable`；`NativeEventProjector` 为 06/自动观察预接线，未被默认聊天路径调用。
- **UI/控制未做。** 06 才更新 `frontend/src/pages/chat/SubAgents.tsx`、显示同步/后台、请求 vs 实测模型/thinking、reattach/status/steer/interrupt/stop/resume；本 Task 仅提供稳定后端 payload/证据文件，不改前端文案。
- **07 未做。** 异步 composite/workflow 的宿主安全归属/期限仍阻断；steer/resume 上游行为、fork/worktree 等未开放。
- **真实模型覆盖限制：** 真实 magpie 调用参数由真实父模型决定（本次选择省略 model/thinking 的 scout 调用，验证 parent_inheritance + effective low + host-observed 元数据）；显式 B/显式 thinking 由真实 bundled Pi + loopback fixture provider 验证（`child_request_model=family/model-b`、`reasoning_effort=high`）。pinned role B 通过 01 status/result 夹具 + 归一化/证据单测覆盖；当前 native policy 白名单不允许 `agentOverrides.<role>.model`，未为测试放宽。
- **残余风险/限制：** `resolvedModel` 对真实 magpie 等于所选模型 id（01 caveat），非服务端独立身份证明；foreground result 无 `resolvedModel`；异步 parent-alive 的 04 进程表捕获在合并套件运行时出现过一次瞬时失败，单测重跑通过，建议 09 全回归复核；`events.jsonl` 证据扫描为有界增量（单 tick 256 KiB，超大单行会记录截断并继续），不追求一次读完全史；session 文件仅隔离根内且有界增量读取。
- **下一步：** **PI-SUBAGENT-06** 接 UI/控制与真实对话 native 门禁（先保持默认 legacy、fail-closed，直到 06 自身证据通过）；**07** 设计安全 workflow/异步 composite child 归属与期限、steer/resume；**09** Windows 10 22H2/19045、Linux、桌面 GUI、全量旧回归与跨平台清理证据。
