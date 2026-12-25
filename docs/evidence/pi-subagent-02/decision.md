# PI-SUBAGENT-02 决策记录：固定包、版本化配置与可回退开关

2026-12-26（UTC+8）· 分支 `feature/pi-subagents`（基线 `1995baf` + 文档提交 + PI-SUBAGENT-01 证据）· **仅 macOS arm64 本机验证；Windows/Linux 与真实 native 执行 NOT_RUN。**

## 0 · 结论摘要

- **PI-SUBAGENT-02 范围内 PASS（受下列边界限制）：** `src-tauri/runtime-pi` 依赖输入已升级为 `@earendil-works/pi-coding-agent 1.11.0` + `pi-subagents 0.91.0` 及完整运行时闭包，全部条目从 `https://registry.npmjs.org` 重新解析；`bundle-pi` 现在验证版次、完整闭包、peer 来源、重复/多余副本、官方 registry URL、许可证声明/文件与哈希清单，并在真实 staging/`--check-only` 上 exit 0；宿主生成版本化、隔离、fail-closed 的 `pi-subagents` 配置/策略与默认关闭的持久开关；legacy 路径保持全部原行为；native 模式在真实对话中 fail-closed（**03/04 门禁未过，未开启任何 native 执行/异步/唤醒/UI**）。
- **没有改前端、没有加前端依赖、没有改技术栈、没有改用户 `preferences.json` 契约。** 持久开关是 Anvil 隔离状态目录 `<data_dir>/pi-subagents/runtime-mode.json`，缺省/损坏均读为 `legacy`。
- **供应链（官方 registry，全闭包）：** 126 个非根包（lock 共 127 个 entry 含根项目）；`missing: []`；tarball 合计 30,760,174 字节；license 计数 MIT 61 / Apache-2.0 39 / BlueOak-1.0.0 4 / ISC 8 / BSD-3-Clause 13 / 0BSD 1；无 npmmirror 或外部 Pi 副本。`pi-subagents` 7 包运行时闭包与 01 冻结版本一致，peer 由 staged Pi 1.11.0 顶层包解析，`yaml 2.8.3` 嵌在 `pi-subagents/node_modules`，与 Pi 的根 `yaml 2.9.0` 分离。
- **真实隔离加载：** 用 `bundle-pi --target=mac-arm64` 产出的 Pi 1.11.0 + `pi-subagents 0.91.0` bundle，在临时 Anvil data 根、临时 HOME/TMP、无外部 Pi/用户配置/凭据下跑通 `get_state`/`get_commands` 和一次 loopback 确定性 fake provider 请求：工具面为既定 14 工具、恰好 1 个 `subagent`、schema 恰为 0.91.0 的 12 字段、19 个扩展命令，legacy 副本与故意抛错的 ambient `anvil-shell` 都未被加载。
- **仍未做的（不宣称 PASS）：** PI-SUBAGENT-03 权限/隔离/工具表面硬化、PI-SUBAGENT-04 宿主同步/异步生命周期与只一次唤醒、真实模型调用/每个任务 model/thinking 实测、真机 Windows 10 22H2/Linux、桌面 UI。行为级 `autoResume` 重开测试、自动 mission 创建行为、后台 runner/ambient 扩展运行时清理仍留给 03/04/09。

## 1 · 供应链固定与哈希记录

仓库输入：`src-tauri/runtime-pi/package.json`（依赖 `@earendil-works/pi-coding-agent: 1.11.0`、`pi-subagents: 0.91.0`；`engines.node: 24.16.0`）、`src-tauri/runtime-pi/package-lock.json`（lockfileVersion 3，npm 11.13.0 / 官方 Node 24.16.0，全部 `resolved` 为 `https://registry.npmjs.org/...`）、`src-tauri/runtime-pi/THIRD_PARTY_NOTICES.txt`（MIT 声明/通知，`pi-subagents/LICENSE` 随包携带）。

