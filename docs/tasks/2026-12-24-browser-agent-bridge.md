# 2026-12-24 Browser Agent 操作桥任务记录（BROWSER-AGENT-01 / BROWSER-02）

状态约定：TODO / DOING / REVIEW / PASS / FAIL / BLOCKED。PASS 仅由实际执行证据支持；真机跨层验收由协调者在隔离实例执行，未执行前不宣称真机验收通过。

## Task 状态

| Task | ID | 范围 | 状态 | 证据 / 说明 |
|------|----|------|------|-------------|
| 01 | [BROWSER-AGENT-01] | 浏览器面板 Agent 操作第一阶段（P0 全部 + P1/P2 接口预留） | REVIEW | 代码、Rust 单测、夹具/冒烟脚本、设计文档已完成；隔离实例真机验收待协调者执行 |
| 02 | [BROWSER-02] | 浏览器面板 Agent 能力 P1（弹窗、文件上传/下载、cookies/storage 授权、多 tab/window.open、登录+滑块验收夹具） | REVIEW | 代码、Rust 单测/JS 语法检查、夹具与验收脚本、设计文档已完成；隔离实例真机验收待协调者执行 |

## 实现范围

- 协议/CLI/错误语义：`src-tauri/src/bridge.rs` 成功保留 `value` 并加 `post_state`；错误带 `code`/`disposition:{delivered,retry}`/可选 `post_state`；CLI 退出码 0/1/2，`RENDER_CLI` usage 列出全部已实现新旧方法、参数和 CSS 像素坐标说明；页面 `run` 支持 Promise 并只 post 一次；宿主 `call` 按 `timeoutMs`/`durationMs`/`holdMs` 动态放宽等待（默认 15s，waitFor 可到 60s+margin），超时清理 pending 并返回结构化错误。
- 页面 runtime：抽到 `src-tauri/src/browser_runtime.js`（`include_str!` 注入，`node --check` 通过），保留旧 action UI/右键菜单/状态上报；新增 refMap/目标解析、异步 action、指针/鼠标双路径、drag 真实时间分步、hover/dblclick/longPress、完整键盘、paste 插入、evaluate 序列化与只读护栏、snapshot 增强与占位、wait 探针、snapshot overlay。
- 宿主：`src-tauri/src/browser.rs` 新增 `BrowserError`/`CallReply`/`timeout_for`/`disposition` 语义、`waitFor`/`waitForFunction` 宿主轮询、`evaluate`/`boundingBox`、剪贴板备份-恢复 paste、`screenshot`（格式/质量控制、CSS 裁剪、fullPage 滚动拼接、snapshotImage 覆盖层清理、macOS WKWebView `takeSnapshotWithConfiguration`、Windows WebView2 CapturePreview、Linux 明确平台错误）；新增 macOS `NSPasteboard` 剪贴板实现；Windows PowerShell 文本剪贴板；Linux wl-copy/xclip/xsel 剪贴板或明确错误。
- 依赖：`src-tauri/Cargo.toml` 新增纯 Rust `image`（png/jpeg，无默认特性）与 macOS `objc2-app-kit`/`objc2-web-kit`（关闭默认特性，启用 NSImage/NSBitmapImageRep/NSPasteboard/WKSnapshotConfiguration/WKWebView 等所需特性），更新 `Cargo.lock`；保持 `--locked`。
- 夹具与脚本：`scripts/browser-fixtures/{index.html,iframe.html,fixture.js,download.txt,server.mjs}`、`scripts/browser-agent-smoke.mjs`。
- 文档：`docs/superpowers/specs/2026-12-24-browser-agent-bridge-design.md`、本任务记录。

## API（已实现，CLI 均可用）

导航/标签：`open`/`navigate`、`tabs`、`newTab`、`selectTab`、`closeTab`、`close`、`back`/`forward`/`reload`。
查询：`text`、`title`、`url`、`html`、`metrics`（增强 scrollX/dpr/devicePixelRatio/contentWidth/contentHeight）、`snapshot`、`boundingBox`。
动作：`click`、`fill`、`hover`、`dblclick`、`longPress`、`mouseMove`、`mouseDown`、`mouseUp`、`drag`、`press`、`keyDown`、`keyUp`、`paste`、`scroll`、`wait`、`menu`、`hint`。
等待/求值/截图：`waitFor`、`waitForFunction`、`evaluate`、`screenshot`（`capture` 作为别名保留）。

## [BROWSER-02] P1 实现范围

