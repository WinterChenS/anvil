# PI-SUBAGENT-01 决策记录：隔离可行性与供应链探针

2026-12-26（UTC+8）· 分支 `feature/pi-subagents`（基线 `1995baf` + 文档提交）· **仅探针、脚本、脱敏夹具与文档；没有修改任何生产代码（`src/`、`crates/`、`src-tauri/` 未动）。**

## 0 · 结论摘要

- **PI-SUBAGENT-01 总体门禁：PASS（仅 macOS arm64 真机；Windows 10 22H2/19045 与 Linux 为 NOT_RUN）。** 满足计划 §3 01 的通过条件：官方 registry 供应链完整、离线闭包可重装、内置仓库 `src-tauri/runtime-pi` 输入升级到 Pi 1.11.0 与 `pi-subagents 0.91.0` 的完整依赖闭包能在隔离临时目录加载、真实同步/异步单 child 均跑通、detached runner 的启动/归属/产物/父进程先退出行为/安全清理均已实测。**不是因为依赖用户个人安装、运行时联网安装、必须常驻父进程或无法安全清理而 BLOCKED。**
- **未决风险（进入 02–04 前必须显式处理）：**
  1. 父 RPC 进程在 child 完成前退出后，上游结果 watcher 随 session 销毁：不投递通知、不触发 `triggerTurn`，结果文件留在 `async-subagent-results/<runId>.json`，`process-terminal.json` 停在 `pending`。因此 **04 必须由宿主读取权威产物并只唤醒一次**，不能依赖父 Pi 常驻。
  2. 后台 runner 默认 **`launchResolvedExtensions.disableAmbientExtensions=false`**（前景为 `true`）：不启用 capability ceiling/`denyExtensions` 时，后台 child 会加载 ambient extensions；02/03 必须默认拒绝。
  3. `disabledFeatures:["missions"]` 只移除 `subagent_mission` 工具/字段，**单次运行仍自动创建 mission 产物**（`agent/missions/...`、run 目录 `mission.json`、结果 `missionId/missionPath`）；02/03 需要真正关闭自动 mission 或明确接受隔离位置。
  4. `autoResume` 文档默认 `true`，代码判断 `config.autoResume !== false`；`false` 可加载生效。**非布尔值不会 fail-closed**：只打印 `Failed to load subagent config ... config.autoResume must be a boolean` 警告并回退默认 `{}`（有效为 true），因为 `autoResume` 不在 `FAIL_CLOSED_CONFIG_KEYS`。`autoResume` 的“重开会话自动续跑”行为实测 **NOT_RUN**，留给 04。
  5. 仅按 `status.json` 的 `pid` 杀进程不安全（PID 复用/竞态）；本次用“命令 token + 启动时间 + 进程表实时匹配”验证后才发 SIGTERM。被硬终止的 runner 留下 `status.json state=running` 与 `processTerminal state=unknown(reason=writer-close-unverified)`，宿主重启必须标记中断而不是自动 resume。
  6. async 完成通知有约 1.5–2 秒批处理延迟（fixture 与 magpie 均观察到）；`resolvedModel` 对真实 magpie 回报的是所选模型 id（`magpie/auto/deepseek-v4.1-flash`），而原始 magpie HTTP 响应 `model` 字段是 `group/auto-deepseek-v4-1-flash`；05 不能把 `resolvedModel` 当成独立的服务端模型身份证明。
- **符合更新后的红线要求：** 所有探测执行都使用从官方 npm tarball + 官方 Node 24.16.0 归档 + 仓库 `src-tauri/runtime-pi` 输入在临时目录重建的 Pi 1.11.0，**没有用 `/Applications/Anvil.app` 作为探测环境**，**没有使用 PATH 上的外部 `pi`/nvm**，**没有读取或修改 `~/.pi` 的配置/凭据/会话内容**，**没有全局 npm 安装、没有写共享 shell 环境/用户目录**。供应链与探测使用的全部文件都在 临时运行目录 `<run>`（已清理）与隔离 artifact 目录 `/Volumes/work/anvil-wt/artifacts/pi-subagent-01/` 内；未修改任何外部安装/运行中的 Anvil 进程。未提交凭据、模型输出、thinking、任务正文或原始会话；临时场景目录与原始模型文本随后删除。

## 1 · 供应链冻结（官方 registry，升级目标 1.11.0 + 0.91.0）

完整可复现 lockfile 与逐包 hash manifest（含每个包的 tarball URL、`dist.integrity`、缓存 tarball SHA-256、license）保存在 artifact 目录 `/Volumes/work/anvil-wt/artifacts/pi-subagent-01/supply/`，同时把主清单复制入 `docs/evidence/pi-subagent-01/supply/`：