| 文件 | SHA-256 |
|---|---|
| `src-tauri/runtime-pi/package.json` | `a5ba6c863398a38492aad37f099f7c077b0ce854e6b50d1e28928f1d4202000f` |
| `src-tauri/runtime-pi/package-lock.json` | `abfcf89f2d42a1ee3fc7e68c1941a210c876a45262eeac133be383ae6fdaaa2f` |
| `src-tauri/runtime-pi/THIRD_PARTY_NOTICES.txt` | `9ec8c24153d0efd20a10f0ad275b7fe131f95f87040932e54b5e8b2b51a722f5` |
| `docs/evidence/pi-subagent-02/supply/runtime-pi.hash-manifest.json` | `74ff5864e3ca0973b9402eea97bc082c8bf3958483239351cf831cd9e7750048` |
| `docs/evidence/pi-subagent-02/supply/summary.json` | `8c10a8e094ee8c9b136e8fcb550af79403f665f415f43a0ca7b754daeb4ce806` |

- 复制的 lock/package/哈希清单在 `docs/evidence/pi-subagent-02/supply/`；`runtime-pi.hash-manifest.json` 含 126 个非根包的 tarball URL、registry sha512 integrity、实测 tarball SHA-256、字节数、license、size/engines。
- 主要固定项（完整闭包见 `supply/summary.json`）：

| 包 | 版本 | license | registry integrity（sha512，取前 24 字符缩写不展开） | 实测 tarball SHA-256 |
|---|---|---|---|---|
| `@earendil-works/pi-coding-agent` | `1.11.0` | MIT | `sha512-fbrXgetaUwe5gn6rU4KU...`（完整值见 lock/summary） | `a8d6a684af4c6744dafc12a72a58e85aa188534f54dee4db03a277e3a9e2638e` |
| `pi-subagents` | `0.91.0` | MIT | `sha512-dLDCSAYWqO9kRz92hA1JF...`（完整值见 lock/summary） | `39b040b6ddcf3eb1ac12ac7658cf693bc75925f9bdae565c399e730504d4cffa` |
| `@js-temporal/polyfill` | `0.5.1` | ISC | lock/summary | `c99a4da5678a55a33dfd30c977852dfac9bbe7b8bac73999f1858c167be6b3e3` |
| `jsbi` | `4.3.2` | Apache-2.0 | lock/summary | `131d13488f0f400a0770eaca495749cddef34d315f7aeb248fc501f7538b378e` |
| `acorn` | `8.18.0` | MIT | lock/summary | `0ad4c0f28f9bc5bb6f3eb879b4fd38265def6d7e1e5d61f96f78ee6a8a7be94a` |
| `jiti` | `2.7.0` | MIT | lock/summary | `8dd0d365fb49c0e7cc42d6a00df6fb2da9056fc24492094346fc34ecdbcf28ca` |
| `undici` | `8.12.4` | MIT | lock/summary | `26058cdb2174623666e823e6b44ccfef8d5c1955107f979b8083904b61a0ce6e` |
| `yaml`（嵌套于 `pi-subagents/node_modules`） | `2.8.3` | ISC | lock/summary | `9539805d7447def2bed5c5b4acacc283362c5e80abc5d93472b2f35f0cbf85ad` |

- **peer 解析**：`pi-subagents` 的 5 个 optional peer（`@earendil-works/pi-coding-agent`、`pi-agent-core`、`pi-ai`、`pi-tui`、`typebox`）全部解析为 staged Pi 树顶层 `pi/node_modules/<name>`；lock 中不存在 `node_modules/pi-subagents/node_modules/@earendil-works/pi-coding-agent` 或嵌套 peer 副本。根 `yaml 2.9.0` 属 Pi 依赖，`pi-subagents` 用嵌套 `yaml 2.8.3`，二者分离。
- 与 01 冻结对比：Pi 1.11.0 原有 121 包版本逐项一致，新增 5 个条目（`pi-subagents`、嵌套 `yaml 2.8.3`、`@js-temporal/polyfill`、`jsbi`、`acorn`）；不再沿用旧 `src-tauri/runtime-pi/package-lock.json` 的 130 包 npmmirror 解析。
- 供应链生成/重装均用隔离目录：npm cache/config/HOME 位于 worktree `.tmp` 或只读参考的 01 artifact；没有全局 npm 安装、没有写用户 npm 配置、没有读取/修改 `~/.pi`/`~/.anvil`/PATH `pi`/`/Applications/Anvil.app`。

