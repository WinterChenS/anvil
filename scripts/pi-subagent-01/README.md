# PI-SUBAGENT-01 探测脚本（仅证据复现，不是生产代码）

这些脚本只用于在隔离临时目录里对 `@earendil-works/pi-coding-agent 1.11.0` 与 `pi-subagents 0.91.0` 做可行性/供应链/生命周期探针。它们不会也不应被生产代码调用。

## 输入与隔离约束

- `ART_DIR`：外部隔离 artifact 目录（本次为 `/Volumes/work/anvil-wt/artifacts/pi-subagent-01`），包含：
  - 从 `https://registry.npmjs.org` 下载并校验过的 `pi-coding-agent 1.11.0`、`pi-subagents 0.91.0`、`pi-coding-agent 1.8.0`、`pi-subagents 0.90.0` tarball 及解包目录；
  - 官方 Node `24.16.0` 归档解包出的 `runtime/node/bin/node`（归档 SHA-256 与仓库 `tools/devtools/src/bundle_pi.rs` 固定值一致）；
  - `supply/pi-1.11.0`、`supply/pi-subagents-0.91.0`、`supply/pi-1.8.0` 的官方 registry lockfile + 离线 `npm ci` 安装树；
  - `observed/`：本次探测的脱敏摘要 JSON。
- `RUN_DIR`：全新临时目录（例如 `/tmp/<probe-run>`，本次使用后已清理），脚本只在该目录下创建 `runtime/`、`runtime-180/`、`scenarios/<name>/{agent,home,tmp}` 与 `workspace`。
- 不读取用户个人 Pi 配置目录，不使用外部已安装应用或 PATH 上的外部 `pi`/nvm，不写全局 npm/nvm，不改用户环境。每个 Pi 进程使用临时 `HOME`、临时 `PI_CODING_AGENT_DIR`、临时 `TMPDIR` 与最小 `PATH`；`--mode rpc --no-session`。
- 模型调用：fixture 脚本在本机 loopback 启一个确定性的 OpenAI-compatible SSE 服务；`run-real*.mjs` 使用 `http://127.0.0.1:3425/v1` 的本机 magpie，临时 `models.json` 使用字面 dummy non-empty apiKey。
- 脚本只在内存中解析 RPC/事件；不落盘原始 stdout/stderr/模型文本。需要保留的观测摘要由 `artifact-sanitize.mjs` 只输出字段名/类型/状态/合成或脱敏值。使用后应删除临时场景目录（其中可能含 Pi 子会话文件）。

## 准备临时 staged runtime（本次步骤的等价复现）

```bash
# 1) 由官方 tarball 与 lockfile 在 $ART_DIR 建立闭包（详见 docs/evidence/pi-subagent-01/supply/）
#    - pi-1.11.0: package.json + package-lock.json（registry.npmjs.org）→ npm ci --omit=dev --ignore-scripts
#    - pi-subagents-0.91.0: package.json + package-lock.json（--legacy-peer-deps）→ npm ci --ignore-scripts
#    - node: https://nodejs.org/dist/v24.16.0/node-v24.16.0-darwin-arm64.tar.gz
# 2) 复制到临时 RUN_DIR：
#    $RUN_DIR/runtime/pi/{package.json,package-lock.json,node_modules}  <- $ART_DIR/supply/pi-1.11.0
#    $RUN_DIR/runtime/node/bin/node                                     <- $ART_DIR/runtime/node/bin/node
#    $RUN_DIR/runtime-180/{package.json,package-lock.json,node_modules} <- $ART_DIR/supply/pi-1.8.0（仅 run-version-compare 用）
#    $RUN_DIR/runtime with spaces/{pi,node}（仅 run-path-spaces 用）
```

各脚本用 `RUN_DIR=$RUN_DIR ART_DIR=$ART_DIR <staged node> scripts/pi-subagent-01/<script>.mjs` 运行，例如：

- `run-load-smoke.mjs`：copy-only 失败 / 完整闭包加载成功，`get_state` / `get_commands` / `setWidget`。
- `run-load-cases.mjs`：legacy 单载、legacy + pi-subagents 同名工具冲突、`toolActivation` 移除、非法 `disabledFeatures`、`autoResume` false/非布尔、默认配置。
- `run-sync.mjs`：确定性 fixture 前景单 child。
- `run-async-live.mjs`：确定性 fixture 异步单 child、父存活、通知与二次 settle。
- `run-async-exit.mjs`：确定性 fixture 异步单 child、父 RPC 先退出、runner 续跑收尾与通知丢失。
- `run-async-stop.mjs`：进程归属校验与仅终止自己创建 runner 的清理；PID 复用防护。
- `run-path-spaces.mjs`：runtime/agent/workspace/tmp 路径含空格的同步与异步路径处理。
- `run-surface.mjs`：默认/硬化配置工具面与省略 `async` 的默认后台行为。
- `run-version-compare.mjs`：Pi 1.8.0 与 1.11.0 临时 staged 版本、`get_state`/`get_commands` 对比。
- `run-real.mjs`（`REAL_MODE=sync|async`）：本机 magpie 真实模型探测；`run-real-exit.mjs`：real async 父先退出。
- 辅助模块：`rpc-client.mjs`（JSONL RPC + 清理环境）、`fixture-harness.mjs`（loopback SSE fixture + 进程表）、`artifact-sanitize.mjs`（脱敏摘要）。

注意：脚本中的 `scout` 任务句（如 `Reply with the single word OK...`）是合成的探针指令，不是用户数据或真实模型输出；证据文档中不记录模型文本。
