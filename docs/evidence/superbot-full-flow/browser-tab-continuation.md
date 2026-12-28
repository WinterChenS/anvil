# SUPERBOT-BROWSER — 后续消息复用 Super Bot 自有浏览器标签页（browser-tab-continuation）

日期：2026-12-28（UTC）
工作树：`/Volumes/work/anvil-wt/browser-tab-continuation`
基线：`1fe623b`（分支 `feature/browser-tab-continuation`）
任务：用户反馈“每次回复，它只能新开一个 tab，不能在原有的页面继续操作？”——
Super Bot 后续浏览器任务必须复用同一个自有隔离标签页/当前页面，同时普通 agent
浏览器路径保持完全不变。

## 1. 问题与根因

修复前，native browser task 的每个任务都会新建标签页：

- `AppHost::prepare` 无条件调用 `Browser::new_dedicated_tab(..., dedicated-blank.html, Isolated)`，
  因此第二条用户消息（例如“原来的页面可以点击登录”）即使紧接 handoff/完成，
  也会打开新的 `t2` 并导航到空白页 `dedicated-blank.html`。
- `run_native_flow` 的 `keep_open` 只在 `handoff == true` 时成立；成功的 `done`
  任务结束时反而关闭自有标签页。
- 结果：Super Bot 自己的隔离页面（含 DOM、历史、登录中状态）无法跨回复延续，但
  普通 agent 的浏览器可以保留当前页面。

## 2. 改动范围与安全边界

只复用 Super Bot 自己创建/记录的隔离标签页；普通 agent 浏览器路径完全不改：
`/rpc`、`active_tab`、`anvil-browser` CLI、tab strip/LiveBrowser、风险确认/审计/
配置等保持原样。浏览器操作员仍然绝不会回退到 `active_tab` 或用户共享标签页。

### 2.1 `src-tauri/src/browser.rs`

- 新增纯函数 `rebind_owned_tab_locked(table, id, has_view)` 与
  `Browser::rebind_dedicated_tab(app, tab_id)`，仅供 Super Bot 复用：
  - 同一 tabs 临界区内按**精确 tabId** 查找；拒绝缺失、非 `BrowserProfile::Isolated`
    或无可用 webview 的标签；绝不以 `active_tab` 作为回退。
  - `set_active` 激活并依据变化递增 `active_generation`，返回新的
    `BrowserTarget { tab_id, active_generation, profile: Isolated }` 与当前 URL。
  - 释放锁后停靠旧 active webview，按现有 bounds place 或 park 选中的自有标签，
    emit tabs（macOS 仍 `settle_later`）；不调用 navigate/reload，不重写页面，
    不触碰其他标签内容。
  - 返回前读取该标签当前 URL（webview live URL，回退 tab.url）供 `SHOW_EVENT`。

### 2.2 `src-tauri/src/superbot/browser/host.rs`

- `AppHost::prepare(app)` 保留为 `prepare_with_previous(app, None)`。
- 新增 `AppHost::prepare_with_previous(app, previous_tab)`：
  - 若 remembered tabId 非空，先尝试 `rebind_dedicated_tab`；成功即以当前页面
    URL/tabId/profile 发出既有 `SHOW_EVENT`，等待`target_is_open`（既有 bounds
    等待逻辑，不回空白页、不重载）。
  - 若标签已关闭/已非隔离/缺视图、rebind 失败，或复用时面板挂载超时，则回退到
    既有新建专属隔离标签路径（`new_dedicated_tab` + `dedicated-blank.html`）。
    复用时面板挂载失败不会关闭原自有标签（保持停靠）；新建路径失败仍关闭新建标签。
  - 任何路径都不关闭、不采用共享/用户标签。
- 新增 `previous_owned_tab` 规范化 helper（空串忽略，无 active_tab 回退）。

### 2.3 `operator.rs` / `native.rs` 透传与清理

- `BrowserOperatorHost::prepare_with_previous(app, data_dir, catalog_db, previous_tab)`
  新增；`prepare` 保持旧签名（传 `None`）。
- `NativeBrowserRuntime::prepare_operator(&self, previous_tab)` 透传 remembered id；
  `AppRuntime` 调用 `prepare_with_previous`；测试 fake 记录收到的 previous 值。
- 新增 `run_native_flow_with_previous` / `run_native_with_previous`；既有
  `run_native_flow` / `run_native` 包装为 `None`，legacy 测试行为不变。
- 新增 `keep_owned_tab_open(result)`：成功的 `done`（携带 tabId）与 `handoff`
  都 `cleanup(true)` 保留自有标签；stop/blocked/failed/dispatch 错误仍 `cleanup(false)`
  关闭。`browser::run_with_previous` 只把 previous tabId 传给 native 路径，legacy
  planner 路径不变。

### 2.4 `src-tauri/src/superbot/host.rs`

