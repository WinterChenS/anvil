# Anvil 浏览器 Agent 操作桥设计（BROWSER-AGENT-01）

状态：P0 实现完成（本机 macOS 自动测试与脚本准备）；真机跨层验收由协调者在隔离实例执行。
关联任务：`docs/tasks/2026-12-24-browser-agent-bridge.md`。

## 1. 目标与范围

给 Anvil 右侧浏览器面板补齐 Agent 可调用的观察、指针、键盘、等待、截图和求值能力。所有能力都走现有同一条本机 loopback `/rpc`，并可通过 `~/.anvil/bin/anvil-browser.mjs` CLI 调用，不新增桌面命令、不改现有 tab 模型、不改变现有 method 的入参与 `value` 形状。

**阶段 1（P0，本任务已实现）**：协议/错误语义、ref/目标解析、指针序列、跨平台截图、增强 snapshot、waitFor/waitForFunction、完整键盘与粘贴、evaluate、基础查询、测试与验证夹具。

**阶段 2 预留（本次不实现、不写入 CLI usage）**：
- P1：上传文件（`setInputFiles`）、下载拦截/产物落盘、跨域 iframe 受控代理、多 tab 串行队列/接管授权（control generation）、网络请求拦截/等待、窗口弹窗策略。
- P2：可访问性树深度/虚拟滚动、录屏/视频、截图自动裁剪与 OCR、脚本注入隔离世界、长期会话 profile/下载管理。
- 接口预留：bridge 的 `_ => browser.call(&method, &params)` 默认路由 + 页面 runtime `handle()` 分派 + 结构化错误/`post_state`/`disposition`；后续方法只需在前端/页面增加 handler，或在 bridge 增加宿主侧方法，复用同一 `CallReply`/`BrowserError` 外壳。未实现方法不会出现在 CLI usage 中。

## 2. 传输与协议

### 2.1 RPC

`POST http://127.0.0.1:<port>/rpc`，请求 `{"method": "...", "params": {...}}`。

成功响应保留旧字段，动作额外带顶层 `post_state`：

```json
{
  "ok": true,
  "value": { "...": "旧 value 形状不变" },
  "post_state": {
    "url": "https://example.com/",
    "title": "Example",
    "focused": { "tag": "input", "ref": "@3", "name": "Email", "role": "textbox" },
    "textSummary": "页面可见文本摘要…",
    "refs": 12
  }
}
```

失败响应保留 `ok:false` 与字符串 `error`（兼容旧 CLI），并增加结构化字段：

```json
{
  "ok": false,
  "error": "ref @9 is stale or detached; take a new snapshot",
  "code": "stale_ref",
  "disposition": { "delivered": "not_delivered", "retry": "safe" },
  "post_state": { "url": "...", "title": "..." }
}
```

`post_state` 在页面错误/成功时由页面生成；宿主超时/关闭等错误由 tab 元数据尽量补 `{url,title}`。`disposition.delivered` 为 `not_delivered` 或 `maybe_delivered`；`disposition.retry` 为 `safe` 或 `unsafe`。动作类方法（click/fill/press/keyDown/keyUp/paste/mouse*/drag/hover/dblclick/longPress/scroll/navigate/evaluate 非只读等）在宿主超时视为 `maybe_delivered` + `unsafe`；查询、只读 evaluate、参数错误、`stale_ref`、`target_not_found`、`timeout`（waitFor）均为 `not_delivered` + `safe`。

### 2.2 页面 runtime 通道

页面初始化脚本 `src-tauri/src/browser_runtime.js` 注入每个 `anvil-browser-*` 页面，携带 tab id/token/port。页面回复走 Tauri IPC `browser_page_reply`（能力 `browser-pane.json` 只授予 `anvil-browser-*` 且只允许该命令），HTTPS 页面不尝试 loopback HTTP；token 校验防止任意页面伪造别的 tab 的回复。页面回复形状：

- 成功：`{id, ok:true, value, post_state}`
- 失败：`{id, ok:false, value: text, error:{code,message,disposition}, post_state}`
- 页面状态：`{type:"state", url, title}`

