# Pi 子代理原生能力接入实施计划

2026-12-25 · PI-SUBAGENT · 基线 1995baf · **停工中，尚未实施**

> 本文取代 [原有对话修复计划](2026-12-25-chat-stability.md) §2 中 `SUBAGENT-MODEL-01` 的粗粒度步骤，但不删除该编号的调查和历史。后续用 `PI-SUBAGENT-01` 至 `PI-SUBAGENT-09` 独立提交；原模型的按任务选择、实测取证和中英文显示并入本计划的 04–06，避免同一改动被两套任务重复实施。超级 Bot 的通用子代理接入见 08，浏览器专用子代理仍按 `docs/superpowers/plans/2026-12-25-superbot-browser.md` 独立实现，不混入通用 Pi 子代理。

**本计划没有启动任何实施进程。** 以下 checkbox 均为待办。调查来源是本机已安装的 `pi-subagents 0.90.0` 文档和源码分发包、Anvil 1995baf 代码、隔离加载探测；没有登录第三方产品，也没有完成任何模型或异步 runner 的端到端验证。

## 0 · 目标和边界

目标是让普通对话和超级 Bot 使用 Pi 生态已有的子代理能力（同步/异步、角色和模型、并行与编排、状态与中途控制、结果和生命周期），而不是继续把自研 `anvil-background` 当作等价替代，也不是重写一遍同等功能。

最高前提仍是现有产品不回归：

- 原普通对话的同步 `subagent` 和 `background_worker` 在开关关闭时逐项保持行为、事件、历史和 UI。旧后台任务记录仍可读；不删除旧库、不静默迁移、不改用户真实 `~/.pi` 或 `~/.anvil`。
- 不新增前端依赖，不替换 Pi/Tauri/React/SQLite 技术栈。引入第三方子代理包必须作为应用内置运行资源显式评审、固定版本和完整依赖，不在运行时联网安装，也不直接使用用户个人 Pi 的扩展或设置。
- 模型只能提出操作。子代理不能凭任务正文、网页或返回结果获得审批；不把凭据写入参数、日志、报告或界面。缺权限、模型或平台能力时明确失败，不绕过、不静默回退到另一执行模式。
- 先保持停工；只有用户明确恢复后才由接手人按顺序开始。不得沿用旧 `CORE/APP/WEB/UI` 进程或 `.status`。不自动合并、推送、打 tag、安装覆盖或发版。

## 1 · 已核实的事实

### 1.1 Pi 核心、自带的示例和已安装扩展不是同一层

- Pi 核心没有内置叫 `subagent` 的工具；它提供子会话 SDK/扩展 API。内置 Pi 1.8.0 另带 `examples/extensions/subagent`。
- Anvil 当前安装的同步扩展来自这个示例的副本（`crates/anvil-session/src/extensions.rs::install_pi_subagent`），启动时由 Anvil 自动安装，并已实际承担同步 `subagent` 入口（不是闲置资源）。它支持同步单任务、并行和 chain，但工具调用一直阻塞到结果返回；没有后台运行、中途控制、逐任务模型/思考和完整运行元数据。这里的“充分利用”是扩展现有同步入口或升级到更完整实现，不是“Anvil 没有内置子代理扩展”。
- 用户本机个人 Pi 另外安装 `pi-subagents 0.90.0`（MIT，要求 Pi >= 1.2.0）。它是独立生态扩展，不是 Pi 核心内置。它用 Pi 的原生子会话提供同步（`async:false`）和异步（`async:true`）两种模式；后台是独立 runner，不是把旧工具换个名字。
- Anvil 的 `anvil-background` 是自研的第三个东西：扩展只写请求文件，Rust 宿主启动 `pi -p`，固定 30 分钟超时，结束后通过 `send_wake` 唤醒。它和 `pi-subagents` 的 async 生命周期、参数和控制不等价。当前同步工具和旧后台请求都没有逐任务 `model`/`thinking` 字段；旧面板的 `worker.model` 来自请求，不是实际运行证明。

### 1.2 `pi-subagents 0.90.0` 的相关能力

