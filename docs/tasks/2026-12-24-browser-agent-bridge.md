# 2026-12-24 Browser Agent 操作桥任务记录（BROWSER-AGENT-01 / BROWSER-02 / BROWSER-03）

状态约定：TODO / DOING / REVIEW / PASS / FAIL / BLOCKED。PASS 仅由实际执行证据支持；真机跨层验收由协调者在隔离实例执行，未执行前不宣称真机验收通过。

## Task 状态

| Task | ID | 范围 | 状态 | 证据 / 说明 |
|------|----|------|------|-------------|
| 01 | [BROWSER-AGENT-01] | 浏览器面板 Agent 操作第一阶段（P0 全部 + P1/P2 接口预留） | PASS | 代码、Rust 单测、夹具/冒烟脚本、设计文档已完成；隔离实例真机验收待协调者执行 |
| 02 | [BROWSER-02] | 浏览器面板 Agent 能力 P1（弹窗、文件上传/下载、cookies/storage 授权、多 tab/window.open、登录+滑块验收夹具） | PASS | 代码、Rust 单测/JS 语法检查、夹具与验收脚本、设计文档已完成；隔离实例真机验收待协调者执行 |
| 03 | [BROWSER-03] | 浏览器面板 Agent 能力 P2（handOff、审计/策略、隔离 profile、可信/headed 输入）及收尾文档/测试 | PASS | 代码、Rust 单测、JS/脚本语法检查、无真实桌面失败语义测试、设计与任务文档已完成；真机桌面（含 macOS Accessibility 可信输入）验收待协调者执行 |
| 04 | [BROWSER-04] | 修复页面 runtime `handle()` 内 `var setValue` 遮蔽外层 `setValue` helper 导致 `fill` 抛 `setValue is not a function` | PASS | 变量改名 `storedValue` + Node 最小 DOM stub 回归脚本 + Rust 静态单测；`node --check`、回归脚本与 `cargo test --locked -p anvil --offline -- browser:: bridge::` 通过；隔离实例真机复验待协调者重跑 |
| 05 | [BROWSER-05] | 修复验收脚本真机隔离问题：夹具服务器与同步 CLI 调用同进程导致事件循环阻塞；pointer/mouse slider 及 hover/dblclick/longPress 未先滚动到视口内 | PASS | 默认夹具改为独立子进程（`startFixtureServerProcess`，保留 `startFixtureServer`）；slider/交互目标先 `scrollIntoView` 并断言 bbox 在视口内；`node --check`、子进程阻塞取页冒烟、`server.mjs` 直接监听输出 JSON、缺 CLI exit 2 验证通过；真机隔离复验待协调者执行 |
| 06 | [BROWSER-06] | 修复同步弹窗策略优先级：`dialog {action, once:true}` 一次性策略必须优先于 `setDialogPolicy {auto:true}` 并在消费后清理 | PASS | `currentDialogPolicy()` 改为 one-shot > auto > native + fake DOM 行为回归覆盖 + Rust 静态顺序断言；`node --check`、回归脚本与 `cargo test --locked -p anvil --offline -- browser:: bridge::` 通过；真机 smoke 复验待协调者重跑 |
| 07 | [BROWSER-07] | 修复浏览器动作审计/响应 `post_state.textSummary`、`page text` 与动作 overlay 泄露页面内 agent UI 文案/密码前缀的问题 | PASS | `collectVisibleText` 共享文本 helper 排除 `[data-anvil-ui]`/动作/右键/快照/handoff overlay；密码 `fill` 标签改为 `输入密码`，`shortOf`/`ariaName`/`describe` 对密码框不读 `value`；fake DOM 回归与 Rust 静态单测通过；真机复验待协调者重跑 |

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

## [BROWSER-03] P2 实现范围