页面 `run(id, method, params, port)` 支持返回 Promise 的 handler（drag、waitFor 等）：等待完成后只 `post` 一次；抛错统一转成结构化错误。宿主等待时间默认 15 秒，按 `timeoutMs`（上限 60 秒业务、120 秒封顶）、`durationMs + holdMs`、截图最小值动态放宽；超时清理 pending 并返回 `code:"timeout"` 和正确 disposition。旧的页面 `{ok:false,value:"string"}` 回复仍被宿主兼容解析为 `page_error`。

### 2.3 CLI

`~/.anvil/bin/anvil-browser.mjs <method> ['<json-params>']`：
- 成功退出码 `0`；bridge/method 失败 `1`；缺方法/JSON 参数错误 `2`（`--help`/`-h`/`help` 打印 usage 退出 0）。
- usage 头部列出全部已实现新旧方法、参数及「坐标单位为页面顶层视口 CSS 像素」的说明；没有把阶段 2 未实现方法写进 usage。
- CLI 原样打印 JSON 响应（保留 `value`）。

## 3. 目标解析与 ref 生命周期

所有可操作动作与 `boundingBox` 接受同一套目标参数（按优先级）：
1. `ref`：最近一次 `snapshot` 生成的 `@N`（也接受数字/`N`）。
2. `selector`：在顶层 DOM、open shadow root、同源 iframe（递归 `contentDocument`）内匹配。
3. `text`：按可见文本匹配可交互元素/叶子元素。
4. 坐标 `x`/`y`：顶层视口 CSS 像素；指针动作通过 `document.elementFromPoint` 并尝试下钻同源 iframe。

`snapshot` 每次调用清空页面内 `refMap` 并从 `@1` 重新编号；映射保存 `{Element, ownerDocument, frame链, shadow/context path}`。动作执行时检查 ref 是否存在且元素及祖先 iframe 仍连接；不存在/已断开/已刷新返回 `code:"stale_ref"`（`not_delivered`/`safe`），无匹配返回 `code:"target_not_found"`。页面导航=新文档=旧 ref 全部失效。iframe 内元素的 bbox 通过累加各层 iframe 的 `getBoundingClientRect()+clientLeft/clientTop` 换算到顶层视口 CSS 坐标（不支持 CSS transform 缩放的 iframe）。closed shadow root 无法从外部访问；跨域 iframe 无法读取 `contentDocument`，均以 `unsupported` 占位提示，不伪造元素。

## 4. API 参数与返回（P0）

### 4.1 查询与观察

- `text` → 字符串（页面可见文本，最多 30000 字符）。
- `title` → 字符串。`url` → 当前地址。
- `html {selector?|ref?}` → 元素 `outerHTML`（最多 60000 字符）；无参返回 `documentElement`。
- `metrics {}` → `{url,title,width,height,viewportWidth,viewportHeight,scrollX,scrollY,dpr,devicePixelRatio,contentWidth,contentHeight}`；保留旧 `width/height/scrollY/url/title`，新增 `scrollX/dpr/devicePixelRatio/contentWidth/contentHeight`。
- `snapshot {limit?, includeBounds?:true}` → 数组，默认 80、最大 128。字段：`ref, tag, role, name, type, text, value, href, nameAttr, bbox:{x,y,w,h}, visible, disabled, checked, focused, context, shadow, frame`；旧字段 `tag/type/text/href/name` 均保留；`includeBounds:true` 额外带 `center` 与 `pageBBox`。`name` 为 accessible name 推导（显式/隐式 role、`aria-labelledby`、`aria-label`、label、placeholder、title、alt、input type 等），`nameAttr` 保留原 `name` 属性。密码框 `value` 固定掩码 `••••`，绝不读取/返回真实值。`context` 形如 `top`、`top>shadow(div#host)`、`top>frame[#id]>shadow(...)`，标识 shadow/iframe 上下文。
- `boundingBox {ref|selector|text}` → `{x,y,w,h,width,height}`（顶层视口 CSS 像素）。

### 4.2 指针/鼠标