## 2 · `bundle-pi` / manifest 变更

- `tools/devtools/src/bundle_pi.rs`：
  - manifest schema **1 → 2**；新增 `piLicense`、`subagentsPackage`、`subagentsVersion`、`subagentsEntry`、`subagentsLicense`、`subagentsLicenseFile`、`subagentsClosure[]`（每项 name/version/path/license/package.json SHA-256）。
  - `verify_tree` 现在验证：Pi 包名/版本/许可；`pi-subagents` 0.91.0 包名/版本/MIT 许可/BUNDLE 入口 `bundle/index.js`/`LICENSE`/声明 `pi.extensions`；完整闭包（7 包）从 staged lockfile 逐边递归解析并校验已安装 name/version/license 与 locked 值、版本范围满足；所有非根 lock `resolved` 必须来自 `https://registry.npmjs.org/`；staged package/lock 必须与仓库输入语义一致；peer 必须解析为顶层 staged Pi 包，拒绝嵌套副本与缺失；拒绝 `pi-subagents/node_modules` 下未列入闭包的额外包/重复 `pi-coding-agent`；要求第三方 notices 文件存在。
  - `manifest.sha256` 覆盖 Node、Pi CLI、notices、`pi-subagents` 入口/LICENSE/package.json、闭包各包 package.json；`manifest.licenses` 收集 Node license + notices + Pi 随包许可文件 + `pi-subagents`/闭包 LICENSE（当前实测 9 项）。
  - `stage_npm_project` 复制 `THIRD_PARTY_NOTICES.txt`；`run_npm_ci` 将所有 `npm_config_*` 从继承环境剔除，强制 `npm_config_cache`/`TEMP`/`npm_config_userconfig`/`npm_config_globalconfig`/`npm_config_registry` 指向 worktree `.tmp` 与官方 registry，并加 `--prefer-offline`。
  - 新增/更新 16 个测试：完整树通过并记录 7 包闭包/哈希/许可；缺失闭包成员、闭包版本不符、缺失/错误许可、额外嵌套包、重复 `pi-coding-agent`、嵌套 peer 冲突、npmmirror/非官方 registry lock、缺失 notices、篡改 staged lock、旧 schema 均被拒绝；原 Node 架构/CLI/pi-mcp/legacy 示例/版本/build-stamp 测试保持。
- Tauri 资源：`src-tauri/tauri.bundle.conf.json` 已有 `bundle-runtime/pi/` → `runtime/pi/` 的整树映射，`pi-subagents` 与闭包位于 `runtime/pi/pi/node_modules/...`，无需新增/重复映射；`bundle-pi` 产出 manifest 与 `--check-only` 已验证完整闭包随包。
- `crates/anvil-catalog/src/runtime/bundled.rs`：`SCHEMA=2`；`BundledPi` 暴露 `package_dir`、`subagents`、`subagents_entry`、`subagents_license_file`、`pi_license`、`subagents_version`、`subagents_license`；`from_dir` 校验 manifest closure 非空、每项路径安全且存在、字段完整，并核对 `pi-subagents/package.json` 的 name/version/license 与 manifest 一致；旧 schema 1 manifest 被拒绝并要求 reinstall Anvil。
- 已实测 staging（mac-arm64，`--node-archive` 用官方 Node 24.16.0 归档，SHA-256 与 `TARGETS` 一致）exit 0；`--check-only` exit 0（`7 closure package(s)`）。关键产物哈希：`node/bin/node` `1ee75375...`，Pi `cli.js` `e79626f2...`，`pi-subagents/package.json` `d3c891b1...`，`bundle/index.js` `8d4c0235...`，`LICENSE` `2d20dfac...`，嵌套 `yaml/package.json` `22e05eda...`。完整输出在 `.tmp/pi-subagent-02/evidence/bundle_pi_*.log`（忽略目录）。

