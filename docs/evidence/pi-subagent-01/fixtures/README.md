# PI-SUBAGENT-01 脱敏夹具

这些文件是 `pi-subagents 0.91.0` 在 `Pi 1.11.0` + Node `24.16.0` 上实际探测得到的**字段名、类型与状态形状**夹具。它们用于后续适配器/宿主测试，不替代 PI-SUBAGENT-04 的真实运行门禁。

- 所有 ID（`runId`、`sessionId`、`missionId`、`processInstanceId`）、路径、时间戳、pid、usage 数值都是**合成的**，例如 `00000000-0000-4000-8000-000000000001`、`<state>/tmp/pi-subagents-uid-<uid>/...`、`pid: 42001`。
- 真实运行中出现的任务文本、模型输出、thinking、child report 正文、凭据、session/transcript 内容都没有复制进来；需要正文的位置用 `<omitted>` / `<synthetic ...>` 占位。
- `field-shapes.json` 是从实际 `status.json`、结果文件、completion replay、output archive 生成的类型形状（字符串值只写 `"string"`，数组只给长度），用于核对字段集合。
- 事件夹具 `events-live-completed.jsonl` / `events-parent-exit-completed.jsonl` 用 `message.content` 的 `text` 为 `<omitted>` 占位；实际运行中该行含子会话文本，未提交工单。
- `tool-surface.json`、`load-smoke.json`、`config-validation.json`、`version-compat.json` 的数值/字段来自本次隔离探测；路径已归一化，不含个人目录。

文件来源（对应实测摘要保存在外部 artifact 目录 `/Volumes/work/anvil-wt/artifacts/pi-subagent-01/observed/`）：

| 夹具 | 对应探测 |
|---|---|
| `status-running-pending-proof.json` | async runner 刚启动时 `status.json`（`state=running`，`processTerminal=pending`） |
| `status-running-killed-stale.json` | 仅宿主身份验证后 SIGTERM 终止 runner；状态残留 `running`，proof 为 `unknown(reason=writer-close-unverified)` |
| `status-complete-observed.json` | 父进程存活到子完成并收到通知，`processTerminal=observed` |
| `status-complete-parent-exit.json` | 父 RPC 进程先退出，runner 继承完成；`processTerminal=pending` |
| `process-terminal-*.json` | 三种 proof 投影 |
| `events-*.jsonl` | `events.jsonl` 中包装事件与子 Pi 事件类型顺序；`parent-exit` 版本缺少 `subagent.run.process_terminal` |
| `foreground-tool-details.json` / `async-tool-receipt.json` | `subagent` 工具 `tool_execution_end.result.details` 两种形状 |
| `subagent-notify-message.json` | async 完成后 `message_start/message_end` 的 custom `subagent-notify` + `details.runs[]` |
| `async-result-file.json` / `completion-replay.json` / `output-archive.json` | `async-subagent-results` 中结果、consumed replay、output archive |
| `tool-surface.json` | 默认与禁用危险 feature 后的父/子工具面、命令与 schema 字段 |
| `load-smoke.json` | 仅拷贝扩展目录失败 / 完整依赖闭包加载成功 |
| `config-validation.json` | `autoResume`/移除键/非法 `disabledFeatures` 的配置加载观察 |
| `version-compat.json` | Pi 1.8.0 与 1.11.0 的包布局、哈希、Nested 包、`get_state`/`get_commands` 对比 |