所有指针事件同时派发 `pointer*`（`PointerEvent`，无则降级 `MouseEvent` 类型）与 `mouse*` 两条路径，均 `bubbles/cancelable/composed`，组件监听任一即可。平移经过新元素时补齐 `pointerover/pointerenter/mouseover/mouseenter`，离开补齐 `pointerout/pointerleave/mouseout/mouseleave`。坐标均为顶层视口 CSS 像素，派发到 iframe 内目标时换算为该文档局部坐标。

- `click {ref|selector|text|x,y}` → 旧值 `describe(target)` 字符串；滚动到可见、动作提示、`pointerdown/mousedown/pointerup/mouseup` 后触发元素激活（保留旧 click 行为）。
- `fill {ref|selector|text, value}` → 旧值 `describe(field)`；用原生 setter 写值并派发 `input`/`change`。
- `mouseMove {x,y,steps?,durationMs?}` → `{x,y,steps}`；分步移动，`durationMs` 控制真实时间间隔。
- `mouseDown {x,y,button?}` / `mouseUp {x,y,button?}` → `{x,y}`；`button` 支持 `left|middle|right`。
- `drag {fromX,fromY|ref|fromRef|fromSelector, toX,toY?,toRef?,toSelector?, steps=12, durationMs?, holdMs=0, button="left", jitter?}` → `{steps,from,to,durationMs,holdMs}` + `post_state`。起点派发 `pointerdown/mousedown`，按 `performance.now()` 的真实 elapsed 时间分步派发 `pointermove/mousemove`（可 `jitter` 像素抖动），终点派发 `pointerup/mouseup`；同时向原始按压目标补发移动/抬起以模拟 pointer capture，适配监听任意路径的滑块 div。
- `hover {ref|selector|text|x,y}` → `{x,y,target}`；`dblclick {ref|selector|text|x,y}` → `{x,y,target}`；`longPress {ref|selector|text|x,y, durationMs=600}` → `{durationMs,target}`。
- `scroll {dy}` → 旧值滚动后 `scrollY`；`wait {ms}` 由宿主休眠返回 `ms`（页面 runtime 也有兜底）；`menu {x,y,selector?}` 打开页面菜单；`hint` 绘制提示。

### 4.3 键盘与粘贴

- `press {key, ref?|selector?|text?, modifiers?, repeat?}` → 旧值 `key` 字符串。`modifiers` 数组支持 `Meta/Cmd, Shift, Control/Ctrl, Alt`；`repeat` 支持布尔或次数（上限 20），后续事件 `repeat:true`。向目标或 `document.activeElement`（下钻 shadow/iframe）派发 `keydown/keypress/keyup` 并设置 `ctrlKey/metaKey/shiftKey/altKey`；对 input/textarea/contenteditable 可打印字符和 Backspace/Delete 提供默认编辑（派发 `input`），对 button/链接的 Enter/Space 触发激活。`keyDown`/`keyUp` 分别只派发单边事件，参数/返回值同 `key`。
- `paste {text, ref?|selector?}`：宿主先备份系统剪贴板，写入 `text`，调用页面 `paste` 向目标（缺省活动可编辑元素）派发 `paste` 事件（带 `DataTransfer`/`clipboardData`）并插入文本（`setValue`/`input` 或 contenteditable 插入），无论成功/失败都恢复原剪贴板。目标不可编辑返回 `code:"not_editable"`；剪贴板不可用返回 `clipboard_unavailable`；恢复失败返回 `clipboard_restore_failed`。实现：macOS `NSPasteboard`/`NSPasteboardItem`（备份全部 item 的类型+字节并恢复）；Windows 通过 PowerShell `Get-Clipboard/Set-Clipboard` 文本备份/恢复；Linux 使用 `wl-copy/wl-paste`、`xclip` 或 `xsel`，都缺失时给出明确平台错误。敏感文本不写日志；`bridge::redact_params` 为审计日志提供统一脱敏（fill value、paste text、evaluate 源码、password/secret/token/cookie 等键）。

### 4.4 等待