## 3 · 版本化配置/策略与默认关闭开关

实现位于 `crates/anvil-session/src/native_subagents.rs`（`lib.rs` 导出）：

- **开关**：`<data_dir>/pi-subagents/runtime-mode.json`，`{"schema":1,"mode":"legacy"|"native"}`，tmp+rename 持久化。缺省、不可读、schema 不符、未知 mode 一律返回 `Legacy`（默认 off，损坏不可能启用 native）。写入只碰该文件，不修改 `preferences.json`、legacy 扩展/agent/prompt 或用户项目。
- **隔离状态根**：`<data_dir>/pi-subagents/{config.json,policy.json,runtime-mode.json}`、`agent/`、`sessions/`、`artifacts/`、`tmp/`、`schedules/`、`missions/`。`prepare_native_state(data_dir)` 生成/版本化这些文件；若已有内容与生成结果不同则 **拒绝覆盖**（`refusing to overwrite existing ...`），不静默迁移；legacy 文件与旧 `preferences.json` 字节不变（测试覆盖）。
- **生成的上游配置**（严格白名单 19 个顶层键，禁止任何额外/凭据键）：
  - `autoResume: false`（**严格校验**：缺失、`true`、非布尔、数组/对象等一律拒绝；宿主绝不回退上游默认 true）
  - `asyncByDefault: false`、`forceTopLevelAsync: false`；`defaultSubagentContext: "fresh"`；`worktree: false`
  - `disabledFeatures` 强制包含 0.91.0 全部 16 个合法 feature（`agent-management, control-overrides, external-machines, extension-bindings, gates, lane-management, lane-metadata, missions, panes, preflight, session-sharing, spawn-budget-grants, tool-budgets, usage-budgets, watchdog, workflow-scripts`；未知/重复/缺失均拒绝）；不写已移除键 `toolActivation`/`toolDescriptionMode`/`waitTool`（出现即拒绝）。
  - 边界：`globalConcurrencyLimit=4`、`maxSubagentDepth=1`、`maxSubagentSpawnsPerRun=16`、`maxSubagentSpawnsPerSession=32`、`maxActiveAsyncRunsPerSession=2`、`timeoutMs=1800000`、`toolTimeoutMs=600000`（越界/为零/非整数拒绝，tool ≤ run）。
  - 隔离根：`artifactDir: "session"`（拒绝 `project`）、`defaultSessionDir=<root>/sessions/`、`singleRunOutputBaseDir=<root>/artifacts/`、`scheduledRuns: {enabled:false, storeRoot:<root>/schedules}`、`missions: {enabled:false, globalIndex:false, directory:<root>/missions}`；所有路径必须为绝对路径、位于 `<data_dir>/pi-subagents` 内且无 `..`。
  - `authorityPolicy`：`discardWorktree/destructiveCleanup/spawnBudgetGrant/scheduleCreate/inspectorOpen/projectOpen` 固定 `forbid`，`stopRun/steerRun` 为 `auto`（仅作基础切口；03 继续硬化 capability ceiling/工具规则）。
