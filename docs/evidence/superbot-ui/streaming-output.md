# STREAMING-01 — Anvi 真实流式回复（Pi `text_delta` → 本地事件流 → 流式 assistant 气泡 + 动态 busy 状态）

日期：2026-12-29
工作树：`/Volumes/work/anvil-wt/anvi-streaming`，分支 `feature/anvi-streaming`，base `6e6d4c1`（包含 `BROWSER-DIRECT-01`、`TURN-STEER-01`、`LOADING-REPLACE-01`、`MODEL-DSML-01`、`BUSY-EMOJI-DYNAMIC-01`）。
提交：`[STREAMING-01] Stream Anvi replies from Pi text deltas with live busy status`（`a540fa8`）；集成与真实桌面验收见 `docs/evidence/superbot-ui/final-streaming-busy-steer-acceptance.md`。

## 现状 vs 流式

- 现状：bundled Pi 以 `--mode json -p` 运行时 stdout 实时输出多条 `message_update` + `assistantMessageEvent.type="text_delta"`；`pi::run_bounded` 等子进程退出后一次性读取 stdout，`BundledPiReasoner` 只返回 `extract_final_text`，host 只通过 `anvil://superbot-changed` 通知前端重读 snapshot，因此回复整段出现。
- 现在：host 在 Pi 子进程运行期间逐行读取 stdout JSONL，安全提取顶层 JSON `reply` 字符串的增量字符，通过 Tauri 本地事件 `anvil://superbot-stream` 推送（桌面 app 内的本地事件流，不是 HTTP SSE 端点）；前端实时渲染临时流式 assistant 气泡并自动跟随滚动；最终正式 assistant 消息落 snapshot 时清掉临时流，不重复。流式期间/工具执行期间原有 quiet loading pill 继续显示动态 `busyOperation` emoji（🤔/🌐/🔍/🛠️/…）。

## 协议与安全边界

### 1. Pi stdout 实时读取（`src-tauri/src/superbot/pi.rs`）

- 新增 `run_streaming_with_attachments_with_cancel(bundle, system, prompt, attachments, timeout, cancel, on_raw_text_delta)`；与 `run_bounded` 共用 `run_internal` 的超时、host cancel、stdout/stderr 字节上限、子进程 kill/reap 与错误文案；`stdout` reader 线程按行切分 chunk，边读边提取 `message_update.assistantMessageEvent.type=="text_delta"`（兼容 `delta`/`text` 字段、top-level `type=="text_delta"` 与 `assistant_message_event` 别名），通过 channel 交给调用线程回调（不阻塞 EOF）。
- 仍然完整保留有界 stdout 返回给 `extract_final_text`；raw delta 总字符上限 `MAX_STREAM_RAW_CHARS = 64 * 1024`，超出后停止转发但不影响最终解析；`message_end`/thinking/非 JSON 行不产生流。
- 新增 `ReplyStreamExtractor`（纯状态机，逐字符处理，支持 delta 在任意转义/Unicode 码点/代理对中间被切开）：
  - 顶层输出必须以 `{`（允许前置 JSON whitespace）开头；DSML、纯文本、Markdown code fence、先出现的 thinking/非 JSON 一律不流式输出（fail-closed）。
  - 只解码顶层对象 `"reply"` 键的字符串值；键名支持 `\uXXXX` 转义；`reply` 出现在 `tool_calls`/`operations` 之后也能识别；嵌套 `reply`、`tool_calls` 字段、operations/title/goal 等永不输出。
  - `reply` 为空字符串、`null`、数字、对象、数组或只有 `tool_calls` → 无流式输出。
  - 解码 JSON escape（`\" \\ \/ \n \r \t \uXXXX`、UTF-16 surrogate pair）；非法转义、孤立代理、裸控制字符、非 `{` 开头在出错后停止后续输出（不回显半截转义/替换字符）。
  - 流式文本字符上限 `MAX_STREAM_REPLY_CHARS = 16_000`，达到后停止增量；不改变最终 canonical JSON/DSML 解析语义、不写 state/events/audit/日志。
- `BundledPiReasoner` 在 `reason_stream` 中把 Pi raw delta 交给 extractor，只把 extractor 产出的安全 reply delta 回调上层；返回的仍是完整 raw final text（后续 normalize/DSML/parse 流程不变）。`reason`（压缩/主动回复等非主循环）保持原 `run_with_attachments_with_cancel` 路径不变。