- 人工接管 `handOff`：`handOff {reason?, resume?}` 校验参数；非 resume 宿主 show/unminimize/set_focus 主窗口并 emit `anvil://browser-show`（含 url/tabId/handoff/reason）把右侧浏览器面板带到前台，页面 runtime 插入固定顶部提示层 `data-anvil-ui="handoff"`、`pointer-events:none`、文案「需要人工处理：…」，返回 `{handedOff:true,active:true,resumed:false,reason,url,title}` + `post_state`；宿主按 tab 记录 reason，页面导航/重载后 on_page_load(Finished) 重放；`resume:true` 清除页面层与宿主状态并返回 `resumed:true`；closeTab/close 清理记录；提示层不阻断操作。
- 审计：bridge dispatch 对每次 RPC（`audit` 自身除外）追加脱敏 JSONL，路径优先级 policy.auditFile > `ANVIL_BROWSER_AUDIT_FILE` > `$HOME/.anvil/browser-audit.jsonl`（Windows USERPROFILE，无 home 回退 temp）；条目 `{at,method,params(redacted),ok,code?,disposition?,error?,post_state?,beforeScreenshot?,afterScreenshot?,auditError?}`；内存保留最近 2000 条，文件失败只 stderr 不吞动作；`audit {limit?, clear?}` 返回最近条目或清空内存+删除审计文件；`redact_params` 扩展递归脱敏 `value/data/base64/upload/upload content/password/passwd/secret/token/cookie/authorization/credential` 等键，保留文件路径但不写文件内容。
- 动作前后截图：参数主形式 `audit:{before?:true|string, after?:true|string}`（兼容顶层 `screenshotBefore/screenshotAfter`）；直接调用既有 screenshot 逻辑，默认目录 `<审计文件父目录>/browser-audit-shots`，成功路径写审计条目与响应 `post_state` 的 `beforeScreenshot/afterScreenshot`，失败不阻断动作并写 `auditError`；内部截图不递归触发审计，`screenshot` RPC 本身单次审计。
- 安全策略：`setPolicy`/`policy`（进程内存）支持 `{allowedDomains, requireConfirm, audit, auditFile}`，`{}`/空恢复默认（allow all、confirm false、audit true）；域名白名单精确 host + `*.example.com` 子域（大小写不敏感、忽略端口、about:blank/file 需显式模式、`*` 允许全部），对 `open/navigate/newTab` 预检且 `window.open` 新 tab 在 Browser::new_tab 再检，拒绝 `policy_denied`/`not_delivered`/`safe`/已有 `post_state` 且不导航；`requireConfirm:true` 对非只读 evaluate、cookies/storage 变更、download/setDownloadDir/setInputFiles/dropFiles/paste 强制顶层 `confirm:true`，否则 `confirmation_required`/`not_delivered`/`safe` 并提示动作名；旧默认不变。
- 隔离 profile：`profile:"shared"|"isolated"`（别名 `isolated:true`、`taskId`）用于 `newTab/open/navigate` 新建路径；Tab 记录 profile 并在 `tabs/newTab/switchTab` payload 每个 tab 与 active 返回；isolated 在 `WebviewBuilder::incognito(true)` 创建（macOS nonPersistent / Windows WebView2 私有模式 / Linux 非持久），不复用 shared cookie/storage；`open` 显式 isolated/其它 profile 与 active 或指定 tab 不匹配时新建对应 profile tab，不修改 shared tab；默认无 profile 的 open 行为不变；`window.open` 新 tab 继承 opener profile；关闭销毁引擎数据。
- 可信/headed 输入：主字段 `inputMode:"synthetic"|"trusted"`（别名 `trusted:true`、`headed:true`），非法/冲突 `param_error`；默认 synthetic 保持 DOM 事件路径（isTrusted=false）；trusted 支持 click/mouseMove/mouseDown/mouseUp/hover/dblclick/longPress/drag/scroll/press/keyDown/keyUp，其它动作带 trusted 返回 `trusted_input_unavailable` 不静默降级；宿主将 pane CSS 坐标 + bounds + 主窗口 inner_position/outer_position + scale_factor 换算为物理/逻辑屏幕坐标；macOS 用 raw CoreGraphics CGEvent（AXIsProcessTrusted 检查 Accessibility；CGEvent 用逻辑点），Windows 用 windows-sys SendInput（物理像素+虚拟桌面归一化，Cargo feature 增加 `Win32_UI_Input_KeyboardAndMouse`，无新 crate/lock 变化），Linux 无实现 `trusted_input_unavailable`；前台/权限/面板可见性预检失败返回 `trusted_input_unavailable`/`headed_required` + `not_delivered`/`safe` 并提示 handOff，发送任何事件前失败；非调用平台保留编译 stub。
- CLI/文档/脚本：`RENDER_CLI` 头部/usage 列出全部最终方法（含 handOff/setPolicy/policy/audit/profile/inputMode/audit 截图参数）和限制；设计文档更新 P0/P1/P2 API 表、4.12–4.15、错误/脱敏/限制、验收命令与退出码；smoke 脚本追加 P2 安全无桌面检查（policy/confirmation/handOff banner+resume/isolated tab/audit 列表/invalid inputMode/不支持 trusted 动作失败语义），登录+滑块脚本保持原样可用；未启动/未操作真实 Anvil。

