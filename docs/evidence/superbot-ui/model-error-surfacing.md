# CHAT-ERROR-SURFACE-01 — Surface model errors / 429 and retry status instead of dropping replies

日期：2026-12-29
工作树：`/Volumes/work/anvil-wt/chat-error-surface`，分支 `feature/chat-error-surface`，base `e95e17a`。
提交：`[CHAT-ERROR-SURFACE-01] Surface pi model errors, retries and stored run failures`（见最终回复 commit hash）。

## 用户反馈

「如果模型报错或者 429 的时候，没有任何提醒，页面对话回复直接消失，应该要把异常显示出来，不然都不知道什么情况」

## 根因

1. **Pi 适配器把 provider 最终错误当成成功的空回合**（`crates/anvil-session/src/adapters/pi.rs`）。pi 在 RPC 模式下把 429/5xx 等模型失败写成一条 assistant 消息：`stopReason: "error"` + `errorMessage`；自动重试耗尽后再发 `auto_retry_end {success:false, finalError}` 和 `agent_settled`，进程仍以 0 退出。适配器循环只把 `turn_end` 翻译成 `MessageCompleted`，从未把 `stopReason == "error"` 视为失败，因此返回 `RunOutcome { status: Completed, text: "", error: None }`，host 落库为已完成且无错误、无 assistant 消息。`auto_retry_end` 原本落入通用 unknown 分支丢失字段。
2. **前端发送路径可能丢掉终态失败**（`frontend/src/chat/useChatSession.ts`）。`Promise.race([sendPromise, terminal.then(() => null)])` 在终态 ledger 事件先到时会得到 `null`，而发送路径只看 `report?.status === 'failed'`；终态 `turn_completed {status:'failed', error}` 因此可能被忽略，`setTurnFailure` 收到 `null`。
3. **已落库的失败在重载/切换后不可见**。transcript 只在有 thinking/tool parts 时才补一条无回答行，`SessionRun.error` 从未渲染；`LiveTurnTimeline` 的失败卡只是内存状态，刷新或切换会话后失败轮次完全消失。

## 实现

### 1. Rust：Pi 适配器跟踪最终错误与重试

- `crates/anvil-session/src/adapters/pi.rs`
  - `auto_retry_start` 的 unknown payload 保留原有 `type: "auto_retry"`、`attempt`、`maxAttempts`、`message`，新增 `phase: "start"`（兼容既有 `answerReconcile` / ledger 形状）。
  - 新增 `auto_retry_end` 翻译：`{type:"auto_retry", phase:"end", success, attempt, finalError}`。
  - RPC 循环为每一轮维护：
    - `retry_error`：`auto_retry_start.errorMessage`；
    - `retry_final_error`：`auto_retry_end` 失败时的 `finalError`（缺省回退 `retry_error` 或通用非空文本），成功时清空；
    - `turn_error`：`turn_end` 的 `message.stopReason == "error"` 时记录 `errorMessage`（依次回退 `retry_error`、`retry_final_error`、`"the model returned an error"`）；后续任意非 error 的 `turn_end`（含重试成功）清空。
  - 运行结束（`agent_settled`、进程退出 0）时，若没有其他失败且最终 assistant 回合停留在 error，返回 `RunOutcome { status: Failed, text, error: Some(provider error) }`；重试成功仍返回 `Completed` + 最终文本 + 无错误；`stopReason: "length"` 仍为 `Completed`（保留既有截断提示）；用户取消仍走 `Aborted`。
  - `MessageCompleted` payload 在存在 `errorMessage` 时附带已脱敏的 `errorMessage`。
  - 新增 `provider_error_text`：取首行/合并空白、上限 600 字符；复用 `audit::mask_text` 并额外遮蔽 `sk-`/`pk-`/`gsk-`/`xai-` 长 token 及 `Bearer`/`Authorization` 后值，保证 429/5xx 文本原样可读且不落密钥。

### 2. Frontend：实时错误、重试提示与持久失败卡

- `frontend/src/chat/useChatSession.ts`
  - `send` 的轮询现在捕获终态 `SessionEvent`（term event）本身，而不是只发一个无载荷信号；竞态无论由 `session_send` 还是终态 ledger 行获胜，失败都从 `report`、终态 payload (`status:'failed', error`) 或最终 `session_detail.runs[].error` 三处任一可靠推导，写入 `turnFailure` 并携带 `runId`。
  - 终态 `status:'aborted'` / `kind:'aborted'` 视为用户停止，不生成失败卡；新发送仍会清除旧失败。
  - `attach` 与第二道防线 effect 同样使用终态失败解析；`aborted` 不再伪装成失败卡。当终态 payload 只有通用错误时，用 `session_detail` 中对应失败 run 的 `error` 补齐。
  - `buildTurnParts` 在 `auto_retry` 时仍清空被放弃的半截文本/推理；仅 `phase:'end', success:true` 不清空，避免把刚重试成功的答案抹掉。