### 2. 事件 schema 与生命周期（`mod.rs` / `host.rs` / `agent_loop.rs`）

Host 事件名：`anvil://superbot-stream`（`SUPERBOT_STREAM_EVENT`）。每次 `reason_stream` 调用创建唯一 `streamId`（`next_id("stream")`），同一 turn 共用 `turnId`（`next_id("turn")`），`messageId` 取当前用户消息 id（`QueuedInput.message_id`；steering 到达后使用最新 steering 的 `message_id`；无用户输入事件的 turn 回退 `turn-<at>`）。

Payload（`payload.text` 为当前累计安全 reply，`payload.delta` 为本次增量）：

```json
{
  "streamId": "stream-…",
  "turnId": "turn-…",
  "messageId": "msg-… 或 turn-<at>",
  "text": "当前累计安全 reply",
  "delta": "本次新增字符",
  "done": false
}
```

清理事件：`{"streamId":..., "turnId":..., "messageId":..., "text":"", "delta":"", "done":true}`。

生命周期（每次 `reason_stream` 调用独立 streamId）：

- 模型调用开始：`busyOperation = thinking`；首个安全 delta 起发送 `done:false` 事件（仅在安全文本实际增长时发；单次调用最多 2048 个进度事件、累计文本 ≤16k chars）。
- 最终回复：`apply_plan_text` 原子 append 正式 assistant 消息后发送 `done:true` 清草稿（正式 snapshot 消息替换临时气泡，不重复、不丢最终回复）。
- `tool_calls` 回合：解析出非空 tool_calls 后先发送 `done:true` 清草稿，再执行工具；工具执行期间 `busyOperation` 由工具类别接管（browser/search/write/tool/approval…），下一次模型调用使用新 `streamId` 重新开流。
- 格式无效重试（含 DSML fail-closed 后重试）、解析失败、模型错误：先清旧草稿再重试或写 system 错误，不显示错误内容/原始输出。
- steering 到达：不取消 Pi 进程；下一次 delta 回调检测到 `has_pending_steer()` 时清草稿并进入 stale 状态丢弃后续旧 delta；当前调用自然返回后旧输出被丢弃，下一次 `reason_stream` 生成新 `streamId`，`messageId` 更新为 steering 用户消息 id。
- 用户 stop / disable / shutdown：回调检测到取消/禁用后清草稿并停止继续下发；turn 各退出路径及 `StreamSession` 的 `Drop` 保证有清理事件，不遗留流。
- 流事件不写入 `state.json`、workspace events、audit、prompt 或日志；`snapshot()` 不新增字段（流是瞬态事件，刷新/重连后等待最终消息，见限制）。

### 3. 前端（`streaming.ts` / `client.ts` / `SuperbotPage.tsx` / `superbot.css` / i18n）

- `client.ts` 导出 `SUPERBOT_STREAM_EVENT`、`SuperbotStreamEvent`、`parseSuperbotStreamEvent`、`subscribeSuperbotStream`：
  - `parseSuperbotStreamEvent` 严格校验：`streamId` 非空、trim 后不得改变、≤128 字符、拒绝控制字符；可选 `turnId`/`messageId` 同样规则（缺失/null 兼容）；`text` 必填、≤20k 码点、允许 `\n\r\t`、拒绝其他控制字符；`delta` 可选、≤16k 码点、同样字符过滤；`done` 必须 boolean；未知字段丢弃；无效事件返回 `null` 被忽略不崩溃。
  - `subscribeSuperbotStream` 在非 Tauri 环境返回已 resolve 的 no-op unsubscribe；Tauri 下用 `listenHost('anvil://superbot-stream')` 订阅并只回调合法解析事件；页面在卸载时 unlisten。
