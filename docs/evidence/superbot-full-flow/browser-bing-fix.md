# SUPERBOT-BROWSER-BING — 导航后观察竞态（真实 bing.com / 本地 fixture / 隔离真实桌面）

日期：2026-12-27（UTC+8）
工作树：`/Volumes/work/anvil-wt/pi-superbot-integration`，基线 `2fa9768`
（`[SUPERBOT-E2E] Record isolated real desktop full-flow acceptance evidence`），
分支 `integration/pi-superbot-candidate`。
平台：macOS 15.4.1 arm64，Rust 1.95.0，Node v22.19.0（宿主）；
bundled Pi 1.11.0 / pi-subagents 0.91.0 / Node 24.16.0（共享
`bundle-final`）。
任务 ID：`SUPERBOT-BROWSER-BING`。

范围：按用户反馈复现「发送 `打开bing.com看一下最近的新闻`，浏览器任务一步后
停止/无法确认必应是否打开」的真实流程，定位根因、最小通用修复、补充聚焦测试，
并在隔离真实桌面（真实本机模型 + bundled Pi + 真实 bing.com + 本地合成 fixture）
复验。未触碰真实 `/Applications/Anvil.app`、`~/.anvil`、`~/.pi`、真实凭据或
用户数据；所有临时 app/运行数据/原始日志都在被忽略的 `.tmp/bing-repro/` 下并在
清理阶段删除；未重建 DMG、未 push/merge/tag。

## 1. 根因

**根因：宿主对 `navigate`（以及点击等会触发导航的动作）的“动作后观察”在旧文档
上执行，返回的是被替换前的页面，而不是请求的新页面；页面切换瞬间的观察失败/超时
又被当成永久失败，只有 2×600 ms 重试后即强制 handoff。**

1. `Browser::navigate_tab_state` 调用 `webview.navigate()` 后立即返回；新文档的
   提交（commit）是异步的。`OperatorCore::execute_act` 随后立刻调用
   `observe_with_pointer()` → bridge `snapshot`，WKWebView 的 `eval` 仍在旧文档
   （专属任务的 `dedicated-blank.html`，标题 `Anvil Browser`）上执行并快速成功。
   **修复前真实桌面证据**（`metadata.json` `before_fix`）：
   - 真实 bing.com（run1）：step 1 `navigate` 工具调用总耗时 **38 ms**，返回观察
     的 `title` 是 `Anvil Browser`、`url` 是旧的 `file://.../dedicated-blank.html`，
     而不是 `https://www.bing.com`。
   - 本地 `/delay` fixture（run2，响应头延迟 3 s）：step 1 `navigate` 总耗时
     **31 ms**，返回的同样是旧 `dedicated-blank.html`。
   模型因此看到「navigate 成功但页面仍是空白旧页」，容易在一步后判定无法确认并
   输出 blocked/handoff（与用户反馈的「执行了一步后就停止了。我无法确认必应是否
   已打开」一致）；若 `eval` 恰好落在旧文档销毁与新文档就绪之间，`eval_failed`
   会被 `classify_observation_failure` 归为 `Permanent` 立即 handoff；若 snapshot
   超时，则只有 2 次 600 ms 重试后 `observation_failure` 强制 handoff。
2. 同一竞态也存在于**点击触发导航**：`execute_act` 的 post-click 观察同样在旧文档
   上执行。修复 navigate 后、尚未修 click 的中间真实桌面运行（run6）复现：
   step 9 点击后浏览器实际跳到 `https://www.bing.com/maps...`，但该步返回的观察
   仍是旧 `https://www.bing.com/news` 页面及旧 refs；模型下一步点击旧 ref `@6`，
   宿主 pre-action 观察已在新页面，`plan::step_handoff_reason` 以「目标引用 @6
   不在当前观察中，无法安全确认」强制 handoff（step 9，binding cancelled），主 Bot
   自动回复 117 字。这是旧文档观察导致的误判，不是模型或页面本身的问题。

