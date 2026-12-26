# CR2B 全面软件外部/相邻能力回归（真实桌面 + 真实 deepseek）

日期：2026-12-27（UTC+8）· 工作树 `/Volumes/work/anvil-wt/pi-superbot-integration` · 分支 `integration/pi-superbot-candidate`

代码 HEAD：`b50b931 (CR2B connector fix; UI rebuilt; Rust binary built from 860d576; fix frontend-only)` · 本记录/证据增量提交（见文末提交列表）

隔离临时构建：detached `anvil-app-external` @ `860d576`，仅 2 行临时 gate-open 补丁（`temp-build.diff`，不提交；生产 `native_execution_enabled()==false` / 默认 `legacy` 不变）；临时 worktree/target/.app/进程在收尾时清理。


## 1. 环境与范围

- macOS arm64 解锁 GUI + `agent-desktop`；隔离 `env -i` HOME/TMPDIR/ANVIL_DATA_DIR/ANVIL_WEBVIEW_DATA_DIR/ANVIL_FRONTEND_DIST/ANVIL_BUNDLED_PI_DIR/ANVIL_INITIAL_URL。
- Bundled Pi 1.11.0 + pi-subagents 0.91.0（staged `bundle-final`）；真实本机 magpie `http://127.0.0.1:3425/v1`，全部模型步骤使用真实模型 `magpie/auto/deepseek-v4.1-flash`（settings defaultProvider magpie / defaultModel auto/deepseek-v4.1-flash / thinking medium），无 fixture/mock provider/脚本模型覆盖；纯 UI/本地数据/失败关闭步骤不调模型。
- 隔离 catalog 复用 CR2A 两个模型行（provider-qualified default `pi|magpie/auto/deepseek-v4.1-flash` + bare discovered）与默认 `Default Agent`；初始 sessions/connectors/channels/mcp/skills 为空。
- 原始 prompt/completion/AX 留在 ignored `.tmp/comprehensive-app-other/{raw,logs,shots,run1}`；提交的 `metadata.json` 仅状态/计数/prefs/合成 ID/本地 fixture 路径，无原始正文/凭据/dummy key/真实路径；截图均为隔离窗口合成 UI。

## 2. 能力矩阵（真实桌面实机结果）