### [BROWSER-03] 新增 API（CLI 均可用）

- 接管/策略/审计：`handOff {reason?, resume?}`、`setPolicy {allowedDomains?, requireConfirm?, audit?, auditFile?}`、`policy`、`audit {limit?, clear?}`。
- 跨方法字段：`open`/`navigate`/`newTab` 的 `profile`（`shared|isolated`，别名 `isolated?:true`、`taskId`）；指针/键盘动作的 `inputMode`（`synthetic|trusted`，别名 `trusted?:true`、`headed?:true`）；任意动作的 `audit:{before?,after?}`（别名 `screenshotBefore`/`screenshotAfter`）与顶层 `confirm:true`。
- 新错误码：`policy_denied`、`confirmation_required`、`trusted_input_unavailable`、`headed_required`（均带 `disposition:{delivered:"not_delivered",retry:"safe"}` + 可用 `post_state`）。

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

### [BROWSER-03] P2 实际测试结果

> 环境：macOS arm64（Darwin 24.4.0）；`CARGO_TARGET_DIR=/Volumes/work/anvil-target`；环境变量 `ORT_STRATEGY=system`、`ORT_LIB_LOCATION=<main repo>/vendor/onnxruntime/lib`、`CMAKE_PROJECT_INCLUDE=<main repo>/scripts/whisper-portable.cmake`；测试期间临时软链只读 `frontend/dist`、`vendor`，提交前清理；未启动/操作真实 Anvil，未访问外网。

- `node --check src-tauri/src/browser_runtime.js`：exit 0。
- `node --check scripts/browser-fixtures/fixture.js && node --check scripts/browser-fixtures/login.js && node --check scripts/browser-fixtures/server.mjs`：exit 0。
- `node --check scripts/browser-agent-smoke.mjs && node --check scripts/browser-agent-login-acceptance.mjs`：exit 0。
- `cargo test --locked -p anvil --offline -- browser:: bridge::`：exit 0；48 passed / 0 failed（包含 P2 新单测：审计 JSONL 写入/脱敏/不递归/clear 清内存与文件/错误条目 auditError、域名白名单/确认/默认恢复、profile 参数/tab metadata/incognito 标志、handOff 参数校验/页面 banner 片段/审计截图参数与默认目录、inputMode/别名/冲突/可信输入预检错误码与坐标换算、bridge CLI usage 与嵌套脱敏）。
- `cargo test --locked -p anvil --offline --test host_contract`：exit 0；30 passed / 0 failed（注册命令/ACL/capability/browser-pane 契约未变）。
- `cargo check --locked -p anvil --offline`：exit 0（仅有原有/非阻塞 warning；本任务未引入新 Cargo 依赖，Cargo.lock 未变）。
- Windows trusted 输入模块用 `windows-sys 0.61`（新增 feature `Win32_UI_Input_KeyboardAndMouse`，已有 `Win32_UI_WindowsAndMessaging`）在 `x86_64-pc-windows-msvc` target 下以临时最小 crate 单独 `cargo check` 通过；整仓 Windows 交叉编译未执行（本机缺 Windows SDK/`assert.h` 导致依赖 ring C 构建失败），Windows 真机验收待协调者。
- 未执行：真实隔离 Anvil 实例上的 smoke / login-acceptance；真实桌面 trusted 指尖/键盘输入（macOS 需 Accessibility 权限，Windows SendInput 需 Windows 真机）；Linux 编译/运行路径仅按 cfg stub 审查。未使用 mock 或静态 UI 冒充真机验收。