- `HostBackend` 持有每 supervisor 实例的运行时 `LastBrowserTab`
  （`Mutex<Option<String>>`，不持久化、不跨 supervisor/普通聊天共享）。
- `browser_run` 读取 previous id 调 `browser::run_with_previous`；`Ok` 结果带
  `tabId` 时记录，`Err` 时清空。任务结果与 progress 的 `tabId` 语义不变。
- 进程重启、用户关闭标签或切换 supervisor 后记忆为空；复用前仍由浏览器运行时
  重新校验精确 id/profile/view/active generation。

### 2.5 提示词

- `superbot/pi.rs` `SYSTEM_PROMPT` 与 `superbot/mod.rs` `TASK_PROMPT_GUIDANCE`：
  Super Bot 后续任务复用自己保留的专属隔离标签页；“在这个页面继续/点击登录”
  照常派发 browser 任务，无需让用户重新打开或重发；只有无可用自有标签时新开。
  仍明确不查看/不操作用户自己手动登录的普通/共享标签页、不把它们当回退。
- `browser/operator_extension.rs::AGENT_PROMPT` 新增规则 8：自有标签可能保留上次
  任务页面，不假设空白页；先用 snapshot/text/url 观察当前页面，按实际页面调整
  动作并重新规划（保持灵活）。

## 3. 测试与验证

新增/更新测试：

- `browser::placement_tests::rebind_owned_tab_selects_only_exact_existing_isolated_view_tab`
  （缺失拒绝、共享活跃标签拒绝且不切换 active、无视图拒绝、精确隔离标签接受并
  递增 generation、返回当前 URL、已有 active 时 generation 稳定）。
- `superbot::browser::host::tests::previous_owned_tab_ignores_empty_ids_without_active_tab_fallback`
- `superbot::browser::native_tests::native_flow_follow_up_forwards_previous_owned_tab_and_reports_the_same_tab_id`
  （fake 收到 `Some(previous)`、结果 `tabId` 不变、复用后保持打开）。
- `superbot::browser::native_tests::keep_owned_tab_open_only_for_completed_and_handoff_results`
  （done/handoff 保持打开；错误/无 tabId 关闭）。
- `superbot::host::tests::last_owned_browser_tab_tracks_done_and_handoff_and_clears_on_error`
  （done/handoff 记录 tabId，Err 清空，空值忽略，不同实例不共享）。
- 更新既有 native 测试中 done 成功路径的 cleanup 期望为 `true`，handoff 保持
  `true`，stop/blocked/failed/dispatch 错误保持 `false`。
- 更新 `prompt_tests` 与 `operator_tests` 的新提示词断言。

实际命令与结果（macOS arm64，Rust 1.95.0；因 `.cargo/config.toml` 的 Windows
`D:\anvil-target` 在 macOS 下会生成带冒号路径导致 DYLD 拼路径失败，命令用
`CARGO_TARGET_DIR=/Volumes/work/anvil-target` 覆盖）：

- `CARGO_TARGET_DIR=/Volumes/work/anvil-target cargo test --locked --offline -p anvil --lib 'superbot::browser::'`
  → **174 passed; 0 failed**（含上述新增/更新测试）。
- `... cargo test --locked --offline -p anvil --lib 'browser::placement_tests::'`
  → **41 passed; 0 failed**（含 rebind helper 测试）。
- `... cargo test --locked --offline -p anvil --lib superbot::`
  → **347 passed; 1 failed; 17 ignored**。失败项：
  `superbot::actions::dispatch_tests::dispatch_policy_source_stays_narrow_and_native_state_keeps_extension_controls`，
  原因是测试生成的原生 `config.json` 含绝对路径
  `/Volumes/work/anvil-wt/browser-tab-continuation/...`，测试断言
  `!config_text.contains("browser")`，被工作树目录名 `browser-tab-continuation`
  命中。属工作树路径与既有断言的交互，与本次代码改动无关。
- `... cargo test --locked --offline --workspace`
  → **784 passed; 1 failed; 24 ignored**，同一处与工作树路径相关的失败，其余
  全部通过（real_model_tests 等需要真实模型的用例按预期 ignored）。
- `git diff --check` → clean。

## 4. 限制

- 本任务按要求**未运行**任何 GUI / `agent-desktop` / 真实站点 / 真实凭证测试；
  仅使用单元测试与 fake runtime/host。合成桌面端到端复验由协调者后续执行。
- 未修改 Windows/Linux legacy planner 路径（其仍每次打开新的专属隔离标签），
  也未修改普通 agent 浏览器路径。
- App 重启后 `LastBrowserTab` 记忆为空，会新开专属标签；用户关闭自有标签或
  其 webview 不可用时也会安全回退新开专属标签。
- 用户在自己普通/共享标签页中的手动登录仍对 Super Bot 不可见；仅复用 Super Bot
  自己保留的隔离标签页。