| 组件 | 版本/许可/引擎 | 官方 tarball URL | registry integrity (sha512) | 实测 tarball SHA-256 | 闭包 |
|---|---|---|---|---|---|
| Node 运行时归档 | `24.16.0`（SHA 与 `tools/devtools/src/bundle_pi.rs` 固定值一致） | `https://nodejs.org/dist/v24.16.0/node-v24.16.0-darwin-arm64.tar.gz` | `—` | `39189dab4eeb15706c424af0ac08a3044c9e48f7db12a7d77f6b7aafc7dd5df6` | `runtime/node/bin/node` |
| `@earendil-works/pi-coding-agent` | `1.11.0` · MIT · `node >=22.19.0` | `https://registry.npmjs.org/@earendil-works/pi-coding-agent/-/pi-coding-agent-1.11.0.tgz` | `sha512-fbrXgetaUwe5gn6rU4KUe5kzqZOzuupjmerbTNCa+0KPtkdJpVUkQEMC1WF93T1zT6qC+oOk961uUFKv24WbPA==` | `a8d6a684af4c6744dafc12a72a58e85aa188534f54dee4db03a277e3a9e2638e` | 121 包；26,911,660 字节（tarball 合计）；license：MIT 59 / Apache-2.0 38 / BSD-3-Clause 13 / ISC 6 / BlueOak-1.0.0 4 / 0BSD 1；0 缺失 hash |
| `pi-subagents` | `0.91.0` · MIT · 无 `engines`；peer：`@earendil-works/pi-coding-agent:*`、`pi-ai >=1.2.0`、`pi-tui:*`、`pi-agent-core:*`、`typebox:*`（全部 optional meta） | `https://registry.npmjs.org/pi-subagents/-/pi-subagents-0.91.0.tgz` | `sha512-dLDCSAYWqO9kRz92hA1JFnj7cBA32PDg0Q9TrHSkrx7h/qT3aceG0bNQIMWm6oBSd8Ao7x/Oz1VKyBOzraw9wg==` | `39b040b6ddcf3eb1ac12ac7658cf693bc75925f9bdae565c399e730504d4cffa` | 7 包（含扩展自身；运行时依赖目录 6 个：`yaml 2.8.3`、`jiti 2.7.0`、`acorn 8.18.0`、`undici 8.12.4`、`@js-temporal/polyfill 0.5.1`、`jsbi 4.3.2`）；4,823,100 字节；license：MIT 4 / ISC 2 / Apache-2.0 1；0 缺失 hash |
| 对比 `pi-subagents 0.90.0` | MIT | `https://registry.npmjs.org/pi-subagents/-/pi-subagents-0.90.0.tgz` | `sha512-C8fc4uXluFCiE9GhTlepSeYPOCZ44v4DfUMa8KTy7DS/6YKGay+ap96d7BzenlkUlM17dnlLUtbB5DlDJOMJ5Q==` | `99ffc533c211ed9425b0b6941e7500615cae77109e68551b8de833de39a3460a` | 运行时依赖版本与 0.91.0 完全相同；差异只在扩展自身（工具面/配置） |
| 基线 `@earendil-works/pi-coding-agent 1.8.0` | MIT · `node >=22.19.0` | `https://registry.npmjs.org/@earendil-works/pi-coding-agent/-/pi-coding-agent-1.8.0.tgz` | `sha512-0ZsEDc+/Gl/ag6TNpPGecIWfC0DGsaVJonAT/8erGfBbSBwd8y/MQHZ+27uKT6SdWRsNjORQgcOz+dBILLep5g==` | `32b0ba6dc151a4ca3ef46384e7a62835df5a785f74f81ba0cf11d7be2a5db6bc` | 官方 registry 重解析 121 包；见下注 |

- Lockfile / manifest 哈希（已复制入 `docs/evidence/pi-subagent-01/supply/`）：
  - Pi 1.11.0 `package-lock.json` SHA-256 `35f9988de2b0739de22362d1835a1479590e8735237b67d07ada147d5356ce7b`；`hash-manifest.json` `cfe13ef167747a4bdd561cfd57d43cae357879bd1f1e76c1862d9e8f4d2b3249`。
  - pi-subagents 0.91.0 `package-lock.json` SHA-256 `551d9fd6b0eecbd62bfc840deda37d58dea6b067861076394a218397728184ad`；`hash-manifest.json` `758c076bb377535892578a8d8a50a6260757dde4f2951aea29b927d9b4ac709c`。
  - Pi 1.8.0 官方 `package-lock.json` SHA-256 `a385404ee5a41d01054103e9afb1bf83ff96bb64ec6fcf0c3e4d59e49d620324`；官方 hash-manifest 在 artifact 目录 `observed/pi-1.8.0.hash-manifest.json`（SHA-256 `715205218a938ead337f0951e19ce6c8bc27adc8892e612789da18da7b81672a`）。