## [BROWSER-04] 修复记录与实际测试结果

- 根因：`src-tauri/src/browser_runtime.js` 的 `handle()` storage `set` 分支声明 `var setValue;`，`var` 函数作用域提升覆盖外层 `function setValue(el, value)`，导致同一 `handle()` 内 `fill` 调用 `setValue(field.el, text)` 时 `setValue` 为 `undefined`。
- 修复：storage `set` 分支局部变量精确改名 `storedValue`（保留外部 `setValue` helper 语义不变）；扫描 runtime 全部函数作用域，确认无其它内部 `var` 遮蔽外层 helper/顶层绑定（唯一命中即 `var setValue`）。
- 回归测试：新增 `scripts/browser-runtime-check.mjs`，在轻量 fake DOM（`document`/`window`/`Element`/`HTMLInputElement` 等）中用 Node `vm` 执行注入占位符后的 runtime，调用 `window.__anvilBrowser.run(...)` 实际走通 `fill`（值写入、input/change 事件、focus、回复 `ok:true`）与 `storage set/get`（`storedValue` 序列化/读取正确）；同时在 `src-tauri/src/browser.rs` 增加 `browser_runtime_fill_does_not_shadow_set_value_helper` 静态单测，断言存在 `function setValue(el, value)`、无 `var setValue`、`fill` 调用 `setValue(field.el, text)` 且 storage `set` 使用 `storedValue`。
- 实际命令与结果：
  - `node --check src-tauri/src/browser_runtime.js`：exit 0（Node v22.19.0，位于 `~/.nvm/versions/node/v22.19.0/bin/node`）。
  - `node --check scripts/browser-runtime-check.mjs && node --check scripts/browser-agent-smoke.mjs && node --check scripts/browser-agent-login-acceptance.mjs`：exit 0。
  - `node scripts/browser-runtime-check.mjs`：exit 0，输出 `{"ok":true,...}`，`fill` 回复 `ok:true`、target `input: Email`、value `filled by runtime check`、events `["input","change"]`，storage `set/get` 通过。
  - `cargo test --locked -p anvil --offline -- browser:: bridge::`（`CARGO_TARGET_DIR=/Volumes/work/anvil-target`，临时软链主仓库只读 `frontend/dist`/`vendor` 后已清理）：exit 0；49 passed / 0 failed（含新增静态单测）。
- 未执行：未启动桌面 App/未操作真实用户 Anvil；隔离实例 `scripts/browser-agent-login-acceptance.mjs` 真机复验待协调者重跑。

## [BROWSER-05] 验收脚本修复记录与实际测试结果