修复前真实 bing.com 的 run1 在 step 1 之后模型持续在 Bing 各页面游走，最终 600 s
host deadline 超时失败（step 75）；该超时属于模型规划行为，本次不改为放宽 deadline
或改模型提示，记录在限制中。

## 2. 修复（最小、通用、有界）

不针对 Bing 做任何特殊处理；保留全部 fail-closed 规则（密码/验证码/敏感页、
lost/hidden/target-switch、guard/stale ref、单飞、策略与凭证安全均未放宽）。

### 2.1 `src-tauri/src/browser.rs` — 导航代次与有界等待

- `Tab` 新增 `navigation_generation`（宿主请求或页面报告开始导航时递增）、
  `committed_generation`（`PageLoadEvent::Started`：新文档已提交；
  WKWebView=didCommit、WebKitGTK=Committed、WebView2=ContentLoading）、
  `finished_generation`（`PageLoadEvent::Finished`）。
- `navigate_tab_state` 在请求导航成功时递增 `navigation_generation`；
  纯 fragment 导航（`is_fragment_only_navigation`）不会产生新文档，直接在请求时
  标记 committed，避免等待永远不会到来的 commit。
- `spawn_tab` 的 `on_page_load` 同时处理 `Started`（记录 commit）和 `Finished`
  （沿用 `note_loaded`、重注入 runtime、handoff banner）。
- 页面运行时 `pagehide` 通过新增 `{type:"navigating"}` 报告（见 2.2）进入
  `apply_reply`，调用 `note_navigation_started` 递增代次，使 click/fill/press
  触发的导航也处于 pending，直到新文档 commit/finish。
- 新增 `navigation_is_pending` 与 `wait_for_pending_navigation(tab_id, timeout)`：
  25 ms 轮询、有界超时；tab 消失或超时返回 `false`，从不无界等待。

### 2.2 `src-tauri/src/browser_runtime.js` — `pagehide` 导航开始报告

- 页面顶层 `pagehide` 时 `post({ type: 'navigating' })`（走既有 Tauri IPC 通道，
  携带本 tab token），让宿主知道当前文档即将被替换；不改变页面动作、权限或
  回复协议。`node scripts/browser-runtime-check.mjs` 通过。

### 2.3 `src-tauri/src/superbot/browser/host.rs` — 动作/观察前等待

- `Host` trait 新增 `wait_for_navigation_commit(method) -> bool`（fake host 默认
  立即成功）；`AppHost` 实现：
  - `navigate`：等待 commit/finish，上限 `NAVIGATION_COMMIT_WAIT = 15 s`；
  - `click`/`fill`/`press`：先在 `ACTION_NAVIGATION_START_WAIT = 250 ms` 内检测
    是否出现 pending 导航（`pagehide` 信号），出现后同样等待 commit/finish 至
    15 s 上限；普通 UI 点击不会导航，不承担完整等待；
  - 其他 act 立即返回。
- `AppHost::observe`：若导航仍 pending，先等待 `PENDING_NAVIGATION_GRACE = 2 s`，
  仍未提交则返回瞬态 `"navigation in progress: the requested page has not committed
  a new document yet"`，由既有有界重试处理，绝不对旧文档做 snapshot。
- `AppHost::execute`：非 `navigate` 动作若遇 pending 导航，先等 2 s，仍未提交则
  返回可重试的工具错误 `navigation_in_progress`（`delivered:not_delivered`,
  `retry:safe`），不会把旧页面当作新页面执行动作。

### 2.4 `src-tauri/src/superbot/browser/operator.rs` — 观察重试与失败语义

- `classify_observation_failure`：`eval:` / `eval_failed` / `evaluation failed`
  在通过永久失败关键字（lost/hidden/guard/policy/credential/captcha…）过滤后归为
  瞬态 `NavigationInProgress`，有界重试而不是立即 handoff。