- 多 tab/窗口：`tabs` 增加顶层 `active` 对象（保留 `tabs/activeId/open/port` 与每个 tab 的 `url/title/active`）；`selectTab`/`switchTab` 共用解析（`id`/`tabId`/`tab`，`title`/`url` 精确优先再大小写不敏感子串，`index` 0 起始）；`on_new_window` 对 http/https/file/about 的 `window.open`/`target="_blank"` 建新 tab，其它 scheme 拒绝。
- 弹窗：页面 runtime 在页面脚本前包装 `alert/confirm/prompt`，保留原生方法；默认 `auto:false` 调 native 并记录；`setDialogPolicy {auto,accept,promptText}` 自动记录回答；`dialog {action,text,once}` 设置下一次一次性策略，`dialog {id,action}` 对已执行记录写 `followup` 并明确 `applied:false`；`dialogs {clear}` 返回最近 200 条 `{id,type,message,defaultValue,response,at,handled}`。
- 上传/拖放：宿主 `set_input_files`/`drop_files` 校验绝对路径、单文件 ≤25 MiB、总 ≤50 MiB、≤64 文件，二进制安全 base64 传页面；页面 `DataTransfer`/`File` 赋给 `<input type=file>` 并派发 input/change，或派发 dragenter/dragover/drop 携带 files；错误 `param_error`/`file_read_failed`/`target_not_found`/`wrong_input_type`，不泄露文件内容。
- 下载：宿主下载目录状态与记录，`setDownloadDir`（默认 `~/.anvil/downloads`）、`downloads {clear}`、`waitForDownload {timeoutMs,pathContains,count}`、显式 `download {url|ref|selector|text,filename,path}`；页面 capture click 拦截 `a[download]`/`a[href^="blob:"]`/`a[href^="data:"]`/`[data-download-url]`，fetch/解码后 `type:"download"` 回宿主按 token/tab 校验落盘，文件名 sanitize 防路径穿越、重名唯一化、大小上限 25 MiB；错误/超时 disposition 与 post_state 语义保留。
- cookies/storage：宿主与页面双重 `authorize:true` 校验，否则 `authorization_required` + `not_delivered`/`safe`；只操作当前顶层页面 origin；cookies 仅 document.cookie 可见非 HttpOnly（list/set/clear，域名限制当前 host/父域，path/expires/sameSite/secure 校验）；storage 支持 local/session 的 get/set/remove/clear 与结构化 `storage_unavailable`；`redact_params` 与日志不写 cookie/storage 值。
- 夹具/脚本：`scripts/browser-fixtures/{login.html,login.js,window-target.html}`、`index.html`/`fixture.js` 增加 P1 上传/拖放/下载/弹窗/window.open 控件；`server.mjs` 提供新路由；新增 `scripts/browser-agent-login-acceptance.mjs`（只走 `anvil-browser.mjs` CLI + 本地夹具，输出每步命令/退出码/产物与 JSON，失败 exit 1、缺配置/CLI exit 2，不打印凭据）；`scripts/browser-agent-smoke.mjs` 扩展 P1 覆盖。
- 文档：更新 `docs/superpowers/specs/2026-12-24-browser-agent-bridge-design.md` 第 4.7–4.11、5、6 节与 `RENDER_CLI` usage/头部注释；未实现 P2 方法不写入 usage。

### [BROWSER-02] 新增 API（CLI 均可用）

- 标签/弹窗：`switchTab`（`selectTab` 别名，支持 id/tabId/tab/title/url/index）、`setDialogPolicy`、`dialogs`、`dialog`。
- 上传：`setInputFiles`、`dropFiles`。
- 下载：`setDownloadDir`、`downloads`、`waitForDownload`、`download`。
- 授权数据：`cookies`、`storage`（均必须 `authorize:true`）。

## 测试与验证命令（实际结果）

> 环境：macOS arm64（Darwin 24.4.0）；`CARGO_TARGET_DIR=/Volumes/work/anvil-target`；测试期间临时软链 `frontend/dist` 与 `vendor` 到主仓库只读资源，提交前已删除。

- `node --check src-tauri/src/browser_runtime.js`：exit 0（JS 语法通过）。
- `node --check scripts/browser-fixtures/fixture.js && node --check scripts/browser-fixtures/server.mjs`：exit 0。
- `node --check scripts/browser-agent-smoke.mjs`：exit 0。
- `cargo test --locked -p anvil --offline -- browser::`：exit 0；19 passed / 0 failed（browser 模块用例；含新增结构化错误/disposition、动态超时、URL/truthiness、页面脚本与密码脱敏、截图格式/单位换算、旧兼容用例）。
- `cargo test --locked -p anvil --offline -- bridge::`：exit 0；3 passed / 0 failed（RPC 响应兼容、CLI usage 完整、审计脱敏）。
- `cargo test --locked -p anvil --offline -- browser:: bridge::`：exit 0（34 passed 包含匹配到的 channels::bridge 同名过滤用例；新增 22 条均通过）。
- `cargo test --locked -p anvil --offline --test host_contract`：exit 0；30 passed / 0 failed（权限/capability/browser-pane 契约未变）。
- `cargo check --locked -p anvil --offline`：exit 0（仅有原有/非阻塞 warning）。
- 夹具服务器冒烟：`node --input-type=module -e "import { startFixtureServer } ..."` 启动随机端口并取回 index/iframe，输出 `{indexOk:true,iframeOk:true}`，exit 0。
- `HOME=<空临时目录> node scripts/browser-agent-smoke.mjs`（无 `~/.anvil/browser.json`，不接触真实 Anvil）：输出缺少配置提示，exit 2。
- 说明：`cargo metadata --offline` 曾报告未缓存 Linux 依赖 `alsa`，但 `cargo check/test -p anvil --offline`（macOS 目标）正常通过；`Cargo.lock` 已更新为新增 `image`/`objc2-*` 直接依赖及缓存内版本（`bit-vec 0.10.2`、`toml_edit 0.25.4`、`image 0.25.10`、`moxcms`、`pxfm`、`zune-core`、`zune-jpeg`、`byteorder-lite`）。