- `waitFor {selector?, text?, url?, condition?, state? = "visible", timeoutMs=10000, intervalMs=100}`：宿主在 RPC 工作线程轮询（不阻塞 webview 主线程），每个页面探针有短超时，页面导航/暂时无 runtime 时继续重试直到总超时。`state`：`visible`（存在且可见）、`hidden`（无可见匹配，包括不存在）、`attached`（存在）、`detached`（不存在）；可同时组合 selector/text/condition（AND），`url` 在宿主侧用当前 webview URL 判断：以 `=` 开头为精确匹配，否则相等或包含。成功返回 `{matched:true,state,url,title,elapsedMs,detail}` + `post_state`；超时返回 `code:"timeout"`、`not_delivered/safe`、最新 `post_state`。
- `waitForFunction {expression|functionBody, args?, timeoutMs=10000, intervalMs=100}`：宿主循环调用只读 evaluate 直到结果为 JS truthy；使用短探针超时避免阻塞。成功返回 `{matched:true,value,elapsedMs}` + `post_state`；超时若最后探针为表达式错误，返回 `code:"expression_error"` 并在 message 保留最后错误码/信息，否则 `code:"timeout"`；均为 `not_delivered/safe` + `post_state`。

### 4.5 evaluate

`evaluate {expression|functionBody, args?, awaitPromise?=true, readOnly?, timeoutMs?}`：`expression` 作为表达式求值，`functionBody` 作为函数体执行并 `return`；`args` 以同名变量注入。结果经深度/键数/长度限制的 JSON 序列化（总序列化 ≤ 256 KiB，数组 ≤ 5000，对象键 ≤ 1000，深度 ≤ 8）；函数、Symbol、循环引用、DOM 节点、window、非普通对象返回 `code:"not_serializable"`；超限返回 `result_too_large`；Promise 在 `awaitPromise:true` 时等待，否则报 `not_serializable`；语法/运行错误映射 `expression_error`。

`readOnly:true` 双重限制：
1. 静态扫描拒绝明显危险模式（`fetch(`、`XMLHttpRequest`、`WebSocket`、`EventSource`、`sendBeacon`、`window.open`、`location` 赋值/`assign/replace/reload`、`history.pushState/replaceState/back/forward/go`、`document.cookie =`、`eval/Function`、`importScripts`、`serviceWorker`、`indexedDB`、`caches.`），违反返回 `readonly_violation`。
2. 运行时给求值函数注入同名的受限参数/Proxy，禁用 `fetch/XMLHttpRequest/WebSocket/EventSource/sendBeacon/window.open/location 变更/history 变更/navigator.clipboard 写入` 等，并拦截 `window`/`self`/`globalThis`/`document` 的对应属性。

限制说明：这是网络写/导航/危险全局的护栏，不是完整 JS 沙箱；直接 DOM 属性修改未被全面拦截（等待场景应写只读表达式）。静态正则可能对字符串字面量里的 API 名保守拒绝。求值超时由宿主 `timeoutMs`/默认 15 秒控制，超时清理 pending 并返回 `timeout`（非只读 evaluate 为 `maybe_delivered/unsafe`，readOnly 为 `not_delivered/safe`）。

### 4.6 截图

`screenshot {path?, format?:"png"|"jpeg", quality?=80, fullPage?, clip?:{x,y,w,h}, selector?, snapshotImage?:true}`。

返回 `value`：`{path, bytes, width, height, cssWidth, cssHeight, dpr, format, fullPage}`，`path` 已实际落盘（省略 path 时写入系统临时目录 `anvil-shots/shot-<ts>.png|jpg`，保持旧默认行为；`format` 省略时按扩展名推断，默认 png）。`quality` 仅影响 JPEG（1-100）。