以下来自本机扩展的 `docs/tool-reference.md`、`docs/models.md`、`docs/agents.md`、`docs/observability.md`、`docs/configuration.md`、`docs/extension-api.md`。它们是该版本的文档能力，不代替隔离模型和真机验收。

| 能力 | 实际语义 | 接入判断 |
|---|---|---|
| 同步/后台 | `subagent` 的 `async:false` 前景阻塞；`async:true` 交给 detached runner。显式传值，不依赖默认值 | 核心采用，必须保留旧行为边界 |
| 单/并行/chain | `agent+task`、`tasks[]`、`chain[]`；还有 workflow script 和并行 lane | 单/并行/chain 先做；workflow 后启用 |
| 角色 | 内置及 user/project agent 文件；frontmatter 控制 tools、模型、思考、上下文、超时和嵌套；项目定义受 Pi 项目信任限制 | 复用并显式导入，不能当凭据或授权 |
| 模型和推理 | 逐任务 `model`（精确 `provider/id`，可带 thinking 后缀）、`thinking`、`timeoutMs`；settings 有默认、角色覆盖和 provider-scoped 覆盖；未知/歧义模型在启动前失败 | 核心采用；需要接 Anvil 模型目录与权限 |
| 结果真实性 | 状态有 `requestedModel`；inspector 的 `resolvedModel` 是子进程最新自身 assistant 回报的 `{provider,model}`，不是请求。后台会话/生命周期产物有带 run 归属的子事件；thinking 是请求/有效级别，不等于服务商内部推理量 | 分开显示请求、解析、实际回报和未知 |
| 状态与控制 | `status`（含 transcript 尾部）、`steer`（`steer/follow_up/auto`）、`interrupt`、`stop`、`resume`、`command.*`；steer 收据只证明输入被接收/消费，不证明模型遵从 | 分阶段开放；宿主校验所有权并防重复 |
| 上下文和隔离 | 默认 fresh，可显式 fork 继承父会话；有 worktree 隔离、工具白名单、按 agent 的扩展选择 | 默认 fresh；fork/Worktree 需显式策略 |
| 后台产物 | `status.json`、`events.jsonl`、输出日志、结果文件、completion replay；文档明确状态快照权威，事件只是提示且可能重复 | 宿主读权威产物，不靠日志猜状态 |
| 宿主 API | 进程内 RPC、结构化 delegation、capability ceiling（agents/tools/denyExtensions）、background-work provider、宿主生命周期说明 | 可用于策略和桥接；不把 same-process ceiling 说成沙箱 |
| 高风险附加能力 | 外部 CLI（Codex/Claude/Cursor）、远端机器、Herdr/Rex/Orca 面板、定时任务/任务书、GitHub Gist 分享、lane/worktree 清理、watchdog 第二模型、命令 gate | 默认禁用，需单独评审，不属于基础采用 |

### 1.3 对 Anvil 已有链路的四件关键事

1. **父 Pi 进程寿命不够。** `PiAdapter::send_turn` 每轮 `spawn` 一个 RPC Pi，收到 `agent_settled` 后关闭 stdin、等待/终止进程；`src-tauri/src/session.rs` 用每会话 `claim_turn` + `send_wake` 建新轮。`pi-subagents` 文档的 “Host session lifetime and completion wakes” 明确说：session shutdown 会停掉结果 watcher，而 detached child 继续运行，结束时可能 “notifies nobody”。所以只装扩展会出现“任务一直在跑、完成后没有回报”的静默丢失。必须由宿主承担 native async 的所有权、观察和醒来，不能假定父 Pi 还活着。
2. **原生通知不是旧事件。** 上游 async 完成是 `pi.sendMessage(..., customType: "subagent-notify", triggerTurn)`，详情在 `details.runs`；前景结果/进度在 `tool_execution_update/end` 的新 `details`。Anvil 现在 `translate()` 的 `message_start/message_end/agent_settled` 直接忽略，`subagent_*` 匹配只覆盖旧工具和 `details.results` 里 `exitCode/messages` 形状。直接加载后卡片可能空白、事件落成 `Unknown`、异步报告被丢，甚至和宿主 `claim_turn` 抢同一会话。
3. **后台扩展加载面更大。** 本地前景子代理不加载父进程的 ambient extensions；后台 runner 会加载 ambient/配置的扩展（文档明确），除非 capability ceiling `denyExtensions` 或配置明确禁止。Anvil 的 `anvil-background`、Anvil shell、MCP 或用户扩展若被带入后台 children，会得到额外能力或意外副作用。capability ceiling 是同一进程的策略边界，不是恶意代码沙箱。外置 runner 仍需 OS 进程隔离/权限。
4. **默认值和限制与 Anvil 不同。** 上游 `autoResume` 默认在重开/重载后自动继续最近 24 小时被中断的 workflow；`async`/`asyncByDefault` 默认偏后台；composite async top-level 可以无总时限；有 GitHub 分享、外部 CLI、schedule、gate 等强副作用入口。Anvil 必须显式覆盖这些默认，保持“退出后不自动续跑/重放”，所有后台任务有宿主硬期限，默认不暴露高风险动作。