- **registry 差异（需在 02 处理）**：仓库 `src-tauri/runtime-pi/package-lock.json` 当前解析为 `registry.npmmirror.com` 114 包 + `registry.npmjs.org` 16 包 = 130 包（Pi 1.8.0，不同时间解析的传递范围）；本次供应链冻结全部使用 `https://registry.npmjs.org`，重解析为 121 包（1.8.0 与 1.11.0 官方 lock 都是 121）。升级时须在 02 生成并评审新的官方 registry lockfile，不能沿用当前 npmmirror 锁文件。
- **离线可复现**：在全新临时目录使用隔离 npm cache/userconfig 运行 `npm ci --offline --ignore-scripts`：Pi 1.11.0 121 包 exit 0；pi-subagents 0.91.0 7 包（`--legacy-peer-deps`）exit 0；Pi 1.8.0 121 包 exit 0。未做全局安装，未写用户 npm cache（`HOME`/`npm_config_cache`/`npm_config_userconfig` 都指向 artifact 隔离目录）。
- **peer 解析**：pi-subagents 运行时的 5 个 peer（`@earendil-works/pi-coding-agent 1.11.0`、`pi-agent-core 1.11.0`、`pi-ai 1.11.0`、`pi-tui 1.11.0`、`typebox 1.3.27`）均由本次 staged Pi 1.11.0 自己的 `node_modules` 提供；pi-subagents 的 5 个 runtime deps 由扩展目录内 `node_modules` 解析（扩展内 `yaml 2.8.3` 与 Pi 自带 `yaml 2.9.0` 不同，必须随扩展打包）。runner 进程通过 `PI_SUBAGENTS_PI_CODING_AGENT_PACKAGE_ROOT` 指向 staged Pi 包根、`JITI_ALIAS`/`runner-peer-preload.mjs` 映射 host peers；实测进程命令无 `/Applications`、无用户目录、无外部 Pi 路径。
- 验证命令与退出码（全部 exit 0，除 `run-load-cases` 内部预期失败用例外）：`curl` 下载 registry 元数据/tarball → `shasum`/`openssl` 校验 SHA-256 与 sha512 integrity；`npm install --package-lock-only`、`npm ci --ignore-scripts`（隔离 cache）；`npm ci --offline`；hash manifest 生成（121/7 包全部从隔离 cache 计算 SHA-256，0 缺失）；Node 归档 `sha256sum -c` 与固定值一致。npm 版本 11.13.0（bundled Node 24.16.0），lockfileVersion 3。

## 2 · 隔离加载与版本/接口证据（临时 agent dir、`--mode rpc --no-session`）

所有 Pi 探测均启动 staged 临时副本（`<run>/runtime/node/bin/node` + `<run>/runtime/pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js`，Node v24.16.0、Pi 1.11.0、pi-subagents 0.91.0），`HOME`、`PI_CODING_AGENT_DIR`、`TMPDIR` 全在临时场景目录，清空所有继承的 `PI_*`/`ANVIL_*` 环境，未带 `--extension` 外部路径/用户配置。`get_state`/`get_commands` 结果：

- **仅拷贝扩展目录（无 `node_modules`）**：Pi exit **1**，启动失败；stderr 精确匹配 `Failed to load extension ".../extensions/pi-subagents/bundle/index.js": Failed to load extension: Cannot find module 'yaml'`（`run-load-smoke.mjs` copy-only case）。
- **完整依赖闭包（复制 0.91.0 包 + 6 个 runtime deps 到 `<agent>/extensions/pi-subagents/node_modules`）**：Pi exit **0**；`get_state` `success:true`（字段形状见 `fixtures/load-smoke.json`；`thinkingLevel:off`、`messageCount:0`、`modelPresent:true`、`sessionFilePresent:false`）；`get_commands` `success:true`，共 **21** 条（Pi 内置 `llama`、`mcp` + pi-subagents 的 19 条扩展命令：`prompt-workflow`、`run`、`subagent-cost`、`subagents`、`subagents-check-profile`、`subagents-detach`、`subagents-doctor`、`subagents-fleet`、`subagents-generate-profiles`、`subagents-guide`、`subagents-inspect-rpc`、`subagents-load-profile`、`subagents-models`、`subagents-profiles`、`subagents-refine`、`subagents-refresh-provider-models`、`subagents-steer`、`subagents-stop`、`subagents-watchdog`）；发出 `extension_ui_request` `setWidget`，widgetKey `subagent-async`。
- **重复工具注册实测**：同一 agent dir 同时加载 Pi 1.11.0 自带 `examples/extensions/subagent`（legacy）与 pi-subagents 0.91.0 → Pi 启动 exit **1**，`Error: Failed to load extension ".../pi-subagents/bundle/index.js": Tool "subagent" conflicts with <...>/legacy-subagent/index.ts`。原因：0.91.0 始终声明 `subagent` 等 9 个核心工具（无 loader）；legacy 示例也注册 `subagent`。**02 必须保证同一会话只有一个 `subagent` 注册。**
- **0.91.0 配置观察（`run-load-cases.mjs`，`load-smoke.json`/`config-validation.json`）**：
  - `toolActivation`、`toolDescriptionMode`、`waitTool` 在 0.91.0 **已移除**；设置仍会 fail-closed：Pi exit 1，错误明确 `config.toolActivation was removed: the core subagent tools are always declared and the rare ones load through tool search. Delete the key.`（docs configuration.md 也列出三项移除）。
  - 非法 `disabledFeatures:["not-a-real-feature"]` → Pi exit 1，错误列出 16 个合法 feature：`agent-management, watchdog, panes, missions, lane-management, spawn-budget-grants, preflight, lane-metadata, gates, usage-budgets, tool-budgets, control-overrides, extension-bindings, external-machines, session-sharing, workflow-scripts`。
  - `autoResume:false` → exit 0 正常加载。`autoResume:"no"` → exit 0 但 stderr 打印 `Failed to load subagent config ... config.autoResume must be a boolean` 后按默认回退（`autoResume` 不在 `FAIL_CLOSED_CONFIG_KEYS`；不会 fail-closed）。
  - `autoResume` 文档默认 `true`（仅会话重开/`/reload` 时对 24 小时内被中断的 top-level async workflow 自动续跑，需 `ctx.hasUI`；`pi -p` 不等待/不续跑）；代码为 `config.autoResume !== false`。**行为级 autoResume 重开测试在 01 记 NOT_RUN，留给 04 做真实进程验证。**
