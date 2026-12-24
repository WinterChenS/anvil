# 2026-12-24 Browser Agent 操作桥任务记录（BROWSER-AGENT-01）

状态约定：TODO / DOING / REVIEW / PASS / FAIL / BLOCKED。PASS 仅由实际执行证据支持；真机跨层验收由协调者在隔离实例执行，未执行前不宣称真机验收通过。

## Task 状态

| Task | ID | 范围 | 状态 | 证据 / 说明 |
|------|----|------|------|-------------|
| 01 | [BROWSER-AGENT-01] | 浏览器面板 Agent 操作第一阶段（P0 全部 + P1/P2 接口预留） | REVIEW | 代码、Rust 单测、夹具/冒烟脚本、设计文档已完成；隔离实例真机验收待协调者执行 |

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

## 真实端到端验收（待协调者，隔离实例）

本次任务未启动/未操作真实用户 `/Applications/Anvil.app`，Smoke 脚本未对真实用户实例执行。协调者需在隔离 Anvil 实例（独立 `HOME`/数据目录/Pi 配置、面板已打开并上报 bounds、`~/.anvil/browser.json` 指向隔离实例端口）运行：

```bash
node scripts/browser-agent-smoke.mjs --screenshot-dir <isolated-evidence-dir>
```

脚本会：检查 `~/.anvil/browser.json` → 打开夹具 tab → 等待就绪 → snapshot 校验 iframe/shadow/canvas 占位及密码掩码 → 点击 iframe/shadow ref → 填写/组合键 → 双滑块 drag → hover/dblclick/longPress → waitFor 延迟可见 → 只读 evaluate（含拒绝 fetch）→ snapshotImage 截图并校验覆盖层移除 → fullPage 截图 → metrics → 输出 JSON（含每步退出码、截图路径）并以 0/1 退出。需保存该 JSON、截图尺寸/DPR 与 fixture 状态证据；若隔离实例缺少可用桌面/面板 bounds 导致失败，按现场证据记 BLOCKED/FAIL，不用 mock 冒充。

## 阶段 2 待办（P1/P2，未实现）

- P1：`setInputFiles` 上传、下载拦截与产物落盘、跨域 iframe 受控代理（需宿主/CDP 或页面桥）、多 tab/控制权队列与授权 generation、网络拦截/等待、弹窗策略。
- P2：可访问性树深度/虚拟滚动、录屏、截图自动裁剪/OCR、脚本隔离世界、长期会话 profile/下载管理。
- 这些方法本次未写入 `RENDER_CLI` usage；阶段 2 实现时再补 usage、权限与验收用例。