| 能力 | 结果 | 实测证据（截图/状态/数据） |
|---|---|---|
| Workbench `/` 真实动态数据 | **PASS** | 加载真实账本/目录数据：问候语、近7天0会话、Pi Agent 1.11.0 · 1/1 可用、MCP 0/0、连接器 0、Default Agent（model auto/deepseek-v4.1-flash, 0 skills/runs）、今日定时任务空态；R0-04 workbench marker；screenshot 01；layout-probe 1180x820 无横向溢出 |
| 全局搜索面板/动作导航/过滤 | **PASS** | 侧栏搜索按钮打开 palette（AX `搜索页面、Bot、任务…` + 15 项页面/动作）；输入 `MCP` 过滤只剩 `MCP 页面` 与 `添加 MCP 服务`；依次点击/回车动作：MCP 页面→`R0-08 mcp · /mcp`、新建对话→`R0-05 chat · /chat`、新建定时任务→`R0-10 schedules · /schedules`、管理本地运行时→`R0-12 settings · /settings`、Token 用量审计→`/settings` Observability（观测页真实空用量）；screenshot 15 |
| 侧栏/响应式折叠 | **PASS** | resize-window 860x720 后侧栏折叠为仅图标（导航文字/数量/底部账号隐藏；screenshot 12），layout-probe viewport=860x720 scrollWidth=860 overflow=false；恢复 1180x820 后侧栏恢复（screenshot 13，layout-probe 无溢出）。Superbot 右侧栏折叠/展开已在 CR2A 覆盖 |
| 主题 light/dark/system 切换与持久化 | **PASS** | Settings 通用主题单选：浅色→当前主题浅色 + 日志 `theme: mode=light resolved=light bg=oklch(99% .002 240)`；深色→`bg=oklch(16% .012 255)`；system 恢复跟随系统深色；重启后保持 light（日志 `theme-options: mode=light ... resolved=light`，实际 bg 浅色，screenshot 02/03/10/11） |
| 界面语言 zh/en 切换与持久化 | **PASS** | 原生 select 菜单（`--surface menu` 读取 menuitem）切到 English：标题 `Settings · Anvil`、日志 `i18n-options: language=en-US` / `i18n: language=en-US htmlLang=en-US`、设置/侧栏/按钮全部英文（screenshot 05/06/07/08/09）；重启后保持 en-US（`i18n: language=en-US`）；再经菜单切回简体中文，标题/标签恢复中文（screenshot 11） |
| closeToBackground / notifyOnCompletion 偏好持久化 | **PASS** | 通用页开关关闭 `关闭窗口时驻留后台`→preferences.json closeToBackground=false + notice `已关闭...`；关闭 `对话完成时通知`→notifyOnCompletion=false；重启后 preferences.json/开关状态保持（screenshot 10）；之后经 UI 恢复 theme=system/language=zh-CN/closeToBackground=true/notifyOnCompletion=true 验证写入（preferences.json 最终恢复；screenshot 11） |
| Settings 模型/运行时/观测加载与自定义模型校验 | **PASS** | 模型管理显示隔离 provider `magpie` 与 catalog 2 模型（`magpie/auto/deepseek-v4.1-flash` Default、`auto/deepseek-v4.1-flash` discovered），无密钥值；自定义模型表单空 ID 时保存按钮 disabled（前端拦截），填入 `cr2b-invalid-endpoint-check` + 端点 `ftp://example.invalid` 保存被 host 拒绝 `rejected: endpoint "ftp://example.invalid" must be an http(s) URL`，表单保留且 DB 仍仅 2 行（screenshot 07/14）；运行时页加载（默认项/权限/环境变量；Pi 内置行按 e7f30264 设计不提供管理行，显示未注册外部运行时，bundled Pi 1.11.0 在 Workbench/模型供应商显示）；观测页真实账本空用量/导出按钮（screenshot 08/09） |
| 连接器 `/connectors` 真实列表/校验/本地合成配置/切换/删除 | **PASS** | 加载真实 host 类型（邮件/Notion/钉钉文档）与空态（screenshot 16）；添加 Notion 合成连接器：空名称提示 `请填写显示名称`、缺令牌提示 `请填写集成令牌 / 个人访问令牌`（screenshot 17）；填入明显合成值、工作区备注、允许写入=禁止后保存成功，列表显示未校验/Notion/备注且不泄露令牌（raw snapshot grep 0；隔离 DB 配置仅本地，token 不在 UI；screenshot 18）；详情切换停用/启用并修复详情状态不刷新 bug（screenshot 19）；最后删除合成连接器，列表回到空态（screenshot 27；DB connectors 0） |
| Superbot 连接器动作 `list_connectors` / `read_connector` / `write_connector` 失败关闭 | **PASS** | 真实 deepseek 提示触发 list_connectors → task-3 completed detail `连接器：共 1 个（CR2B 合成测试连接器）` 无密钥（screenshot 24）；未知连接器 read_connector/write_connector 均被 prepare 拒绝：`no connector with id cr2b-unknown-connector`，未生成审批/任务（screenshot 25）；已配置合成连接器 + 未知工具 read_connector 被拒 `cr2b_fake_tool is not a tool of connector … (available: notion_search, notion_read_page, notion_create_page)`；allowWrite=false 时 write_connector(notion_create_page) 被拒 `connector … has allowWrite disabled in settings`，均无审批卡、无网络/凭据提示 |
| 渠道 `/channels` 真实列表/表单校验/本地合成禁用配置/删除 | **PASS** | 加载真实空态与钉钉机器人类型（screenshot 20）；表单空名称提示 `渠道名称 必填`、缺 AppKey 提示 `AppKey 必填`（screenshot 21）；填明显合成 DingTalk 值、取消勾选保存后立即启用后保存成功：卡片状态已停止/未连接，隔离 DB channels=1 enabled=0，配置为加密 blob，UI 不泄露 AppSecret（grep 0；screenshot 22）；删除二次确认后回到空态（screenshot 26；DB channels 0） |
| Superbot 渠道动作 `list_channels` / `send_channel` 失败关闭 | **PASS** | 真实 deepseek 触发 list_channels → task-16 completed detail `渠道：共 1 个（启用 0 个）：CR2B 合成钉钉渠道` 无密钥；send_channel 未知渠道被 prepare 拒绝 `找不到渠道：cr2b-unknown-channel`，已停用合成渠道被拒 `渠道已停用：CR2B 合成钉钉渠道`；无审批卡、无外发、无网络（screenshot 25） |
| MCP `/mcp` 本地合成 stdio fixture（添加/测试/探测/列表/移除） | **PASS** | 本地 Node stdlib JSON-RPC fixture（.tmp/comprehensive-app-other/mcp-fixture/server.mjs，无网络，声明 cr2b_echo/cr2b_status）；真实 UI 空名称校验 `请填写服务名称`、HTTP 远程非法地址校验（screenshot 29）；stdio 填入绝对 node 路径 + fixture 脚本 + 合成 env 键，测试连接返回 `连接成功，发现 2 个工具`，添加后隔离 `data/mcp.json` 持久化 env、catalog mcp state=connected、UI 显示 2 工具且 env 值不泄露（grep 0；screenshot 30/31）；卡片绑定探测再次 `连接成功，发现 2 个工具`（screenshot 32）；UI 删除二次确认后 `data/mcp.json` 清空、catalog mcp=0（screenshot 33）；无 toggle 启用/停用 UI（不支持，记录为配置增删+探测）。无外部 MCP/网络 |
| MCP 工具经聊天运行时调用（原生模式） | **PARTIAL** | 尝试在 /chat 用真实 deepseek 调用 `mcp__cr2b_local_fixture__cr2b_echo`；native runtime 启动参数显式含 `--no-mcp`（native_subagents::native_extension_args），模型无法看到该工具，仅回报 MCP 工具未加载并执行了 2 条本地只读排查命令；未伪造成功。MCP 能力通过 catalog 添加/测试/探测/移除与 UI 工具清单验证；legacy 模式聊天加载 MCP 未在本轮切换验证（NOT_RUN，保持 native 接受构建）。原始聊天留在 ignored .tmp |
| Skills `/skills` 本地合成 SKILL.md（创建/列表/编辑预览/搜索/无效校验/清理） | **PASS** | 空态加载真实 catalog（screenshot 34）；UI 新建 builder 空名称提示 `请填写 Skill 名称`，填名称/描述/正文创建 → 真实生成隔离 `data/skill/cr2b-synthetic-skill/SKILL.md`（YAML frontmatter），卡片列出 pi · valid + 描述 + 路径（screenshot 35）；打开编辑器显示 manifest、文件列表与正文预览（screenshot 36）；搜索过滤命中；在隔离 skill root 放入无 frontmatter 的 `cr2b-invalid-skill/SKILL.md` 后同步，catalog 标 `broken` + 原因 `SKILL.md has no YAML frontmatter`，页面不崩溃（screenshot 37）；删除无效目录再同步恢复 1 个 valid（screenshot 38）；/chat 输入 `/` 弹出命令与 Skill 菜单列出 `cr2b-synthetic-skill pi · Skill`（screenshot 39）；清理合成 skill 并同步后 catalog skills=0 / 空态 |
| 资源库 `/library` 真实产物列表/预览/搜索/重启持久化 | **PASS** | 空态；真实 deepseek 对话在当前隔离工作区创建 `cr2b-library-artifact.md`（内容 `# CR2B Library Artifact CR2B-LIBRARY-OK`），Library 以真实会话来源列出该文件（40 B），打开内联预览显示正文、路径、在文件夹显示/复制路径/导出按钮；搜索过滤有匹配与无匹配态；重启后 artifact 与预览来源仍在（screenshots 40–42/51；raw library-* / chat-lib-* / restart-library） |
| 会议 `/meetings` 页面/历史/详情/缺运行时 fail-closed/删除 | **PASS (本地页面与失败关闭；真实音频 BLOCKED)** | 录制页加载并显示音频设置/开始录制；日志明确 `no voice-activity runtime (libonnxruntime.dylib)` + `no bundled model found (ggml-large-v3-turbo-q5_0.bin)`，未崩溃；历史页空态→隔离合成会议记录（来源 import，仅测试 DB）列出→详情页显示标题/导出/删除/转写；转写点击显示 `请先准备本地模型。` 且不写转录；导出取消安全；删除二次确认后历史回空、meetings.sqlite3 表计数 0（screenshots 43–48；raw meetings-*/meeting-*）；真实麦克风录制/真实转写 BLOCKED（无音频设备/模型） |
| 通知设置测试按钮 + 后台完成 gate（桌面 best effort） | **PARTIAL** | Settings 显示 background-only 文案；`发送测试通知` 在窗口前台且 notifyOnCompletion 开启时点击：UI notice `测试通知已发送。` + host log `notifications: test notification sent`（20:05:25）；随后 /chat 真实模型 synthetic prompt 完成（turn 2.66s，`CR2B-BG-NOTIFY-OK`），在后台态完成时 **没有** `notifications: suppressed while the main window is focused and visible` 抑制行（focused turns 有 7 条抑制行）；OS Notification Center 条目未能通过 agent-desktop 观测（count 0；未读取真实 Notification Center DB），因此 OS 投递本身不宣称观察（screenshots 49–50；raw settings-notify-test-result / chat-bg-turn；同 final-e2e 证据）；偏好关闭/重启持久化已单独 PASS |
| 重启后偏好与资源库恢复 | **PASS** | TERM+重启同一隔离数据：preferences.json 保持 theme/language/closeToBackground/notifyOnCompletion（期间关闭/恢复验证写入），Settings 通用页英文/中文与开关状态恢复、日志 `i18n-options: language=zh-CN`/`theme-options: mode=system`；Library 恢复 artifact/预览；最终 preferences `{theme:system, language:zh-CN, closeToBackground:true, notifyOnCompletion:true}`（screenshots 10/11/51；raw restart-general/restart-settings-general/restart-library） |