- **版本/策略元数据**：`policy.json` 记录 `schema, policyVersion=2026-12-26.1, mode=native, executionEnabled=false, blockedBy=[PI-SUBAGENT-03, PI-SUBAGENT-04], piVersion=1.11.0, piSubagentsVersion=0.91.0, autoResume=false, disabledFeatures[16], ambientExtensions=deny, defaultSubagentContext=fresh, configSha256, roots`；不包含凭据/账号材料。
- **ambient extensions 切口**：隔离 agent 目录生成 `agent/settings.json` 为 `{"subagents":{"defaultExtensions":[]}}`；`native_extension_args(bundle)` 返回 `--no-extensions --no-skills --no-prompt-templates --no-context-files -e builtin:tool-search -e <bundle>/pi/node_modules/pi-subagents/bundle/index.js`（仅显式加载 Pi 内置 tool-search 与经校验的 bundled pi-subagents，使 rare tools 保持 deferred、不产生 15 工具/eager rare-tool 形态）；`native_environment` 设置 `PI_CODING_AGENT_DIR=<root>/agent`、`PI_SUBAGENTS_PI_CODING_AGENT_PACKAGE_ROOT`/`PI_PACKAGE_DIR=<bundle package_dir>`、`PI_SUBAGENTS_TEMP_ROOT`/`TMPDIR`/`TMP`/`TEMP=<root>/tmp`，不注入 `ANVIL_WORKER_DIR`。
- **native 启动断言**：`startup_check(bundle,data_dir)` 校验版本/入口、生成状态、断言 `executionEnabled=false`、14 工具/12 字段/19 命令常量；桌面 startup 在 native 模式调用并记日志。**仍然不可执行**：`native_execution_enabled()` 常量恒为 `false`，`execution_block_reason` 返回 `PI-SUBAGENT-03/04` 未过原因。
- **0.91.0 上游 caveat 的 host fail-closed**：上游 `autoResume` 非布尔仍只告警并回退有效默认 true；Anvil 在宿主校验阶段（prepare/load/config validation）先拒绝任何非 `false` 值，`execution_block_reason` 对无效策略返回 invalid 并 fail-closed，且真实执行始终被 03/04 门禁阻断。行为级重开/自动续跑实测仍归 04/09。

## 4 · 模式隔离、legacy 回归与真实隔离加载

- **真实对话 fail-closed（`src-tauri/src/session.rs`）**：`SessionState::ensure` 从 `<data_dir>` 读取开关；`Legacy`（默认）走原 `PiAdapter::bundled`/`unavailable`/PATH 逻辑不变；`Native` 时注册 `PiAdapter::unavailable(execution_block_reason(data_dir))`，任何打开/发送/唤醒/调度/worker 都明确失败且不启动 Pi；历史读取仍可用。
- **桌面 startup（`src-tauri/src/desktop.rs`）**：`Legacy` 分支保持全部原行为（shell 扩展、旧 `subagent` 安装/更新、`anvil-background`、catalog agents 同步）。`Native` 分支记录 `runtime mode=native (execution blocked pending PI-SUBAGENT-03/04; legacy extension install skipped)`，跳过旧 `subagent`/`anvil-background` 安装与 agent sync，不删除任何已有 legacy/用户文件，并运行 `startup_check`；回退只需写 `legacy`。
- **回归测试**：
  - `crates/anvil-session/src/extensions.rs` 新增 `legacy_install_update_and_background_are_unchanged_by_a_native_switch`：存在 native 开关时旧 `install_into`（写入 6 文件）、更新源、用户自定义 agent 保留、`anvil-background` companion 安装、状态 digest/无更新提示均与旧行为一致，不生成 `<agent>/extensions/subagent/config.json` 或 `<agent>/pi-subagents/config.json`，回退 `legacy` 后状态正常。
  - `native_subagents` 测试覆盖：开关默认/往返/损坏/回退；native 状态只写隔离根且不改旧 agent/prompt/legacy 扩展/旧 `preferences.json`；不覆盖已有 native config；`autoResume` 各类非法值 fail-closed；危险 feature/removed keys/额外键/越界/项目路径/authority 拒绝；native 参数不含 legacy 路径且含 `--no-extensions`；工具/命令/schema 断言拒绝重复 `subagent`、旧 loader `subagents_enable`、ambient `background_worker`、未禁用 `subagent_workflow` 与 0.90 旧 schema；`startup_check` 版本/状态检查；执行始终 blocked。
  - `src-tauri/src/session.rs` 测试 `the_native_switch_fails_closed_while_legacy_remains_the_default`：缺省 legacy init 成功且不生成 native 目录；写入 native 后 open 返回含 `PI-SUBAGENT-03/04/legacy` 的错误但历史可读；回退 legacy 后恢复。
  - `crates/anvil-catalog/src/runtime/bundled.rs` 新增旧 schema 1 manifest 被拒绝测试。
  - **真实隔离加载**（ignored 测试 `crates/anvil-session/tests/native_subagents_load.rs`，手工运行，入口 `ANVIL_NATIVE_BUNDLE_DIR`）：只使用 staging 的 `bundle-final` Node 24.16.0 / Pi 1.11.0 / `pi-subagents 0.91.0`、临时数据/HOME/TMP 与 loopback 确定性 fake provider；在隔离 `agent` 中额外放置 legacy 扩展副本与会抛 `ANVIL_SHELL_AMBIENT_LEAK` 的 `anvil-shell`；`--no-extensions` + 显式 `-e builtin:tool-search -e <bundled entry>` 下进程 exit 0，`get_state`/`get_commands` 成功，命令恰为 0.91.0 的 19 条扩展命令（无 `subagents_enable`），模型请求工具恰为 14 个期望工具且只有 1 个 `subagent`、schema 恰为 12 个期望字段，无 legacy/shell 泄漏或冲突 stderr。**不启动 subagent、不调用真实模型、不触发异步 runner。**

