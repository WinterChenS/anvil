# 2026-12-29 用户四项修复 — 过程卡片开关 / 滚动跟随 / 真实站点登录 / 记忆静默

集成分支 `eef65ce`（代码合并 SITE-FIELDS-01 `536ecaa` + MEMORY-SILENT-01 `e463b01` + UI-PROCESS-SCROLL-01 `eef65ce` + 既有 prompt/close 改动）。所有验证在 macOS arm64 本机完成；未触碰真实 `/Applications/Anvil.app` 或 `~/.anvil`。

## 1. 过程内容开关（UI-PROCESS-SCROLL-01）
- 根因：旧 `taskDebug` 开关仅隐藏旧任务卡；ARCH-06 新增的协作事件卡（登录协商/页面观察/受挫/任务状态/协作记录/工具卡等）无条件进入主时间线。
- 修复：`timelineCollabEvents = taskDebug ? allCollabEvents : []`；默认 `taskDebug=false` 时主聊天只显示用户/assistant 消息、富附件卡（凭证/定时/文件/图片/HTML）及需要用户操作的审批/待决策/凭证卡；过程/协作事件卡全部只在开关打开时显示；右侧「协作记录」面板仍保留完整事件。设置项文案更新为「显示任务调试与处理过程 / Show task debug details and process steps」，保持默认关闭、中文/英文同步；设置页切换通过 preference 事件即时生效。
- 真实桌面验证：以既有 flowA 数据启动隔离 app，默认情况下主时间线不再出现 登录协商/页面观察/任务状态/受挫/协作记录 过程卡（AX/screenshot 检查 `登录协商`、`页面观察`、`受挫`、`任务状态`、`协作记录` 计数均为 0）；仅保留消息与用户卡片。开关开启后的渲染由前端测试覆盖（`anviTrustedUi`/`scrollFollow`/`superbotSettings`）。

## 2. 自动滚动与「回到最新」（UI-PROCESS-SCROLL-01）
- 修复：新增 `streamScroll.ts`/`useStreamFollowScroll.ts`，对齐普通 Agent `threadScroll` 的 follow 语义；ResizeObserver 同时观察 `.sb-stream` 与 `.sb-stream-inner`，经 rAF 合并后内容/布局增长自动贴底；记录程序写入 scrollTop 避免误判；wheel/touch/pointer 用户手势上滚停止 follow；用户滚回底部或点击「回到最新」恢复 follow 并持续贴底；`.sb-stream` scroll-behavior 改为 `auto` 消除平滑动画竞态；浏览器面板/侧栏开合/窗口/内容高度变化遵循同一跟随状态。
- 真实桌面验证：flowA 数据中滚轮上滚 → 出现「回到最新」按钮（AX button）；点击按钮后按钮消失并回到最新；重复上滚/点击再次正常；随后发送并收到 405 字长回复，页面自动贴底显示最新 assistant 回复且不出现「回到最新」按钮（screenshot 检查最新回复完整可见）。

## 3. 真实站点登录修复与复验（SITE-FIELDS-01）
- 用户明确授权使用其提供站点/账号测试。隔离 app 复现：inline 凭证已加密保存且可见登录表单识别正常，但页面隐藏输入框（`command...`、`filter...`，`visible:false`）被 `credential_field_slots` 当作必填字段，导致自动填充计划缺少隐藏字段而 `credential_unavailable` → blocked，且模型误让用户去填不存在的凭证卡。
- 修复：`credential_field_from_ref`/`credential_field_slots`/`has_verification_field`/`is_login_input_ref` 与 `observation_text` 结构性忽略 `visible:false` 的 snapshot refs（无站点关键词黑名单）；保存的 `account` 正确映射到可见 `phone` 字段。新增 3 组回归测试覆盖该真实页面形状。
- 真实桌面复验（修复后隔离 app，真实本地 magpie 模型）：自动填充已保存凭证成功，operator 完成登录并进入日志管理页面（当前账号显示为超级管理员、切换 PC 版、可见日志管理筛选与导出 Excel 入口）；assistant 如实汇报结果并说明后续一次页面操作超时后保留了页面；日志/事件/审计中未发现明文账号/password/password（`credential_leaks=[]`）。测试后已停止隔离 app 并删除含真实输入的临时 flow 目录，不提交任何真实站点截图/凭证。

## 4. 记忆保存/读取静默（MEMORY-SILENT-01）
- 修复：`save_memory` 权限改为 `automatic` / `requiresApproval=false`，同步静默执行写入，不生成审批卡、不产生 `approvalHistory`/`awaiting_approval`、不触发额外模型回合；`search_memory` / `memory.search` 保持静默只读；提示词明确无需确认且不要反问是否保存，保留「仅用户明确要求才记住」、禁止保存凭据、脱敏/参数校验/注入开关等边界。
- 真实桌面验证（隔离 fresh flow + 真实模型）：用户要求记住偏好后，内部 task 直接 completed（`已保存记忆（preference）`），`approvals`/`approvalHistory` 为空、无确认卡；`memories` 表写入 `scope=user, kind=preference, text=报告偏好：先给结论，再列数据来源., pinned=1`；随后发送 `memory.search/search_memory` 查询，真实模型回复查到该偏好（先给结论、再列数据来源、置顶），全程无审批/确认。截图 `memory-silent-desktop.png`。
- 说明：模型在“静默保存”请求下可按自己判断给出或省略短确认文本；宿主不伪造 assistant 回复，只保证真正的静默持久化与无确认卡。

## 5. 回归测试 & DMG
- Rust workspace：**1720 passed / 0 failed / 52 ignored**（`cargo test --locked --offline --workspace --no-fail-fast`，exit 0）。
- Frontend：**151 files / 1442 tests passed**；`npm --prefix frontend run build` exit 0；`git diff --check` clean。
- **新 DMG**：`/Volumes/work/anvil-target-integration/release/bundle/dmg/Anvil_0.1.53_aarch64.dmg`（96.73 MiB）
- **SHA-256：`f682a74863151f763e722f2b2b37aeaaa4661aadc262fe4d0fd0692666869b0f`**
- `hdiutil verify` VALID；`codesign --verify --deep --strict` 通过（ad-hoc、未公证）；bundle id `app.anvil.desktop`；打包前端新资产 `SuperbotPage-uLeDukBa.js`/`SuperbotPage-D-Avk6Wt.css`；bundled Pi 1.11.0/node 24.16.0 已检查。

## 6. 限制
- 过程开关开启后的主时间线显示由 Vitest/jsdom 回归覆盖；真实桌面只直接验证了默认关闭隐藏，设置页实时切换未做桌面点击截图（preference 事件有测试覆盖）。
- 滚动跟随真实桌面已验证上滚/回到最新/长回复贴底；极端惯性滚动/WKWebView 原生 webview 合成未逐一真机复验。
- 真实站点登录成功，但后续一次页面操作出现超时（模型如实报告并保留页面）；页面内容不纳入证据/测试；真实站点行为随站点版本变化，不作为固定 fixture。
- 记忆静默保存/检索已真实验证；无确认卡/history；模型是否给简短口头确认由真实模型决定。
- Windows 10/Linux/macOS x64 仍未真机验证；DMG ad-hoc 未公证。