- **工具面（`run-surface.mjs`）**：
  - 默认配置（无 config 文件）：父请求声明工具 15 个：`read,bash,edit,write,subagent,subagent_agents,subagent_status,subagent_steer,subagent_resume,subagent_stop,subagent_wait,subagent_reply,subagent_workflow,contact_supervisor,tool_search`；`subagent` schema 顶层 12 字段：`agent,async,context,cwd,label,model,options,output,task,tasks,timeoutMs,worktree`（`required` 未声明，数量 null；`descriptionLength`=121）；子会话工具 7 个 `read,grep,find,ls,bash,write,contact_supervisor`。
  - 硬化配置（`autoResume:false` + 全部 16 个 `disabledFeatures`）：父工具移除 `subagent_workflow`（14 个），`subagent` schema 仍为相同 12 字段；扩展命令集合不变（仍 21 条）。**注意 `disabledFeatures` 在 0.91.0 移除的是工具/字段，而不是 0.90 的 schema 参数**；且 `missions` 关闭不会阻止自动 mission 创建（见 §4）。
  - 默认 `async` 行为：省略 `async` 的 `subagent` 调用返回 async receipt（`details.asyncDir/asyncId` 存在，工具在约 1.56s 返回），runner 启动并后台完成；**默认异步会改变旧同步阻塞语义，必须显式传 `async:false` 或显式配置策略。**
  - `get_state`/`get_commands`/工具 schema 形状与版本信息见 `fixtures/tool-surface.json`。

## 3 · Pi 1.8.0 → 1.11.0 接口兼容性发现（Anvil 适配/安装器影响）

使用官方 registry 的 1.8.0 与 1.11.0 tarball/闭包在临时目录对比（`fixtures/version-compat.json`，汇总在 `observed.json.versionCompare`）：

- 两个版本均 `MIT`、`node >=22.19.0`，在 Node 24.16.0 上 `cli --version` 分别为 `1.8.0`/`1.11.0`，RPC `get_state` 字段形状完全一致；空 agent dir 的基础 `get_commands` 都是 2 条（`llama`、`mcp`，Pi 内置）。
- **包布局/路径**：顶层文件集相同；文件数 1345 → 1363；`dist` 有 756 项变化；`examples/extensions/subagent` 整个目录**逐文件一致**（`index.ts` 两版 SHA-256 均为 `530aeb84f0d5de60716c50b267bbe53a3b28824fab9534964f339b19b74ecfa0`，`agents.ts` 均为 `cc85ecd33b89aa575bea3d2a9a9da7654a6305da4de02e5041aa5342a1de29b4`）；`schemas/` 文件名集合相同但 `models.schema.json`、`settings.schema.json` 内容变化；`docs/` 12 个文件变化，其中 `rpc-commands.md`、`json.md` 完全一致（SHA-256 分别 `a9b930a9...`、`f1031918...`）。
- **Anvil 现有安装器/适配器依赖路径在 1.11.0 仍全部存在**：`@earendil-works/pi-coding-agent/dist/bundle/cli.js`、`dist/bundle/rpc-entry.js`、`@earendil-works/pi-ai/dist/providers/all.js`、`@earendil-works/pi-mcp/dist/index.js`、`examples/extensions/subagent/index.ts`、`typebox/build/index.mjs`；manifest 路径无需改动即可定位。`pi-coding-agent` 依赖中 `minimatch` 11.0.9 → 11.0.13，全部 `@earendil-works/*` 1.8.0 → 1.11.0，其余同版本。
- **nested 包接口**：`pi-ai`、`pi-agent-core`、`pi-mcp`、`pi-schema`、`pi-telemetry`、`pi-tui` 的 `exports` 映射一致；`pi-codemode` 新增 `./names`、`./discovery` 导出（向后兼容新增）。`pi-ai` 仍提供 `dist/providers/all.js`。
- **文档/API 变化（供 04/05 适配器评审）**：`extensions.md` 新增 `pi.getAllTools()` 返回 `outputSchema`、`pi.registerPendingNamespace(namespace, ready)` / `pi.getPendingNamespaces()`、`ToolDefinition.directCallError(name, loadout)`；删除了“内置工具会剥掉前导 `@`”的说明（1.11 文件工具按原路径优先再尝试常见拼写变体）；Pi CHANGELOG 在 1.8→1.11 的 Breaking Changes 中明确 `codemode` 的 `reachesTools` 不再返回工具（改为 pending namespace）；新增 `ModelRuntime.dispose()`、`models.json` 的 decision/image model 类型等。
- **pi-subagents 0.90.0 → 0.91.0 差异（重要，需在 02–06 采纳）**：运行时依赖闭包版本完全相同；工具面从 0.90 的单 `subagent`（+ loader/`subagents_enable`、actions/options）变为 **9 个核心工具**（`subagent`、`subagent_agents`、`subagent_status`、`subagent_steer`、`subagent_resume`、`subagent_stop`、`subagent_wait`、`subagent_reply`、`subagent_workflow`）+ `contact_supervisor` + `tool_search`；rare 工具经 tool search 加载；`toolActivation`/`toolDescriptionMode`/`waitTool` 移除；`disabledFeatures` 改为“不注册该 feature 的工具/拒绝字段”；`subagent` 旧 `action/workflow/args` 形状被明确拒绝；新增 `docs/delegation-recipe.md`、`subagent_auto-resume` 等。**05 适配器必须按 0.91.0 的九工具与 `subagent-notify` 新形状归一化，不能沿用 0.90 的单一 `subagent`/`details.results.exitCode` 假设。**