## 5 · Pi 1.8→1.11 与 pi-subagents 0.90→0.91 接口兼容性备注

- 依赖 01 已核实结论并在此基础上做了 staging/加载验证：Pi 1.11.0 仍为 MIT、`node >=22.19.0`（Node 24.16.0 兼容）；`dist/bundle/cli.js`、`dist/bundle/rpc-entry.js`、`@earendil-works/pi-ai/dist/providers/all.js`、`@earendil-works/pi-mcp/dist/index.js`、`examples/extensions/subagent/*` 路径全部存在，legacy 示例两版逐文件一致；`get_state` 字段形状保持一致；`minimatch` 11.0.9→11.0.13、`@earendil-works/*` 全部 1.8.0→1.11.0。
- Pi 1.11.0 内置 `tool_search` 是 pi-subagents rare tools（`subagent_child_command`/`subagent_dismiss` 等）保持 deferred 的前提：native 参数必须显式 `-e builtin:tool-search`；否则 `--no-extensions` 会把 2 个 rare 工具 eager 激活成 15 工具且缺 `tool_search`（已在本任务实测发现并修正断言/参数）。05 适配器需按 0.91.0 九工具（禁用 workflow-scripts 时 8 个 + `contact_supervisor`）与 `subagent-notify` 新形状归一化，不能沿用 0.90 单 `subagent`/旧 details 假设。
- 0.91.0 移除了 `toolActivation`/`toolDescriptionMode`/`waitTool`，`disabledFeatures` 只接受 16 个合法名；`missions` 关闭只移除工具/字段，`missions.enabled:false` 才关闭自动创建（本任务配置为 false + 隔离目录；行为级自动 mission 未在 02 实测，03/04 复验）。
- pi-subagents 0.91.0 的 `autoResume` 文档默认 true、代码判断 `!== false`；非布尔只告警回退默认。宿主生成策略强制 `false` + 严格 fail-closed 校验，并保持 native 整体不可执行。

## 6 · 验证命令与结果（本机 macOS arm64；退出码原文）

所有日志在忽略目录 `.tmp/pi-subagent-02/evidence/`；均为 `--locked --offline`、`CARGO_TARGET_DIR=/Volumes/work/anvil-target`。