## 4. 外部能力 BLOCKED/NOT_RUN 边界

- **BLOCKED** · 真实连接器账户/OAuth/工具调用（Gmail/Outlook/IMAP/Notion/钉钉文档等）：缺真实测试账号、网络与凭据；按 AGENTS 规则不 mock/不执行真实外发；UI 校验、合成本地配置、失败关闭动作已 PASS
- **BLOCKED** · 真实钉钉渠道连接/入站/出站消息：缺真实机器人凭据与网络；仅验证本地禁用合成配置与 list_channels/send_channel 失败关闭
- **NOT_RUN** · 外部真实 MCP 服务/网络：只使用本地 Node stdlib synthetic stdio fixture，无网络
- **BLOCKED** · 真实麦克风录音/真实音频转写模型：隔离环境无真实音频硬件与 whisper/onnxruntime 模型；会议页面/转写按钮按缺失运行时 fail-closed 并记录
- **PARTIAL** · OS 通知中心实际投递展示：host gate 决策与 suppression log 可观测，agent-desktop list-notifications 对隔离 App 返回 count 0；未访问真实 Notification Center DB，不宣称 OS 条目可见

## 5. 修复与回归

- b50b931 [CR2B] Refresh connector detail after toggling so re-enable works：修复 `/connectors` 详情对话框在点击停用/启用后只更新列表 view 而不更新 detail 快照，导致状态徽标与按钮标签保持旧值且第二次点击仍发送同一翻转（无法重新启用）。修复为同步刷新 detail row；新增 connectorsLive.test.tsx 回归测试（focused 9/9 通过）；重建临时前端后在真实桌面验证 停用→已停用/启用按钮，启用→未校验/停用按钮，DB enabled 状态一致（screenshot 19）。

