//! 浏览器子代理的宿主适配：专属标签创建/校验、可见性、bridge 执行与清理。
//!
//! 所有网页动作都经 `crate::bridge::dispatch` 走既有 URL 策略、风险确认、
//! 审计与截图链路，不新增 HTTP 入口，也不绕开旧校验。子代理每一步都要求
//! 精确的专属 tabId，并在执行前后检查该标签仍是前台活动标签、面板可见。

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager};

use crate::browser::{Browser, BrowserHandle, BrowserProfile, BrowserTarget, SHOW_EVENT};
use crate::superbot::browser::observation::{Observation, PageGuard};
use crate::superbot::browser::plan::{self, Step};

use super::Limits;

/// Upper bound a dedicated action waits for target readiness/position before
/// returning an explainable refusal instead of acting on an unstable target.
pub(super) const DEDICATED_GUARD_WAIT_MS: u64 = 250;

/// Bound for the best-effort persistent pointer sync (`pointerMode`). The page
/// runtime answers in milliseconds once an observation has succeeded; a
/// stalled page (for example mid-navigation) must never block an observation,
/// a handoff or cleanup.
const POINTER_MODE_TIMEOUT: Duration = Duration::from_millis(900);

/// Bounded handshake after asking the page to show the pane: the Tauri
/// `browser-show` event is delivered to the trusted page, which mounts the
/// pane and reports its rect through `browser_bounds`, and only then does the
/// host spawn the child webview. 3 s is one grace window, never a per-step
/// sleep or retry loop.
pub(crate) const PANEL_ATTACH_WAIT: Duration = Duration::from_secs(3);
pub(crate) const PANEL_ATTACH_POLL: Duration = Duration::from_millis(25);

/// Bound the post-navigation wait for the new document to commit before the
/// operator's observation/action. A page that never commits inside this bound
/// is reported as unconfirmed instead of observing the previous document.
pub(crate) const NAVIGATION_COMMIT_WAIT: Duration = Duration::from_secs(15);

/// Shorter bound when an observation or non-navigation action finds an earlier
/// navigation still pending: it returns a transient/tool error rather than
/// reading the previous document or stalling every retry for the full bound.
pub(crate) const PENDING_NAVIGATION_GRACE: Duration = Duration::from_secs(2);

/// Bounded window after a click/fill/press for the page's `pagehide` report to
/// arrive when the action started a navigation. A plain UI click never
/// navigates and must not pay the full commit bound.
pub(crate) const ACTION_NAVIGATION_START_WAIT: Duration = Duration::from_millis(250);

/// Host-owned placeholder page opened in a fresh dedicated tab. A real file
/// document (not `about:blank`) is required on macOS: the embedded WKWebView
/// never runs the injected page runtime or reports a finished load on
/// `about:blank`, so the very first observation timed out and forced a handoff.
pub(super) const DEDICATED_BLANK_PAGE_HTML: &str = concat!(
    "<!doctype html>\n",
    "<html><head><meta charset=\"utf-8\"><title>Anvil Browser</title></head><body></body></html>\n"
);
const DEDICATED_BLANK_PAGE_RELATIVE: &[&str] = &["superbot", "browser", "dedicated-blank.html"];

/// Write the host-owned blank placeholder under the isolated data dir and
/// return its `file://` URL. Refuses a planted symlink/non-regular leaf so a
/// link can never redirect this host write; the stable file is rewritten per
/// dedicated task and never exposed to the model as a navigation target.
pub(crate) fn dedicated_blank_page_url(data_dir: &Path) -> Result<String, String> {
    if data_dir.as_os_str().is_empty() {
        return Err("browser operator: data directory is unavailable".to_string());
    }
    let mut path = data_dir.to_path_buf();
    for (index, component) in DEDICATED_BLANK_PAGE_RELATIVE.iter().enumerate() {
        path.push(component);
        if index + 1 < DEDICATED_BLANK_PAGE_RELATIVE.len() {
            match std::fs::symlink_metadata(&path) {
                Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
                    return Err(format!(
                        "browser operator: refusing non-directory placeholder path {}",
                        path.display()
                    ));
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    std::fs::create_dir_all(&path).map_err(|error| {
                        format!("browser operator: create {}: {error}", path.display())
                    })?;
                }
                Err(error) => {
                    return Err(format!("browser operator: stat {}: {error}", path.display()));
                }
            }
        }
    }
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
            return Err(format!(
                "browser operator: refusing non-regular placeholder file {}",
                path.display()
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("browser operator: stat {}: {error}", path.display())),
    }
    std::fs::write(&path, DEDICATED_BLANK_PAGE_HTML)
        .map_err(|error| format!("browser operator: write {}: {error}", path.display()))?;
    tauri::Url::from_file_path(&path)
        .map(|url| url.to_string())
        .map_err(|()| {
            format!(
                "browser operator: placeholder path {} is not absolute",
                path.display()
            )
        })
}