### [BROWSER-02] P1 实际测试结果

> 环境：macOS arm64；`CARGO_TARGET_DIR=/Volumes/work/anvil-target`；测试期间临时软链 `frontend/dist` 与 `vendor` 到主仓库只读资源，提交前已删除；未触碰主仓库文件（只读资源软链除外，清理后 `git status` 无残留）。

- `node --check src-tauri/src/browser_runtime.js`：exit 0。
- `node --check scripts/browser-fixtures/fixture.js && node --check scripts/browser-fixtures/login.js && node --check scripts/browser-fixtures/server.mjs`：exit 0。
- `node --check scripts/browser-agent-smoke.mjs && node --check scripts/browser-agent-login-acceptance.mjs`：exit 0。
- 夹具服务器路由冒烟（随机端口 GET `/`、`/login.html`、`/login.js`、`/window-target.html`）：全部 200，exit 0。
- `HOME=<空临时目录> node scripts/browser-agent-login-acceptance.mjs --screenshot-dir <tmp>`：缺 CLI 提示，exit 2（未接触真实 Anvil）。
- `cargo test --locked -p anvil --offline -- browser:: bridge::`：exit 0；42 passed / 0 failed（包含 browser 新单测：base64/上传 staging 与大小限制、下载文件名 sanitize/路径安全/记录/失效 base64/25MiB 上限、dialog/upload/download/cookie/storage runtime 片段、switchTab alias 解析与错误 disposition、cookies/storage 授权 guard、p1 错误与 new_window scheme 过滤；另含 bridge RPC/CLI usage/审计脱敏及同名过滤 `channels::bridge`）。
- `cargo check --locked -p anvil --offline`：exit 0（仅有原有/非阻塞 warning）。
- 未执行：真实隔离 Anvil 实例上的 smoke / login-acceptance（未启动/操作 `/Applications/Anvil.app` 或用户运行中的 Anvil）。

## 真实端到端验收（待协调者，隔离实例）

本次任务未启动/未操作真实用户 `/Applications/Anvil.app`，Smoke/验收脚本未对真实用户实例执行。协调者需在隔离 Anvil 实例（独立 `HOME`/数据目录/Pi 配置、面板已打开并上报 bounds、`~/.anvil/browser.json` 指向隔离实例端口）运行：

```bash
node scripts/browser-agent-smoke.mjs --screenshot-dir <isolated-evidence-dir>
node scripts/browser-agent-login-acceptance.mjs --cli <isolated ~/.anvil/bin/anvil-browser.mjs> --config <isolated browser.json> --screenshot-dir <isolated-evidence-dir>
```

- Smoke（P0+P1）：检查 `~/.anvil/browser.json` → 打开夹具 tab → P0 观察/指针/键盘/延迟等待/只读 evaluate/截图覆盖层/fullPage/metrics → P1 弹窗 auto/one-shot 与 `dialogs`、cookies/storage 授权拒绝与授权读写、`setInputFiles`/`dropFiles`、`setDownloadDir`/点击下载/data+blob 下载/显式 `download`/`waitForDownload`/`downloads`、`#blank-link`/`#open-window` 新 tab 的 `tabs`/`switchTab`（id/url/title/index）/`closeTab`；输出 JSON（含每步退出码、截图路径）0/1 退出。
- Login acceptance：只通过 CLI + 本地夹具完成 open(`login.html`) → snapshot → fill 账号/密码（脚本输出与步骤参数脱敏）→ click 登录 → waitFor 滑块可见 → 按真实时长+jitter 拖到最右 → waitFor 成功页/文本与 title 校验 → screenshot 落盘 → 只读读取滑块 `intermediateSteps`/`maxProgress` 并断言阈值；输出 JSON（每步命令/脱敏参数/退出码/产物路径），失败 exit 1，缺 CLI/配置 exit 2；不打印凭据。
- 需保存 JSON、截图尺寸/DPR 与 fixture 状态证据；若隔离实例缺少可用桌面/面板 bounds 导致失败，按现场证据记 BLOCKED/FAIL，不用 mock 冒充。

## 阶段 2 待办（P2 / 未实现）

- 浏览器 Agent 剩余 P1 预留：跨域 iframe 受控代理（宿主/CDP 或页面桥）、多 tab 串行队列/接管授权（control generation）、网络请求拦截/等待、大文件下载分块/续传、WebView 原生下载事件接管。
- P2 / `[BROWSER-03]`：审计日志接入（`redact_params` 已扩展但未接新审计链路）、域白名单、隔离 profile、`handOff`、可信物理输入、可访问性树深度/虚拟滚动、录屏、截图自动裁剪/OCR、脚本隔离世界、长期会话 profile/下载管理。
- 未实现方法未写入 `RENDER_CLI` usage；下一阶段实现时再补 usage、权限与验收用例。