- `execute_act`：动作成功并确认宿主状态后，先调用 `wait_for_navigation_commit(method)`
  再重新观察，保证返回给模型的是新文档的 refs/guard。
  - `navigate` 在限定时间内未提交：返回可重试工具错误
    `navigation_timeout`（不视为模糊写操作，允许模型重试 snapshot/waitFor）；
  - 已落地的 `click`/`fill`/`press` 若其导航未在限定时间内提交：仍按模糊结果
    fail-closed 强制 handoff（避免对旧页面重复点击）。
- 原有密码/验证码/敏感动作、lost/hidden/target-switch、guard/stale ref、
  凭证复用、单飞与清理规则不变。

## 3. 测试与验证

| 命令 | 结果 |
|---|---|
| `node scripts/browser-runtime-check.mjs` | exit 0；`ok:true`（fill/storage/dialogs/redaction 输出正常） |
| `cargo test --locked --offline -p anvil --lib browser::placement_tests::` | **39 passed; 0 failed**（新增 `fragment_only_navigation_never_waits_for_a_new_document_commit`、`pending_navigation_wait_is_bounded_and_clears_on_commit_or_finish`、`page_unload_report_marks_a_navigation_pending_until_the_new_document_commits`；并扩充 runtime 脚本断言） |
| `cargo test --locked --offline -p anvil --lib superbot::browser::host::tests::` | **9 passed; 0 failed**（新增 `navigation_wait_bounds_are_finite_and_pending_refusal_is_a_retryable_tool_error`） |
| `cargo test --locked --offline -p anvil --lib superbot::browser::` | **159 passed; 0 failed**（含新增 operator 测试） |
| `cargo test --locked --offline -p anvil --lib superbot::browser::operator_tests::` | **51 passed; 0 failed**（新增 `navigate_waits_for_commit_before_observing_and_times_out_as_a_retryable_tool_error`：验证 wait 顺序、navigate 超时返回工具错误而非 handoff、host block 时 fail-closed handoff、click 导航未提交时 handoff；分类器新增 eval 瞬态用例） |
| `cargo test --locked --offline -p anvil --lib superbot::` | **305 passed; 0 failed; 17 ignored** |
| `cargo test --locked --offline --workspace` | exit 0；anvil lib **725 passed; 0 failed; 24 ignored**；anvil-session **359 passed**；anvil-catalog **126 passed**；anvil-devtools **55 passed**；host_contract **32 passed**；session_contract **24 passed**；bundled_pi_status **6 passed**；catalog_contract **42 passed**；其余集成/文档/示例 0 failed（既有 live/real-model 用例保持 ignored） |
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo build --locked --offline -p anvil` | exit 0（dev profile；用于临时 `.app` 的真实桌面复验） |
| `git diff --check` | exit 0 |

新增测试均为无网络、无真实浏览器的纯 helper/fake host 测试：
- fragment-only 判定、pending 等待有界且 commit/finish 清除、tab 消失快速失败；
- `pagehide` `navigating` 报告使导航 pending 直到 commit；
- fake host 下 `navigate` 的 execute → wait → observe 顺序、超时工具错误、
  host block 强制 handoff、click 导航未提交的模糊 handoff；
- 观察失败分类器把导航期 eval 失败归为瞬态。

## 4. 隔离真实桌面复验（agent-desktop）

环境与隔离：临时 `.app` 包装 `AnvilBingRepro.app`（id
`app.anvil.desktop.bingrepro`，`Resources/libonnxruntime.dylib`）；
`env -i HOME/TMPDIR/ANVIL_DATA_DIR/ANVIL_WEBVIEW_DATA_DIR/
ANVIL_FRONTEND_DIST=<repo>/frontend/dist/ANVIL_BUNDLED_PI_DIR=<bundle-final>/
ANVIL_INITIAL_URL=/superbot ANVIL_WINDOW_WIDTH=1180 ANVIL_WINDOW_HEIGHT=820`；
每轮全新隔离数据目录；隔离 `models.json` 为 `magpie` +
`auto/deepseek-v4.1-flash`（`http://127.0.0.1:3425/v1`，本地占位 key），隔离
`settings.json` 仅 `{"defaultProvider":"magpie"}`（无 `defaultModel`、无
`defaultThinkingLevel`、无手工 catalog seed）；真实本地模型端点 `GET /v1/models`
运行前后均 HTTP 200；`curl -I https://www.bing.com` HTTP 200；本地合成 fixture
`127.0.0.1:18496`（仅记录 path/status 元数据，不记录页面正文）。一次只运行一个
自有 GUI app，仅操作自有窗口与 PID；未触碰真实 `/Applications/Anvil.app`、
`~/.anvil`、`~/.pi` 或真实 Downloads。

