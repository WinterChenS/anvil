# Saved credential reuse C2 真桌面 / 真实 deepseek / 本地合成登录 fixture 验收记录

日期：2026-12-26（UTC+8）
集成工作树：`/Volumes/work/anvil-wt/pi-superbot-integration`（分支 `integration/pi-superbot-candidate`）
集成基线：`20e2ad3`（C1 完成提交；C2 期间未改动产品源码）
临时构建工作树：`/Volumes/work/anvil-wt/anvil-credential-c2`（detached at `20e2ad3`，仅 2 行临时 gate-open 补丁，**未提交**，验收后已移除）
临时 target：`/Volumes/work/anvil-target-credential-c2`（验收后已移除）

## 1. 结论摘要

| 项目 | 结果 | 证据 |
|---|---|---|
| 临时 gate-open 构建（仅改 `native_execution_enabled()`=true 与 `preflight_native_policy` 匹配；生产源 gate/default 未改） | **PASS** | `temp-build.diff`、`metadata.json`、构造日志 exit 0（`Finished dev profile in 25.73s`）、二进制 SHA `d94fa043…e2f5ea` |
| 隔离真桌面 App + bundled Pi 1.11.0 + pi-subagents 0.91.0 + 真实本机 magpie `auto/deepseek-v4.1-flash` + `/superbot` + 本地合成登录 fixture | **PASS** | `metadata.json`、`anvil.log` 启动断言 `executionEnabled=true`、截图 01–11 |
| 场景 1：真实 UI 弹窗提交合成凭证并写入加密 catalog 存储（仅 `superbot-login:http://127.0.0.1:18472` 一行密文） | **PASS** | 截图 `01`–`03`、`metadata.json`（task-3 handoff；弹窗空→提交→关闭；卡片“已保存”；`resolvedAt` 已设置；密文 210 字节；明文标记 0） |
| 场景 2：同源后续浏览器任务宿主自动填充并完成一次受控登录；模型从未看到凭证值；子代理继续并 `outcome:done`；主 Bot 回报结果 | **PASS** | 截图 `04`、`05`（重复成功任务 `06`）、`metadata.json`（task-6 completed step 7、task-19 completed step 4；binding `completed` + `deliveryChannel:host_wake`；结果 `structuredOutput.outcome:done`；子代理工具调用仅 navigate/url/title/snapshot/text/metrics，无 fill/click；进度出现安全提示“已使用已保存凭证登录”） |
| 场景 3：错误密码响应 → 宿主不重试、强制 handoff、生成新的未解析 `credential_request` 卡（弹窗为空可重新提交） | **PASS** | 截图 `07`、`08`、`metadata.json`（task-10 handoff step 3；fresh `cred-task-10` `resolvedAt:null`；fixture `fail` outcome=1；binding cancelled；无完成结果） |
| 场景 4：OTP/二次验证页 → 宿主不重试、强制 handoff、新卡字段包含密码+验证码（`otp`） | **PASS** | 截图 `09`、`10`、`metadata.json`（task-13 handoff step 3；fresh `cred-task-13` fields `[password, otp]` `resolvedAt:null`；fixture `otp` outcome=1；binding cancelled；无完成结果） |
| 场景 5：不同来源（另一端口 `127.0.0.1:18473`）无已保存凭证 → 既有强制 handoff+凭证卡，无自动填充/提交 | **PASS** | 截图 `11`、`metadata.json`（task-16 handoff step 1；`site:http://127.0.0.1:18473`；fixture 18473 outcome 全 0、仅 1 次 `/login-other` GET） |
| 凭证明文泄漏检查（应用数据/日志/状态/子会话/事件/catalog/提交证据零命中；仅被忽略的原始 AX 快照含本地合成邮箱） | **PASS** | §5；`metadata.json` `leakChecks` |
| 真实桌面暴露的 C1 产品 bug | **无** | C1 行为在真实桌面全链路通过；C2 未改任何产品源码，无需 bugfix 提交 |
| 清理（自有 App/fixture 进程、临时工作树/target/临时 `.app`） | **PASS** | §7 |
| 生产门禁/默认路径 | **未改** | 生产源 `native_execution_enabled()` 仍 `false`、默认 `legacy`；`temp-build.diff` 仅存于本证据目录，未进入生产源码 |