- `streaming.ts` 纯 reducer `reduceStreamingReply`：host 累计 `text` 幂等替换；不同 `streamId` 替换旧草稿并 retire 旧 id；`done:true` 只清匹配 streamId 并把该 id 标记 retired；非法/延迟旧流事件不会复活草稿；错误空串事件忽略。
- `SuperbotPage`：
  - 维护 `streamingReply` state + refs（active draft、retired stream ids、最新用户 id、可显示标志）；订阅 `anvil://superbot-stream` 并与 changed 订阅独立 cleanup。
  - 只对当前最新 user 消息且 `busy`/enabled/无 readFailure/无 assistant-after-user 的 turn 接受流事件；按 `messageId` 过滤旧 turn/旧用户事件；流事件早于对应 user snapshot 到达时 fail-closed 忽略，后续累计 `text` 事件（或最终 snapshot）补全，不丢失前缀。
  - 最新 user message id 改变（新消息/steering）、snapshot 出现 assistant 回复或 `busy=false`、disabled、readFailure → 立即清除并 retire 旧草稿；`messageId` 不匹配当前最新用户的保留草稿也会在 snapshot 更新时清除。
  - 渲染：在时间线尾部、thinking pill 之前渲染临时 streaming assistant 气泡（`data-testid="superbot-streaming-reply"`、`data-stream-id`、`sb-message sb-message-assistant sb-message-streaming`、`aria-live="polite"`/`aria-busy`、sr-only 角色与 `superbot.streaming.label` i18n）；文本以纯文本渲染（不注入 HTML/Markdown），保留换行空白，带轻量 CSS cursor（reduced-motion 禁用动画）；文本为空不渲染。原 quiet pill（动态 emoji + 三点 dots、LOADING-REPLACE leaving/entering、`taskDebug` 过滤、thinking aria）保持在尾部可见，所以流式文本与动态操作图标可同时看到。
  - 自动滚动：`streamContentKey` 纳入 `stream:<streamId>:<text.length>`，草稿增长/替换时沿用 `useStreamFollowScroll` 贴底，用户上滚不强制，回到底部/点击“回到最新”后继续跟随。
- i18n：zh/en 同步新增 `superbot.streaming.label`（`Anvi 正在回复` / `Anvi is replying`），`CATALOGUE.md` 同步一行；未改普通 Agent 页面/浏览器。

## 新增/更新测试

Rust（无需真实 GUI/站点/凭证/网络/真实模型）：

- `pi.rs` 8 个：
  - `reply_extractor_streams_only_user_visible_reply_text`（前置 tool_calls/operations 嵌套 reply 不泄露，乱序 response 只吐 reply）
  - `reply_extractor_decodes_escapes_and_unicode_across_single_char_chunks`（单字符切块下转义/Unicode/emoji/引号边界不输出半截转义）
  - `reply_extractor_accepts_reply_after_other_fields_and_escaped_key`（`reply` 在后、键名 `\uXXXX` 转义）
  - `reply_extractor_fails_closed_for_dsml_plain_empty_and_non_string`（DSML/纯文本/code fence/嵌套对象/空/null/数字/数组/重复 reply 首键优先）
  - `reply_extractor_stops_on_invalid_escapes_controls_and_surrogates`（非法转义、孤立代理、裸/解码控制字符、截断转义）
  - `reply_extractor_bounds_streamed_text`（16k 上限截断）
  - `extracts_raw_text_delta_from_pi_jsonl_lines`（message_update/assistantMessageEvent/delta、text 形态、thinking_delta/message_end 忽略）
  - `streamed_line_extraction_reproduces_the_final_reply`（事件行 + extractor 还原最终 reply）
- `tests.rs` 2 个 `#[cfg(unix)]` 进程级测试：
  - `pi_streaming_forwards_text_deltas_before_process_exit`（fake node 先输出首条 text_delta 并等待仅由 streaming 回调写入的 gate 文件；若等 EOF 才读则超时失败，证明实时读取；同时验证最终 `extract_final_text` 不变）
  - `pi_streaming_cancel_kills_child_and_returns_cancel_error`（首 delta 回调触发 cancel，快速 kill 子进程并返回原 cancel 错误）
- `agent_loop_tests.rs` 5 个 fake/scripted 测试 + fake backend 适配（记录 stream payload 与 stream 时 busyOperation）：
  - `stream_emits_safe_reply_deltas_and_clears_on_final_reply`（delta/text 累积、streamId/turnId/messageId、done 清空、thinking 期间、不写 state/events/audit/prompt）
  - `stream_clears_before_tool_calls_and_resumes_on_final_model_call`（工具阻塞期间草稿已清、`busyOperation=browser`、工具后新 streamId 再流、stream 事件只属 thinking）
  - `stream_clears_on_invalid_retry_and_model_error`（无效 JSON 重试前清草稿、模型错误先清后写 system error）
  - `stream_steering_clears_old_draft_and_new_stream_uses_steering_message_id`（steering 到达不取消、旧草稿清且后续旧 delta 抑制、新 streamId 用 steering messageId、最终只落新回复）
  - `stream_clears_on_stop_and_disable_without_persisting_draft`（stop/disable 清草稿、抑制后续 delta、不执行过期工具、草稿不落 state）