### 1.4 已做的隔离加载探测和边界

- 用内置 Pi 1.8.0（`--mode rpc --no-session`）、临时 `HOME` 和临时 `PI_CODING_AGENT_DIR`，不读真实会话或设置。
- **失败样本：** 只把 `pi-subagents` 包目录复制到临时位置作为 `--extension`，启动报 `Cannot find module 'yaml'` 并退出。包依赖 `yaml`、`jiti`、`acorn`、`undici`、`@js-temporal/polyfill` 及传递依赖，必须把完整依赖闭包一起封装或以隔离 npm 根安装，不能只拷一个目录。
- **加载成功样本：** 从本机已有完整 npm 安装树以只读扩展路径启动同一内置 Pi，临时 agent dir 下进程保持运行；RPC `get_state`/`get_commands` 成功，扩展注册了 `subagents`、`run`、`subagent-cost` 等命令并发出 `setWidget`（`subagent-async`）的 `extension_ui_request`。这证明内置 Pi 1.8.0 的加载接口能加载该版本，但不证明后台 runner 启动、工具 schema、模型调用、唤醒或桌面行为；这些是 01 的任务。
- 没有进行模型调用，没有确认生成过子进程，没有改源码或真实配置；临时目录已隔离。上游文档说明 detached standalone 的完整验证目标是 Linux x64 官方 Pi 1.2 binary，Windows host recognition 仍实验性；Anvil 的 macOS/Windows Node 资源布局、应用路径含空格、Tauri 打包后路径都必须单独验证，不能靠文档宣称跨平台。

## 2 · 选定的架构和不能绕过的约束

### 2.1 复用现有内置路径，不重写等价功能；优先升级为完整实现

先明确：Anvil 已经内置并安装 `examples/extensions/subagent` 的副本，且同步单/并行/chain 正在用它。可以继续扩展这个副本，给它补逐任务模型/思考、超时、结果元数据等；但因它只是示例实现，补成完整同步/异步/控制/工作流会变成在 Anvil 内长期维护一套自研替代，仍解决不了宿主每轮关闭 Pi 的生命周期问题。因此本计划把两条路线并列：

- **路线 A：扩展现有内置示例副本。** 可立即利用现有同步能力，但要自研上游每次版本已有的并发、角色、控制、生命周期和真实模型证据，成本高且容易漂移；只把它作为 legacy 行为基线或过渡，不作为推荐长期路线。
- **路线 B（推荐）：保留现有内置同步扩展作为 legacy/回退，升级为随 Anvil 打包的完整 `pi-subagents`。** 由 Anvil 打包并加载经过校验的版本（从 0.90.0 开始评估，最终版本以隔离探针和许可证/完整性审核为准），完整闭包随安装包分发，离线和运行时都不联网 npm install。资源中保留版本、许可证和校验清单；不把用户个人 `~/.pi` 当依赖。若当前环境无法取得可校验的官方发布包，01 记录 BLOCKED，不能把用户目录的副本当默认供应链。两条路线在 async 上都要由 Anvil 宿主接管生命周期，不能靠“已经有内置扩展”跳过。