- `frontend/src/pages/chat/ChatPage.tsx`
  - 新增 `activeAutoRetry(events)`：当运行中最新 `unknown` `auto_retry` 事件为 `phase:'start'`（没有更晚的 `end`，也没有更晚的非空 `text_delta` / 成功 `message_completed`）时，在 live turn 中显示 `chat-live-retry` 警示卡：`模型请求失败，正在重试（{attempt}/{max}）` + provider 错误文本；`phase:'end'` 或后续答案到达即隐藏，重试耗尽后由失败卡显示最终错误。
  - 统一 `FailureCard`：live 失败卡保留 `role="alert"`、`data-testid="chat-live-failure"`、重试按钮；消息为空时仍显示非空标题而非空白。
  - 从 `live.current.runs` 构建失败 run 错误映射（`status === 'failed' && error`），在 transcript 中渲染持久 `FailureCard`，`data-testid="chat-run-failure"`：无 assistant 消息/parts 时在用户消息后补无回答行；有 assistant 行时挂在同一行内。重载、重启、切换会话后仍由 ledger `runs.error` 恢复。
  - 去重：当前 live 失败卡对应的 run（按 `runId`，缺失时按错误文本匹配最新失败 run）不再渲染持久卡；切换/重载后 live 状态清空，持久卡接管，任何时刻同一 run 只出现一张卡。
- `frontend/src/i18n/catalogue.ts`、`frontend/src/i18n/CATALOGUE.md`
  - 新增并同步 zh/en：`chat.live.retrying`、`chat.live.retryingPlain`。

### 3. 测试

- Rust（`crates/anvil-session/src/adapters/pi.rs`）
  - 更新既有 `a_provider_retry_keeps_the_reason_it_was_raised_for` 断言 `phase: "start"`。
  - 新增 `a_provider_retry_end_keeps_its_phase_result_and_final_error`、`turn_end_error_keeps_the_provider_message_without_secrets`。
  - 新增 `#[cfg(unix)]` fake Pi shell 脚本（读取 prompt 后输出 Pi 形状的 RPC JSON、`agent_settled`、退出 0）驱动真实 `send_turn` 循环：
    - `a_final_provider_error_fails_the_turn_even_when_pi_exits_zero`：429 provider error + auto_retry start/end(false) + agent_settled → `RunStatus::Failed` 且 error 含 429 文本。
    - `a_successful_retry_returns_completed_with_the_final_text`：先 error 回合再成功重试 → `Completed`、最终文本、无 error、usage 保留。
    - `a_final_error_without_its_own_message_uses_the_retry_reason`：turn_end 无 `errorMessage` 时回退 retry 原因。
    - `a_truncated_turn_still_completes`：`stopReason: "length"` 仍为 `Completed`。
- Frontend
  - 新增 `frontend/src/chat/__tests__/errorSurface.test.tsx`（6 个用例）：
    1. 终态 `turn_completed {status:'failed', error: 429}` 赢得发送竞态时 live 失败卡显示 429 文案，且不叠加持久卡；
    2. 运行中显示 `chat-live-retry` 的 `(1/3)` 与 provider 文本，`auto_retry_end success:true` + 答案到达后隐藏并显示最终答案；
    3. 重试耗尽显示最终 429 错误，被放弃的半截流式文本已清除；
    4. 用户停止（`aborted` 终态）不显示任何失败卡；
    5. 仅 `session_detail.runs[].error`、无 assistant 消息时，重载后仍显示 `chat-run-failure` 且只有一张；
    6. 在失败会话与正常会话之间切换往返后，持久失败卡仍存在且不重复。
  - `frontend/src/chat/__tests__/answerReconcile.test.ts` 新增 `keeps the retried answer when auto_retry_end reports success`，并保留原 duplicate-answer / abandoned reasoning 用例。

## 验证

工作目录 `/Volumes/work/anvil-wt/chat-error-surface`；未接触真实 app、`~/.anvil`、`~/.pi`、账户、凭证、站点或进程。所有错误路径使用 Pi 形状事件与 fake Pi 脚本，未调用真实 provider。

- Rust 全 workspace：
  `CARGO_TARGET_DIR=/Volumes/work/anvil-target-chat-error RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline --workspace --no-fail-fast`
  → **1790 passed; 0 failed; 52 ignored**（ignored 为需要本机 Pi/bundle/真实模型的既有 live 用例，本次未运行）。
- Frontend 全量测试：
  `npm --prefix frontend test -- --run`
  → **154 test files passed; 1491 tests passed; 0 failed**。
- Frontend 类型检查与产物：
  `npm --prefix frontend run build`
  → 通过（`tsc -b && vite build`；仅有既有的 >500 kB chunk 提示）。
- Diff 检查：
  `git diff --check` → 无输出（通过）。

## 限制

- 本工作树未执行真实桌面错误注入（真实 429/断网注入与 DMG 重建由 coordinator 在隔离环境中完成）；本次以 fake Pi 脚本、Pi 形状 ledger 事件和前端 mock host 验证。
- Rust fake Pi 脚本用例在 `#[cfg(unix)]` 下执行；当前验证机为 macOS，Windows 上的同一路径未在本机运行（生产代码无平台分支）。
- 持久 `chat-run-failure` 卡展示错误文本，不提供重试按钮（重试仍由 live `chat-live-failure` 卡提供）；历史失败 run 的重试入口未扩展到 transcript 行。
- 错误脱敏是保守的启发式（`audit::mask_text` + 常见 key/token 前缀），不替代上游对敏感信息的处理。