## 2. 临时构建与隔离环境

- 临时补丁（`temp-build.diff`，2 行）：仅临时工作树 `crates/anvil-session/src/native_subagents.rs`：
  - `native_execution_enabled()` `false -> true`；
  - `preflight_native_policy` 中 `executionEnabled` 校验匹配 `native_execution_enabled()`。
- 构建命令：`CARGO_TARGET_DIR=/Volumes/work/anvil-target-credential-c2 RUSTUP_AUTO_INSTALL=0 cargo build --locked --offline -p anvil`，exit 0，`Finished dev profile [unoptimized + debuginfo] target(s) in 25.73s`。
- 二进制 SHA-256：`d94fa04328e494fb958d60a72beceea2f9125207ba973af75070e7ec30e2f5ea`；前端 `frontend/dist/index.html` SHA-256：`4d15cc9b729b3f59940e8c509785149199ab79d15e2c6480097f3b4cdfaff9ca`。
- 临时 `.app` wrapper：ignored `.tmp/credential-c2/AnvilDeskCred.app`（未触碰 `/Applications/Anvil.app`）。
- 启动：`env -i`，隔离 `HOME` / `TMPDIR` / `ANVIL_DATA_DIR` / `ANVIL_WEBVIEW_DATA_DIR` / `workspace`、临时工作树前端 dist、共享 staged bundle-final（Pi 1.11.0 / Node 24.16.0 / pi-subagents 0.91.0）、`ANVIL_INITIAL_URL=/superbot`；隔离 `<data>/models.json` provider `magpie` / `auto/deepseek-v4.1-flash` / 本地 dummy key（未提交）；`settings.json` defaultProvider `magpie` / defaultModel `auto/deepseek-v4.1-flash` / thinking `medium`；`pi-subagents/runtime-mode.json` native。真实本地端点 `http://127.0.0.1:3425/v1` 启动前只读 GET `/v1/models` HTTP 200。
- 隔离 catalog 种子：首次隔离启动发现裸模型名后，仅在该隔离 `catalog.sqlite` 写入 provider-qualified custom 行 `pi → magpie/auto/deepseek-v4.1-flash`（enabled/is_default=1）并禁用裸重复行；未触碰真实 catalog。
- 本地合成 fixture（Python stdlib，loopback `127.0.0.1:18472` / `127.0.0.1:18473`，无外部网络）：`/login` 合成邮箱+密码+登录按钮；浏览器页内 JS 仅在内存中校验合成凭证并在同 tick 替换页面（成功 → 标题 `Credential Reuse OK`、结果代码 `C2-LOGIN-OK-5947`、URL `/logged-in`、无密码框；失败/`mode=fail` → 登录失败页仍含密码框；`mode=otp` → 两步验证页含密码+验证码字段）；`/login-other` 另一来源登录页。服务端仅记录方法/路径/mode 与 outcome 计数（`ok`/`fail`/`otp`/`invalid` 由页面主动上报 outcome token），**从不记录请求体/字段值/头部**；合成邮箱/密码字面值只存在于 ignored `.tmp/credential-c2/creds.json` 与本地页面脚本中，未写入本证据目录或任何提交文件。

## 3. 真桌面场景时间线（agent-desktop，单实例隔离 App）

窗口：`w-50517`（隔离 App PID 76521）。所有截图均为窗口级 PNG；仅在弹窗为空或已关闭后截图，已逐张人工复核不含任何凭证值。