完整扩展继续拥有子会话、模型解析、并发、角色、结果文件和协议；Anvil 不复制其调度器。Anvil 新增的只是一层独立的宿主桥/策略：选哪些版本和功能、谁能调用、隔离环境、生命周期归属、结果入账和 UI。旧 `subagent`/`background_worker` 路径保留在“legacy”模式；同一会话不能同时注册两个同名 `subagent`。新运行模式用明确选择，先默认关闭，所有新门禁通过后才讨论默认切换。

### 2.2 后台生命周期由 Anvil 宿主拥有，不依赖持久父 Pi

**推荐方案：native runner 由宿主纳管，结果唤醒走现有宿主 claim/wake。** 保留普通对话每轮一个 Pi 进程的现有结构，避免为了维持后台通知而长期留下一个拥有工具的父 Pi；也不在 Rust 再写一套子代理执行。

- 在原生 `subagent(async:true)` 的结束事件/结果中绑定 `runId`、owner session、启动参数、工作目录、runner 身份和延期期限，立即写入宿主自己的 durable binding；只有绑定属于该会话且经策略允许的运行才可唤醒。
- 原生父进程仍存活时，接住原始 `subagent-notify`/完成事件并把 `details.runs` 交给宿主；父进程已退出或关闭 watcher 时，宿主 watcher 读取该 run 的权威 `status.json`、completion replay/结果文件与进程终态证据。以 `runId`/child 身份建立一次性 delivery ledger：原生通知和宿主 watcher 竞态只能唤醒/入账一次，不能仅凭文本或前缀去重。
- 宿主把最终报告作为非用户气泡的 wake 输入（沿用现有报告语义），先取得会话 turn 所有权，再生成下一轮；若用户已抢占会话、被取消、会话关闭或应用退出，不覆盖用户输入、不重放。steer/interrupt/stop/resume 的请求和控制回执分开记录；`resume` 必须以用户/受信 UI 明确操作为前提，不能由模型或旧结果自动触发。
- 宿主硬期限不能依赖上游默认：前景把已有 30 分钟兼容默认保持到单独评审；原生 async 以及 composite workflow 都必须有宿主可计算、可取消的截止时间，可明确配置更长值，但禁止无界孤儿。超时走终止与 checkpoint/部分结果语义，不自动换模式重试。
- **进程所有权必须可验证。** 上游 `status.json` 中的 PID 不足以安全跨应用重启杀进程（PID 复用/杀错人）。后台 runner 要通过宿主拥有的 supervisor/launcher 或平台进程归属机制启动和跟踪（macOS/Linux 进程组和信号、Windows Job Object/子进程树），只终止自己确认真实创建且仍匹配身份的子进程。应用退出先取消/停止并验证终态，退出后不留继续工作的 runner。重启看到旧绑定只标中断/待用户决定，不自动 resume、不重复 spawn。若某平台无法做到归属与清理，该平台 native async 保持禁用并说明，不能退回不安全的“按 PID kill”或静默改用旧后台。
- 父进程仍活着时若上游原生通知已经 `triggerTurn`，宿主不能让同一事件再 `send_wake` 一次。实现前必须实测上游通知/进程退出时序，决定由桥抑制/接管哪一个通知路径；无法证明只消费一次就不开启 async。`autoResume:false` 并在隔离真进程验证应用重开无自动续跑。

### 2.3 权限、配置和隔离是启用前门禁