## 4 · 真实同步 / 异步单 child 与进程生命周期实测

> 说明：`fixture` 使用 loopback 确定性 OpenAI-compatible SSE 服务（非真实模型，仅用于可重复进程/事件/生命周期取证）；`real` 使用本机 `http://127.0.0.1:3425/v1` 的 magpie（模型 `auto/deepseek-v4.1-flash`，临时 `models.json` 字面 dummy key，无用户凭据）。所有运行的真实模型/思考/时限/来源字段单独记录，未保存任何模型文本、任务正文、thinking 或完整会话。

### 4.1 前景同步单 child（`async:false`）

- fixture（`run-sync.mjs`）：Pi exit 0，总耗时约 2.4s；`subagent` 工具 `tool_execution_end` 非错误；`details` 形状 `{mode:"single", context:"fresh", runId, timeoutMs, results[], mission/missionId/missionPath, artifacts, runFanoutBudget, totalChildUsage, totalCost}`；`results[0]` 含 `agent, exitCode:0, model, thinking, artifactPaths{inputPath,jsonlPath,metadataPath,outputPath,transcriptPath}, sessionFile, usage, acceptance, outputMode, outputState, ...`（完整键见 `fixtures/foreground-tool-details.json`）。前景 child 在父 Pi 进程内执行，**未观察到独立 runner 进程**；父进程收到后续模型响应并 `agent_settled`，exit 0，无残留。
- real magpie（`run-real.mjs REAL_MODE=sync`）：父模型在 11.98s 调 `subagent` 工具，参数 keys `agent,async,label,task,timeoutMs`、`agent:"scout"`、`async:false`；child 20.1s 完成，`isError:false`，`exitCode:0`，`model:"magpie/auto/deepseek-v4.1-flash:low"`、`thinking:"low"`（scout 默认 low；请求未指定 thinking）；元数据：`model: magpie/auto/deepseek-v4.1-flash:low`、`exitCode:0`、`durationMs:20104`、`usage.input:3275, output:843, cacheRead:2560, turns:2`、`acceptance.status:"attested"`、`launchResolvedExtensions.disableAmbientExtensions:true`。父首轮 `agent_settled` 在 47.8s，Pi exit 0。**真实模型/思考/时限**：provider `magpie`、模型 `auto/deepseek-v4.1-flash`、有效 thinking `low`（请求默认，非服务端推理量测量）；`timeoutMs:90000`。**真实同步结果 item 没有 `resolvedModel` 字段**（仅 `model` 字符串与 thinking）；该注意点已记录给 05。

### 4.2 前景 async 单 child，父存活（`async:true`，fixture）

`run-async-live.mjs`（fixture child 延迟 3s），实测：

- 时间线（相对 prompt 前）：promptResponse 1050ms，首次 `agent_settled` 1623ms（async receipt 已返回、父空闲），async 目录出现 1652ms，child 请求完成约 4.1s，runner 进程退出 5061ms，`subagent-notify` 在 **6823ms** 到达，第二次 `agent_settled` 6824ms，父 exit 0；`parentExitMs` 8129ms。
- 进程归属：runner pid `39877`，ppid `39863`（=父 Pi pid），pgid `39877`（detached 新会话组），lstart `Sat Dec 26 00:00:05 2026`，命令（脱敏）：`<run>/runtime/node/bin/node --import file://<run>/.../runner-peer-preload.mjs <run>/.../src/runs/background/subagent-runner-bootstrap.js <run>/.../tmp/pi-subagents-uid-501/async-cfg-<runId>.json`。`status.json` 中 `pid` 与实测 runner pid 一致。**无独立子 `pi` 进程**：child session 在 runner 进程内运行。
- 权威产物位置（相对 `<TMPDIR>/pi-subagents-uid-<uid>/`）：`async-subagent-runs/<runId>/{status.json,events.jsonl,output-0.log,subagent-log-<runId>.md,mission.json,process-terminal.json,process-terminal-candidate.json,run-fanout-budget.json,runner.stdout.log,runner.stderr.log,control/{steer,stop}-*}`；结果：`async-subagent-results/<runId>.json`（通知投递前存在，投递后删除）、`completion-replay/<runId>.json`、`output-archives/<runId>.json`、`result-index/{runs,sessions,tool-calls}`；child 会话在 `<TMPDIR>/pi-subagent-session-<random>/<runId>/run-0/session.jsonl`；前景/异步共享 `<TMPDIR>/pi-subagents-uid-<uid>/artifacts/`；`<PI_CODING_AGENT_DIR>/missions/...` 出现自动 mission 文件。
- `status.json` 结束态：`state:"complete"`、`mode:"single"`、`lifecycleArtifactVersion:3`、`turnCount:1`、`steps[0].exitCode:0`、`steps[0].model:"fixture/deterministic-1"`、`steps[0].thinking:"off"`、`steps[0].resolvedModel:{provider:"fixture",model:"deterministic-1"}`、`processTerminal:{state:"observed", observedAt:..., instances:[{kind:"runner", exitCode:0, signal:null}]}`；记录 keys 见 `fixtures/field-shapes.json`。
- `events.jsonl`（17 行）：包装事件 `subagent.run.started`、`subagent.step.started`、`subagent.step.completed`、`subagent.run.completed`、`subagent.run.process_terminal`；子 Pi 事件带 `subagentRunId/subagentAgent/subagentStepIndex/subagentSource:"child"` 包装（`agent_start`、`turn_start`、`message_start/message_end`、`turn_end`、`agent_end`、`agent_settled`、`session_info_changed`）；`message_update` 被丢弃。
- 完成通知：RPC 记录 `message_start`（及 `message_end`）`message.role:"custom"`、`customType:"subagent-notify"`、`details.runs:[{agent:"scout", status:"completed", runId, asyncDir, durationMs:3106, sessionLabel, sessionValue}]`（`files` 见 `fixtures/subagent-notify-message.json`）；随后父进程自动开启新 turn（新模型请求 seq4 + 第二次 `agent_settled`），证明 `triggerTurn` 在父存活时生效。通知在 child 完成后约 1.5–2s 送达（成功 completion batching 延迟），runner 在此前已退出且 process-terminal 已 observed。
- 清理：父 exit 0 后轮询进程表 0 个本场景进程残留。