1. **场景 1 保存（task-3）**：启用 `/superbot`，真实主 Bot 派发只读浏览器任务打开 `http://127.0.0.1:18472/login`。原生 `browser-operator` 子代理导航后宿主观察密码框，立即停止子代理（binding `efb256bb…` cancelled / requiresUserAction=true；无结果文件）、保留自有标签 `t1`，任务 `task-3` `status:handoff` step 2，生成宿主派生 `credential_request`（`cred-task-3`，fields `email`/`password`，`resolvedAt:null`）。截图 `01-login-handoff.png`。点击卡片“添加”打开动态弹窗（字段为空；截图 `02-credential-modal-empty.png`）；通过 `agent-desktop type --headed` 向弹窗输入合成邮箱与密码（值不打印、不截图），点击“输入”提交；`superbot_submit_credential` 写入加密存储后弹窗关闭、卡片显示“已保存”（截图 `03-saved-card.png`），`state.json` 中 `cred-task-3` `resolvedAt`/`savedAt` 已设置、`savedFields:["email","password"]`；隔离 `catalog.sqlite` 出现唯一一行 `superbot-login:http://127.0.0.1:18472`（密文 210 字节，prefix hex `7485D051A3730DBA`），`catalog.sqlite`/`state.json`/`anvil.log` 明文标记 0；任务保持 handoff、标签保留、无主 Bot 伪造完成。
2. **场景 2 复用成功（task-6、重复 task-19）**：新主 Bot 提示要求打开同一 `/login` 完成登录并报告标题/结果代码。宿主在首次观察登录页时查得精确同源已保存凭证，自行用宿主受控 `fill`（绑定自有标签、宿主 guard、synthetic）填入邮箱+密码并执行一次登录按钮点击；子代理工具调用记录中**没有** `fill`/`click`/`press`，只有 `navigate/url/title/snapshot/text/metrics`。fixture 的浏览器内存校验成功并同步切到 `/logged-in`；宿主删除 `credential_request` 并附安全提示“已使用已保存凭证登录”，子代理继续读到标题 `Credential Reuse OK` 与结果代码 `C2-LOGIN-OK-5947`，提交 `structured_output {outcome:"done"}`。`task-6` completed step 7，binding `64e1a327…` `completed`/`deliveryChannel:host_wake`，结果文件 `structuredOutput.outcome:"done"`；重复任务 `task-19` completed step 4，binding `6261e7a6…` `completed`/`host_wake`，结果同样 `done`。两次成功任务均无凭证卡/弹窗（`attachments` 为空）。截图 `04-reuse-logged-in.png`（运行中、右侧浏览器面板显示 `Credential Reuse OK` 页面与宿主提示）、`05-reuse-completed.png`（task-6 已完成与主 Bot 回报）、`06-reuse-repeat-completed.png`（task-19 已完成）。`anvil.log` 页面序列：`dedicated-blank.html` → `http://127.0.0.1:18472/login` → `http://127.0.0.1:18472/logged-in`。
3. **场景 3 错误密码回退（task-10）**：测试脚本将 fixture mode 设为 `fail` 后派发同源登录任务。宿主仍自动填充并提交一次（fixture `fail` outcome 计数 1，无第二次提交/重试）；页面返回登录失败且仍含密码框，宿主判定失败，强制 handoff（`task-10` `handoff` step 3，详情为仍显示密码框/登录未确认），binding `5809a63e…` cancelled，无结果、无主 Bot 完成；生成全新未解析 `credential_request`（`cred-task-10`，`resolvedAt:null`，fields `email`/`password`）。截图 `07-wrong-fallback-handoff.png`；点击新卡“添加”打开空弹窗（截图 `08-wrong-fallback-empty-modal.png`）后点击“取消”关闭，未提交覆盖。随后恢复 mode `ok`。
4. **场景 4 OTP 回退（task-13）**：fixture mode `otp`，派发同源登录任务。宿主同样仅一次填充+提交（fixture `otp` outcome 计数 1，无重试）；页面切到两步验证页（含密码框与验证码字段），宿主判定二次验证风险，强制 handoff（`task-13` `handoff` step 3），binding `f1b982ef…` cancelled，无结果、无完成；新 `credential_request`（`cred-task-13`，`resolvedAt:null`）字段为 `[password, otp]`（检测到验证码字段）。截图 `09-otp-fallback-handoff.png`；打开新卡弹窗可见“密码”“验证码”空字段（截图 `10-otp-empty-modal.png`）后取消。
5. **场景 5 另一来源无已保存凭证（task-16）**：启动第二本地 fixture `127.0.0.1:18473`，派发任务打开 `http://127.0.0.1:18473/login-other`。宿主观察密码框但该精确来源无已保存凭证，直接既有强制 handoff（`task-16` `handoff` step 1，binding `22e2cb5c…` cancelled，无结果），新 `credential_request` `site:http://127.0.0.1:18473`、`resolvedAt:null`；fixture 18473 无任何提交 outcome（全 0），仅 1 次 `/login-other` GET。截图 `11-no-saved-fallback.png`。
6. **fixture 计数汇总（仅计数）**：`18472`：`outcomes {ok:2, fail:1, otp:1, invalid:0}`，`requests {"/login":5, "POST /outcome":4, "/mode":3, "/stats":4}`；`18473`：`outcomes {ok:0, fail:0, otp:0, invalid:0}`，`requests {"/login-other":1, "/stats":3}`。即保存任务不提交、两次成功任务各提交一次成功、错误/OTP 各提交一次失败响应、另一来源零提交，无任何重试。