- Anvil 的隔离 `PI_CODING_AGENT_DIR` 继续是唯一运行时配置来源。native 配置由宿主生成/版本管理；project agents/settings 仅按现有项目信任决定是否加载，未经信任的项目不能通过 `agents/`、工具说明或 Worktree 配置扩大权限或读取用户私人上下文。
- 用会话 scope 的 capability ceiling/allowlist 限定可用角色和工具，并与父会话/当前权限相交；默认 `denyExtensions:true`，不把 `anvil-background`、shell、MCP 或环境注入扩展带进 child。显式需要的 child-only 扩展只能来自固定、校验过的 Anvil 资源，不能来自任意外部路径；capability ceiling 不代表恶意代码沙箱。
- 显式配置 `toolActivation`/工具加载，保证旧提示在首轮即可看到预期的 `subagent` schema，或明确只暴露 loader 并更新适配器和 UI；不能出现半激活的 `subagents_enable` 调用被记成普通未知工具。不同时暴露 `subagent`、`background_worker` 和本地/后台两个同名实现。
- 默认关闭上层危险功能：`session-sharing`、`missions`、`panes`、`external-machines`、`agent-management`、`spawn-budget-grants`、`lane-management`、watchdog、workflow gate 自动 shell、外部 CLI runner。Worktree、fork context、nested subagents、contact supervisor 和 schedule 均需单独设计/审批，不作为基础能力顺带开启。命令 gate 若保留，必须走宿主 shell 权限/审批，绝不能模型给命令就直接运行。
- 项目内 `.pi` 产物默认关闭，使用 `<Anvil state>/pi-subagents` 隔离子目录或每轮临时根；记录权限限制、清理/保留策略和边界，不把 prompt/tool 输出写进仓库。不要把文件产物直接当审批、凭据或可信指令。凭据仍由 Pi/provider 环境持有，不进入 `extensionBindings`、任务模板或报告。后台 children 的环境明确清掉 `ANVIL_WORKER_DIR` 等宿主任务通道，防止意外回派。
- 子代理继承的是有限任务 brief，默认 `fresh`；`fork` 会把父会话上下文交给另一模型/子进程，必须显式授权并提示可见。fork 还涉及签名 thinking 转文本等数据边界，不作为默认。
- 子进程 headless `ask` 不存在可用人工应答时 fail closed；如果以后把子代理请求送往受信 UI，审批必须绑定精确动作、会话、目标和一次性/过期语义，网页或返回文本不能代替用户确认。

### 2.4 模式、模型、推理和显示必须分层

- **模式**：每次任务显式记录同步/后台。模型参数和 UI 用真实 `mode`，不从工具名、是否有 card 或面板是否在轮询推断。失败不静默从同步切后台、从 native 切 legacy、从指定模型切继承模型。上游默认 async 不得在未验证时改变旧 `subagent` 的阻塞语义；在配置和工具说明中显式区分，覆盖省略字段的兼容用例。
- **模型**：逐任务选择只接受宿主模型目录中已登记且当前 provider 可用的精确 `provider/id`；保持含 `/` 的 ID、别名解析规则和 `thinking` 类型校验。角色固定值和父模型继承保留原语义；`inherit` 只在角色明确声明或 UI 明确选择时使用。不可用/歧义/策略拒绝给出明确原因，不启动子进程。
- **实际证据**：分别存 `requestedModel`（参数/角色/默认）、上游解析后的有效/`resolvedModel`（来自子进程最新 assistant 元数据，不是传入字符串）、宿主观测到的首个及后续 child assistant `{provider,model}`，以及时间/来源。多个 child、chain、并行必须按 `runId`/child/session 归属；证据未到显示“待确认/未知”。UI 不把请求值标成实测值，两个值相同也区分来源；冲突可见。单独记录请求 thinking 与有效级别，不宣称测出了服务端内部推理强度。禁止从混合日志、父模型或任务正文拼答案；增量读取有界，不在输入和流式 tick 全量扫描。
- **控制**：`status` 快照/收据不是成功结果；steer 的 `delivered/queued` 不证明模型遵从；stop/resume 对 live/paused/completed/failed/stopped 状态按上游语义校验，模型无权重放已停止 run，resumed 是新 child 且要重新计入权限/期限/结果。暂未支持的 supervisor 提问应让 child 报阻塞而停，不能让后台无限等待。

## 3 · 按顺序实施的 Task

每个 Task 先有真实失败证据/夹具，再做最小实现；不与别 Task 并行修改同一共享文件。除 01 探针外不得先动普通对话路径。01–03 只谈配置和宿主/策略测试，04 起启用 native 执行。

### PI-SUBAGENT-01 隔离可行性与供应链探针（先做，无生产行为）