### 4.1 本地 fixture 复验（修复后最终二进制）

| 运行 | 流程 | 结果 |
|---|---|---|
| run5 `/delay`（响应头延迟 3 s） | 真实模型提示打开 `/delay` 读取标题/结果码 | **PASS**：step 1 `navigate` 观察即为 `Delay Page · http://127.0.0.1:18496/delay`（不再返回 `Anvil Browser` 旧页），navigate 工具耗时 3121 ms；任务 step 4 **completed**，binding `completed`/`host_wake`；主 Bot 无用户输入自动回复 `msg-4`（115 字，含正确标题与 `DELAY-OK-4821`） |
| run7 `/clicknav` → 点击链接 `/fast` | 真实模型提示打开 `/clicknav` 并点击 `Go to fast` | **PASS**：step 1 观察 `Click Nav`；step 2 `click` 成功后的观察即为新页 `Fast Page · http://127.0.0.1:18496/fast`（不再返回旧 refs）；任务 step 5 **completed**，binding `completed`/`host_wake`；主 Bot 自动回复 `msg-4`（110 字） |

窗口级合成页面截图：`browser-bing-fix/01-fixture-clicknav-completed.png`（仅
本地 fixture 页面与应用 UI，无第三方页面内容）。

### 4.2 真实 bing.com 复验（修复后最终二进制，精确用户提示）

用户提示（逐字，经 `agent-desktop type --headed` 输入并点击发送）：
`打开bing.com看一下最近的新闻`。

- **run8（任务完成路径）**：step 1 `navigate` 返回真实 Bing 页面（`搜索 -
  Microsoft 必应`，`https://www.bing.com`），工具耗时 2061 ms；前 6 次
  `navigate` 均返回 `www.bing.com` 新文档（1.2–3.1 s），**无**旧
  `Anvil Browser` 观察、无 handoff。任务到达 Bing 首页与 News/Search 页面，
  在 step 51 调用 `structured_output` **completed**（task detail 950 字，含
  第三方新闻标题，未提交原文）；binding `completed`、
  `stateReason:"observed terminal state from status-snapshot"`、
  `deliveryChannel:"host_wake"`，终态事件已入队并唤醒主 Bot。该轮唤醒时真实模型
  返回非 JSON（`expected value at line 1 column 1`），宿主按既有规则安全拒绝并
  写入一条 50 字系统提示 `msg-4`，**本轮没有自动助手回复**（真实模型偶发非
  JSON，见限制）。
- **run9（诚实 handoff + 自动回复路径，重复同一提示）**：到达 `https://www.bing.com`
  与 `https://www.bing.com/news?mkt=zh-CN`；step 1 `navigate` 返回 Bing 新页面
  （2099 ms），前 4 次 navigate 均返回 `www.bing.com` 新文档（0.8–3.7 s）。step 14
  因模型尝试点击可能触发 `submit` 的控件，既有风险规则 fail-closed 强制
  **handoff**（detail `动作可能触发「submit」类风险操作，需要用户确认接管`，
  28 字；非旧文档观察/旧 ref 失败）；binding `cancelled`、
  `requiresUserAction:true`、`deliveryChannel:null`；主 Bot **无用户输入自动回复**
  `msg-4`（94 字：说明触发 `submit` 类风险动作已交由用户接管，并给出下一步与待决
  事项）。**无「执行了一步后停止」的观察竞态失败**。

证据汇总（仅状态/长度/宿主元数据，无页面正文）：
`browser-bing-fix/metadata.json`。真实 bing.com 未提交任何页面截图或页面文本。

