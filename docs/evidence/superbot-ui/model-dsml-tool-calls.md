# MODEL-DSML-01 — 兼容本地模型 DeepSeek DSML 工具调用输出

日期：2026-12-29
工作树：`/Volumes/work/anvil-wt/anvi-dsml-fallback`，分支 `feature/anvi-dsml-fallback`，base `487a0f4`（已包含 `BROWSER-DIRECT-01` 与 `TURN-STEER-01`）。
提交：`[MODEL-DSML-01] Accept DSML tool-call output from local models`（见最终回复 commit hash）。

本提交在上一 worker 中断留下的未提交实现基础上完成：审查并修正 DSML 归一化解析、补齐 pi / prompt / agent_loop 测试、运行全 workspace 测试并提交。无前端修改，无真实 GUI、真实站点、真实凭证、真实用户目录访问。

## 真实问题

`BROWSER-DIRECT-01` 后，用隔离 app + 真实本地 magpie `http://127.0.0.1:3425/v1` model `auto/deepseek-v4.1-flash` 测试新会话首条消息（含合成 inline 凭证，要求 browser.open/login/logs）时，模型没有输出约定的 JSON envelope，而是输出本地 DeepSeek 模型原生的 DSML 工具调用标记。`agent_loop` 判定 envelope 无效，重试一次仍非 JSON，最终 `apply_plan_text` 报 system error `模型输出无效：expected value at line 1 column 1`，用户没有回复；后续消息有时模型又按 JSON 输出，因此现象不稳定。这是真实本地模型协议兼容问题，不是 mock。

coordinator 用同一 `SYSTEM_PROMPT` + 简化 prompt 调用 bundled Pi 1.11.0 复现的真实 raw text 样例（仅本地占位 URL，无真实凭证；标记 `｜DSML｜` 中竖线为全角 `｜` U+FF5C）：

```text


<｜DSML｜ calls>
<｜DSML｜ invoke name="tool_calls">
<｜DSML｜ parameter name="arguments" string="false">{"url": "http://127.0.0.1:64792/login?next=/logs"}</｜DSML｜ parameter>
<｜DSML｜ parameter name="name" string="true">browser.open</｜DSML｜ parameter>
</｜DSML｜ invoke>
</｜DSML｜ calls>
```

## 实现

### 1. DSML → canonical JSON tool_calls（`src-tauri/src/superbot/pi.rs`）

新增纯函数 `normalize_model_output(text) -> String` 与 `parse_dsml_tool_calls(text) -> Option<Result<Vec<ToolCallRequested>, String>>`：

- 仅在整段文本是完整、可识别的 DSML 工具调用块时转换为规范 JSON envelope `{"reply":"","tool_calls":[{"name":"...","arguments":{...},"callId"?: "..."}]}`，返回给既有 `plan_envelope_valid` / `parse_tool_calls` / `parse_plan` 流程；允许前后空白。
- 支持的格式变体：
  - 根块 `<｜DSML｜ calls>` / `<｜DSML｜ tool_calls>` / `<｜DSML｜tool_calls>`，标记大小写与全角/ASCII 竖线兼容，标签名后允许空白；支持多个 `<｜DSML｜ invoke ...>` 顺序调用（最多 `MAX_TOOL_CALLS = 8`）。
  - 标准形态：`<｜DSML｜ invoke name="browser.open">`，`name` 属性支持单/双引号及额外空白；参数 `<｜DSML｜ parameter name="url" string="true">...</｜DSML｜ parameter>`，`string` 属性可省略或为 `true`/`false`（大小写不敏感）；`string="false"` 按 JSON 解析数字/布尔/对象/数组，无法按 JSON 解析的日期等标量回退为字符串，最终仍由工具 schema 校验；`parameter name="callId"` 可选，提升为顶层 `callId` 且不留在 `arguments`。
  - coordinator 捕获的 pseudo-tool 形态：`<｜DSML｜ invoke name="tool_calls">` + `parameter name="name"` / `parameter name="arguments"`（arguments 可为 JSON 对象或包含 JSON 对象的 JSON 字符串，正确 serde_json 解析）/ 可选 `callId` → 解析为一个 tool_call。
  - 结束标签 `</｜DSML｜ invoke>`、`</｜DSML｜ calls>` / `</｜DSML｜ tool_calls>` 必须匹配；未闭合、标签嵌套、闭合标签畸形、重复 parameter、畸形属性、重复根块、根块后额外文本、fence 包裹、非对象/空/非法 JSON arguments、语法非法工具名、超过 8 个调用、原始输出 >64KB、单个参数 >12,000 字符 → 不转换（`normalize_model_output` 原样返回，走既有 invalid envelope 单次重试/失败路径），绝不半执行或 panic。