- [ ] 在临时目录使用内置 Pi 1.8.0、临时 agent dir、经批准的隔离测试 provider 身份，完整依赖闭包的 `pi-subagents 0.90.0` 启动一次真实同步和一次真实异步单 child。确认 detached runner 真正启动、记录进程归属和权威产物位置、在父 RPC 进程退出后仍能收尾；不读取真实 `~/.pi`/`~/.anvil` 或使用个人默认。
- [ ] 验证上游如何找 Pi 执行文件/peer 模块、应用资源路径含空格、后台 runner 在 macOS 的启动、停止、重启、PID 复用风险和退出清理；验证同步完成、异步通知、原生 `triggerTurn` 与 Anvil 每轮关闭进程的真实先后顺序。只记录版本、进程归属、状态字段、事件形状，不保存凭据、正文或思考文本。
- [ ] 冻结可校验的官方 npm 包/许可证/传递依赖闭包来源（不能把用户个人安装目录当默认），并记录内置 Pi 1.8.0 与扩展版本的兼容表。记录 0.90.0 的 schema 与 `get_commands` 加载证据；生成脱敏的状态/结果/通知夹具供后续适配器测试，但测试夹具不替代后续真运行。
- [ ] 产出决策记录：若需用户安装 Pi 的个人扩展、网络安装、持久父进程或无法安全清理 runner，则停下写 BLOCKED，不改生产行为。通过后才允许 02。记录实际模型/思考/时限、平台限制和任何失败，不把加载成功当异步成功。

### PI-SUBAGENT-02 固定包、版本化配置与可回退开关

- [ ] 把获准版本和完整依赖闭包作为 Tauri 内置资源（版本、MIT 许可、来源校验/哈希清单）；安装/启动时不联网、不读个人 Pi、不执行 `npm install`。资源只在 Anvil 数据/应用资源允许位置，不能写用户项目。
- [ ] 在宿主扩展资源中生成独立 `pi-subagents` 配置和策略。确认配置路径与旧 `extensions/subagent` 源/用户角色共存方式；native 模式只加载 native+策略，legacy 模式只加载旧扩展。禁用未批准 feature 组，设 `autoResume:false`、隔离 artifact/temp/session 根、明确并发/深度/期限/边界，默认 fresh、ambient extensions 关闭切口。不要覆盖现有自定义 agent 或配置；导入需显式备份/转换/可回滚。
- [ ] 增加持久但默认关闭的 runtime 开关（或等效现有 app preference）和启动时加载断言：legacy 全部原有工具/安装/更新/旧 worker 不动；native 只有一个预期的 `subagent` schema，无重复注册、无 loader 半状态、无 ambient shell/background 扩展泄漏。回归测试覆盖旧安装、旧数据升级、降级回 legacy、两模式不并存。提交 `[PI-SUBAGENT-02]`。

### PI-SUBAGENT-03 权限、隔离和工具表面硬化

- [ ] 以宿主策略 extension/会话配置注册 capability ceiling：允许角色/工具与本会话权限交集、`denyExtensions` 默认开、禁止外部/远端/定时/分享/清理/自动 gate 等危险 feature，默认关闭 fork/worktree/nested/supervisor 提问；项目信任不通过时不加载项目 agents/settings。确认 ceiling 与项目配置冲突时以更严格者为准，失败不扩大权限。
- [ ] 在宿主子进程环境移除 `ANVIL_WORKER_DIR` 等宿主发票通道及不必要凭据/变量；临时/结果目录按用户隔离且收紧权限，保留/清理策略明确。后台 children 不自动拿到 Anvil shell/MCP/浏览器/连接器凭据；如果政策在无 UI 时无法处理 `ask`/阻断则安全失败，不能把无应答当允许。
- [ ] 先写失败测试覆盖：项目未信任注入、工具提权、ambient 扩展、`ANVIL_WORKER_DIR` 泄漏、禁止的 action、`autoResume` 自动续跑、过期/跨会话审批、误把结果当用户授权、孤儿路径和 PID 误杀。策略生效后才允许 04 打开任何 native 执行。提交 `[PI-SUBAGENT-03]`。

### PI-SUBAGENT-04 宿主拥有的同步/异步生命周期和只一次唤醒