- `host.rs` 既有事件常量测试补充 `SUPERBOT_STREAM_EVENT == "anvil://superbot-stream"`。

Frontend（`frontend/src/pages/superbot/__tests__/streaming.test.tsx` 8 个）：

1. `parses valid events strictly and drops malformed payloads`（合法/边界/未知字段丢弃；缺字段、空/超长/控制字符 id、非法 text/delta/done 等 19 类无效载荷）
2. `reduces cumulative events into one draft and retires replaced/done streams`（纯 reducer：累计替换、新 streamId 替换旧、done 只清匹配、空文本忽略、retire 语义）
3. `subscribes safely outside Tauri and delivers only valid sanitized events inside Tauri`（非 Tauri no-op；Tauri 下忽略非法事件、解析合法事件、unsubscribe 移除监听）
4. `renders a live assistant draft above the busy pill and replaces it with the final message`（增量出现/更新、流式气泡与动态 emoji 同时可见、busyOperation browser 切换 emoji、done 清草稿、纯文本不注入 HTML、最终 snapshot 替换无重复、卸载 unlisten）
5. `ignores a new-user stream race without losing cumulative text and hides old user streams`（流先于 snapshot 到达忽略、snapshot 后累计文本补全、旧 user messageId delta 忽略）
6. `clears the old draft on steering, keeps loading replacement and streams the new turn`（steering 新用户消息清旧流/retire 旧 streamId、旧 delay delta 不复活、pill leaving→entering 动画与 emoji 切换、新 stream 显示、done 清）
7. `clears the draft on disable, read failure and settles without stale text`（禁用/读取失败清草稿且无残留）
8. `follows growing streamed text while the reader is at the tail and stays put after scroll-up`（流式增长自动贴底、用户上滚不强拉、jump-to-latest 后恢复跟随）

既有测试全部保留并继续通过（thinking 动态 emoji/quiet pill/LOADING-REPLACE、scrollFollow、superbot、i18n catalogue 等）。

## 验证命令与结果

均使用专用 target 目录、无 workspace 外写入、无新依赖；未访问真实 GUI/站点/凭证/网络：

```text
CARGO_TARGET_DIR=/Volumes/work/anvil-target-streaming RUSTUP_AUTO_INSTALL=0 \
  cargo test --locked --offline --workspace --no-fail-fast
  -> exit 0；37 个 test target 汇总 1783 passed; 0 failed; 52 ignored
     （anvil lib: 979 passed; 0 failed; 24 ignored；含新增 15 个测试）
     日志：.tmp/cargo-test-streaming-3.log

npm --prefix frontend test -- --run
  -> exit 0；152 files / 1459 passed (1459)；新增 streaming.test.tsx 8 个
     日志：.tmp/frontend-test-streaming.log

npm --prefix frontend run build
  -> exit 0；tsc -b && vite build 成功（仅既有大 chunk warning）
     日志：.tmp/frontend-build-streaming.log

git diff --check
  -> clean
```

## 限制与未完成项

- 流是瞬态 Tauri 本地事件，不写 state/events/audit 也不在 snapshot 中持久化 `streamingReply`；页面刷新/重连会丢掉当前草稿，等待下一次事件（累计 `text` 会恢复前缀）或最终 canonical 消息。
- 安全优先：模型输出若以 code fence/DSML/纯文本开头（非 `{`），或 `reply` 值非字符串，不流式显示，仍走既有最终解析/DSML 归一化/错误重试路径；超长流式文本在 16k chars 停止增量，最终回复仍由既有 `MAX_REPLY_CHARS` 规则约束。
- 未运行真实本地 magpie 模型只读探针（本轮以 fake unix 进程 + 单测覆盖 Pi JSONL `text_delta` 形态，事件形态与既有 `browser/pi.rs` `TurnAccumulator` 一致）；真实桌面 + 真实本地模型 + 合成站点的逐字流式显示、动态图标切换、steering 清旧流、最终不重复验收由 coordinator 后续执行。
- 平台：仅在当前 macOS 环境运行 Rust/frontend 测试与构建；Windows/Linux 真机未在本任务验证（fake 进程测试 `#[cfg(unix)]`，其余纯函数/单测跨平台）。