| 命令 | 退出码 | 结果 |
|---|---|---|
| `cargo check --locked --offline -p anvil-devtools -p anvil-catalog -p anvil-session -p anvil` | 0 | Finished |
| `cargo test --locked --offline -p anvil-session --lib extensions` | 0 | 21 passed, 0 failed（259 filtered） |
| `cargo test --locked --offline -p anvil-session --lib native_subagents` | 0 | 8 passed, 0 failed（272 filtered） |
| `cargo test --locked --offline -p anvil-session --lib adapters::pi` | 0 | 41 passed, 0 failed（239 filtered） |
| `cargo test --locked --offline -p anvil-catalog --test bundled_pi` | 0 | 1 passed, 0 failed |
| `cargo test --locked --offline -p anvil-catalog --lib runtime::bundled` | 0 | 14 passed, 0 failed |
| `cargo test --locked --offline -p anvil-devtools --lib bundle_pi` | 0 | 19 passed, 0 failed |
| `cargo test --locked --offline -p anvil --test bundled_pi_status` | 0 | 6 passed, 0 failed |
| `cargo test --locked --offline -p anvil --lib the_native_switch_fails_closed_while_legacy_remains_the_default` | 0 | 1 passed, 0 failed |
| `anvil-devtools bundle-pi --target=mac-arm64 --out=$PWD/.tmp/pi-subagent-02/bundle-final --node-archive=<official Node 24.16.0 darwin-arm64.tar.gz>` | 0 | staged (node 24.16.0, pi 1.11.0, pi-subagents 0.91.0) |
| `anvil-devtools bundle-pi --target=mac-arm64 --out=$PWD/.tmp/pi-subagent-02/bundle-final --check-only` | 0 | complete, 7 closure packages |
| `ANVIL_NATIVE_BUNDLE_DIR=$PWD/.tmp/pi-subagent-02/bundle-final cargo test --locked --offline -p anvil-session --test native_subagents_load -- --ignored` | 0 | 1 passed, 0 failed（真实 staged Pi 加载） |

- 供应链生成：在 `.tmp/pi-subagent-02/` 隔离项目用官方 Node 24.16.0 自带 npm 11.13.0 + 隔离 cache/config 生成 lock 与 hash manifest；`node ... make-manifest.mjs` 统计 126 包、`missing: []`、`totalTarballBytes: 30760174`。随后 `bundle-final` staging 的 `npm ci` 在隔离 cache 下 exit 0。
- 说明：仓库原有部分文件存在与当前 rustfmt 版本不一致的既有格式差异（`cargo fmt --check` 在未触及的 `crates/anvil-catalog/src/{channel,providers}.rs` 等也有 diff），本任务未做全仓格式化以免扩大 diff。

## 7 · 限制、未测项与下一步

- **Windows 10 22H2/19045、Linux：NOT_RUN**（仅 macOS arm64；跨平台路径含空格/资源布局/Node 清理留给 09；native 继续默认关闭）。
- **native 执行、同步/异步子代理、后台 runner、自动 wake、`autoResume` 行为、自动 mission、真实模型/thinking、桌面 UI：NOT_RUN/未开启**；必须在 03→04→05→06 及 09 门禁通过后再动，不得把本次配置/加载成功当作 native 可用。
- 隔离 native agent 目录目前只生成策略 config/settings；**provider 状态（`auth.json`/`models.json`/用户模型目录）如何安全挂载/复制到隔离目录留给 03/04**（当前真实 native 对话被 fail-closed 阻断，不会以无模型/错模型运行）。
- native 模式的 `defaultExtensions: []` 是 ambient-extension 切口，不替代 03 的 capability ceiling/`denyExtensions`、工具/角色交集、环境清理（`ANVIL_WORKER_DIR` 等）与真实后台 child 验证；`permissions`/authority 仅做基础 forbidding，03 继续硬化。
- 未合并、未推送、未打 tag；无前端改动。

下一步：按计划顺序进入 **PI-SUBAGENT-03**（capability ceiling/`denyExtensions`、工具/角色交集、`ANVIL_WORKER_DIR` 等环境清理、无 UI `ask` fail-closed、项目未信任/提权/autoResume/过期审批失败测试），通过后再做 **04** 宿主生命周期与只一次唤醒；期间 native 开关保持默认关闭且真实对话 fail-closed。