/// Wait for the pane to attach its child webview within one deadline. A
/// bounded state wait: returns immediately when the view is already open.
pub(crate) fn wait_for_attached_view(
    deadline: Instant,
    mut is_open: impl FnMut() -> bool,
) -> bool {
    loop {
        if is_open() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(PANEL_ATTACH_POLL);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TabState {
    Ready,
    /// 面板/窗口不可见：暂停网页动作（不是用户主动接管）。
    Hidden(String),
    /// 标签关闭或被用户/其他任务切换：后续计划立即失效，交还用户。
    Lost(String),
}

/// Legacy snapshot-diff ownership check kept for its historical regression
/// test. Production creation now returns the exact created id/generation from
/// `Browser::new_dedicated_tab`, so `AppHost::prepare` no longer infers
/// ownership from a later `activeId` payload.
#[allow(dead_code)]
pub(super) fn select_created_tab(
    before: &Value,
    after: &Value,
    expected_profile: &str,
) -> Result<String, String> {
    let before_tabs = before
        .get("tabs")
        .and_then(Value::as_array)
        .ok_or_else(|| "无法读取创建前的浏览器标签列表".to_string())?;
    let before_ids: Vec<&str> = before_tabs
        .iter()
        .filter_map(|tab| tab.get("id").and_then(Value::as_str))
        .collect();
    let after_tabs = after
        .get("tabs")
        .and_then(Value::as_array)
        .ok_or_else(|| "无法读取创建后的浏览器标签列表".to_string())?;
    let mut created = Vec::new();
    for tab in after_tabs {
        let Some(id) = tab.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()) else {
            continue;
        };
        if !before_ids.contains(&id) {
            created.push((id.to_string(), tab));
        }
    }
    let (id, tab) = match created.as_slice() {
        [] => return Err("无法确认本次新建的专属标签".to_string()),
        [(id, tab)] => (id.clone(), *tab),
        _ => return Err("本次创建出现了多个新标签，无法安全确认专属标签".to_string()),
    };
    if tab.get("profile").and_then(Value::as_str) != Some(expected_profile) {
        return Err(format!("新标签 {id} 不是要求的隔离配置，拒绝作为专属标签"));
    }
    if tab.get("active").and_then(Value::as_bool) != Some(true) {
        return Err(format!("专属标签 {id} 未处于活动状态，拒绝作为目标"));
    }
    if after.get("activeId").and_then(Value::as_str) != Some(id.as_str()) {
        return Err(format!("当前活动标签不是本次新建的专属标签 {id}，拒绝作为目标"));
    }
    Ok(id)
}

/// 校验一个标签仍是本任务拥有的专属隔离活动标签。
pub(crate) fn tab_gate(
    payload: &Value,
    owned_tab_id: &str,
    requested_tab_id: &str,
) -> Result<(), TabState> {
    if requested_tab_id != owned_tab_id {
        return Err(TabState::Lost(format!(
            "请求的标签 {requested_tab_id} 不属于本任务的专属标签 {owned_tab_id}"
        )));
    }
    let Some(tabs) = payload.get("tabs").and_then(Value::as_array) else {
        return Err(TabState::Lost(
            "无法读取浏览器标签列表，后续计划失效".to_string(),
        ));
    };
    let Some(tab) = tabs
        .iter()
        .find(|tab| tab.get("id").and_then(Value::as_str) == Some(owned_tab_id))
    else {
        return Err(TabState::Lost(format!(
            "专属标签 {owned_tab_id} 已关闭，后续计划失效"
        )));
    };
    if tab.get("profile").and_then(Value::as_str) != Some("isolated") {
        return Err(TabState::Lost(format!(
            "标签 {owned_tab_id} 不是本任务的隔离配置标签，后续计划失效"
        )));
    }
    if payload.get("activeId").and_then(Value::as_str) != Some(owned_tab_id) {
        return Err(TabState::Lost(format!(
            "专属标签 {owned_tab_id} 已被切换或被用户接管，后续计划失效"
        )));
    }
    Ok(())
}

/// 窗口可见性判定：读取失败按不可见处理（fail-closed），不能默认安全。
pub(crate) fn visibility_block(
    visible: &Result<bool, String>,
    minimized: &Result<bool, String>,
) -> Option<String> {
    match visible {
        Ok(true) => {}
        Ok(false) => return Some("应用窗口已隐藏".to_string()),
        Err(error) => {
            return Some(format!(
                "无法读取主窗口可见状态（{error}），按不可见处理"
            ));
        }
    }
    match minimized {
        Ok(false) => None,
        Ok(true) => Some("应用窗口已最小化".to_string()),
        Err(error) => Some(format!(
            "无法读取主窗口最小化状态（{error}），按不可见处理"
        )),
    }
}

/// Normalize a remembered Super Bot-owned tab id for reuse. An empty id is
/// ignored; there is no active-tab fallback.
fn previous_owned_tab(previous: Option<&str>) -> Option<&str> {
    previous.map(str::trim).filter(|id| !id.is_empty())
}

/// 单步执行前再次校验目标归属与参数权限，越界则拒绝调用 bridge。
pub(crate) fn preflight_step(owned_tab_id: &str, step: &Step) -> Result<(), String> {
    if step.tab_id != owned_tab_id {
        return Err(format!(
            "步骤 tabId {} 不属于本任务的专属标签 {owned_tab_id}",
            step.tab_id
        ));
    }
    if !plan::params_are_unprivileged(&step.params) {
        return Err("步骤参数包含不允许自行授权的字段".to_string());
    }
    if !plan::READ_METHODS.contains(&step.method.as_str())
        && !plan::ACT_METHODS.contains(&step.method.as_str())
    {
        return Err(format!("方法 {} 不在允许清单内", step.method));
    }
    Ok(())
}

/// Methods that act on the observed page document and therefore carry the
/// host-injected `__guard` (page document + snapshot identity + dedicated fast
/// path). Reads and waitFor don't carry it so a wait may cross a navigation.
pub(super) fn method_uses_page_guard(method: &str) -> bool {
    matches!(
        method,
        "click" | "fill" | "press" | "hover" | "dblclick" | "scroll" | "navigate"
    )
}

/// Build the exact bridge params for one dedicated step: the owned tabId is
/// pinned by the host and, for page actions, the host-injected `__guard`
/// binds the action to the document/snapshot from the latest observation.
/// Model-supplied `__guard` is rejected earlier by `plan::parse_plan_output`.
pub(crate) fn step_params_for_target(
    step: &Step,
    target: &BrowserTarget,
    guard: Option<&PageGuard>,
) -> Value {
    let mut params = step.params.clone();
    let object = match params.as_object_mut() {
        Some(object) => object,
        None => {
            params = json!({});
            params.as_object_mut().expect("params object")
        }
    };
    object.insert("tabId".to_string(), json!(target.tab_id));
    // Host owns the guard: strip any caller-supplied copy before injecting.
    object.remove("__guard");
    if method_uses_page_guard(&step.method)
        && let Some(guard) = guard
        && !guard.document_id.is_empty()
        && !guard.snapshot_id.is_empty()
    {
        object.insert(
            "__guard".to_string(),
            json!({
                "documentId": guard.document_id,
                "snapshotId": guard.snapshot_id,
                "fast": true,
                "waitMs": DEDICATED_GUARD_WAIT_MS,
            }),
        );
    }
    params
}

/// 清理时只能关闭本任务拥有的标签。
pub(super) fn should_close_tab(owned_tab_id: &str, tab_id: &str, keep_open: bool) -> bool {
    !keep_open && owned_tab_id == tab_id
}

/// Bounded refusal while a requested navigation has not committed a new
/// document yet. Safe to retry: nothing was executed against the old page.
fn navigation_in_progress_reply() -> Value {
    json!({
        "ok": false,
        "code": "navigation_in_progress",
        "error": "页面导航尚未提交新文档，动作未执行；请稍后重试 snapshot 或 waitFor",
        "disposition": { "delivered": "not_delivered", "retry": "safe" },
    })
}

pub(super) trait Host {
    /// The exact tab this task owns. Every check/observe/execute is pinned to it.
    fn tab_id(&self) -> &str;
    fn check(&mut self, tab_id: &str) -> TabState;
    fn execute(&mut self, step: &Step) -> Value;
    fn observe(&mut self, tab_id: &str, limits: &Limits) -> Result<Observation, String>;
    fn cleanup(&mut self, tab_id: &str, keep_open: bool);
    /// Best-effort sync of the synthetic action pointer overlay: `true` keeps
    /// the arrow visible while this task is active, `false` restores the normal
    /// auto-hide behavior before a tab is closed or handed back. Never fails
    /// the step; fake/legacy hosts keep the default no-op.
    fn set_persistent_pointer(&mut self, _enabled: bool) {}
    /// Bounded wait between structural login settle observations so an async
    /// SPA login API or hash-route transition can settle after the navigation-
    /// commit wait. Fake hosts keep the immediate default.
    fn wait_between_login_polls(&mut self) {}

    /// Bounded wait after a successful action for a navigation it started (or
    /// requested) to commit a new document before the post-action observation.
    /// `navigate` always requests one; click/fill/press may trigger one
    /// reported by the page's unload signal. `false` means the navigation was
    /// still pending at the deadline. Fake hosts keep the immediate default.
    fn wait_for_navigation_commit(&mut self, _method: &str) -> bool {
        true
    }
}

pub(super) struct AppHost {
    app: AppHandle,
    browser: Arc<Browser>,
    target: BrowserTarget,
    page_guard: Option<PageGuard>,
}

impl AppHost {
    /// 为一项浏览器任务打开专属隔离标签并请求右侧面板展示。标签归属由
    /// 创建临界区直接返回的 id/代次证明，不从之后的 activeId 反推。
    /// Legacy planner 与没有先前专属标签的任务走这里。
    pub(super) fn prepare(app: &AppHandle) -> Result<Self, String> {
        Self::prepare_with_previous(app, None)
    }

    /// 为一项浏览器任务准备专属隔离标签。若 `previous_tab` 是 Super Bot 上一次
    /// 自己保留的专属隔离标签且仍存在可用，则先经 `Browser::rebind_dedicated_tab`
    /// 在同一临界区校验精确 tabId + isolated profile + 新活动代次并激活/停靠旧
    /// active webview，再以当前页面 URL 发出 SHOW_EVENT 并等待目标已打开（不导航、
    /// 不重载、不回空白页）。标签丢失、非隔离配置、缺少可用视图或复用时面板无法
    /// 挂载时，安全回退到新建专属隔离标签的既有路径；复用时挂载失败不会关闭既有
    /// 专属标签，也绝不触碰共享/用户标签或把 active_tab 当作回退。
    pub(super) fn prepare_with_previous(
        app: &AppHandle,
        previous_tab: Option<&str>,
    ) -> Result<Self, String> {
        let browser = app
            .try_state::<BrowserHandle>()
            .map(|handle| handle.get())
            .ok_or_else(|| "浏览器运行时尚未就绪".to_string())?;
        let data_dir = app
            .try_state::<crate::state::HostState>()
            .map(|state| state.config.data_dir.clone())
            .filter(|path| !path.as_os_str().is_empty())
            .ok_or_else(|| "浏览器数据目录尚未就绪".to_string())?;
        if let Some(previous) = previous_owned_tab(previous_tab)
            && let Ok((target, url)) = browser.rebind_dedicated_tab(app, previous)
        {
            let _ = app.emit(
                SHOW_EVENT,
                json!({
                    "url": url,
                    "tabId": target.tab_id,
                    "profile": target.profile.as_str(),
                }),
            );
            let deadline = Instant::now() + PANEL_ATTACH_WAIT;
            if wait_for_attached_view(deadline, || browser.target_is_open(&target)) {
                return Ok(Self {
                    app: app.clone(),
                    browser,
                    target,
                    page_guard: None,
                });
            }
            // 复用时面板未在限定时间内挂载：不关闭既有专属标签（保持停靠），
            // 走下方新建路径；若面板本身不可用则在新建路径 fail-closed。
        }
        Self::prepare_fresh(app, browser, &data_dir)
    }

    /// Attach the operator to an already-created owned isolated tab (`tab_id`)
    /// without creating a new tab: re-select only that exact tab id with the
    /// isolated profile proof (`rebind_dedicated_tab`), emit the existing pane
    /// show event and wait (bounded) for the pane to attach the view. Fails
    /// closed when the exact tab is gone, not isolated, or the pane cannot
    /// attach it; never falls back to another tab or `active_tab`.
    pub(super) fn attach_existing(app: &AppHandle, tab_id: &str) -> Result<Self, String> {
        let tab_id = tab_id.trim();
        if tab_id.is_empty() {
            return Err("browser operator: owned tab id is empty".to_string());
        }
        let browser = app
            .try_state::<BrowserHandle>()
            .map(|handle| handle.get())
            .ok_or_else(|| "浏览器运行时尚未就绪".to_string())?;
        let (target, url) = browser
            .rebind_dedicated_tab(app, tab_id)
            .map_err(|_| "既有专属标签不可用或不属于本任务".to_string())?;
        let _ = app.emit(
            SHOW_EVENT,
            json!({
                "url": url,
                "tabId": target.tab_id,
                "profile": target.profile.as_str(),
            }),
        );
        let deadline = Instant::now() + PANEL_ATTACH_WAIT;
        if !wait_for_attached_view(deadline, || browser.target_is_open(&target)) {
            return Err("浏览器面板未在限定时间内挂载既有专属标签".to_string());
        }
        Ok(Self {
            app: app.clone(),
            browser,
            target,
            page_guard: None,
        })
    }

    fn prepare_fresh(
        app: &AppHandle,
        browser: Arc<Browser>,
        data_dir: &Path,
    ) -> Result<Self, String> {
        let blank_url = dedicated_blank_page_url(data_dir)?;
        let target = browser.new_dedicated_tab(
            app,
            Some(blank_url.clone()),
            BrowserProfile::Isolated,
        )?;
        let _ = app.emit(
            SHOW_EVENT,
            json!({
                "url": blank_url,
                "tabId": target.tab_id,
                "profile": target.profile.as_str(),
            }),
        );
        let deadline = Instant::now() + PANEL_ATTACH_WAIT;
        if !wait_for_attached_view(deadline, || browser.target_is_open(&target)) {
            let _ = browser.close_tab(app, &target.tab_id);
            return Err(
                "浏览器面板未在限定时间内打开专属标签，已取消本次浏览器任务".to_string(),
            );
        }
        Ok(Self {
            app: app.clone(),
            browser,
            target,
            page_guard: None,
        })
    }

    pub(super) fn tab_id(&self) -> &str {
        &self.target.tab_id
    }

    fn dispatch_bridge(&self, method: &str, params: Value) -> Value {
        let body = json!({ "method": method, "params": params }).to_string();
        let raw =
            crate::bridge::dispatch_for_target(&self.app, &self.browser, &body, &self.target);
        serde_json::from_str::<Value>(&raw).unwrap_or_else(|error| {
            json!({
                "ok": false,
                "code": "host_error",
                "error": format!("无法解析 bridge 响应：{error}"),
            })
        })
    }
}

impl Host for AppHost {
    fn tab_id(&self) -> &str {
        &self.target.tab_id
    }

    fn check(&mut self, tab_id: &str) -> TabState {
        let payload = self.browser.tabs_payload();
        if let Err(state) = tab_gate(&payload, &self.target.tab_id, tab_id) {
            return state;
        }
        if let Err(error) = self.browser.check_target_binding(&self.target) {
            return TabState::Lost(error.message);
        }
        if !self.browser.target_is_open(&self.target) {
            return TabState::Hidden("浏览器面板未打开或页面不可见".to_string());
        }
        let Some(window) = self.app.get_window("main") else {
            return TabState::Hidden("主窗口不可用".to_string());
        };
        // This runs on the browser worker; the window getters otherwise wait for
        // the main thread with no bound. A busy or exiting main loop must fail
        // closed (pause the task) instead of wedging the worker.
        let Some((visible, minimized)) = crate::main_thread::run_on_main(
            &self.app,
            Duration::from_millis(500),
            move || {
                (
                    window.is_visible().map_err(|error| error.to_string()),
                    window
                        .is_minimized()
                        .map_err(|error| error.to_string()),
                )
            },
        ) else {
            return TabState::Hidden("主窗口状态读取超时".to_string());
        };
        if let Some(reason) = visibility_block(&visible, &minimized) {
            return TabState::Hidden(reason);
        }
        TabState::Ready
    }

    fn execute(&mut self, step: &Step) -> Value {
        if let Err(error) = preflight_step(&self.target.tab_id, step) {
            return json!({ "ok": false, "code": "host_error", "error": error });
        }
        // A read/action planned for the new page must not run against the
        // previous document while a requested navigation is still uncommitted.
        // `navigate` itself is what starts the navigation, so it skips this.
        if step.method != "navigate"
            && self.browser.navigation_is_pending(&self.target.tab_id)
            && !self
                .browser
                .wait_for_pending_navigation(&self.target.tab_id, PENDING_NAVIGATION_GRACE)
        {
            return navigation_in_progress_reply();
        }
        let params = step_params_for_target(step, &self.target, self.page_guard.as_ref());
        self.dispatch_bridge(&step.method, params)
    }

    fn observe(&mut self, tab_id: &str, limits: &Limits) -> Result<Observation, String> {
        if tab_id != self.target.tab_id {
            return Err(format!(
                "观察请求的标签 {tab_id} 不属于本任务的专属标签 {}",
                self.target.tab_id
            ));
        }
        // Never snapshot the previous document while the requested navigation
        // is still committing. The bounded error is transient so the operator
        // retries with its bounded budget and fails closed if the page never
        // commits.
        if !self
            .browser
            .wait_for_pending_navigation(tab_id, PENDING_NAVIGATION_GRACE)
        {
            return Err(
                "navigation in progress: the requested page has not committed a new document yet"
                    .to_string(),
            );
        }
        let params = json!({
            "limit": limits.max_refs.min(40),
            "tabId": tab_id,
        });
        let reply = self.dispatch_bridge("snapshot", params);
        if reply.get("ok").and_then(Value::as_bool) != Some(true) {
            let error = reply
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("页面观察失败")
                .to_string();
            return Err(error);
        }
        let observation = Observation::from_reply(&reply, limits);
        self.page_guard = observation.page_guard();
        Ok(observation)
    }

    fn cleanup(&mut self, tab_id: &str, keep_open: bool) {
        if should_close_tab(&self.target.tab_id, tab_id, keep_open) {
            let _ = self.browser.close_tab(&self.app, tab_id);
        }
    }

    fn wait_between_login_polls(&mut self) {
        std::thread::sleep(Duration::from_millis(
            super::operator::LOGIN_SETTLE_POLL_DELAY_MS,
        ));
    }

    fn wait_for_navigation_commit(&mut self, method: &str) -> bool {
        let tab_id = self.target.tab_id.clone();
        if method == "navigate" {
            return self
                .browser
                .wait_for_pending_navigation(&tab_id, NAVIGATION_COMMIT_WAIT);
        }
        if matches!(method, "click" | "fill" | "press") {
            let deadline = Instant::now() + ACTION_NAVIGATION_START_WAIT;
            loop {
                if self.browser.navigation_is_pending(&tab_id) {
                    return self
                        .browser
                        .wait_for_pending_navigation(&tab_id, NAVIGATION_COMMIT_WAIT);
                }
                if Instant::now() >= deadline {
                    return true;
                }
                std::thread::sleep(PANEL_ATTACH_POLL);
            }
        }
        true
    }

    fn set_persistent_pointer(&mut self, enabled: bool) {
        // Host-only runtime command pinned to the owned target: it never goes
        // through the bridge allow-list, the operator protocol or the active
        // tab. Errors (page reloading, target lost) are dropped and retried on
        // the next observation; the reply is never logged or surfaced.
        let _ = self.browser.call_on_target_with_timeout(
            &self.target,
            "pointerMode",
            &json!({ "enabled": enabled }),
            POINTER_MODE_TIMEOUT,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn step(method: &str, tab_id: &str, params: Value) -> Step {
        Step {
            method: method.to_string(),
            params,
            tab_id: tab_id.to_string(),
        }
    }

    #[test]
    fn created_tab_identity_requires_a_new_active_isolated_tab() {
        let before = json!({
            "tabs": [{ "id": "t1", "profile": "shared", "active": true }],
            "activeId": "t1"
        });
        let valid = json!({
            "tabs": [
                { "id": "t1", "profile": "shared", "active": false },
                { "id": "t2", "profile": "isolated", "active": true }
            ],
            "activeId": "t2"
        });
        assert_eq!(select_created_tab(&before, &valid, "isolated"), Ok("t2".to_string()));

        // activeId pointing at the pre-existing tab is not proof of ownership.
        let active_is_old = json!({
            "tabs": [
                { "id": "t1", "profile": "shared", "active": true },
                { "id": "t2", "profile": "isolated", "active": false }
            ],
            "activeId": "t1"
        });
        assert!(select_created_tab(&before, &active_is_old, "isolated").is_err());

        // A new shared-profile tab must never be adopted as the isolated target.
        let wrong_profile = json!({
            "tabs": [
                { "id": "t1", "profile": "shared", "active": false },
                { "id": "t2", "profile": "shared", "active": true }
            ],
            "activeId": "t2"
        });
        assert!(select_created_tab(&before, &wrong_profile, "isolated").is_err());

        // No new tab, or more than one new tab, is ambiguous.
        assert!(select_created_tab(&before, &before, "isolated").is_err());
        let two_new = json!({
            "tabs": [
                { "id": "t1", "profile": "shared", "active": false },
                { "id": "t2", "profile": "isolated", "active": true },
                { "id": "t3", "profile": "isolated", "active": false }
            ],
            "activeId": "t2"
        });
        assert!(select_created_tab(&before, &two_new, "isolated").is_err());
        assert!(select_created_tab(&json!({}), &valid, "isolated").is_err());
    }

    #[test]
    fn tab_gate_fails_closed_on_foreign_shared_closed_or_switched_tabs() {
        let owned = json!({
            "tabs": [{ "id": "t2", "profile": "isolated", "active": true }],
            "activeId": "t2"
        });
        assert_eq!(tab_gate(&owned, "t2", "t2"), Ok(()));
        assert!(matches!(tab_gate(&owned, "t2", "t1"), Err(TabState::Lost(_))));
        assert!(matches!(
            tab_gate(&json!({ "tabs": [], "activeId": null }), "t2", "t2"),
            Err(TabState::Lost(_))
        ));
        let shared = json!({
            "tabs": [{ "id": "t2", "profile": "shared", "active": true }],
            "activeId": "t2"
        });
        assert!(matches!(tab_gate(&shared, "t2", "t2"), Err(TabState::Lost(_))));
        let switched = json!({
            "tabs": [
                { "id": "t2", "profile": "isolated", "active": false },
                { "id": "t9", "profile": "shared", "active": true }
            ],
            "activeId": "t9"
        });
        assert!(matches!(tab_gate(&switched, "t2", "t2"), Err(TabState::Lost(_))));
        assert!(matches!(tab_gate(&json!({}), "t2", "t2"), Err(TabState::Lost(_))));
    }

    #[test]
    fn visibility_read_failures_pause_instead_of_assuming_visible() {
        assert_eq!(visibility_block(&Ok(true), &Ok(false)), None);
        assert!(visibility_block(&Ok(false), &Ok(false)).is_some());
        assert!(visibility_block(&Ok(true), &Ok(true)).is_some());
        let visible_error = visibility_block(&Err("no window".into()), &Ok(false)).unwrap();
        assert!(visible_error.contains("no window"), "{visible_error}");
        let minimized_error = visibility_block(&Ok(true), &Err("no state".into())).unwrap();
        assert!(minimized_error.contains("no state"), "{minimized_error}");
    }

    #[test]
    fn preflight_rejects_foreign_targets_forbidden_params_and_unknown_methods() {
        assert!(preflight_step(
            "t2",
            &step("snapshot", "t2", json!({ "limit": 5 }))
        )
        .is_ok());
        assert!(preflight_step(
            "t2",
            &step("click", "t1", json!({ "ref": "@1" }))
        )
        .is_err());
        assert!(preflight_step(
            "t2",
            &step("click", "t2", json!({ "ref": "@1", "confirm": true }))
        )
        .is_err());
        assert!(preflight_step(
            "t2",
            &step("evaluate", "t2", json!({ "script": "1" }))
        )
        .is_err());
    }

    #[test]
    fn previous_owned_tab_ignores_empty_ids_without_active_tab_fallback() {
        assert_eq!(previous_owned_tab(None), None);
        assert_eq!(previous_owned_tab(Some("   ")), None);
        assert_eq!(previous_owned_tab(Some("t2")), Some("t2"));
        assert_eq!(previous_owned_tab(Some("  t7 ")), Some("t7"));
    }

    #[test]
    fn cleanup_only_closes_the_owned_tab() {
        assert!(should_close_tab("t2", "t2", false));
        assert!(!should_close_tab("t2", "t2", true));
        assert!(!should_close_tab("t2", "t1", false));
    }

    #[test]
    fn pointer_mode_sync_is_bounded_below_the_ordinary_command_timeout() {
        // The best-effort pointer sync must never add a full command timeout to
        // an observation, a handoff or cleanup.
        assert!(POINTER_MODE_TIMEOUT > Duration::from_millis(100));
        assert!(POINTER_MODE_TIMEOUT < crate::browser::COMMAND_TIMEOUT);
    }

    #[test]
    fn navigation_wait_bounds_are_finite_and_pending_refusal_is_a_retryable_tool_error() {
        assert!(PENDING_NAVIGATION_GRACE >= Duration::from_millis(500));
        assert!(PENDING_NAVIGATION_GRACE <= NAVIGATION_COMMIT_WAIT);
        assert!(NAVIGATION_COMMIT_WAIT <= Duration::from_secs(20));
        assert!(ACTION_NAVIGATION_START_WAIT >= Duration::from_millis(100));
        assert!(ACTION_NAVIGATION_START_WAIT <= Duration::from_millis(500));
        let reply = navigation_in_progress_reply();
        assert_eq!(reply["ok"], json!(false));
        assert_eq!(reply["code"], json!("navigation_in_progress"));
        assert_eq!(reply["disposition"]["delivered"], json!("not_delivered"));
        assert_eq!(reply["disposition"]["retry"], json!("safe"));
        let class = super::super::operator::classify_bridge_failure(&reply);
        assert!(
            matches!(
                class,
                super::super::operator::FailureClass::ToolError { ref code, .. }
                    if code == "navigation_in_progress"
            ),
            "{class:?}"
        );
    }

    #[test]
    fn panel_attach_wait_is_bounded_and_returns_early_when_open() {
        assert!(wait_for_attached_view(
            Instant::now() + PANEL_ATTACH_WAIT,
            || true
        ));
        let mut polls = 0;
        assert!(wait_for_attached_view(
            Instant::now() + PANEL_ATTACH_WAIT,
            || {
                polls += 1;
                polls >= 3
            }
        ));
        assert_eq!(polls, 3);
        let started = Instant::now();
        assert!(!wait_for_attached_view(
            Instant::now() + Duration::from_millis(30),
            || false
        ));
        assert!(started.elapsed() >= Duration::from_millis(25));
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn dedicated_blank_page_is_a_host_file_document_with_a_file_url() {
        let root = std::env::temp_dir().join(format!(
            "anvil-browser-host-blank-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        let data = root.join("data");
        let url = dedicated_blank_page_url(&data).expect("blank page url");
        assert!(url.starts_with("file://"), "{url}");
        assert!(url.ends_with("dedicated-blank.html"), "{url}");
        let path = data
            .join("superbot")
            .join("browser")
            .join("dedicated-blank.html");
        let text = std::fs::read_to_string(&path).expect("blank page file");
        assert_eq!(text, DEDICATED_BLANK_PAGE_HTML);
        assert!(text.contains("<title>Anvil Browser</title>"));
        // Rewriting the stable file is allowed (next dedicated task).
        assert_eq!(dedicated_blank_page_url(&data).expect("rewrite"), url);
        // An empty data dir fails closed instead of writing to a relative path.
        assert!(dedicated_blank_page_url(Path::new("")).is_err());
        // A planted symlinked leaf is refused, never followed.
        #[cfg(unix)]
        {
            std::fs::remove_file(&path).expect("remove blank");
            let target = root.join("outside.html");
            std::fs::write(&target, "outside").expect("outside");
            std::os::unix::fs::symlink(&target, &path).expect("symlink");
            assert!(dedicated_blank_page_url(&data).is_err());
            assert_eq!(std::fs::read_to_string(&target).expect("outside"), "outside");
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