- [ ] 实现 native run 的宿主绑定和观察器：从真实 tool/result/notification 事件取 `runId`/owner/mode/参数/期限，持久化绑定；读权威 status/replay/终态做单次投递。父 Pi 仍活/已 settle、child 先完成/后完成、应用重启、用户取消、并发退出的竞态只产生一次正确效果，不覆盖新用户输入、不重复唤醒，不依赖 Pi 父进程常驻。
- [ ] 接入进程 supervisor/launcher 和应用退出清理；跨平台按能力实现归属验证、取消/停止、期限回收；重启把旧 running 标中断供用户决定，绝不自动 `resume`/重放。control `stop/interrupt/resume` 先限定为宿主受信动作并有准确状态/期限/余额核验；无确认的 `resume` 不启动。保留旧 `workers.rs` 的 30 分钟语义，不在这一 Task 改 legacy。
- [ ] 用真实隔离进程覆盖同步单任务、异步单任务和并行/chain 的三个临界时序：完成发生在父进程退出前/后、宿主和原生通知同时到、app 退出与 runner 同时收尾。测试包括进程树残留扫描、重复执行探测、关闭后不再运行、重启不续跑；不拿模拟计时器替代真正子进程证明。提交 `[PI-SUBAGENT-04]`。

### PI-SUBAGENT-05 适配器事件归一化、模式/模型实测和旧数据兼容

- [ ] 扩展 `crates/anvil-session/src/adapters/pi.rs` 和 `crates/anvil-session/src/subagents.rs`（需时含 `service`/宿主投影）：解析上游工具 schema 的 `workflow/tasks/chain/action/async/model/thinking` 和 foreground 进度/终态；把 `message_start/message_end` 的 `subagent-notify` 详情和原生 completion 接入宿主桥而不作为普通用户气泡；忽略重复 hint、按 run/child 幂等。旧 `details.results`/旧事件/历史继续可读，不让未知新事件污染普通聊天 transcript。
- [ ] 建立实际模型/推理证据归一化：请求参数、角色默认、父继承、上游 parsed/`resolvedModel` 和 child assistant 真实元数据分源保存；单/并行/chain/异步多子任务按身份关联，迟到/冲突/未回报显示未知或冲突。只增量读有界字段，不从任务文本/父模型/混合日志推。中英文后端来源值和测试不依赖前端文案。
- [ ] 针对 01 的真实夹具和新的异构父子模型（provider/id 含 `/`、`thinking` 明确值）验证：父 A + 未固定继承 A、固定 B、显式 B、不可用/歧义/非法 thinking、失败不回退、取消/超时/停止不误记完成。测试旧数据回放、并发重复事件、应用重启后记录完整。提交 `[PI-SUBAGENT-05]`。

### PI-SUBAGENT-06 Sync/Async 与真实模型 UI、可验证控制

- [ ] 更新 `frontend/src/pages/chat/SubAgents.tsx` 及相关类型/`i18n`：每个执行明确显示同步/后台（取真实 mode）、角色、请求模型 vs 实际模型/尚未确认、请求 thinking vs 有效级别、状态和错误来源。旧 worker 面板和旧记录不变；native 与 legacy 不混成同一行，独立外部 Pi 任务不伪造成应用内 run。英文界面不硬编码中文。
- [ ] 展示/操作宿主已支持的 reattach、status、steer、interrupt/stop、显式 resume；操作结果区分已发送/已接收/运行态，状态请求节流且不因面板打开全量读日志。敏感正文默认折叠/不写日志。无权限、目标已失效、非本会话返回明确错误，不自动重派或换模式。
- [ ] 测试键盘/外侧点击/窗口缩放、空/运行/失败/完成/多 child、模型未确认和冲突、中英文、旧历史、停止/续跑确认。原生 UI 与旧面板同时存在时不串事件、不丢草稿、不抢焦点。前后端契约测试通过后真实隔离桌面验收再评判。提交 `[PI-SUBAGENT-06]`。

### PI-SUBAGENT-07 逐步启用高级编排能力（非基础必需）