- 根因 1：`browser-agent-smoke.mjs` / `browser-agent-login-acceptance.mjs` 默认用 `startFixtureServer(0)` 在当前 Node 进程启动夹具 HTTP 服务器，但后续 `runCli()` 使用 `spawnSync` 同步阻塞事件循环，浏览器请求无法被响应，第一页 loading 直到 `waitForFunction` 超时。改为在 `scripts/browser-fixtures/server.mjs` 导出 `startFixtureServerProcess(port, options)`：用 `spawn(process.execPath, [server.mjs, port], {stdio:['ignore','pipe','pipe']})` 启动独立子进程，读取 stdout 首行 JSON 的 `url/port`，持续 drain stdout/stderr，处理启动超时、子进程提前退出和 spawn error，`close()` 先 SIGTERM 等待退出并在 2s 后 SIGKILL 兜底；传 `--base-url` 时仍不启动子进程，原 `startFixtureServer` 保留。
- 根因 2：`browser-agent-smoke.mjs` 在点击 iframe/shadow 后页面已滚动，直接用 `boundingBox` 的 viewport 坐标拖 slider；slider 在视口外（y 负）时 pointerdown 落到 documentElement，`fixtureState.sliderPointer` 保持 0。现读取 slider bbox 前用只读 `evaluate` 执行 `scrollIntoView({block:'center', inline:'center'})`，再 `waitForFunction` 确认目标在视口内并断言 `boundingBox` 不越界；pointer/mouse slider 与 hover/dblclick/longPress 目标都走同一滚动+断言流程，仍保留 `sliderPointer > 50` / `sliderMouse > 50` 与 fixture 交互断言。登录验收同样先滚动 `#captcha-track` 并断言 thumb/track 在视口内再拖拽。
- 实际命令与结果（Node v22.19.0，`/Users/winterchen/.nvm/versions/node/v22.19.0/bin/node`）：
  - `node --check scripts/browser-fixtures/server.mjs && node --check scripts/browser-agent-smoke.mjs && node --check scripts/browser-agent-login-acceptance.mjs`：exit 0。
  - 子进程夹具冒烟（`startFixtureServerProcess(0)`，父进程 `spawnSync` 阻塞期间用子进程 fetch `/index.html` 与 `/login.html`）：两页 200，`close()` 后子进程退出，`close()` 可重复调用；原 `startFixtureServer(0)` 进程内仍返回 200：exit 0。
  - `node scripts/browser-fixtures/server.mjs 61618` 直接运行：首行输出 `{"port":61618,"url":"http://127.0.0.1:61618/"}`，SIGTERM 正常退出（61617 被本机现有进程占用，未触碰该进程）。
  - `HOME=<临时目录>` 缺 CLI 分别运行两个验收脚本：均快速 exit 2（`anvil-browser CLI not found`），无挂起，未读取/触碰用户真实配置或 `/Applications/Anvil.app`。
- 限制：未对正在运行的隔离 Anvil 实例执行 smoke/login 真机复验；由协调者按上方隔离实例命令重跑。

## [BROWSER-06] 修复记录与实际测试结果

- 根因：`src-tauri/src/browser_runtime.js` 的 `currentDialogPolicy()` 原先先判断 `dialogPolicy.auto`，当 auto policy 已开启时直接返回 `policy`，永远不会读取/清理 `dialogOneShot`，导致 `setDialogPolicy {auto:true, accept:true}` 之后的 `dialog {action:'dismiss', once:true}` 被忽略，`confirm` 仍返回 `true`（真机 smoke 的 `one-shot confirm dismissed` 超时失败）。
- 修复：明确优先级为 **one-shot > auto policy > native**：`currentDialogPolicy()` 先消费并清空 `dialogOneShot`，无 one-shot 时再走 `dialogPolicy.auto`，两者都没有时返回 `null` 调用保存的 native dialog；返回的 `mode` 保持 `one_shot` / `policy`，`setDialogPolicy`/`dialogs` 的 `policy` 与 `oneShot` 返回结构不变。one-shot `dismiss` 对 confirm 返回 `false`、prompt 返回 `null`、alert 返回 `undefined`；one-shot `accept` 对 confirm 返回 `true`、prompt 返回 `text ?? defaultValue`；随后恢复 auto（或 native）规则。
- 回归测试：
  - `scripts/browser-runtime-check.mjs` 的 fake DOM/vm 脚本新增 native dialog mock 与行为断言，实际调用 `window.__anvilBrowser.run(...)` 验证：默认 auto:false/无 one-shot 时调用 native 并记录 `handled:'native'`；auto policy 下 alert/confirm/prompt 返回 `undefined`/`true`/`promptText` 且记录 `handled:'policy'`，不调用 native；auto accept 下 one-shot dismiss 先返回 confirm `false`、下一次恢复 `true`，并覆盖 prompt `null`、alert `undefined` 及消费后 `oneShot:null`；auto dismiss 下 one-shot accept/text 先返回 `true`/指定文本、下一次恢复 auto；one-shot 消费后 `dialogs`/`setDialogPolicy` 的 `policy` 与 `oneShot` 形状保持一致；最后 `setDialogPolicy {auto:false}` 恢复 native 调用。
  - `src-tauri/src/browser.rs` 新增 `browser_runtime_dialog_policy_prefers_one_shot_over_auto` 静态单测，断言 `currentDialogPolicy()` 中 `if (dialogOneShot)` 分支位于 `if (dialogPolicy.auto)` 之前。