- 错误文本与归一化结果不包含原始 DSML 标记或参数值；解析只是格式归一化，工具名仍走 `validate_tool_name` 与 ToolRegistry，参数仍走既有 schema/policy/审批/audit；DSML 标记不进入 events/audit/prompt/reply，参数中的 secret 沿用既有 `args_summary_redacted` 脱敏。
- 干净 JSON（含代码围栏 JSON、reply 中含 DSML 字符串的 JSON）与普通文本保持原样（`normalize_model_output(text) == text`）。
- 调用点：`agent_loop::reason_call` 在每次 `reasoner.reason` 返回后归一化（覆盖首次/重试/steering/工具循环所有模型调用，脚本化 fake reasoner 的 JSON 输出不受影响）；`pi::parse_tool_calls`、`pi::parse_plan` 与 `mod.rs::apply_plan_text` 开头也归一化，直接传入 raw DSML 时同样兼容且不产生双重校验问题。

### 2. Prompt 强化（`pi.rs`）

- `SYSTEM_PROMPT` 增加：`禁止 DSML/XML 标记：不要输出任何原生函数调用标签（如 <invoke>、<parameter>、以 DSML 标记开头的标签）或 XML/HTML 标签；所有工具调用只能写成 JSON 的 tool_calls。`
- `PLAN_RETRY_REMINDER` 末尾增加禁止 DSML/XML 标记、原生函数调用标签并强调工具调用只能写在 JSON `tool_calls` 里。
- 保持 human style prompt 与长度预算：`empty_state_prompt_stays_clear_and_small` 的 `< 4_300` 字符断言通过。

### 3. 安全边界

- `browser.operator.*` DSML 调用仍被既有直接浏览器错误引导拒绝（`browser.operator.* 已停用：...`），不会触达 backend。
- 未注册工具名（如 `tools.unknown`）、非法参数、凭据内容仍走既有校验/脱敏/事件/审计路径；DSML 解析不执行 shell/eval，不跳过任何 tool guard。
- DSML 非工具调用/plain text final reply 不伪造 assistant reply；畸形 DSML 不执行工具，按既有 invalid retry 处理。

## 测试

新增/扩展（全部使用临时目录、scripted reasoner、fake browser backend，无真实模型/站点/GUI/凭证）：

- `pi.rs`（6 个新单测）：
  1. `dsml_captured_pseudo_tool_call_normalizes_to_browser_open` — coordinator 捕获样例 → `browser.open` + 正确 URL；`normalize_model_output` / `parse_tool_calls` / `parse_plan` 均得到 tool call，reply 为空，无 DSML 残留。
  2. `dsml_standard_invokes_support_types_multi_params_call_id_and_tag_variants` — 标准 invoke、多 parameter、`string="false"` 数字/布尔、无 string 属性字符串、可选 `callId`、多 invoke、`calls`/`tool_calls`/joined 根标签、大小写与单引号/额外空白变体。
  3. `dsml_pseudo_tool_call_accepts_json_string_arguments_and_call_id` — pseudo arguments 为转义 JSON 字符串 + callId。
  4. `dsml_normalization_leaves_json_and_plain_text_unchanged` — JSON/围栏 JSON/reply 内含 DSML 的 JSON/plain text/空串/fence DSML 原样返回。
  5. `dsml_malformed_unclosed_oversized_and_invalid_arguments_fail_closed_without_echo` — 未闭合/错配/错误根/额外文本/空根/重复参数/嵌套 DSML 标记/pseudo 非法 JSON/数组/空 arguments/缺 arguments/非法 string 属性/非法工具名/重复根块 fail closed，normalize 原样返回，且错误不泄漏标记或 secret。
  6. `dsml_bounds_accept_limit_and_reject_overflow` — 8 个 invoke 接受、9 个拒绝；参数 12,000 字符接受、12,001 拒绝；>64KB 拒绝。
  - `retry_reminder_mentions_tool_calls_envelope` 扩展断言 `SYSTEM_PROMPT` 与 `PLAN_RETRY_REMINDER` 禁止 DSML/XML。