## 6. 命令与退出码

| 检查 | 命令/结果 |
|---|---|
| frontend build (temp worktree) | `npm --prefix frontend run build` → exit 0 |
| anvil build (temp worktree, shared warm target) | `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo build --locked --offline -p anvil` → exit 0 (首次 101：ignored vendor/onnxruntime/lib 未复制到临时 worktree，复制缓存 dylib 后重跑 exit 0) |
| focused connector tests | `cd frontend && npx vitest run src/pages/connectors/__tests__/connectorsLive.test.tsx --maxWorkers=2` → exit 0, 1 file / 9 tests passed |
| frontend rebuild after fix (temp worktree) | `npm --prefix frontend run build` → exit 0 (frontend-build-fix1.exit=0) |
| full frontend regression (merged fix) | `cd frontend && tsc -b && vite build && vitest run --maxWorkers=4` → exit 0; 141 files / 1316 tests passed (1315 + 1 new connector detail toggle test) |
| full Rust workspace regression | `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline --workspace` → exit 0; 28 suites / 1296 passed / 0 failed / 47 ignored |
| browser runtime check | `node scripts/browser-runtime-check.mjs` → exit 0 ok:true |

## 7. 限制与未覆盖

- Connectors/Channels 外部真实账号能力未测试，保持 BLOCKED（缺真实账号/凭据/网络）：连接器 probe 未对任何真实服务执行；渠道未启用、未连接钉钉、未收发任何消息。
- MCP 本地 fixture 的 catalog 添加/测试/探测/移除 PASS；native 运行时聊天启动显式 `--no-mcp` 导致聊天内调用 MCP 工具不可用（PARTIAL，未切 legacy 验证）。无外部 MCP/网络服务。
- Skills 创建/扫描/编辑预览/无效校验/斜杠菜单 PASS；未通过导入文件夹（原生文件对话框）或绑定到新 Bot 执行 Skill 指令（NOT_RUN，属可选）。
- 临时构建首次 cargo build exit 101（ignored vendor/onnxruntime dylib 未在临时 worktree），复制既有本机缓存 dylib 后 build exit 0；生产 vendor 忽略状态未改。
- Library 验证列表/预览/搜索/来源/重启持久化；未在 GUI 实测导出文件到 exports 文件夹（保留了 UI 按钮与预览/路径检查）
- Meetings 使用隔离合成导入会议记录验证历史/详情/转写缺模型/导出取消/删除；真实音频录制与真实转写 BLOCKED（无设备/模型），未用真实麦克风
- Notifications 自动投递 OS banner 不可观测；focused suppression/test button/后台 gate 决策/偏好持久化有日志与 UI 证据（详见 final-e2e §6）
- 前端修复 b50b931 后重新构建临时 dist 并重跑全量：141/1316 通过；Rust 1296/47 ignored；runtime check 0
- 临时首次 cargo build 101 为 ignored vendor/onnxruntime dylib 未复制到临时 worktree，复制既有本机缓存 dylib 后 build 0（非产品 bug）

## 8. 提交与清理

- 证据提交后集成工作树 clean；临时 detached worktree `/Volumes/work/anvil-wt/anvil-app-external` 已移除（不在 git worktree list）；专用临时 target、temp `.app` 已删除；仅保留 ignored `.tmp/comprehensive-app-other` 原始日志/raw/shots
- own temp App/fixture PID 已退出；orphan `agent-desktop` PID 96937（cwd `.tmp/comprehensive-app-other`）已终止；ps 无 AnvilAppExternal/app-external/mcp-fixture/fixture 残留；未触碰真实 `/Applications/Anvil.app`、`~/.anvil`、`~/.pi`、真实账户/凭据/网络/通知中心
- 无 push/merge main/tag；production `native_execution_enabled()==false`、默认 legacy 未改
