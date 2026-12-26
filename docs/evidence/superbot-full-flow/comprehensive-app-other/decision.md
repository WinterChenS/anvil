# CR2B 全面软件外部/相邻能力回归（真实桌面 + 真实 deepseek）

日期：2026-12-27（UTC+8）· 工作树 `/Volumes/work/anvil-wt/pi-superbot-integration` · 分支 `integration/pi-superbot-candidate`

代码 HEAD：`860d576` · 本记录/证据增量提交（见文末提交列表）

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

## 6. 命令与退出码

| 检查 | 命令/结果 |
|---|---|
| frontend build (temp worktree) | `npm --prefix frontend run build` → exit 0 |
| anvil build (temp worktree, shared warm target) | `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo build --locked --offline -p anvil` → exit 0 (首次 101：ignored vendor/onnxruntime/lib 未复制到临时 worktree，复制缓存 dylib 后重跑 exit 0) |