### 4.3 父 RPC 进程先退出、child 后完成（fixture 与 real magpie 均测）

- fixture（`run-async-exit.mjs`，child delay 4s）：父 pid 40202，runner pid 40215。timing：promptResponse 1029ms，首次 settle 1614ms，stdin close 开始 1642ms；**父在仅关闭 stdin（正常有序关闭）后 1694ms 即 exit 0**（没有等待 child）；runner 从 ppid 40202 **重挂到 ppid 1**，继续运行并在 **6105ms** 将 `status.json` 写为 `state:"complete"`、`exitCode:0`、`resolvedModel:{provider:"fixture",model:"deterministic-1"}`，runner 于 6160ms 退出。此后 `process-terminal.json` 仍为 **`{state:"pending"}`**（无父进程观察 close，未产生 observed proof）；`async-subagent-results/<runId>.json` **保留**（未消费，notify 未发生）；`completion-replay`/`output-archives` 不存在；父退出后记录中只有 `extension_ui_request`（无 `subagent-notify`/无新 turn）；events 有 `subagent.run.completed` 但**没有 `subagent.run.process_terminal`**。结论：**上游结果 watcher 随 session shutdown 销毁；父进程先退出时原生通知与 `triggerTurn` 丢失，但 detached runner 仍可靠完成并写权威结果/状态。**
- real magpie（`run-real-exit.mjs`）：父 pid 44660，runner pid 44679；timing promptResponse 1040ms、首次 settle 8127ms、stdin close 8177ms、父 exit 8229ms（exit 0）、child terminal 15912ms、runner exit 15961ms；父退出早于 child 完成；runner ppid 从 44660 变 1；status 完成 `exitCode:0`、`model:"magpie/auto/deepseek-v4.1-flash"`、`resolvedModel:{provider:"magpie",model:"auto/deepseek-v4.1-flash"}`、`processTerminal:{state:"pending"}`；结果文件保留、无 replay、无新 turn/通知；0 残留。**真实模型下同样复现父退出丢唤醒，04 必须由宿主 watcher 读取结果与 status 并做一次性 wake。**

### 4.4 仅终止自己创建的 runner、PID 复用防护与清理（`run-async-stop.mjs`）

- 启动长时 async child（fixture 60s delay），父存活；runner pid `40376`、ppid `40341`（父）、pgid `40376`、lstart `Sat Dec 26 00:02:05 2026`；命令 token 含本场景 `<run>` 目录与 `subagent-runner-bootstrap.js` + `runner-peer-preload.mjs`；`status.json.pid` 与实测 pid 一致。
- 安全终止函数只接受同时满足“进程表当前 pid 的 `lstart` 与快照一致 + 命令含本场景唯一 token + 并非父进程”的记录：错 start-time 返回 `start-time-mismatch` 拒绝；外来 token 返回 `command-token-mismatch` 拒绝；父进程返回 `command-token-mismatch` 拒绝；**未对任何未验证 pid 发信号**。通过验证后才向 runner 发 SIGTERM；runner 在 161ms 内退出；父仍存活；随后父 exit 0；轮询/末尾进程表 **剩余 0 个本探针进程**。
- **SIGTERM 后遗留状态（04 必须处理）**：runner 未完成收尾，`status.json` 仍为 `state:"running"` 且保留原 `pid`；`process-terminal.json` 变为 `state:"unknown", reason:"writer-close-unverified"`（父进程观察到了 close 但 writer 终态未确认）。说明：不能把 `status.json` 的 pid 当作可跨重启信任的清理依据（PID 可能被系统复用；本次用启动时间+命令 token 实时校验规避），重启时旧 running 绑定必须标中断/待用户决定，不能自动 resume 或盲目 kill。

### 4.5 含空格路径（macOS）与平台限制

- `run-path-spaces.mjs`：staged runtime、node、Pi CLI、extension、agent dir、workspace、TMPDIR 全部含空格（`<run>/runtime with spaces/...`、`<run>/workspace with spaces`、`<run>/scenarios/path with spaces/agent with spaces`、`tmp dir with spaces`）。结果：async 单 child 正常启动、child 完成、通知到达、Pi exit 0，耗时 8031ms，0 残留。runner 命令中 `--import file://...runner-peer-preload.mjs` 对空格做了 `%20` 编码，bootstrap/cfg 参数以 argv 数组原样传递空格，说明当前 macOS Node 24.16.0 + Pi 1.11.0 + pi-subagents 0.91.0 的 argument-array 路径可处理空格；**Windows 10 22H2/19045 与 Linux 均 NOT_RUN**（Windows 的 runner host recognition、PATH/`node.exe`/Job Object、盘符与路径引号、macOS 以外行为未验证，不能据此宣称跨平台通过；09 前 native 开关保持默认关闭）。