- `prompt_tests.rs`（1 个新单测）：
  - `prompts_forbid_dsml_and_xml_tool_call_markup` — 断言 `SYSTEM_PROMPT` / `PLAN_RETRY_REMINDER` 含 DSML/XML/`<invoke>`/`<parameter>`/`tool_calls` 禁用说明。
- `agent_loop_tests.rs`（6 个新单测 + `ScriptedReasoner::push_text` 辅助）：
  1. `dsml_pseudo_tool_call_executes_direct_browser_open_without_system_error` — 捕获样例作为首轮模型输出：直接执行 `browser.open`、只发 2 次模型请求（无 invalid retry）、无 system error、下一轮 prompt 含真实 tool result、无 DSML 泄漏、events/audit 正常记录与脱敏。
  2. `dsml_standard_multi_invoke_runs_browser_tools_with_typed_arguments` — 标准 DSML 多 invoke（`browser.open` + `browser.observe`，`maxElements` 25 / `includeRefs` true）正确执行并进入事件/审计。
  3. `dsml_browser_operator_call_is_rejected_with_direct_guidance` — DSML 调 `browser.operator.start` 被既有错误引导拒绝，fake backend 零调用，无 system error。
  4. `dsml_malformed_output_fails_closed_and_uses_existing_retry_path` — 未闭合 DSML 不执行工具，走既有 `【格式提醒】` 单次重试，后续 JSON 回复正常。
  5. `dsml_unregistered_tool_and_secret_arguments_reach_normal_guards_and_redaction` — DSML 调 `tools.unknown` + 带 secret content 的 `workspace.write`：未知工具得到真实失败 tool_result、写入真实执行、prompt/events/audit/snapshot 均不含 secret 与 DSML 标记。
  6. `dsml_multi_invoke_with_steering_keeps_real_result_and_replies` — DSML 多 invoke 执行中收到 steering：在途工具自然完成并保留真实结果，后续过时 invoke 跳过，下一 prompt 含工具结果 + Steering，无 system error。

## 验证命令与结果

均在专用 target 目录 `/Volumes/work/anvil-target-dsml` 运行，`RUSTUP_AUTO_INSTALL=0`：

```text
cargo check --locked --offline -p anvil --lib
  -> exit 0

cargo test --locked --offline -p anvil --lib dsml
  -> 13 passed; 0 failed

cargo test --locked --offline -p anvil --lib superbot:: -- --test-threads=8
  -> 469 passed; 0 failed; 17 ignored

cargo test --locked --offline --workspace --no-fail-fast
  -> exit 0；37 个 test target：1763 passed; 0 failed; 52 ignored
     （anvil lib：959 passed; 0 failed; 24 ignored）

git diff --check
  -> clean
```

## 限制 / 未完成项

- 本任务仅做 Rust 后端实现与 fake/scripted 测试；真实桌面 GUI、隔离 app、本地真实模型（magpie / bundled Pi）与合成站点上的端到端复验由 coordinator 后续完成，本轮未启动真实 GUI/浏览器/模型探针，未接触真实站点、真实凭证或用户真实目录。
- DSML 输出形态可能随模型/版本变化；当前解析按“整段输出必须是完整可识别的 DSML 调用块”fail-closed，夹带普通文本、fence、未知标签、畸形/超限标记不会被转换，仍走既有 invalid retry（最多一次）后 system error，绝不半执行；DSML 非工具调用/plain text final reply 不伪造 assistant reply。
- `browser.operator.*` 仍按 `BROWSER-DIRECT-01` 禁用并给直接工具引导；未放宽任何 schema/policy/审批/audit 校验。
- 未 merge/push/tag；仅 commit 本任务修改文件与证据。