## 5. 修复前后对照

| 场景 | 修复前 | 修复后 |
|---|---|---|
| 本地 `/delay` step 1 观察 | 旧 `Anvil Browser`（31 ms 返回） | 新 `Delay Page`（等待 3.1 s commit 后观察） |
| 真实 Bing step 1 观察 | 旧 `Anvil Browser`（38 ms 返回） | 真实 Bing 首页（2.1 s） |
| 点击触发导航后的观察 | 旧页面与旧 refs → 旧 ref 强制 handoff（run6 step 9/10） | 新 `Fast Page`（run7 step 2）；真实 Bing 多次点击/跳转无 stale-ref handoff |
| 导航期观察失败分类 | `eval_failed` 等归永久 → 立即 handoff | 归瞬态有界重试；安全/lost/hidden/guard 仍立即 fail-closed |
| 导航超时 | 观察旧文档或强制 handoff | navigate 返回可重试 `navigation_timeout`；已落地动作的未提交导航仍 handoff |

## 6. 限制

- 仅 macOS 15.4.1 arm64 真机验证；Windows 10 22H2 / win-x64、linux、macos-x64
  未测试。`PageLoadEvent::Started` 在 wry 的 WKWebView=didCommit、
  WebKitGTK=Committed、WebView2=ContentLoading 上均表示新文档提交，但只有 macOS
  arm64 做了真实桌面验证；其他平台由单元测试覆盖状态机，需真机复验。
- `pagehide` 导航开始报告依赖 WKWebView 在卸载时投递 Tauri IPC；run7 本地
  fixture 与 run8/run9 的点击/跳转已实测生效。若点击后由异步脚本在 250 ms 窗口
  之后才发起导航，post-click 观察仍可能读到旧页面（下一次 pre-action 观察会看到
  新页面；旧 ref 继续 fail-closed handoff）；显式 `navigate` 始终有 15 s commit
  等待覆盖。
- 真实 bing.com 内容随地区/时间变化（run8 返回荷兰语新闻标题）；Bing 的
  `submit` 类风险控件、登录/验证码或反爬页面会按既有策略诚实 handoff，不绕过。
- 真实模型在任务完成唤醒轮偶发非 JSON 输出（run8），宿主按既有规则记录系统提示
  且不自动重试；run9 handoff 唤醒轮自动回复正常，run5/run7 本地 fixture 完成唤醒
  均正常自动回复。
- 真实 bing.com 运行中模型可能长时间在多个页面间规划（run1 修复前 75 步 600 s
  超时）；本次未改模型提示、步骤预算或 600 s deadline。

## 7. 清理与未触碰确认

- 自有临时 app 进程（各轮 PID）与 fixture server 已终止；`ps` 扫描无
  `AnvilBingRepro` / `bing-repro` / `fixture_server` 进程；`127.0.0.1:18496`
  连接被拒（关闭）。
- 自有 `~/Library/WebKit/app.anvil.desktop.bingrepro` 与
  `~/Library/Caches/app.anvil.desktop.bingrepro` 已删除；忽略目录
  `.tmp/bing-repro/`（临时 `.app`、隔离 HOME/data/webview、原始日志/transcript）
  已删除。
- 真实 `/Applications/Anvil.app`、`~/.anvil`、`~/.pi`、真实 Downloads、凭据与
  账号未被打开或修改；未重建 DMG；未 push/merge/tag。

## 8. 涉及文件

- `src-tauri/src/browser.rs`
- `src-tauri/src/browser_runtime.js`
- `src-tauri/src/superbot/browser/host.rs`
- `src-tauri/src/superbot/browser/operator.rs`
- `src-tauri/src/superbot/browser/operator_tests.rs`
- `docs/evidence/superbot-full-flow/browser-bing-fix.md`
- `docs/evidence/superbot-full-flow/browser-bing-fix/metadata.json`
- `docs/evidence/superbot-full-flow/browser-bing-fix/01-fixture-clicknav-completed.png`