## 4. 已提交证据文件

- `temp-build.diff`：仅临时工作树 2 行 gate-open 补丁（未进入生产源码）。
- `metadata.json`：净化后的环境/任务/绑定/结果/事件计数/fixture 计数/泄漏检查（无 prompt、无 completion、无自由文本详情、无凭证值/dummy key）。
- `ax-summary.json`：仅允许列表 UI 词频计数（无原始 AX 文本）。
- `screenshots/01..11-*.png`：窗口级截图，全为合成 fixture/UI 文本，无凭证值（弹窗仅空态或关闭后）。
- `decision.md`：本文件。

## 5. 泄漏/加密/清理证据

- 合成凭证邮箱与密码标记（值不在此复述）在应用数据目录 186 个可扫描文件（含 `catalog.sqlite`/`-wal`/`-shm`、`state.json`、`anvil.log`、`sessions.sqlite`、`superbot/`、`pi-subagents/` 下 events/status/session/binding/evidence/result/artifact）中命中 **0**；`state.json` 0、`anvil.log` 0；fixture 服务日志与 App 标准输出 0。
- 隔离 `catalog.sqlite` 仅 1 行 `superbot-login:http://127.0.0.1:18472`，密文 210 字节，数据库字节中合成邮箱/密码明文标记 0（`secrets` 只存密文；加密密钥 `credential.key` 位于隔离数据目录）。
- 两个成功子代理会话/事件/结果文件中合成标记命中 0；子代理 `browser` 工具调用仅出现页面读取/导航方法（无 `fill`/`click`/`press` 参数），证明填充与提交只在宿主侧发生。宿主安全提示“已使用已保存凭证登录”出现在两次成功 run 的工具文本与进度中。
- 唯一含已输入合成邮箱的本地文件是 ignored 原始 AX 快照（`.tmp/credential-c2/logs/snap-typed.json`、`snap-after-submit.json`，由 `agent-desktop` 原始快照产生）；它们**未提交**、已被 `.gitignore` 的 `.tmp/` 排除；已提交截图均在这些时刻之外拍摄并逐张复核。
- 生成的每任务 `browser-operator` 文件（`pi-subagents/agent/agents/browser-operator.md`、`extensions/superbot-browser/extension.mjs`、`binding.json`）在任务结束后全部 **absent**。
- 任务结束后无自有子代理 runner/node 进程残留，无自有 loopback browser 工具服务监听残留；App 浏览器 bridge 仅绑定本机回环。自有 App/fixture 进程均在验收后终止（见 §7）。
- `dummy key` 仅存在于隔离 `models.json` 与 `pi-subagents/agent/models.json`（本地运行配置，未提交），不在日志/状态/事件/证据中。

## 6. 验证命令与退出码

