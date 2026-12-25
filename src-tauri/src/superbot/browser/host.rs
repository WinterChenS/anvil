//! 浏览器子代理的宿主适配：专属标签创建/校验、可见性、bridge 执行与清理。
//!
//! 所有网页动作都经 `crate::bridge::dispatch` 走既有 URL 策略、风险确认、
//! 审计与截图链路，不新增 HTTP 入口，也不绕开旧校验。子代理每一步都要求
//! 精确的专属 tabId，并在执行前后检查该标签仍是前台活动标签、面板可见。

use std::sync::Arc;

use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager};

use crate::browser::{Browser, BrowserHandle, BrowserProfile, SHOW_EVENT};
use crate::superbot::browser::observation::Observation;
use crate::superbot::browser::plan::{self, Step};

use super::Limits;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TabState {
    Ready,
    /// 面板/窗口不可见：暂停网页动作（不是用户主动接管）。
    Hidden(String),
    /// 标签关闭或被用户/其他任务切换：后续计划立即失效，交还用户。
    Lost(String),
}

/// 创建标签前的快照与新快照对比，只接受“本次新建且当前活跃的隔离标签”。
///
/// `tabs_payload()` 在建表临界区之后返回整个标签列表，单看 `activeId`
/// 可能指到已有标签或并发打开的其他标签；归属必须由集合差证明。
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
pub(super) fn tab_gate(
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
pub(super) fn visibility_block(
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

/// 单步执行前再次校验目标归属与参数权限，越界则拒绝调用 bridge。
pub(super) fn preflight_step(owned_tab_id: &str, step: &Step) -> Result<(), String> {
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

/// 清理时只能关闭本任务拥有的标签。
pub(super) fn should_close_tab(owned_tab_id: &str, tab_id: &str, keep_open: bool) -> bool {
    !keep_open && owned_tab_id == tab_id
}

pub(super) trait Host {
    /// The exact tab this task owns. Every check/observe/execute is pinned to it.
    fn tab_id(&self) -> &str;
    fn check(&mut self, tab_id: &str) -> TabState;
    fn execute(&mut self, step: &Step) -> Value;
    fn observe(&mut self, tab_id: &str, limits: &Limits) -> Result<Observation, String>;
    fn cleanup(&mut self, tab_id: &str, keep_open: bool);
}

pub(super) struct AppHost {
    app: AppHandle,
    browser: Arc<Browser>,
    tab_id: String,
}

impl AppHost {
    /// 为一项浏览器任务打开专属隔离标签并请求右侧面板展示。
    pub(super) fn prepare(app: &AppHandle) -> Result<Self, String> {
        let browser = app
            .try_state::<BrowserHandle>()
            .map(|handle| handle.get())
            .ok_or_else(|| "浏览器运行时尚未就绪".to_string())?;
        let before = browser.tabs_payload();
        let payload = browser.new_tab_with_profile(
            app,
            Some("about:blank".to_string()),
            true,
            BrowserProfile::Isolated,
        )?;
        let tab_id = select_created_tab(&before, &payload, BrowserProfile::Isolated.as_str())?;
        let _ = app.emit(
            SHOW_EVENT,
            json!({ "url": "about:blank", "tabId": tab_id, "profile": "isolated" }),
        );
        Ok(Self {
            app: app.clone(),
            browser,
            tab_id,
        })
    }

    pub(super) fn tab_id(&self) -> &str {
        &self.tab_id
    }

    fn dispatch_bridge(&self, method: &str, params: Value) -> Value {
        let body = json!({ "method": method, "params": params }).to_string();
        let raw = crate::bridge::dispatch(&self.app, &self.browser, &body);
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
        &self.tab_id
    }

    fn check(&mut self, tab_id: &str) -> TabState {
        let payload = self.browser.tabs_payload();
        if let Err(state) = tab_gate(&payload, &self.tab_id, tab_id) {
            return state;
        }
        if !self.browser.is_open() {
            return TabState::Hidden("浏览器面板未打开或页面不可见".to_string());
        }
        let Some(window) = self.app.get_window("main") else {
            return TabState::Hidden("主窗口不可用".to_string());
        };
        let visible = window.is_visible().map_err(|error| error.to_string());
        let minimized = window.is_minimized().map_err(|error| error.to_string());
        if let Some(reason) = visibility_block(&visible, &minimized) {
            return TabState::Hidden(reason);
        }
        TabState::Ready
    }

    fn execute(&mut self, step: &Step) -> Value {
        if let Err(error) = preflight_step(&self.tab_id, step) {
            return json!({ "ok": false, "code": "host_error", "error": error });
        }
        let mut params = step.params.clone();
        if let Some(object) = params.as_object_mut() {
            object.insert("tabId".to_string(), json!(step.tab_id));
        } else {
            params = json!({ "tabId": step.tab_id });
        }
        self.dispatch_bridge(&step.method, params)
    }

    fn observe(&mut self, tab_id: &str, limits: &Limits) -> Result<Observation, String> {
        if tab_id != self.tab_id {
            return Err(format!(
                "观察请求的标签 {tab_id} 不属于本任务的专属标签 {}",
                self.tab_id
            ));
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
        Ok(Observation::from_reply(&reply, limits))
    }

    fn cleanup(&mut self, tab_id: &str, keep_open: bool) {
        if should_close_tab(&self.tab_id, tab_id, keep_open) {
            let _ = self.browser.close_tab(&self.app, tab_id);
        }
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
    fn cleanup_only_closes_the_owned_tab() {
        assert!(should_close_tab("t2", "t2", false));
        assert!(!should_close_tab("t2", "t2", true));
        assert!(!should_close_tab("t2", "t1", false));
    }
}
