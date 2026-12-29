# ADR 0012：Anvi 本地实时流式回复与 steering 交互

- 日期：2026-12-29
- 状态：已采纳并完成 `STREAMING-01`；真实桌面 + 真实本地 magpie `auto/deepseek-v4.1-flash` 验收通过
- 关联：`docs/evidence/superbot-ui/streaming-output.md`、`docs/evidence/superbot-ui/final-streaming-busy-steer-acceptance.md`
- 扩展：[ADR 0011](0011-anvi-collaborative-persistent-agent.md) 的主 Agent tool loop、BusyOperation 与可信 UI；普通 Agent 页面/浏览器链路不变

## 背景

此前 Anvi 每轮模型调用等待 Pi 子进程完整结束后一次性返回，用户只看到动态 emoji + 三点的 quiet pill，回复整段出现；与 Muse 式“边想边写”的交互差距明显。用户在加载期间继续输入被定义为 steering（不中断正在执行的模型/工具/浏览器，只在下一次模型调用注入最新要求），并要求流式草稿与旧 loading 气泡替换动画、动态 emoji 同时工作。

Pi 以 `--mode json -p` 运行时已实时输出 `message_update` + `assistantMessageEvent.type=="text_delta"`，但 host 的 `run_bounded` 只在 EOF 后读取 stdout；不能直接把原始 delta 推给前端，因为 coordinator 回复是含 `reply`/`tool_calls`/`operations` 的 JSON 信封，且模型可能输出 DSML/纯文本/思考内容。

## 决策

1. **只流式顶层 JSON 信封的 `reply` 字符串**：在 `pi.rs` 新增纯状态机 `ReplyStreamExtractor`，逐字符增量解析（支持 delta 切在转义/Unicode 代理对中间），只输出顶层 `"reply"` 的已解码用户可见文本；DSML、纯文本、Markdown fence、thinking、嵌套 `reply`、`tool_calls`/`operations` 一律不流式输出（fail-closed）；累计文本上限 16k 字符。最终 canonical 解析/DSML 归一化/校验语义不变，最终消息仍由 `apply_plan_text` 落盘。
2. **Pi stdout 边读边发本地 Tauri 事件**：`run_streaming_with_attachments_with_cancel` 在子进程运行期间按行读取 stdout 并提取 `text_delta`，复用现有超时/取消/字节上限/回收逻辑；raw delta 总量上限 64k 字符。`BundledPiReasoner::reason_stream` 将安全 reply delta 回调上层；`Reasoner::reason_stream` 默认实现兼容旧 reasoner。
3. **瞬态事件流 `anvil://superbot-stream`**：每次 `reason_stream` 调用独立 `streamId`，同 turn 共用 `turnId`，`messageId` 绑定当前用户/最新 steering 消息；payload `{streamId,turnId,messageId,text,delta,done}`，`text` 为当前累计安全 reply。完成/工具调用/格式重试/模型错误/stop/disable/shutdown/steering 均先发 `done:true` 清草稿；事件不写入 state/workspace events/audit/prompt/日志，不进 snapshot。
4. **前端临时流式气泡 + 既有 loading pill 并存**：`streaming.ts` 纯 reducer 按 `streamId` 幂等替换累计文本、retire 旧流、`done` 只清匹配流；`SuperbotPage` 仅对当前最新用户 turn 接受事件，新消息/steering/snapshot 出现 assistant/`busy=false`/禁用/读失败立即清草稿；在时间线尾部渲染纯文本 streaming assistant 气泡（`data-testid="superbot-streaming-reply"`、`aria-live="polite"`）与动态 emoji quiet pill、LOADING-REPLACE 动画、自动贴底滚动协同；最终 snapshot 正式消息替换草稿，不重复。流式文本不注入 HTML/Markdown，不跨刷新持久化。
5. **steering 与流式协作**：steering 不取消 Pi/工具/浏览器；旧流草稿立即清空并丢弃后续旧 delta，下一次模型调用使用新 `streamId` 与 steering 的 `messageId`；若 steering 在最终回复提交边界到达，旧回复被原子丢弃且不产生系统错误，下一轮正常处理。

## 备选方案（未采纳）

- **把 Pi 原始 token/delta 直接推给前端**：会把 JSON 键、`tool_calls`、DSML/思考内容泄露给用户，且无法处理最终校验失败回滚；不采纳。
- **新增 HTTP/SSE 服务端**：产品当前只需桌面 app 内本地事件流；新增网络端口扩大攻击面、需要鉴权；Tauri 本地事件已足够。
- **把流式草稿写入 state/事件库以便刷新恢复**：草稿是瞬态、未校验内容，持久化会造成状态污染/重复/泄漏；最终消息落盘恢复规则保持现状。

## 后果与限制

- 流式输出真实逐字可见，动态 emoji/loading 动画保留；最终消息与历史恢复路径不变；普通 Agent 页面/浏览器不变。
- 流式草稿仅瞬态，刷新/重连后等待最终消息；code fence/DSML/纯文本/非字符串 `reply` 不流式展示；stream 文本有 16k 上限。
- 真实站点验收中模型曾偶发一次返回非 JSON 文本触发既有“模型输出无效”通用错误（随后重试成功完成登录）；后续可评估在工具回合后的纯文本兜底或更稳健的格式重试策略。