- 实际命令与结果：
  - `node --check src-tauri/src/browser_runtime.js && node --check scripts/browser-runtime-check.mjs && node scripts/browser-runtime-check.mjs`（Node v22.19.0，位于 `~/.nvm/versions/node/v22.19.0/bin/node`）：exit 0；输出 `{"ok":true,...}`，`fill`/`storage` 原有断言与新增 `dialogs:{native:3,auto:3,oneShot:2}` 均通过。
  - `cargo test --locked -p anvil --offline -- browser:: bridge::`（`CARGO_TARGET_DIR=/Volumes/work/anvil-target`，`ORT_STRATEGY=system`、`ORT_LIB_LOCATION`、`CMAKE_PROJECT_INCLUDE` 指向主仓库只读资源，测试期间临时软链 `vendor` 与 `frontend/dist` 后已清理）：exit 0；50 passed / 0 failed（含新增 `browser_runtime_dialog_policy_prefers_one_shot_over_auto`）。
- 未执行：未启动桌面 App、未操作真实用户 Anvil；隔离实例真机 smoke `one-shot confirm dismissed` 复验待协调者重跑。

## [BROWSER-07] 修复记录与实际测试结果

- 根因 1：`buildPostState()` 的 `textSummary` 使用 `document.body.innerText || textContent`，`text` 方法直接返回 `document.body.innerText`。页面 runtime 把动作提示 `#__anvil_action`、右键菜单 `#__anvil_context`、handoff banner 与 `#__anvil_snapshot_overlay` 作为 `document.body` 子节点挂载，因此刚执行 `click`/`fill` 后会把「点击『…』」「输入『…』」等 agent 自己的 overlay 文案收进响应 `post_state`（并随 bridge 审计 JSONL 落盘）。
- 根因 2：`fill` 分支对所有目标统一调用 `showAction(..., '输入「' + clip(text, 20) + '」')`；目标为 `<input type="password">` 时会把密码前 20 字直接写进 `#__anvil_bubble`，随后被 `body.innerText` 采集。`shortOf()` 又以 `tagName === 'INPUT' ? el.value : ''` 作为兜底标签，密码框会在 click/dblclick/longPress 标签里泄露 value。
- 修复：
  - `src-tauri/src/browser_runtime.js` 新增 `isAnvilUiElement()`（`[data-anvil-ui]` 任意值 + `__anvil_action`/`__anvil_arrow`/`__anvil_ripple`/`__anvil_bubble`/`__anvil_context`/`__anvil_snapshot_overlay`）、`isHiddenForText()` 与共享 `collectVisibleText(root, limit)`：递归遍历文本节点/最小 DOM shim，跳过 `isSkippedTag`（script/style/noscript/template/head 等）和所有 agent UI overlay 子树，正文正常页面文字/中文/延迟显示内容保留并按长度截断（`post_state.textSummary` 400、`text` 30000）。`buildPostState()` 与 `text` 方法共用该 helper；`collectElements()` 同样跳过 overlay，避免 snapshot/按文本查找命中 agent UI。
  - 密码框处理：`fill` 在 `isPasswordField(field.el)` 时 `showAction` 标签固定为 `输入密码`（不包含 `text` 任何字符）；`shortOf()` 对 password input 不再读取 `el.value`，仅使用安全的 `aria-label`/`placeholder` 文本，缺省返回 `密码框`；`ariaName()`、`describe()` 对 password input 也不读取 value；snapshot 对 password 行 `text` 置空、`name` 只取 placeholder/title/name、`value` 维持 `••••`。审计 redaction 逻辑未改动。