坐标与像素：
- 指针/bbox/clip 的输入均为 **CSS 像素**（顶层视口坐标）。
- `width/height` 是输出图像的实际像素尺寸；`cssWidth/cssHeight` 是截取区域对应的 CSS 尺寸；`dpr` 是页面 `window.devicePixelRatio`。Retina 下输出像素约为 CSS×dpr（实际换算按平台返回位图与视口 CSS 尺寸的比值计算，裁剪/拼接统一按该比值映射）。
- 非 fullPage：`selector` 先 `scrollIntoView`，再截当前视口并按视口 CSS bbox 裁剪（超出视口部分按视口交集裁剪）；`clip` 是当前视口 CSS 坐标，越界会裁剪，完全不相交返回 `param_error`/`screenshot_clip_empty`。
- `fullPage:true`：读取页面 `contentHeight`，按视口高度滚动分页截图并拼接，垂直拼接覆盖全页（宽度取视口宽度，不做横向拼接）；`clip`/`selector` 此时按整页 CSS 坐标裁剪。限制：CSS 高 ≤ 16384、宽 ≤ 4096、像素总量 ≤ 4000 万，超限返回 `screenshot_too_large`。固定定位元素会在每页重复出现（可接受并在此记录）；滚动位置在结束/失败后恢复。
- `snapshotImage:true`：在当前 snapshot 的 refs 上（若 refs 为空则先生成默认 snapshot）临时注入 `data-anvil-ui` 覆盖层（编号+边框，绝对定位随页面滚动，`pointer-events:none`、不影响布局）；截图结束无论成功失败都在 finally 中调用 `clearOverlay` 移除，不永久影响页面事件/布局。
- 平台实现：macOS 通过 `with_webview` 在 main thread 调用 `WKWebView takeSnapshotWithConfiguration:completionHandler:`（objc2/WebKit），completion 中把 `NSImage` 转 PNG 字节，再统一用 `image` crate 裁剪/拼接/编码；Windows 继续/完善 WebView2 `CapturePreview`；Linux 等不支持平台返回 `unsupported_platform` 并说明「Linux 下浏览器面板是 iframe，没有可栅格化的原生视图；macOS 用 WKWebView，Windows 用 WebView2」。平台捕获失败映射 `screenshot_failed`。

## 5. 安全、授权与错误语义

- 只监听 `127.0.0.1` 随机端口；页面回复必须带当前 tab token，且通过仅授予 `anvil-browser-*` 的能力命令 `browser_page_reply`；`capabilities/browser-pane.json` 仍只含该命令。RPC 只通过本机 CLI/bridge 访问，不暴露给页面。
- 密码值在 snapshot 中固定掩码，不进入 `post_state.focused/name`；paste/fill/evaluate 文本不写日志，审计使用 `bridge::redact_params`。
- 剪贴板操作遵循「备份-写入-恢复」且异常路径恢复；恢复失败会作为错误上报而不是静默成功。
- 错误码：`param_error`、`invalid_url`、`browser_closed`、`browser_pending`、`eval_failed`、`target_not_found`、`stale_ref`、`not_editable`、`timeout`、`expression_error`、`readonly_violation`、`not_serializable`、`result_too_large`、`unsupported_platform`、`screenshot_failed`、`screenshot_too_large`、`screenshot_clip_empty`、`screenshot_scroll_failed`、`screenshot_encode_failed`、`screenshot_write_failed`、`screenshot_overlay_failed`、`clipboard_unavailable`、`clipboard_restore_failed`、`unknown_method`、`page_error`、`host_error`。所有错误都带 `code` 和 `disposition`；宿主超时/关闭/页面错误尽量带 `post_state`。

## 6. 验证与限制

- Rust 单测覆盖结构化错误/disposition、动态超时、URL/truthiness 纯 helper、页面脚本关键能力与密码脱敏、截图格式/CSS→像素换算、RPC 兼容、CLI usage 完整性、审计脱敏。
- 验证夹具：`scripts/browser-fixtures/`（滑块 div ×2 分别监听 pointer/mouse、同源 iframe 按钮、open shadow DOM 按钮、表单/键盘/密码、hover/dblclick/longPress、延迟显示、canvas、文件/下载占位）与 `scripts/browser-agent-smoke.mjs`（通过真实 `anvil-browser.mjs` CLI 调运行中的 Anvil，检查 `~/.anvil/browser.json`，输出 JSON 和截图路径/退出码；自身不启动/干扰真实 Anvil）。
- 已知限制：不支持跨域 iframe 内部 DOM 操作（只给占位/建议坐标/截图）；closed shadow root 只在宿主为空自定义元素时给提示占位，纯 div 的 closed shadow 无法检测；不覆盖 CSS transform 缩放的 iframe 坐标；fullPage 只垂直接页且 fixed 元素重复；Linux 无原生截图/浏览器面板本就是 iframe；`readOnly` 为部分护栏而非沙箱；Windows/Linux 剪贴板为文本级恢复（macOS 备份全部 pasteboard items）。