| 验证 | 命令（关键） | 退出码 | 结果 |
|---|---|---|---|
| 临时 gate-open 构建 | `CARGO_TARGET_DIR=/Volumes/work/anvil-target-credential-c2 RUSTUP_AUTO_INSTALL=0 cargo build --locked --offline -p anvil` | 0 | `Finished dev profile in 25.73s`；二进制 SHA 见 §2 |
| 全 Rust workspace | `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline --workspace` | 0 | **28 suites；1277 passed；0 failed；47 ignored**；`anvil` lib **623 passed；0 failed；19 ignored**（与 C1 后基线一致，C2 未改源码） |
| 前端 | 未改动前端文件 | — | 依赖 C1/B4 基线：tsc/build 通过，140 files / 1297 tests passed |
| 真实模型测试 | 未重跑 | — | 依赖 B4 基线（superbot 4/4、native dispatch 8/8、lifecycle 3/3）；C2 未改产品源码，真实桌面全链路已使用同一真实本机 magpie 端点 |
| 真桌面验收 | agent-desktop 隔离 App（单实例） | — | 场景 1–5 全部通过（见 §3） |
| 暂存/差异 | `git diff --cached --check -- . ':!docs/evidence/superbot-full-flow/credential-reuse/temp-build.diff'` | 0 | 干净；`temp-build.diff` 作为 unified diff 含标准上下文空行（与 B4 证据同类，不修改 diff 内容） |

## 7. 限制与未验证

- 仅 macOS arm64 隔离真桌面 + 临时 gate-open 测试构建；生产 `native_execution_enabled()` 仍 `false`、默认 `legacy`，未验证 Windows 10 22H2/Linux/macOS x64。
- 本地合成 fixture 仅用于验收：无真实网站、真实账户、真实凭据或外部网络；合成值虽非真实仍按秘密处理，未提交任何明文值。
- OTP 场景验证的是宿主在提交后识别二次验证页并强制 handoff + 新卡（字段含 `password`/`otp`）；未验证向 OTP 卡提交验证码后的二次登录流程。
- 错误密码/OTP/另一来源 handoff 任务保留在隔离 UI 的等待接管状态；应用没有针对 handoff 任务的单独“取消任务”按钮，本验收只取消弹窗（未提交新值/覆盖存储）。无主 Bot 完成结果，符合设计。
- 成功 `task-6` 的主 Bot 回复提到 browser 工具未暴露 HTTP 数字状态码；`task-19` 完成后主 Bot 后续文本出现一次既有的瞬时模型非 JSON 输出提示（`superbot: 模型输出无效：expected value at line 1 column 1`，B4 已记录同类非浏览器模型输出问题）；`task-19` 本身 completed、结果 `outcome:done` 且已交付 host_wake，截图 `06` 如实保留该提示。
- 未在 C2 重跑应用重启恢复；C1/B4 已覆盖重启中断/不重放；未单独复跑生产 `legacy` 浏览器 planner 或普通 `/chat` 浏览器路径（无产品源码改动）。
- 子代理 `browser` 登录页使用本地合成表单（同步成功页切换），未测试慢速 SPA/多步登录/无按钮 Enter 兜底的真实站点；C1 单元测试已覆盖这些分支与 fail-closed 行为。

## 8. 清理确认

- 自有隔离 App PID `76521`、fixture server PID `75525`/`80247` 均已终止；`ps` 扫描无 `credential-c2`/`AnvilDeskCred`/`fixture_server.py 1847x`/`bundle-final` 残留；`agent-desktop list-windows --app Anvil` 返回 `APP_NOT_FOUND`；`lsof` 无 18472/18473 监听；外部本地模型端点 `127.0.0.1:3425` 未触碰。
- 已移除临时 detached 工作树 `/Volumes/work/anvil-wt/anvil-credential-c2`、临时 target `/Volumes/work/anvil-target-credential-c2`、临时 `.app` wrapper `.tmp/credential-c2/AnvilDeskCred.app`；`git worktree list` 已无临时工作树。
- ignored `.tmp/credential-c2/` 保留本地原始脚本/日志/隔离测试数据供复核（未提交）；`.tmp/credential-reuse/c2/` 保留本地构建/全量测试日志。
- 未触碰 `/Applications/Anvil.app`、真实 `~/.anvil`/`~/.pi`/HOME、真实账户/凭据/桥/连接器/其他工作树/main；未 push、未合并 main；生产源码未含临时 gate 补丁。