- 回归测试：
  - `scripts/browser-runtime-check.mjs` fake DOM 扩展普通页面文本/中文与 `[data-anvil-ui]`/`#__anvil_context`/handoff/`#__anvil_snapshot_overlay` overlay（含密码旧文案），执行 `fill` 密码框并断言：动作 UI/`#__anvil_bubble` 文本为 `输入密码` 且不含测试密码；`post_state.textSummary` 不含测试密码及「输入『/点击『」等 overlay 文案、仍保留普通页面/中文；随后加入延迟显示文本并调用 `text` 方法同样排除 overlay 且保留页面文本；对密码框 `click` 时 `shortOf` 使用安全 placeholder、不含 value；`fill`/`click`/`dialogs` 响应的 `post_state.focused.name` 为 placeholder 且整包 JSON 无密码；`snapshot` 密码行 `value=••••`、`name=placeholder`、`text=''`。
  - `src-tauri/src/browser.rs` 新增静态单测 `browser_runtime_redacts_password_and_excludes_agent_overlays_from_text`，断言密码 `fill` 标签分支、`shortOf`/`ariaName` 密码 分支 位于 `el.value` 读取之前、`data-anvil-ui`/overlay id 过滤与 `collectVisibleText(body, 400)`/`collectVisibleText(document.body, 30000)` 共享调用存在。
- 实际命令与结果（macOS arm64，Node v22.19.0 位于 `/Users/winterchen/.nvm/versions/node/v22.19.0/bin/node`）：
  - `node --check src-tauri/src/browser_runtime.js && node --check scripts/browser-runtime-check.mjs && node scripts/browser-runtime-check.mjs`：exit 0；输出 `{"ok":true,...}`，`fill`/`storage`/`dialogs` 旧断言与新增 redaction 断言全部通过（action overlay 文本脱敏、textSummary/page text 排除 overlay、密码快照 `••••`）。
  - `cargo test --locked -p anvil --offline -- browser:: bridge::`（`CARGO_TARGET_DIR=/Volumes/work/anvil-target`、`ORT_STRATEGY=system`、`ORT_LIB_LOCATION`/`CMAKE_PROJECT_INCLUDE` 指向主仓库只读资源；测试期间临时软链 `vendor`/`frontend/dist`，命令退出后已清理）：exit 0；51 passed / 0 failed（含新增静态单测）。
- 未执行：未启动桌面 App、未操作真实用户 Anvil；隔离实例真机 smoke/login 验收复验待协调者执行。

## 真实端到端验收（待协调者，隔离实例）

本次任务未启动/未操作真实用户 `/Applications/Anvil.app`，Smoke/验收脚本未对真实用户实例执行。协调者需在隔离 Anvil 实例（独立 `HOME`/数据目录/Pi 配置、面板已打开并上报 bounds、`~/.anvil/browser.json` 指向隔离实例端口）运行：

```bash
node scripts/browser-agent-smoke.mjs --screenshot-dir <isolated-evidence-dir>
node scripts/browser-agent-login-acceptance.mjs --cli <isolated ~/.anvil/bin/anvil-browser.mjs> --config <isolated browser.json> --screenshot-dir <isolated-evidence-dir>
```

- Smoke（P0+P1+P2）：检查 `~/.anvil/browser.json` → 打开夹具 tab → P0 观察/指针/键盘/延迟等待/只读 evaluate/截图覆盖层/fullPage/metrics → P1 弹窗 auto/one-shot 与 `dialogs`、cookies/storage 授权拒绝与授权读写、`setInputFiles`/`dropFiles`、`setDownloadDir`/点击下载/data+blob 下载/显式 `download`/`waitForDownload`/`downloads`、`#blank-link`/`#open-window` 新 tab 的 `tabs`/`switchTab`（id/url/title/index）/`closeTab` → P2 `policy` 默认/`policy_denied`/`confirmation_required`/`handOff` banner 与 `resume`/isolated `newTab` profile/`audit` 只读列表/invalid `inputMode` 与不支持 trusted 动作的失败语义；输出 JSON（含每步退出码、截图路径、state.p2）0/1 退出；建议用 `ANVIL_BROWSER_AUDIT_FILE` 指向隔离证据目录，避免改动真实用户审计日志。
- Login acceptance：只通过 CLI + 本地夹具完成 open(`login.html`) → snapshot → fill 账号/密码（脚本输出与步骤参数脱敏）→ click 登录 → waitFor 滑块可见 → 按真实时长+jitter 拖到最右 → waitFor 成功页/文本与 title 校验 → screenshot 落盘 → 只读读取滑块 `intermediateSteps`/`maxProgress` 并断言阈值；输出 JSON（每步命令/脱敏参数/退出码/产物路径），失败 exit 1，缺 CLI/配置 exit 2；不打印凭据。
- 需保存 JSON、截图尺寸/DPR 与 fixture 状态证据；若隔离实例缺少可用桌面/面板 bounds 导致失败，按现场证据记 BLOCKED/FAIL，不用 mock 冒充。