- [ ] 在 04–06 真实验收后才启用并验证可选能力：并行/chain 的流式进度、`steer` 的三种模式及接收收据、目标子 child 的 stop、显式受限 resume、有限 depth 的 fanout 和经批准的脚本 workflow。每个功能单独显式开关和期限/预算/并发上限；默认值不因为上游升级自动变大。
- [ ] 暂不开放或另立任务评审：fork full context 的默认/跨模型、Worktree 创建和清理、外部 CLI/远端/Orca/Herdr、schedule/missions、session-sharing、watchdog、命令 gate、contact supervisor/UI 审批桥。若以后加入，必须先定义宿主动作目录、用户审批、凭据/产物边界和失败关闭，不得只是一行配置放开。提交 `[PI-SUBAGENT-07]`。

### PI-SUBAGENT-08 超级 Bot 和浏览器的边界接入

- [ ] 超级 Bot 的主 Bot 通过宿主受限的 subagent service/action 分派普通子代理，不让超级 Bot 的 Pi 子进程继承 ambient tools 或自行读 `~/.pi`。支持显式 sync/async、model/thinking、fresh brief 和宿主队列回报；结果仍汇入单时间线且用户输入优先，不把 Pi 的 `resume`、静默重试或后台执行当授权。超级 Bot 自己仍是协调者，不能同时多个写者改同一文件。
- [ ] 浏览器专用子代理继续由宿主按 `docs/superpowers/plans/2026-12-25-superbot-browser.md` 绑定专用 tab/可见性/审批和停止；不因为 native Pi 扩展存在就把 Anvil 浏览器、shell、连接器工具塞进 generic runner。若以后使用 `extensionBindings`，须单独做跨进程桥与权限验证。不改变普通聊天的浏览器协议。提交 `[PI-SUBAGENT-08]`。

### PI-SUBAGENT-09 集成门禁、跨平台和文档

- [ ] 先对 1995baf 既有基线复核不是回归：legacy 模式下 `tsc -b`、127 files/1169 vitest、`vite build`、`cargo test --locked --workspace --offline` 950 passed/11 ignored（以实际重跑读数入证据）；再跑 native 新增单元/契约/宿主/隔离真实进程套件。旧测试不得删减或放宽。每个 Task 记录实际命令、退出码、模型、提交和未测项；所有日志去除凭据/正文/思考。
- [ ] 真实验收包含开关关闭和开启两种状态：旧普通对话/队列/草稿/流式/停止/通知/历史、旧 `background_worker` 与 worker panel、模型切换、连接器/渠道/会议/定时/浏览器等回归，原生同步/异步、父进程退出、结果只唤醒一次、重启不续跑、退出清理、权限拒绝、密钥与目录边界、中英文 UI。macOS 隔离实例必须有真实桌面和真实模型证据；`agent-desktop` 权限未获时记录阻塞，不能以 jsdom/单元测试代替。
- [ ] Windows 10 22H2/19045 真机至少验证内置 Node 资源路径（含空格）、runner/Job Object 清理、升级/回退；Linux CI 编译不等于真机验证。未通过平台保持 native 功能关闭并写限制，不默认发布。全部通过后由用户决定是否切换默认；本计划不自动合并/tag/发布。提交 `[PI-SUBAGENT-09]`。

## 4 · 立即接手顺序与停止条件

1. 先读本计划、[原交接](../../handoffs/2026-12-25-superbot-handoff.md) 和 [本轮焦点交接](../../handoffs/2026-12-25-pi-subagents-handoff.md)；确认用户恢复范围，不从旧队列自动续跑，不在多人写同一文件时并行。
2. 先只做 `PI-SUBAGENT-01` 的隔离探针，得出真实 runner/通知时序和可验证依赖包来源。若父进程退出导致上游 watcher 必然丢失、或没有安全进程归属/清理，不改生产代码，不把旧自研 worker 冒充 native。
3. 通过后按 02→03→04→05→06 串行出可独立审查的提交；03 未过不得开启后台；05/06 不能只用请求模型代替实测。
4. 04 之后先做小范围模型/控制真实验收，再考虑 07/08；跨平台和全回归门禁不足就停在隔离分支。没有用户明确指令不启用默认开关、不动用户安装、不说 Windows/Linux 已通过。