### 4.6 自动 mission / ambient extensions / 完成通知等风险实测

- 前景 `launchResolvedExtensions.disableAmbientExtensions:true`；后台 async 为 **false**。本次临时 agent dir 只有本扩展，因此未实际观察到第三方 ambient extension 被带入；但该标志明确表明默认后台会加载 ambient；03 必须默认 denyExtensions/capability ceiling。
- 即使配置 `disabledFeatures` 含 `missions`，单次运行仍写 `<PI_CODING_AGENT_DIR>/missions/...`、run 目录 `mission.json`，前景结果 details 带 `mission/missionId/missionPath`；async 元数据出现自动 `acceptance`（默认 `attested` 推断，缺结构化报告时 `acceptance.status:"rejected"/"Structured acceptance report not found."` 但 run 仍 `state:"complete"`、`exitCode:0`、通知 `status:"completed"`）。02/03 需决定并测试是否真正关闭自动 mission/acceptance。
- 自动 thinking：scout 角色默认 `thinking:low`；real 请求未指定 thinking 时有效级别为 `low`，`launchModel` 为 `magpie/auto/deepseek-v4.1-flash:low`，`model` 为 `magpie/auto/deepseek-v4.1-flash`（05 需分开保存 requested/effective/resolved 来源）。

## 5 · 各要求判定

| 要求 | 状态 | 证据 |
|---|---|---|
| 官方 npm 包 + Pi 1.11.0 / pi-subagents 0.91.0 完整闭包、license、integrities、sha256、lockfile、离线 npm tree、hash manifest | **PASS** | `supply/summary.json` + lock/manifest 文件；0 缺失；离线 `npm ci` exit 0；artifact 目录 `/Volumes/work/anvil-wt/artifacts/pi-subagent-01/supply/` |
| 仅拷贝扩展目录必须失败、完整闭包成功；版本/schema/注册命令/重复注册 | **PASS** | copy-only Pi exit 1 `Cannot find module 'yaml'`；full Pi exit 0、21 命令、`setWidget subagent-async`；重复加载 exit 1 `Tool "subagent" conflicts`；`fixtures/load-smoke.json`、`fixtures/tool-surface.json` |
| Pi 1.8.0 → 1.11.0 接口兼容记录（包布局/路径/示例/API/依赖/文档） | **PASS** | `fixtures/version-compat.json`；examples/subagent 两版逐文件一致；manifest 依赖路径全在；get_state/get_commands 形状一致；756 项 dist 变化、schemas 2 文件变化、12 docs 变化、codemode 新增导出 |
| 隔离真实同步单 child（magpie，临时 agent dir、无用户配置） | **PASS** | `run-real.mjs sync`：父工具调用参数正确；child exitCode 0；model `magpie/auto/deepseek-v4.1-flash:low`、thinking low、duration 20104ms、usage 3275/843、Pi exit 0 |
| 隔离真实异步单 child（magpie）与通知/二次 turn | **PASS**（含 caveat） | `run-real.mjs async`：runner 启动、child complete、notify 到达、二次 settle、Pi exit 0；`resolvedModel` 与上游 raw model id 差异/acceptance 见 §4.6 并已记录 |
| detached runner 真正启动、进程归属、权威产物位置 | **PASS** | §4.2/§4.3：pid/ppid/pgid/lstart/命令行 token；`status.json.pid` 匹配；runner 独立 pgid、父退出后 ppid→1；artifact 树清单 |
| 父 RPC 先退出后 child 收尾行为、watcher/通知/triggerTurn 时序 | **PASS** | fixture 与 real 两组：父 1.69s/8.23s 退出早于 child 6.1s/15.9s 完成；结果文件保留、无 replay、proof pending、无通知/无新 turn；runner 仍完成退出 |
| 仅终止自己创建的进程、PID 复用风险与零孤儿 | **PASS** | `run-async-stop.mjs`：身份校验拒绝错 lstart/外来 token/父进程；SIGTERM 后 161ms 退出；状态残留 running+unknown proof 已记录；所有场景及最终扫描 0 残留 |
| 含空格路径（bundled path + 临时路径） | **PASS（仅 macOS arm64）**；Windows/Linux **NOT_RUN** | `run-path-spaces.mjs` exit 0、async 完成、0 残留；Windows/Linux 未测 |
| `autoResume` 默认/覆盖观察与危险 feature 配置键（文档/代码/配置加载） | **PASS（配置层）；行为级重开测试 NOT_RUN** | docs configuration.md：默认 true、24h/有 UI 才自动续跑；代码 `config.autoResume !== false`；false 加载成功；非布尔告警后回退默认（不 fail-closed）；`disabledFeatures` 16 项校验与移除键 fail-closed；行为实测留给 04 |
| 脱敏夹具（字段名/类型/状态形状、合成 ID、无正文/thinking/凭据/个人路径）与中文决策记录 | **PASS** | `fixtures/` 20 个夹具文件 + README（共 21）+ `observed.json`；扫描无 `/Users`/`/Applications`/`winterchen`/`~/.pi`/模型正文标记；`fixtures/README.md` |
| 仅 docs/evidence/scripts/fixtures 提交、不改生产代码、不碰用户 Pi/Anvil.app、不合并/推送/tag | **PASS** | 本提交文件清单；`git diff --stat 1995baf..HEAD` 仅 `docs/evidence/pi-subagent-01/**` 与 `scripts/pi-subagent-01/**`；无生产代码变化 |