## Coordinator 真机隔离验收结果（2026-12-24）

隔离实例：独立 `HOME`/`ANVIL_DATA_DIR`/`ANVIL_WEBVIEW_DATA_DIR`/`ANVIL_INITIAL_URL=/chat`，debug 二进制 stage 运行，独立 `ANVIL_BROWSER_AUDIT_FILE`；用户真实 Anvil 进程与配置未触碰。

- 构建：`cargo build --locked -p anvil --offline` exit 0。
- 登录 + 滑块验收：
  - 命令：`HOME=<iso>/home node scripts/browser-agent-login-acceptance.mjs --cli <iso>/home/.anvil/bin/anvil-browser.mjs --config <iso>/home/.anvil/browser.json --screenshot-dir <iso>/evidence`
  - 退出码：`0`；20 步全部通过；`intermediateSteps=16`、`maxProgress=276 == maxTravel=276`、`verified=true`、`success=true`、`title=登录成功 - Anvil Fixture Login`。
  - 产物（已复制至 `docs/evidence/2026-12-24-browser-agent/`）：`login-acceptance.json`、`login-acceptance-success.png`（391×661，DPR 1，54380 bytes）、`browser-audit.jsonl`。
- 完整 P0/P1/P2 smoke：
  - 命令：`HOME=<iso>/home node scripts/browser-agent-smoke.mjs --cli <iso>/home/.anvil/bin/anvil-browser.mjs --screenshot-dir <iso>/evidence`
  - 退出码：`0`；112 步全部通过；覆盖 iframe/shadow、pointer/mouse drag、组合键、waitFor/waitForFunction、evaluate readOnly、screenshot + snapshotImage + fullPage、弹窗 auto/one-shot、上传/拖放、下载（点击/显式/blob）、cookies/storage 授权、多 tab/switchTab/window.open、policy/确认、handOff/resume、隔离 profile、审计与 trusted 不可用错误语义。
  - 产物（已复制至 `docs/evidence/2026-12-24-browser-agent/`）：`smoke.json`、`browser-agent-smoke.png`（391×661）、`browser-agent-smoke-full.png`（391×2790）、`browser-audit.jsonl`、`downloads/`（`fixture.txt`、`fixture-data.txt`、`fixture-blob.txt`）、`anvil-upload-fixture.txt`。
- 安全复核：`browser-audit.jsonl` 中 `fill` 参数 value 均为 `[redacted]`；审计/响应 JSON/登录验收输出均不含夹具密码原文，也不包含 agent overlay 文案（`输入「`/`点击「`/`双击「`/`按下 `）；fixture 密码框 snapshot 值保持 `••••`。
- 限制：未运行真实桌面 `inputMode:"trusted"` 物理输入（macOS Accessibility/前台桌面权限）与 Windows 真机界面；smoke 已验证不支持动作返回 `trusted_input_unavailable`，其余 P0/P1/P2 合成事件与 CLI 路径真机通过。跨域 iframe/closed shadow、WebView 原生下载接管等仍按设计文档记为后续范围。

## [BROWSER-03] 已完成与仍未实现

- P2 已完成：`handOff` 人工接管、审计 JSONL + 脱敏 + `audit` 查询/清空、每步可选前后截图、`setPolicy`/`policy` 域名白名单与危险动作确认、任务级 shared/isolated profile（incognito）、`inputMode:"synthetic"|"trusted"`（macOS CGEvent / Windows SendInput / Linux 明确不可用）与结构化 `trusted_input_unavailable`/`headed_required`。
- 仍未实现（后续阶段）：跨域 iframe 受控代理、多 tab 串行队列/接管授权（control generation）、网络请求拦截/等待、大文件下载分块/续传、WebView 原生下载事件接管、可访问性树深度/虚拟滚动、录屏/视频、截图自动裁剪与 OCR、脚本注入隔离世界、长期会话 profile/下载管理。未实现方法未写入 `RENDER_CLI` usage。