## 6 · 复现与证据位置

- **外部 artifact 目录（不进 git）**：`/Volumes/work/anvil-wt/artifacts/pi-subagent-01/`
  - `downloads/`：官方 tarball；`registry/`：npm 元数据；`runtime/node/`：官方 Node 24.16.0；`node-dist/`：Node 归档；
  - `supply/{pi-1.11.0,pi-subagents-0.91.0,pi-1.8.0}/`：`package.json`、`package-lock.json`、`node_modules`、`hash-manifest.json`；`supply/offline-check-*` 离线重装验证树；
  - `observed/`：本次所有脱敏摘要 JSON（含完整 `observed` 摘要与 Pi 1.8.0 manifest）。
- **仓库内证据/脚本**：
  - `docs/evidence/pi-subagent-01/decision.md`（本文件）、`observed.json`（本次实测紧凑证据）、`fixtures/`（脱敏夹具）、`supply/`（主 lockfile/hash manifest/summary）；
  - `scripts/pi-subagent-01/`：可复现探针脚本与 README（14 个 `.mjs` + README）。
- **关键命令与退出码（本次实际执行）**：
  - 供应链下载/校验、`npm install --package-lock-only`、`npm ci --ignore-scripts`、离线 `npm ci --offline`：全部 exit 0（hash 全匹配，0 缺失）。
  - `node scripts/pi-subagent-01/run-load-smoke.mjs` exit 0；内部 copy-only Pi exit 1（Cannot find module yaml）、full-closure Pi exit 0（get_state/get_commands ok）。
  - `run-load-cases.mjs` exit 0；内部 legacy-only 0、duplicate-both 1、removed-toolActivation 1、invalid-disabledFeatures 1、autoResume-false 0、autoResume-nonboolean 0（警告）、default 0。
  - `run-sync.mjs` 0；`run-async-live.mjs` 0（Pi exit 0）；`run-async-exit.mjs` 0（父 exit 0、子完成）；`run-async-stop.mjs` 0（父 exit 0、runner 已清理）；`run-path-spaces.mjs` 0；`run-surface.mjs` 0；`run-version-compare.mjs` 0；`run-real.mjs sync` 0；`run-real.mjs async` 0；`run-real-exit.mjs` 0。
  - 最终 `ps` 扫描 `<run>` 相关进程：0。
- **原始/临时清理**：临时运行目录 `<run>` 下含模型内容的临时场景目录与 magpie 原始响应文件在记录完脱敏摘要后已全部删除；未提交原始 stdout/stderr transcript 或会话文件；artifact 目录只保留官方 tarball/闭包与脱敏 `observed/` 摘要。

## 7 · 下一步（不越权）

1. **PI-SUBAGENT-02**：将 Pi 1.11.0 与 pi-subagents 0.91.0 及完整官方闭包（用本记录锁文件/哈希清单）纳入 Tauri 内置资源评审；用官方 `registry.npmjs.org` 重新生成并评审 `src-tauri/runtime-pi/package-lock.json`（当前 npmmirror 130 包差异）；加默认关闭、可回退开关与“只注册一个 `subagent`”启动断言；配置 fail-closed 处理 `autoResume`（非布尔不可回退为 true）、mission 自动创建与危险 feature 默认关闭；不要把 `toolActivation` 等 0.91 已移除键写入配置。
2. **PI-SUBAGENT-03**：默认 `denyExtensions`/capability ceiling/工具角色交集，禁止 ambient extensions 进入后台 child；清除 `ANVIL_WORKER_DIR` 等宿主通道；明确隔离 artifact/temp 根（当前默认写 `<TMPDIR>/pi-subagents-uid-<uid>` 与 `<PI_CODING_AGENT_DIR>/missions`，不写 workspace，但需宿主策略约束）。
3. **PI-SUBAGENT-04**：由宿主绑定 `runId`/owner/期限并读取权威 `status.json`/结果/replay；处理父进程存活/退出、原生通知与宿主 watcher 竞态（只一次 delivery ledger）；对后台 runner 使用可验证 supervisor/launcher（macOS 进程组/身份校验；Windows Job Object 待 09 真机）；应用退出/重启不自动 resume，旧 running 标中断；为 `autoResume` 行为级重开测试补上真实进程证据。
4. **PI-SUBAGENT-05/06**：按 0.91.0 九工具与 `subagent-notify` 新形状归一化；分开 requested/effective/`resolvedModel`/宿主观测；不要把 `resolvedModel` 当独立上游模型证明；UI 区分同步/后台与实际/未确认模型；真实模型验收仍需按 09 在真机/桌面上补证。
5. **PI-SUBAGENT-09 / 跨平台**：Windows 10 22H2/19045 与 Linux 真机补测路径含空格/盘符/Node 资源布局/runner 清理/升级回退；在此之前 native 功能默认保持关闭，不合并、不推送、不打 tag、不发布。
