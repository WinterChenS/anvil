//! The loopback bridge the runtime's browser tools talk to.
//!
//! Two kinds of caller use it:
//!
//! * the page in the right pane, posting the answer to a command it ran;
//! * a runtime's browser tool, asking for the page to be driven.
//!
//! It listens on `127.0.0.1` on a port the OS picks, never on a routable
//! address, and it speaks just enough HTTP for JSON in and JSON out. The port
//! is written into the pi extension this build installs, so the two find each
//! other without configuration.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;

use serde_json::{Value, json};
use tauri::{AppHandle, Emitter};

use crate::browser::{Browser, BrowserError, BrowserTarget, CallReply};

/// One request, parsed far enough to route it.
struct Request {
    method: String,
    path: String,
    body: String,
}

pub fn start(app: AppHandle, browser: Arc<Browser>) -> Result<u16, String> {
    let listener =
        TcpListener::bind(("127.0.0.1", 0)).map_err(|error| format!("bridge: {error}"))?;
    let port = listener
        .local_addr()
        .map_err(|error| format!("bridge: {error}"))?
        .port();
    browser.set_port(port);
    write_render(&port)?;
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let app = app.clone();
            let browser = browser.clone();
            std::thread::spawn(move || {
                let _ = handle(stream, &app, &browser);
            });
        }
    });
    Ok(port)
}

fn handle(mut stream: TcpStream, app: &AppHandle, browser: &Arc<Browser>) -> std::io::Result<()> {
    stream.set_read_timeout(Some(std::time::Duration::from_secs(20)))?;
    let Some(request) = read_request(&mut stream)? else {
        return Ok(());
    };
    if request.method == "OPTIONS" {
        return respond(&mut stream, 204, "");
    }
    let body = match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/health") => json!({
            "ok": true,
            "open": browser.is_open(),
            "port": browser.port(),
            // How many times the native view has really been placed: the pane
            // flickering is this number climbing.
            "placements": browser.placements(),
        })
        .to_string(),
        ("POST", "/result") => {
            settle_body(browser, &request.body);
            json!({ "ok": true }).to_string()
        }
        ("POST", "/rpc") => dispatch(app, browser, &request.body),
        // Schedules are the app's data, not the page's: the same route an agent
        // reaches through `anvil-schedule.mjs` creates a row the tab renders.
        ("GET", "/schedule") => crate::schedules::list_from_bridge(app).to_string(),
        ("POST", "/schedule") => match serde_json::from_str::<Value>(&request.body) {
            Ok(value) => crate::schedules::create_from_bridge(app, value).to_string(),
            Err(error) => json!({ "ok": false, "error": format!("bad json: {error}") }).to_string(),
        },
        ("POST", "/schedule/update") => match serde_json::from_str::<Value>(&request.body) {
            Ok(value) => crate::schedules::update_from_bridge(app, value).to_string(),
            Err(error) => json!({ "ok": false, "error": format!("bad json: {error}") }).to_string(),
        },
        ("POST", "/schedule/toggle") => bridge_mutation(app, "toggle", &request.body),
        ("POST", "/schedule/remove") => bridge_mutation(app, "remove", &request.body),
        // Connectors: what the agent may call, and the call itself. The host
        // owns the credentials, so the tool never leaves this process except as
        // an HTTPS/IMAP/SMTP request the connector makes.
        // Memory: what the user let the agent remember. Same rows the 设置 →
        // 记忆 page shows, so "记住这个" and "忘掉那条" are auditable afterwards.
        ("GET", "/memory") => crate::memory::list_for_agent(app).to_string(),
        ("POST", "/memory") => crate::memory::add_from_agent(app, &request.body).to_string(),
        ("POST", "/memory/forget") => crate::memory::forget_from_agent(app, &request.body).to_string(),
        ("GET", "/connectors") => crate::connectors::list_for_agent(app).to_string(),
        ("POST", "/connector/call") => connector_call(app, &request.body).to_string(),
        // IM channels: what an agent can push to, and the push itself. The
        // same rows the 渠道 page shows, with no credentials in the reply.
        ("GET", "/channels") => crate::channels::push::list_for_agent(app).to_string(),
        ("POST", "/channel/send") => {
            crate::channels::push::send_from_bridge(app, &request.body).to_string()
        }
        // Application actions: one whitelisted dispatcher shared with the
        // Superbot tool loop. Read and write are separate routes so a caller's
        // intent is explicit; secrets never leave the host.
        ("POST", "/app/read") => {
            app_action_bridge(app, &request.body, crate::app_actions::AppActionMode::Read).to_string()
        }
        ("POST", "/app/write") => {
            app_action_bridge(app, &request.body, crate::app_actions::AppActionMode::Write).to_string()
        }
        _ => {
            return respond(
                &mut stream,
                404,
                &json!({ "ok": false, "error": "no route" }).to_string(),
            );
        }
    };
    respond(&mut stream, 200, &body)
}

/// `POST /connector/call` — `{ connector, tool, params }`.
fn connector_call(app: &AppHandle, body: &str) -> Value {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return json!({ "ok": false, "error": "bad json" });
    };
    let connector = value
        .get("connector")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let tool = value
        .get("tool")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if connector.is_empty() || tool.is_empty() {
        return json!({ "ok": false, "error": "connector and tool are required" });
    }
    let params = value.get("params").cloned().unwrap_or(json!({}));
    crate::connectors::call_tool(app, &connector, &tool, &params)
}

/// Parse and bound one `POST /app/read` or `/app/write` body.
fn parse_app_action_request(body: &str) -> Result<(String, Value), (String, &'static str)> {
    if body.len() > crate::app_actions::MAX_REQUEST_BODY_BYTES {
        return Err(("request body is too large".into(), "payload_too_large"));
    }
    let value: Value = serde_json::from_str(body)
        .map_err(|error| (format!("bad json: {error}"), "bad_json"))?;
    let object = value
        .as_object()
        .ok_or_else(|| ("body must be a JSON object".to_string(), "bad_json"))?;
    let action = object
        .get("action")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ("action is required and must be a string".to_string(), "invalid_request"))?;
    if action.len() > 64 || action.chars().any(char::is_control) {
        return Err(("action is invalid".into(), "invalid_request"));
    }
    // Only OpenAPI import and connector.save carry larger payloads; every other
    // action keeps the original 32 KiB bridge envelope.
    if !matches!(action, "connector.import_openapi" | "connector.save")
        && body.len() > crate::app_actions::MAX_PARAMS_BYTES + 1024
    {
        return Err(("request body is too large".into(), "payload_too_large"));
    }
    let params = match object.get("params") {
        None | Some(Value::Null) => json!({}),
        Some(Value::Object(map)) => Value::Object(map.clone()),
        Some(_) => return Err(("params must be a JSON object".into(), "invalid_request")),
    };
    Ok((action.to_string(), params))
}

/// `POST /app/read` and `POST /app/write`.
fn app_action_bridge(
    app: &AppHandle,
    body: &str,
    mode: crate::app_actions::AppActionMode,
) -> Value {
    match parse_app_action_request(body) {
        Ok((action, params)) => crate::app_actions::dispatch(app, &action, &params, mode),
        Err((error, code)) => json!({ "ok": false, "error": error, "code": code }),
    }
}

/// `POST /schedule/toggle` and `/schedule/remove`.
fn bridge_mutation(app: &AppHandle, action: &str, body: &str) -> String {
    match serde_json::from_str::<Value>(body) {
        Ok(value) => crate::schedules::mutate_from_bridge(app, action, value).to_string(),
        Err(error) => json!({ "ok": false, "error": format!("bad json: {error}") }).to_string(),
    }
}

/// The page reporting the answer to a command it ran.
///
/// The same shape arrives over the app's IPC (`browser_page_reply`), so the
/// parse lives on `Browser` and both channels use it.
fn settle_body(browser: &Arc<Browser>, body: &str) {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return;
    };
    browser.settle_value(&value);
}

fn error_response(code: &str, message: impl Into<String>) -> String {
    json!({
        "ok": false,
        "error": message.into(),
        "code": code,
        "disposition": { "delivered": "not_delivered", "retry": "safe" },
    })
    .to_string()
}

fn host(error: String) -> BrowserError {
    BrowserError::new("host_error", error)
}

fn outcome_json(result: Result<CallReply, BrowserError>) -> String {
    match result {
        Ok(reply) => {
            let mut value = json!({ "ok": true, "value": reply.value });
            if let Some(post_state) = reply.post_state {
                value["post_state"] = post_state;
            }
            value.to_string()
        }
        Err(error) => {
            let mut value = json!({
                "ok": false,
                "error": error.message,
                "code": error.code,
                "disposition": {
                    "delivered": error.delivered,
                    "retry": error.retry,
                },
            });
            if let Some(post_state) = error.post_state {
                value["post_state"] = post_state;
            }
            value.to_string()
        }
    }
}

/// Methods a dedicated bound browser target may invoke through the bridge.
/// Tab management, host policy/audit/handoff, screenshots, paste/upload/
/// download, storage/cookies and dialogs are rejected so the bound path can
/// never fall back to active_tab. History actions (`back`/`forward`/`reload`)
/// run through the bound page runtime's `act` verb only, never the ordinary
/// active-tab script path. The superbot planner's own allow-list is narrower.
const BOUND_METHODS: &[&str] = &[
    "snapshot",
    "text",
    "title",
    "url",
    "html",
    "metrics",
    "waitFor",
    "waitForFunction",
    "evaluate",
    "boundingBox",
    "navigate",
    "click",
    "fill",
    "press",
    "scroll",
    "hover",
    "dblclick",
    "back",
    "forward",
    "reload",
];

/// A runtime's tool call (ordinary path: existing semantics, active-tab target).
///
/// SUPERBOT-WEB: raised from private to `pub(crate)` so the dedicated browser
/// sub-agent can reuse the same URL policy, risk confirmation, audit and
/// screenshot chain. No new HTTP entry is exposed.
pub(crate) fn dispatch(app: &AppHandle, browser: &Arc<Browser>, body: &str) -> String {
    dispatch_with_target(app, browser, body, None)
}

/// Dedicated path: identical JSON, risk confirmation, URL policy and audit
/// chain, but every target-dependent check, page call and error post_state is
/// pinned to `target` and never falls back to active_tab.
pub(crate) fn dispatch_for_target(
    app: &AppHandle,
    browser: &Arc<Browser>,
    body: &str,
    target: &BrowserTarget,
) -> String {
    dispatch_with_target(app, browser, body, Some(target))
}

/// Only the dedicated path may carry the host-injected `__guard` parameter.
/// Ordinary bridge requests keep their old protocol: an accidental/external
/// `__guard` key is stripped before preflight/execute/audit.
pub(crate) fn normalize_dispatch_params(
    mut params: Value,
    target: Option<&BrowserTarget>,
) -> Value {
    if target.is_none()
        && let Some(object) = params.as_object_mut()
    {
        object.remove("__guard");
    }
    params
}

fn dispatch_with_target(
    app: &AppHandle,
    browser: &Arc<Browser>,
    body: &str,
    target: Option<&BrowserTarget>,
) -> String {
    let parsed: Value = match serde_json::from_str(body) {
        Ok(value) => value,
        Err(error) => return error_response("bad_json", format!("bad json: {error}")),
    };
    let method = parsed
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let params = normalize_dispatch_params(
        parsed.get("params").cloned().unwrap_or(Value::Null),
        target,
    );

    let preflight = preflight_dispatch(browser, &method, &params, target).map_err(|mut error| {
        if error.post_state.is_none() {
            error.post_state = match target {
                Some(target) => browser.target_post_state(target),
                None => browser.current_post_state(),
            };
        }
        error
    });

    let mut before_screenshot: Option<String> = None;
    let mut after_screenshot: Option<String> = None;
    let mut audit_errors: Vec<String> = Vec::new();
    let mut result: Result<CallReply, BrowserError> = match preflight {
        Err(error) => Err(error),
        Ok(()) => {
            let shots =
                crate::browser::Browser::audit_shot_request(&params).unwrap_or((None, None));
            if target.is_none() && let Some(choice) = &shots.0 {
                match browser.take_audit_screenshot(&method, "before", choice) {
                    Ok(path) => before_screenshot = Some(path),
                    Err(error) => audit_errors.push(format!(
                        "before screenshot failed: {}: {}",
                        error.code, error.message
                    )),
                }
            }
            let outcome = execute_dispatch(app, browser, &method, &params, target);
            if target.is_none() && let Some(choice) = &shots.1 {
                match browser.take_audit_screenshot(&method, "after", choice) {
                    Ok(path) => after_screenshot = Some(path),
                    Err(error) => audit_errors.push(format!(
                        "after screenshot failed: {}: {}",
                        error.code, error.message
                    )),
                }
            }
            outcome
        }
    };
    attach_audit_meta(
        browser,
        &mut result,
        before_screenshot.as_deref(),
        after_screenshot.as_deref(),
        &audit_errors,
        target,
    );
    browser.record_audit(
        &method,
        &params,
        &result,
        before_screenshot.as_deref(),
        after_screenshot.as_deref(),
        &audit_errors,
    );
    outcome_json(result)
}

/// Preflight shared by ordinary and dedicated bridge dispatch. Keeps the
/// existing input-mode, audit, confirmation, URL policy and trusted-input
/// checks; a bound request additionally validates its target binding (pinned
/// post_state) and rejects methods/tab selectors that would leave the target.
pub(crate) fn preflight_dispatch(
    browser: &Browser,
    method: &str,
    params: &Value,
    target: Option<&BrowserTarget>,
) -> Result<(), BrowserError> {
    let checked: Result<(), BrowserError> = (|| {
        if let Some(target) = target {
            browser.check_target_binding(target)?;
            if !BOUND_METHODS.contains(&method) {
                return Err(browser.scope_bound_error(
                    target,
                    "param_error",
                    format!("method `{method}` is not allowed on a bound browser target"),
                ));
            }
            if let Some(raw) = params
                .get("tabId")
                .or_else(|| params.get("tab"))
                .and_then(Value::as_str)
                && raw != target.tab_id
            {
                return Err(browser.scope_bound_error(
                    target,
                    "param_error",
                    format!(
                        "bound request tabId {raw} does not match the owned target {}",
                        target.tab_id
                    ),
                ));
            }
            if method == "navigate" {
                if params.get("newTab").and_then(Value::as_bool) == Some(true) {
                    return Err(browser.scope_bound_error(
                        target,
                        "param_error",
                        "navigate on a bound target cannot open a new tab",
                    ));
                }
                if crate::browser::explicit_profile(params)?.is_some() {
                    return Err(browser.scope_bound_error(
                        target,
                        "param_error",
                        "navigate on a bound target cannot change the browser profile",
                    ));
                }
            }
        }
        let input_mode = crate::browser::requested_input_mode(params)?;
        crate::browser::Browser::audit_shot_request(params)?;
        if let Some(confirm) = params.get("confirm")
            && !confirm.is_null()
            && !confirm.is_boolean()
        {
            return Err(BrowserError::new("param_error", "confirm must be a boolean"));
        }
        browser.check_confirmation_with(method, params, None)?;
        if matches!(method, "open" | "navigate") {
            let url = params
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("about:blank");
            let parsed_url = crate::browser::parse_url(url)
                .map_err(|error| BrowserError::new("invalid_url", error))?;
            browser.check_url_policy_with(&parsed_url, None)?;
        }
        if input_mode == crate::browser::InputMode::Trusted {
            if target.is_some() {
                return Err(BrowserError::new(
                    "trusted_input_unavailable",
                    "trusted desktop input is not available on a bound browser target; use inputMode:\"synthetic\" or call handOff",
                ));
            }
            if !crate::browser::supports_trusted_input(method) {
                return Err(BrowserError::new(
                    "trusted_input_unavailable",
                    format!(
                        "trusted input is not supported for `{method}`; use inputMode:\"synthetic\" or call handOff"
                    ),
                ));
            }
        }
        if let Some(target) = target {
            let shots = crate::browser::Browser::audit_shot_request(params)?;
            if shots.0.is_some() || shots.1.is_some() {
                return Err(browser.scope_bound_error(
                    target,
                    "param_error",
                    "audit screenshots are not available on a bound browser target",
                ));
            }
        }
        Ok(())
    })();
    checked.map_err(|mut error| {
        if error.post_state.is_none() {
            error.post_state = match target {
                Some(target) => browser.target_post_state(target),
                None => browser.current_post_state(),
            };
        }
        error
    })
}

fn attach_audit_meta(
    browser: &Arc<Browser>,
    result: &mut Result<CallReply, BrowserError>,
    before: Option<&str>,
    after: Option<&str>,
    errors: &[String],
    target: Option<&BrowserTarget>,
) {
    if before.is_none() && after.is_none() && errors.is_empty() {
        return;
    }
    let ensure_state = |post_state: Option<Value>| -> Value {
        let mut state = post_state
            .or_else(|| match target {
                Some(target) => browser.target_post_state(target),
                None => browser.current_post_state(),
            })
            .unwrap_or_else(|| json!({}));
        if !state.is_object() {
            state = json!({});
        }
        state
    };
    let apply = |state: &mut Value| {
        if let Some(object) = state.as_object_mut() {
            if let Some(path) = before {
                object.insert("beforeScreenshot".to_string(), json!(path));
            }
            if let Some(path) = after {
                object.insert("afterScreenshot".to_string(), json!(path));
            }
            if !errors.is_empty() {
                object.insert("auditError".to_string(), json!(errors.join("; ")));
            }
        }
    };
    match result {
        Ok(reply) => {
            let mut state = ensure_state(reply.post_state.clone());
            apply(&mut state);
            reply.post_state = Some(state);
        }
        Err(error) => {
            let mut state = ensure_state(error.post_state.clone());
            apply(&mut state);
            error.post_state = Some(state);
        }
    }
}

fn dispatch_open_url(
    app: &AppHandle,
    browser: &Arc<Browser>,
    params: &Value,
) -> Result<CallReply, BrowserError> {
    let url = params
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or("about:blank");
    let target = match crate::browser::parse_url(url) {
        Ok(parsed) => parsed.to_string(),
        Err(error) => {
            return Err(BrowserError::new("invalid_url", error)
                .with_post_state(browser.current_post_state()));
        }
    };
    let new_tab = params
        .get("newTab")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let tab_id = params
        .get("tabId")
        .or_else(|| params.get("tab"))
        .and_then(Value::as_str);
    let explicit = crate::browser::explicit_profile(params)?;
    if new_tab {
        let profile = crate::browser::parse_profile(params)?;
        return browser
            .open_new_tab_with_profile(app, Some(target.clone()), profile)
            .map(|_| {
                show_active(app, browser);
                CallReply::value(json!({
                    "url": target,
                    "tabId": browser.active_tab_id(),
                    "profile": profile.as_str(),
                }))
            })
            .map_err(host);
    }
    if let Some(profile) = explicit {
        let target_id = tab_id
            .map(str::to_string)
            .or_else(|| browser.active_tab_id());
        let matching = target_id
            .as_deref()
            .and_then(|id| browser.tab_profile(id))
            == Some(profile);
        if !matching {
            return browser
                .open_new_tab_with_profile(app, Some(target.clone()), profile)
                .map(|_| {
                    show_active(app, browser);
                    CallReply::value(json!({
                        "url": target,
                        "tabId": browser.active_tab_id(),
                        "profile": profile.as_str(),
                    }))
                })
                .map_err(host);
        }
    }
    if let Some(id) = tab_id {
        browser
            .navigate_tab(app, Some(id), &target)
            .map(|()| {
                show_pane(app, &target, Some(id));
                CallReply::value(json!({ "url": target, "tabId": id }))
            })
            .map_err(host)
    } else if browser.is_open() {
        // Fire-and-forget: the page draws the caption and then leaves, so
        // waiting for an answer would wait for a document that no longer
        // exists.
        let params = serde_json::to_string(&json!({ "url": target }))
            .unwrap_or_else(|_| "{}".to_string());
        let literal = serde_json::to_string(&target)
            .unwrap_or_else(|_| "\"about:blank\"".to_string());
        let script = format!(
            "window.__anvilBrowser ? window.__anvilBrowser.run(0, 'navigate', {params}) : (location.href = {literal})"
        );
        browser
            .run_script(&script)
            .map(|()| {
                show_pane(app, &target, browser.active_tab_id().as_deref());
                CallReply::value(json!({ "url": target }))
            })
            .map_err(host)
    } else {
        browser
            .open(app, &target)
            .map(|()| {
                show_pane(app, &target, browser.active_tab_id().as_deref());
                CallReply::value(json!({ "url": target }))
            })
            .map_err(host)
    }
}

fn dispatch_open_url_bound(
    app: &AppHandle,
    browser: &Arc<Browser>,
    target: &BrowserTarget,
    params: &Value,
) -> Result<CallReply, BrowserError> {
    let url = params
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or("about:blank");
    let parsed = crate::browser::parse_url(url).map_err(|error| {
        BrowserError::new("invalid_url", error).with_post_state(browser.target_post_state(target))
    })?;
    if let Some(raw) = params
        .get("tabId")
        .or_else(|| params.get("tab"))
        .and_then(Value::as_str)
        && raw != target.tab_id
    {
        return Err(browser.scope_bound_error(
            target,
            "param_error",
            format!(
                "navigate tabId {raw} does not match the owned target {}",
                target.tab_id
            ),
        ));
    }
    let target_url = parsed.to_string();
    browser.navigate_bound(app, target, parsed, target_url.clone())?;
    show_pane(app, &target_url, Some(&target.tab_id));
    Ok(CallReply::new(
        json!({
            "url": target_url,
            "tabId": target.tab_id,
        }),
        browser.target_post_state(target),
    ))
}

fn execute_dispatch(
    app: &AppHandle,
    browser: &Arc<Browser>,
    method: &str,
    params: &Value,
    target: Option<&BrowserTarget>,
) -> Result<CallReply, BrowserError> {
    if let Some(target) = target {
        return match method {
            "navigate" => dispatch_open_url_bound(app, browser, target, params),
            "waitFor" => browser.wait_for_on_target(target, params),
            "waitForFunction" => browser.wait_for_function_on_target(target, params),
            "evaluate" => browser.evaluate_on_target(target, params),
            "back" | "forward" | "reload" => browser.call_on_target(
                target,
                "act",
                &json!({ "verb": method }),
            ),
            _ => {
                let input_mode = crate::browser::requested_input_mode(params)?;
                if input_mode == crate::browser::InputMode::Trusted {
                    return Err(browser.scope_bound_error(
                        target,
                        "trusted_input_unavailable",
                        "trusted desktop input is not available on a bound browser target; use inputMode:\"synthetic\" or call handOff",
                    ));
                }
                browser.call_on_target(target, method, params)
            }
        };
    }
    match method {
        "handOff" => browser.hand_off(Some(app), params),
        "setPolicy" => browser.set_policy(params),
        "policy" => browser.policy_reply(),
        "audit" => browser.audit(params),
        // Opening the pane is the app's business; navigating a pane that is
        // already open belongs to the page, because only the page can say what
        // it is about to do before it leaves.
        "open" | "navigate" => dispatch_open_url(app, browser, params),
        "tabs" => Ok(CallReply::value(browser.tabs_payload())),
        "newTab" => {
            let url = params
                .get("url")
                .and_then(Value::as_str)
                .map(str::to_string);
            let profile = crate::browser::parse_profile(params)?;
            browser
                .open_new_tab_with_profile(app, url, profile)
                .map(|state| {
                    show_active(app, browser);
                    CallReply::value(state)
                })
                .map_err(host)
        }
        "selectTab" | "switchTab" => match browser.resolve_tab_id(params) {
            Ok(id) => browser
                .select_tab(app, &id)
                .map(|state| {
                    show_active(app, browser);
                    CallReply::new(state, browser.current_post_state())
                })
                .map_err(host),
            Err(error) => Err(error),
        },
        "closeTab" => {
            match params
                .get("id")
                .or_else(|| params.get("tabId"))
                .or_else(|| params.get("tab"))
                .and_then(Value::as_str)
            {
                Some(id) => browser.close_tab(app, id).map(CallReply::value).map_err(host),
                None => Err(BrowserError::new("param_error", "closeTab requires an id")),
            }
        }
        "close" => browser
            .close()
            .map(|()| CallReply::value(json!(true)))
            .map_err(host),
        "setInputFiles" => browser.set_input_files(params),
        "dropFiles" => browser.drop_files(params),
        "setDownloadDir" => browser.set_download_dir(params),
        "downloads" => browser.downloads(params),
        "waitForDownload" => browser.wait_for_download(params),
        "download" => browser.download(params),
        "cookies" => browser.cookies(params),
        "storage" => browser.storage(params),
        "setDialogPolicy" | "dialogs" | "dialog" => browser.call(method, params),
        // The picture of the page: what the DOM cannot say — that the layout
        // broke, that a banner covers the button, that the page is blank.
        "screenshot" | "capture" => browser.screenshot(params),
        "waitFor" => browser.wait_for(params),
        "waitForFunction" => browser.wait_for_function(params),
        "evaluate" => browser.evaluate(params),
        "boundingBox" => browser.bounding_box(params),
        "paste" => browser.paste(params),
        // Fire and forget: the page that draws the caption is the page that is
        // about to go away, so waiting for an answer would wait for nothing.
        "back" | "forward" | "reload" => {
            let script = format!(
                "window.__anvilBrowser ? window.__anvilBrowser.act({verb}) : {fallback}",
                verb = serde_json::to_string(method).unwrap_or_else(|_| "\"reload\"".to_string()),
                fallback = match method {
                    "back" => "history.back()",
                    "forward" => "history.forward()",
                    _ => "location.reload()",
                }
            );
            browser
                .run_script(&script)
                .map(|()| CallReply::value(json!({ "done": method })))
                .map_err(host)
        }
        _ => {
            let input_mode = crate::browser::requested_input_mode(params)?;
            if input_mode == crate::browser::InputMode::Trusted {
                browser.trusted_input(method, params)
            } else {
                browser.call(method, params)
            }
        }
    }
}

/// A redacted copy of tool parameters suitable for an audit log. Action
/// payloads (fill/paste/evaluate bodies and obvious secret keys) are replaced
/// with a fixed marker so sensitive text never reaches logs or diagnostics.
pub fn redact_params(method: &str, params: &Value) -> Value {
    let mut cleaned = params.clone();
    if let Some(object) = cleaned.as_object_mut() {
        match method {
            "fill" => {
                if object.contains_key("value") {
                    object.insert("value".to_string(), json!("[redacted]"));
                }
            }
            "paste" => {
                if object.contains_key("text") {
                    object.insert("text".to_string(), json!("[redacted]"));
                }
            }
            "evaluate" => {
                if object.contains_key("expression") {
                    object.insert("expression".to_string(), json!("[redacted]"));
                }
                if object.contains_key("functionBody") {
                    object.insert("functionBody".to_string(), json!("[redacted]"));
                }
            }
            "cookies" | "storage" => {
                if object.contains_key("value") {
                    object.insert("value".to_string(), json!("[redacted]"));
                }
            }
            "dialog" => {
                if object.contains_key("text") {
                    object.insert("text".to_string(), json!("[redacted]"));
                }
            }
            "setDialogPolicy" => {
                if object.contains_key("promptText") {
                    object.insert("promptText".to_string(), json!("[redacted]"));
                }
            }
            "setInputFiles" | "dropFiles" => {
                // Files carry paths in params; any staged bytes arrive as
                // `data`/`base64` and are scrubbed by redact_value below.
                if let Some(files) = object.get_mut("files").and_then(Value::as_array_mut) {
                    for file in files {
                        if let Some(entry) = file.as_object_mut() {
                            for key in ["data", "base64", "content", "upload"] {
                                if entry.contains_key(key) {
                                    entry.insert(key.to_string(), json!("[redacted]"));
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    redact_value(&mut cleaned);
    cleaned
}

fn redact_value(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, child) in map.iter_mut() {
                let lower = key.to_ascii_lowercase();
                if lower.contains("password")
                    || lower.contains("passwd")
                    || lower.contains("secret")
                    || lower.contains("token")
                    || lower.contains("cookie")
                    || lower.contains("authorization")
                    || lower.contains("value")
                    || lower.contains("base64")
                    || lower.contains("credential")
                    || lower == "data"
                    || lower == "upload"
                {
                    *child = json!("[redacted]");
                } else {
                    redact_value(child);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                redact_value(item);
            }
        }
        _ => {}
    }
}

/// Bring the pane forward on `url`.
///
/// The click the user asked for has to end somewhere they can see: a runtime
/// that navigates while the pane is closed still gets its page loaded, so the
/// window is told to open the pane and show it.
fn show_pane(app: &AppHandle, url: &str, tab_id: Option<&str>) {
    let payload = match tab_id {
        Some(id) => json!({ "url": url, "tabId": id }),
        None => json!({ "url": url }),
    };
    let _ = app.emit(crate::browser::SHOW_EVENT, payload);
}

/// Bring the pane forward on whichever tab is active after a tab command.
fn show_active(app: &AppHandle, browser: &Arc<Browser>) {
    let state = browser.tabs_payload();
    let active_id = state
        .get("activeId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let url = state
        .get("tabs")
        .and_then(Value::as_array)
        .and_then(|tabs| {
            tabs.iter()
                .find(|tab| tab.get("active").and_then(Value::as_bool) == Some(true))
        })
        .and_then(|tab| tab.get("url"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if !url.is_empty() {
        show_pane(app, url, active_id.as_deref());
    }
}

fn read_request(stream: &mut TcpStream) -> std::io::Result<Option<Request>> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut header_end = None;
    while header_end.is_none() {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Ok(None);
        }
        buffer.extend_from_slice(&chunk[..read]);
        header_end = find_header_end(&buffer);
        if buffer.len() > 96 * 1024 {
            return Ok(None);
        }
    }
    let header_end = header_end.unwrap_or(0);
    let head = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let path = parts.next().unwrap_or_default().to_string();
    let mut length = 0usize;
    for line in lines {
        let lower = line.to_lowercase();
        if let Some(value) = lower.strip_prefix("content-length:") {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = buffer[header_end + 4..].to_vec();
    while body.len() < length {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    Ok(Some(Request {
        method,
        path,
        body: String::from_utf8_lossy(&body).to_string(),
    }))
}

fn find_header_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n")
}

fn respond(stream: &mut TcpStream, status: u16, body: &str) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        _ => "Not Found",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         content-type: application/json\r\n\
         content-length: {}\r\n\
         access-control-allow-origin: *\r\n\
         access-control-allow-headers: content-type\r\n\
         access-control-allow-methods: GET, POST, OPTIONS\r\n\
         connection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body.as_bytes())?;
    stream.flush()
}

/// Tell the rest of the machine where the bridge is, and leave the command the
/// runtime can call behind it.
///
/// The CLI is how an agent drives the pane: pi already has a shell, so a tool
/// that can be called from the shell needs no extension, no registration and
/// no reload — `node ~/.anvil/bin/anvil-browser.mjs text` just works.
fn write_render(port: &u16) -> Result<(), String> {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .map_err(|_| "no home directory".to_string())?;
    let root = std::path::Path::new(&home).join(".anvil");
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).map_err(|error| format!("browser bridge: {error}"))?;
    std::fs::write(root.join("browser.json"), format!("{{\"port\":{port}}}"))
        .map_err(|error| format!("browser bridge: {error}"))?;
    std::fs::write(root.join("bridge.json"), format!("{{\"port\":{port}}}"))
        .map_err(|error| format!("browser bridge: {error}"))?;
    std::fs::write(bin.join("anvil-browser.mjs"), RENDER_CLI)
        .map_err(|error| format!("browser bridge: {error}"))?;
    std::fs::write(bin.join("anvil-schedule.mjs"), SCHEDULE_CLI)
        .map_err(|error| format!("schedule bridge: {error}"))?;
    std::fs::write(bin.join("anvil-connector.mjs"), CONNECTOR_CLI)
        .map_err(|error| format!("connector bridge: {error}"))?;
    std::fs::write(bin.join("anvil-memory.mjs"), MEMORY_CLI)
        .map_err(|error| format!("memory bridge: {error}"))?;
    std::fs::write(bin.join("anvil-channel.mjs"), CHANNEL_CLI)
        .map_err(|error| format!("channel bridge: {error}"))?;
    std::fs::write(bin.join("anvil-app.mjs"), APP_CLI)
        .map_err(|error| format!("app bridge: {error}"))?;
    Ok(())
}

/// The command an agent runs. Kept deliberately small: one JSON reply, one
/// exit code, no dependencies beyond Node itself.
const RENDER_CLI: &str = r##"#!/usr/bin/env node
// Drive Anvil's browser pane through the loopback /rpc bridge.
//
// Usage: node anvil-browser.mjs <method> ['<json-params>']
// Exit codes: 0 success, 1 bridge/method failure, 2 bad arguments.
// Coordinates are CSS pixels in the page's top-level viewport (device-pixel-ratio
// is reported by `metrics`/`screenshot`; screenshots return pixel width/height
// plus cssWidth/cssHeight and dpr).
//
// Navigation / tabs (host):
//   open|navigate      {"url":"https://example.com","newTab":false,"tabId":"t1"}
//   tabs | newTab {"url"} | selectTab|switchTab {"id"|"tabId"|"tab"|"title"|"url"|"index"} | closeTab {"id"} | close
//   back | forward | reload
// Page reading:
//   text | title | url | html {"selector"?} | metrics
//   snapshot           {"limit":80,"includeBounds":true}  -> refs "@1".. for actions
//   boundingBox        {"ref"|"selector"|"text"}           -> CSS bbox {x,y,w,h}
//   evaluate           {"expression"|"functionBody","args"?,"awaitPromise"?,"readOnly"?,"timeoutMs"?}
// Waiting (host polls; timeout error code "timeout"):
//   waitFor            {"selector"?,"text"?,"url"?,"condition"?,"state":"visible|hidden|attached|detached","timeoutMs":10000,"intervalMs":100}
//   waitForFunction    {"expression"|"functionBody","args"?,"timeoutMs":10000,"intervalMs":100} (read-only)
// Pointer / mouse (all actions accept ref|selector|text or x/y in CSS px):
//   click              {"ref"|"selector"|"text"|"x","y"}
//   fill               {"ref"|"selector"|"text","value"}
//   hover              {"ref"|"selector"|"text"|"x","y"}
//   dblclick           {"ref"|"selector"|"text"|"x","y"}
//   longPress          {"ref"|"selector"|"text"|"x","y","durationMs":600}
//   mouseMove          {"x","y","steps"?,"durationMs"?}
//   mouseDown          {"x","y","button"?}   mouseUp {"x","y","button"?}
//   drag               {"fromX","fromY"|"ref"|"fromRef"|"fromSelector","toX","toY","toRef"?,"toSelector"?,"steps":12,"durationMs"?,"holdMs":0,"button":"left","jitter"?}
// Keyboard / clipboard:
//   press              {"key","ref"?|"selector"?|"text"?,"modifiers"?:["Meta","Shift","Control","Alt"],"repeat"?}
//   keyDown|keyUp      {"key","ref"?|"selector"?|"text"?,"modifiers"?,"repeat"?}
//   paste              {"text","ref"|"selector"?}  (host swaps/restores the system clipboard)
// Dialogs (sync page alert/confirm/prompt):
//   setDialogPolicy    {"auto":false,"accept":true,"promptText"?}  (default auto=false preserves native calls)
//   dialogs            {"clear"?}  -> {"dialogs":[{id,type,message,defaultValue,response,at,handled}],"count"}
//   dialog             {"action":"accept|dismiss","text"?} one-shot; {"id","action"} notes an already-resolved dialog
// Files / uploads (host reads absolute paths, base64 to page; <=25MB/file, <=50MB total):
//   setInputFiles      {"ref"|"selector"?,"files":["/abs/file"],"index"?}  -> <input type=file> via DataTransfer
//   dropFiles          {"ref"|"selector"|"x","y","files":["/abs/file"]}   -> dragenter/dragover/drop with files
// Downloads (host writes under setDownloadDir; <=25MB; click capture + explicit fetch):
//   setDownloadDir     {"dir"?}  -> {"dir":"/abs/downloads"}
//   downloads          {"clear"?} -> {"downloads":[{id,path,bytes,filename,url,tabId,at,mime,source}],"count"}
//   waitForDownload    {"timeoutMs":10000,"pathContains"?,"count"?} -> matching records/paths
//   download           {"url"|"ref"|"selector"|"text","filename"?,"path"?} -> host-written file record
// Cookies / storage (explicit authorize:true required; current origin only; no HttpOnly cookies):
//   cookies            {"authorize":true,"action":"list|set|clear","name"?,"value"?,"path"?,"domain"?,"expires"?,"url"?}
//   storage            {"authorize":true,"action":"get|set|remove|clear","area"?:"local|session","key"?,"value"?}
// Screenshots (CSS px clip; selector scrolled into view):
//   screenshot|capture {"path"?,"format"?:"png|jpeg","quality"?,"fullPage"?,"clip"?:{"x","y","w","h"},"selector"?,"snapshotImage"?}
// Profiles / trusted input (new in P2):
//   open|navigate|newTab {"profile"?: "shared"|"isolated", "isolated"?: true, "taskId"?}
//     shared keeps the normal login jar; isolated uses an incognito child webview
//     (no shared cookies/storage; data is discarded when the tab closes). `taskId`
//     implies isolated. `tabs` reports each tab's profile.
//   pointer/keyboard actions accept {"inputMode":"synthetic"|"trusted"} (aliases
//     "trusted":true / "headed":true); primary field is inputMode. synthetic is
//     the default DOM path (isTrusted=false). trusted uses native host input
//     (macOS CGEvent, Windows SendInput; Linux unsupported) and fails structured
//     with trusted_input_unavailable/headed_required instead of falling back.
// Hand-off / policy / audit (new in P2):
//   handOff            {"reason"?,"resume"?:false}  (bring pane forward + page banner; resume:true clears)
//   setPolicy          {"allowedDomains"?:["example.com","*.example.com"],"requireConfirm"?,"audit"?,"auditFile"?}
//   policy             -> current policy (empty allowedDomains/{} resets defaults: allow all, confirm false, audit true)
//   audit              {"limit"?:50,"clear"?:false} -> recent redacted JSONL entries; clear:true clears memory + audit file
// Per-action audit screenshots: pass {"audit":{"before"?:true|"path","after"?:true|"path"}}
//   (or top-level screenshotBefore/screenshotAfter); failures do not block the action and are recorded as auditError.
// Audit log: $ANVIL_BROWSER_AUDIT_FILE or $HOME/.anvil/browser-audit.jsonl (policy auditFile overrides);
//   params are redacted (fill/paste/evaluate/dialog/cookies/storage values and secret keys never logged).
// Misc:
//   scroll {"dy"} | wait {"ms"} | menu {"x"?,"y"?,"selector"?} | hint {"label","x"?,"y"?}
import { readFileSync } from 'node:fs'
import { homedir } from 'node:os'
import { join } from 'node:path'

const usage = `usage: anvil-browser <method> [json-params]
methods: open navigate tabs newTab selectTab switchTab closeTab close back forward reload
         text title url html metrics snapshot boundingBox evaluate waitFor waitForFunction
         click fill hover dblclick longPress mouseMove mouseDown mouseUp drag
         press keyDown keyUp paste screenshot capture scroll wait menu hint
         setDialogPolicy dialogs dialog setInputFiles dropFiles
         setDownloadDir downloads waitForDownload download cookies storage
         handOff setPolicy policy audit
inputMode: synthetic (default) | trusted; profile: shared (default) | isolated
audit screenshots: {"audit":{"before":true,"after":"/path/shot.png"}}
limits: trusted input macOS/Windows only (macOS needs Accessibility; foreground window; no synthetic fallback);
        Linux trusted input / native screenshot unsupported; audit entries redact secret values`
const [method, ...rest] = process.argv.slice(2)
if (!method || method === '--help' || method === '-h' || method === 'help') {
  console.error(usage)
  process.exit(method ? 0 : 2)
}
let config
try {
  config = JSON.parse(readFileSync(join(homedir(), '.anvil', 'browser.json'), 'utf8'))
} catch (error) {
  console.error('the browser bridge is not running (no ~/.anvil/browser.json): ' + error.message)
  process.exit(1)
}
let params = {}
if (rest.length > 0) {
  try {
    params = JSON.parse(rest.join(' '))
  } catch (error) {
    console.error('params must be JSON: ' + error.message)
    process.exit(2)
  }
}
try {
  const response = await fetch(`http://127.0.0.1:${config.port}/rpc`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ method, params }),
  })
  const data = await response.json()
  console.log(JSON.stringify(data, null, 2))
  process.exit(data.ok ? 0 : 1)
} catch (error) {
  console.error('the browser bridge is not running: ' + error.message)
  process.exit(1)
}
"##;

/// The command an agent runs to make a schedule from a sentence.
///
/// Cron and the clock are the app's business, so the model only supplies what it
/// understood: a name, when, and what to do. The caller's own time zone offset is
/// attached here, because the machine running this script is the machine the
/// schedule fires on.
const SCHEDULE_CLI: &str = r##"#!/usr/bin/env node
// Create, update and inspect Anvil schedules.
//
//   node anvil-schedule.mjs create '{"name":"每日站会纪要","cron":"0 9 * * 1-5","prompt":"汇总今天的会议记录","agent":"文档助手"}'
//   node anvil-schedule.mjs create '{"name":"每日站会纪要","cron":"0 9 * * 1-5","prompt":"汇总今天的会议记录","agent":"文档助手","notifyChannelId":"ch_...","notifyChannelPeerKey":"staff-..."}'
//   node anvil-schedule.mjs update '{"id":"sch-...","notifyChannelId":"ch_...","notifyChannelPeerKey":"staff-..."}'
//   node anvil-schedule.mjs list
//   node anvil-schedule.mjs pause  '{"id":"sch-..."}'
//   node anvil-schedule.mjs resume '{"id":"sch-..."}'
//   node anvil-schedule.mjs remove '{"id":"sch-..."}'
//
// `cron` is the five-field form: minute hour day-of-month month day-of-week.
// `agent` may be a saved agent's name; omit it to use the default agent.
// `notifyChannelId`/`notifyChannelPeerKey` push every run result (success,
// failure, skip) to that channel peer; run `anvil-channel.mjs list` first to
// find the channel id and peerKey. `outputTarget`/`channelId`/`channelPeerKey`
// configure the result target (outputTarget=im pushes successful runs).
// `update` is a partial update: pass `id` plus only the fields to change, so
// an existing schedule can be given a notify target without touching the rest.
import { readFileSync } from 'node:fs'
import { homedir } from 'node:os'
import { join } from 'node:path'

function readPort() {
  for (const name of ['bridge.json', 'browser.json']) {
    try {
      return JSON.parse(readFileSync(join(homedir(), '.anvil', name), 'utf8')).port
    } catch {}
  }
  return null
}

const port = readPort()
if (!port) {
  console.error('the Anvil bridge is not running (no ~/.anvil/bridge.json)')
  process.exit(1)
}

const [action, ...rest] = process.argv.slice(2)
if (!action) {
  console.error('usage: anvil-schedule <create|update|list|pause|resume|remove> [json]')
  process.exit(2)
}
let params = {}
if (rest.length > 0) {
  try {
    params = JSON.parse(rest.join(' '))
  } catch (error) {
    console.error('params must be JSON: ' + error.message)
    process.exit(2)
  }
}

const zone = Intl.DateTimeFormat().resolvedOptions().timeZone
const body =
  action === 'create'
    ? {
        ...params,
        utcOffsetMinutes: params.utcOffsetMinutes ?? -new Date().getTimezoneOffset(),
        timeZone: params.timeZone ?? zone,
      }
    : params

const routes = {
  create: ['POST', '/schedule', body],
  update: ['POST', '/schedule/update', body],
  list: ['GET', '/schedule', null],
  pause: ['POST', '/schedule/toggle', { id: params.id, enabled: false }],
  resume: ['POST', '/schedule/toggle', { id: params.id, enabled: true }],
  remove: ['POST', '/schedule/remove', { id: params.id }],
}
const route = routes[action]
if (!route) {
  console.error('unknown action: ' + action)
  process.exit(2)
}
try {
  const response = await fetch(`http://127.0.0.1:${port}${route[1]}`, {
    method: route[0],
    headers: route[0] === 'GET' ? undefined : { 'content-type': 'application/json' },
    body: route[0] === 'GET' ? undefined : JSON.stringify(route[2]),
  })
  const data = await response.json()
  console.log(JSON.stringify(data, null, 2))
  process.exit(data.ok ? 0 : 1)
} catch (error) {
  console.error('the Anvil bridge did not answer: ' + error.message)
  process.exit(1)
}
"##;

/// The command an agent runs to use a connector.
///
/// A connector is a service with credentials the app holds, so the agent can
/// only reach it through the loopback bridge: `list` shows what is connected,
/// `call` runs one tool. No secret is ever printed.
const CONNECTOR_CLI: &str = r##"#!/usr/bin/env node
// Use an Anvil connector (mail / Notion / DingTalk docs / declarative HTTP).
//
//   node anvil-connector.mjs list
//   node anvil-connector.mjs call '{"connector":"cn-1763...","tool":"mail_list","params":{"count":5}}'
//
// The connector id comes from `list`. Tool names and their parameters are
// printed by `list` as well; declarative HTTP connectors declare their own
// tools in config.tools (readOnly tools are read, others need write approval).
//
// Create, toggle, probe and delete connectors through the app action CLI:
//   node anvil-app.mjs read '{"action":"connector.list"}'
//   node anvil-app.mjs read '{"action":"connector.presets"}'
//   node anvil-app.mjs write '{"action":"connector.save","params":{"kind":"NOTION","name":"notes","config":{"token":"..."}}}'
//   node anvil-app.mjs write '{"action":"connector.import_openapi","params":{"name":"contacts","document":{...},"token":"..."}}'
//   node anvil-app.mjs write '{"action":"connector.toggle","params":{"id":"cn-...","enabled":true}}'
//   node anvil-app.mjs write '{"action":"connector.probe","params":{"id":"cn-..."}}'
//   node anvil-app.mjs write '{"action":"connector.delete","params":{"id":"cn-..."}}'

import { readFileSync } from 'node:fs'
import { homedir } from 'node:os'
import { join } from 'node:path'

function readPort() {
  for (const name of ['bridge.json', 'browser.json']) {
    try {
      return JSON.parse(readFileSync(join(homedir(), '.anvil', name), 'utf8')).port
    } catch {}
  }
  return null
}

const port = readPort()
if (!port) {
  console.error('the Anvil bridge is not running (no ~/.anvil/bridge.json)')
  process.exit(1)
}

const [action, ...rest] = process.argv.slice(2)
if (!action || !['list', 'call'].includes(action)) {
  console.error('usage: anvil-connector <list|call> [json]')
  console.error('create/toggle/probe/delete connectors: node anvil-app.mjs write \'{"action":"connector.save","params":{...}}\'')
  process.exit(2)
}
let params = {}
if (rest.length > 0) {
  try {
    params = JSON.parse(rest.join(' '))
  } catch (error) {
    console.error('params must be JSON: ' + error.message)
    process.exit(2)
  }
}

const url =
  action === 'list'
    ? `http://127.0.0.1:${port}/connectors`
    : `http://127.0.0.1:${port}/connector/call`
try {
  const response = await fetch(url, {
    method: action === 'list' ? 'GET' : 'POST',
    headers: action === 'list' ? undefined : { 'content-type': 'application/json' },
    body: action === 'list' ? undefined : JSON.stringify(params),
  })
  const data = await response.json()
  console.log(JSON.stringify(data, null, 2))
  process.exit(data.ok ? 0 : 1)
} catch (error) {
  console.error('the Anvil bridge did not answer: ' + error.message)
  process.exit(1)
}
"##;

/// The command an agent runs when the user says 「记住…」.
///
/// One job: turn a sentence into a row the 设置 → 记忆 page will show. It prints
/// the id so the model can confirm, and `forget` takes that id back.
const MEMORY_CLI: &str = r##"#!/usr/bin/env node
// Anvil memory: what the user let the assistant remember.
//
//   node anvil-memory.mjs list
//   node anvil-memory.mjs add '{"text":"回答先给结论，不要寒暄","kind":"preference"}'
//   node anvil-memory.mjs forget '{"id":"mem-..."}'
//
// `kind` is preference | fact | constraint | workflow. Add only what the user
// asked to keep: every entry here is shown in 设置 → 记忆 and is injected into
// future turns.
import { readFileSync } from 'node:fs'
import { homedir } from 'node:os'
import { join } from 'node:path'

function readPort() {
  for (const name of ['bridge.json', 'browser.json']) {
    try {
      return JSON.parse(readFileSync(join(homedir(), '.anvil', name), 'utf8')).port
    } catch {}
  }
  return null
}

const port = readPort()
if (!port) {
  console.error('the Anvil bridge is not running (no ~/.anvil/bridge.json)')
  process.exit(1)
}

const [action, ...rest] = process.argv.slice(2)
if (!action || !['list', 'add', 'forget'].includes(action)) {
  console.error('usage: anvil-memory <list|add|forget> [json]')
  process.exit(2)
}
let params = {}
if (rest.length > 0) {
  try {
    params = JSON.parse(rest.join(' '))
  } catch (error) {
    console.error('params must be JSON: ' + error.message)
    process.exit(2)
  }
}

const url =
  action === 'list'
    ? `http://127.0.0.1:${port}/memory`
    : action === 'add'
      ? `http://127.0.0.1:${port}/memory`
      : `http://127.0.0.1:${port}/memory/forget`

try {
  const response = await fetch(url, {
    method: action === 'list' ? 'GET' : 'POST',
    headers: { 'content-type': 'application/json' },
    body: action === 'list' ? undefined : JSON.stringify(params),
  })
  const data = await response.json()
  console.log(JSON.stringify(data, null, 2))
  process.exit(data.ok ? 0 : 1)
} catch (error) {
  console.error('the Anvil bridge is not reachable: ' + error.message)
  process.exit(1)
}
"##;

/// The command an agent runs to push a message to a DingTalk channel peer.
///
/// One JSON reply, one exit code, no dependencies beyond Node itself. The
/// channel and peer may be ids/keys or their display names; paths must stay
/// inside the channel workspace.
const CHANNEL_CLI: &str = r##"#!/usr/bin/env node
// Push a message to an Anvil IM channel peer.
//
//   node anvil-channel.mjs list
//   node anvil-channel.mjs send '{"channel":"ch_...","peer":"staff-1","text":"...","paths":["out/result.png"]}'
//
// `channel` may be a channel id or name; `peer` may be a peerKey or display
// name. `paths` is optional and limited to files inside the channel workspace.
import { readFileSync } from 'node:fs'
import { homedir } from 'node:os'
import { join } from 'node:path'

function readPort() {
  for (const name of ['bridge.json', 'browser.json']) {
    try {
      return JSON.parse(readFileSync(join(homedir(), '.anvil', name), 'utf8')).port
    } catch {}
  }
  return null
}

const port = readPort()
if (!port) {
  console.error('the Anvil bridge is not running (no ~/.anvil/bridge.json)')
  process.exit(1)
}

const [action, ...rest] = process.argv.slice(2)
if (!action || !['list', 'send'].includes(action)) {
  console.error('usage: anvil-channel <list|send> [json]')
  process.exit(2)
}
let params = {}
if (rest.length > 0) {
  try {
    params = JSON.parse(rest.join(' '))
  } catch (error) {
    console.error('params must be JSON: ' + error.message)
    process.exit(2)
  }
}

const url =
  action === 'list'
    ? `http://127.0.0.1:${port}/channels`
    : `http://127.0.0.1:${port}/channel/send`
try {
  const response = await fetch(url, {
    method: action === 'list' ? 'GET' : 'POST',
    headers: action === 'list' ? undefined : { 'content-type': 'application/json' },
    body: action === 'list' ? undefined : JSON.stringify(params),
  })
  const data = await response.json()
  console.log(JSON.stringify(data, null, 2))
  process.exit(data.ok ? 0 : 1)
} catch (error) {
  console.error('the Anvil bridge did not answer: ' + error.message)
  process.exit(1)
}
"##;

/// The command an agent runs to read or change app features through the shared
/// whitelisted dispatcher.
const APP_CLI: &str = r##"#!/usr/bin/env node
// Drive Anvil application actions (MCP, connectors, bots, skills, schedules,
// channels, meetings, memory, library, sessions).
//
//   node anvil-app.mjs capabilities
//   node anvil-app.mjs read '{"action":"mcp.list"}'
//   node anvil-app.mjs read '{"action":"connector.list"}'
//   node anvil-app.mjs read '{"action":"app.capabilities"}'
//   node anvil-app.mjs write '{"action":"mcp.add","params":{"runtimeId":"pi","name":"demo","transport":"stdio","command":"npx","args":["-y","demo-mcp"]}}'
//   node anvil-app.mjs write '{"action":"mcp.test","params":{"transport":"http","url":"https://example.com/mcp"}}'
//   node anvil-app.mjs write '{"action":"connector.save","params":{"kind":"NOTION","name":"notes","config":{"token":"..."}}}'
//   node anvil-app.mjs read '{"action":"connector.presets"}'
//   node anvil-app.mjs write '{"action":"connector.import_openapi","params":{"name":"contacts","document":{"openapi":"3.0.0",...}}}'
//   node anvil-app.mjs write '{"action":"connector.toggle","params":{"id":"cn-...","enabled":true}}'
//   node anvil-app.mjs write '{"action":"schedule.save","params":{"name":"每日站会","cron":"0 9 * * 1-5","agentId":"default","prompt":"汇总今天的会议记录"}}'
//
// `read` only accepts read-class actions; `write` only accepts write/sensitive
// actions. The host returns `{ok, action, ...}` JSON with secrets redacted;
// never echo secret values into your final reply.
// Exit codes: 0 success, 1 bridge/action failure, 2 bad arguments.
import { readFileSync } from 'node:fs'
import { homedir } from 'node:os'
import { join } from 'node:path'

const usage = `usage: anvil-app <capabilities|read|write> [json]
  capabilities                       list actions, risk classes and argument hints
  read  '{"action":"mcp.list"}'      read-class action via POST /app/read
  write '{"action":"mcp.add","params":{...}}'
                                     write/sensitive action via POST /app/write
exit codes: 0 success, 1 bridge/action failure, 2 bad arguments`

function readPort() {
  for (const name of ['bridge.json', 'browser.json']) {
    try {
      return JSON.parse(readFileSync(join(homedir(), '.anvil', name), 'utf8')).port
    } catch {}
  }
  return null
}

const [verb, ...rest] = process.argv.slice(2)
if (!verb || verb === '--help' || verb === '-h' || verb === 'help') {
  console.error(usage)
  process.exit(verb ? 0 : 2)
}
if (!['capabilities', 'read', 'write'].includes(verb)) {
  console.error('unknown command: ' + verb + '\n' + usage)
  process.exit(2)
}
let payload
if (verb === 'capabilities') {
  if (rest.length > 0) {
    console.error('capabilities takes no arguments')
    process.exit(2)
  }
  payload = { action: 'app.capabilities', params: {} }
} else {
  if (rest.length === 0) {
    console.error('missing JSON request\n' + usage)
    process.exit(2)
  }
  try {
    payload = JSON.parse(rest.join(' '))
  } catch (error) {
    console.error('request must be JSON: ' + error.message)
    process.exit(2)
  }
  if (!payload || typeof payload !== 'object' || Array.isArray(payload) || typeof payload.action !== 'string' || !payload.action.trim()) {
    console.error('request must be an object with a string action')
    process.exit(2)
  }
}
const port = readPort()
if (!port) {
  console.error('the Anvil bridge is not running (no ~/.anvil/bridge.json)')
  process.exit(1)
}
const route = verb === 'write' ? '/app/write' : '/app/read'
try {
  const response = await fetch(`http://127.0.0.1:${port}${route}`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  })
  const data = await response.json()
  console.log(JSON.stringify(data, null, 2))
  process.exit(data.ok ? 0 : 1)
} catch (error) {
  console.error('the Anvil bridge did not answer: ' + error.message)
  process.exit(1)
}
"##;

#[cfg(test)]
mod bridge_tests {
    use super::*;

    #[test]
    fn app_action_bridge_parses_and_bounds_requests() {
        let (action, params) = parse_app_action_request(
            r#"{"action":"mcp.add","params":{"runtimeId":"pi","name":"demo"}}"#,
        )
        .expect("valid request");
        assert_eq!(action, "mcp.add");
        assert_eq!(params["runtimeId"], json!("pi"));
        let (action, params) = parse_app_action_request(r#"{"action":"mcp.list"}"#).expect("no params");
        assert_eq!(action, "mcp.list");
        assert_eq!(params, json!({}));
        for (body, code) in [
            ("not json", "bad_json"),
            ("[]", "bad_json"),
            (r#"{"params":{}}"#, "invalid_request"),
            (r#"{"action":"  "}"#, "invalid_request"),
            (r#"{"action":"mcp.list","params":[]}"#, "invalid_request"),
        ] {
            let (_, actual) = parse_app_action_request(body).expect_err(body);
            assert_eq!(actual, code, "{body}");
        }
        let huge = format!(
            r#"{{"action":"mcp.list","params":{{"pad":"{}"}}}}"#,
            "x".repeat(crate::app_actions::MAX_PARAMS_BYTES + 2048)
        );
        assert_eq!(
            parse_app_action_request(&huge).expect_err("too large").1,
            "payload_too_large"
        );
        // OpenAPI import carries a bounded document through the same bridge
        // envelope; the action-specific 32 KiB/512 KiB limits are applied by
        // the dispatcher, not by rejecting the request body here.
        let document = format!(
            r#"{{"action":"connector.import_openapi","params":{{"name":"demo","document":"{}"}}}}"#,
            " ".repeat(40 * 1024)
        );
        let (action, params) = parse_app_action_request(&document).expect("import body accepted");
        assert_eq!(action, "connector.import_openapi");
        assert_eq!(params["name"], json!("demo"));
        let too_large = format!(
            r#"{{"action":"connector.import_openapi","params":{{"document":"{}"}}}}"#,
            " ".repeat(crate::app_actions::MAX_REQUEST_BODY_BYTES)
        );
        assert_eq!(
            parse_app_action_request(&too_large).expect_err("too large").1,
            "payload_too_large"
        );
    }

    #[test]
    fn app_cli_documents_capabilities_read_write_and_exit_codes() {
        for needle in [
            "anvil-app",
            "capabilities",
            "read",
            "write",
            "/app/read",
            "/app/write",
            "mcp.list",
            "mcp.add",
            "connector.save",
            "connector.import_openapi",
            "connector.presets",
            "process.exit(2)",
            "process.exit(data.ok ? 0 : 1)",
            "bridge.json",
        ] {
            assert!(APP_CLI.contains(needle), "APP_CLI is missing {needle}");
        }
        assert!(CONNECTOR_CLI.contains("anvil-app.mjs"));
        assert!(CONNECTOR_CLI.contains("connector.save"));
        assert!(CONNECTOR_CLI.contains("connector.import_openapi"));
        assert!(CONNECTOR_CLI.contains("connector.presets"));
    }

    #[test]
    fn rpc_responses_keep_value_and_add_post_state() {
        let ok = outcome_json(Ok(CallReply::new(
            json!({ "clicked": true }),
            Some(json!({ "url": "https://example.com/", "title": "Example" })),
        )));
        let parsed: Value = serde_json::from_str(&ok).expect("json");
        assert_eq!(parsed["ok"], true);
        assert_eq!(parsed["value"]["clicked"], true);
        assert_eq!(parsed["post_state"]["title"], "Example");

        let err = outcome_json(Err(BrowserError::new("stale_ref", "ref is stale")));
        let parsed: Value = serde_json::from_str(&err).expect("json");
        assert_eq!(parsed["ok"], false);
        assert_eq!(parsed["error"], "ref is stale");
        assert_eq!(parsed["code"], "stale_ref");
        assert_eq!(parsed["disposition"]["delivered"], "not_delivered");
        assert_eq!(parsed["disposition"]["retry"], "safe");

        let bad = error_response("bad_json", "bad json: nope");
        let parsed: Value = serde_json::from_str(&bad).expect("json");
        assert_eq!(parsed["ok"], false);
        assert_eq!(parsed["code"], "bad_json");
        assert_eq!(parsed["disposition"]["delivered"], "not_delivered");
    }

    #[test]
    fn cli_usage_lists_old_and_new_methods() {
        for method in [
            "open",
            "navigate",
            "tabs",
            "newTab",
            "selectTab",
            "switchTab",
            "closeTab",
            "close",
            "back",
            "forward",
            "reload",
            "text",
            "title",
            "url",
            "html",
            "metrics",
            "snapshot",
            "boundingBox",
            "evaluate",
            "waitFor",
            "waitForFunction",
            "click",
            "fill",
            "hover",
            "dblclick",
            "longPress",
            "mouseMove",
            "mouseDown",
            "mouseUp",
            "drag",
            "press",
            "keyDown",
            "keyUp",
            "paste",
            "screenshot",
            "capture",
            "scroll",
            "wait",
            "menu",
            "hint",
            "setDialogPolicy",
            "dialogs",
            "dialog",
            "setInputFiles",
            "dropFiles",
            "setDownloadDir",
            "downloads",
            "waitForDownload",
            "download",
            "cookies",
            "storage",
            "handOff",
            "setPolicy",
            "policy",
            "audit",
        ] {
            assert!(RENDER_CLI.contains(method), "CLI usage is missing {method}");
        }
        assert!(RENDER_CLI.contains("CSS pixels"));
        assert!(RENDER_CLI.contains("process.exit(2)"));
        assert!(RENDER_CLI.contains("process.exit(data.ok ? 0 : 1)"));
        assert!(RENDER_CLI.contains("inputMode"));
        assert!(RENDER_CLI.contains("trusted"));
        assert!(RENDER_CLI.contains("profile"));
        assert!(RENDER_CLI.contains("isolated"));
        assert!(RENDER_CLI.contains("auditFile"));
        assert!(RENDER_CLI.contains("allowedDomains"));
        assert!(RENDER_CLI.contains(r#"audit":{"before""#));
    }

    #[test]
    fn audit_redaction_hides_action_text_and_secret_keys() {
        let fill = redact_params("fill", &json!({"selector": "#pw", "value": "hunter2"}));
        assert_eq!(fill["value"], "[redacted]");
        assert_eq!(fill["selector"], "#pw");
        let paste = redact_params("paste", &json!({"text": "secret clipboard text"}));
        assert_eq!(paste["text"], "[redacted]");
        let eval = redact_params(
            "evaluate",
            &json!({"expression": "fetch('/x')", "args": {"password": "p", "token": "t"}}),
        );
        assert_eq!(eval["expression"], "[redacted]");
        assert_eq!(eval["args"]["password"], "[redacted]");
        assert_eq!(eval["args"]["token"], "[redacted]");
        let cookies = redact_params(
            "cookies",
            &json!({"authorize": true, "action": "set", "name": "sid", "value": "cookie-secret"}),
        );
        assert_eq!(cookies["value"], "[redacted]");
        let storage = redact_params(
            "storage",
            &json!({"authorize": true, "action": "set", "key": "k", "value": "storage-secret"}),
        );
        assert_eq!(storage["value"], "[redacted]");
        let dialog = redact_params("dialog", &json!({"action": "accept", "text": "typed-secret"}));
        assert_eq!(dialog["text"], "[redacted]");
        let raw = redact_params("click", &json!({"selector": "#go"}));
        assert_eq!(raw["selector"], "#go");
        assert!(!raw.to_string().contains("hunter2"));
        assert!(!cookies.to_string().contains("cookie-secret"));
        assert!(!storage.to_string().contains("storage-secret"));
    }

    #[test]
    fn audit_redaction_covers_nested_secrets_upload_data_and_paths() {
        let params = json!({
            "selector": "#file",
            "files": [
                {
                    "name": "note.txt",
                    "mime": "text/plain",
                    "data": "aGVsbG8=",
                    "path": "/tmp/note.txt"
                }
            ],
            "nested": {
                "password": "p",
                "secret": "s",
                "token": "t",
                "cookie": "c",
                "authorization": "Bearer x",
                "upload": "u",
                "base64": "b64",
                "value": "v",
                "filePath": "/tmp/keep.txt"
            },
            "audit": { "before": true, "after": "/tmp/audit-shot.png" },
            "confirm": true
        });
        let redacted = redact_params("setInputFiles", &params);
        assert_eq!(redacted["files"][0]["name"], "note.txt");
        assert_eq!(redacted["files"][0]["data"], "[redacted]");
        assert_eq!(redacted["files"][0]["path"], "/tmp/note.txt");
        for key in [
            "password",
            "secret",
            "token",
            "cookie",
            "authorization",
            "upload",
            "base64",
            "value",
        ] {
            assert_eq!(redacted["nested"][key], "[redacted]", "{key}");
        }
        assert_eq!(redacted["nested"]["filePath"], "/tmp/keep.txt");
        assert_eq!(redacted["audit"]["before"], true);
        assert_eq!(redacted["audit"]["after"], "/tmp/audit-shot.png");
        assert_eq!(redacted["confirm"], true);
        for secret in ["aGVsbG8=", "Bearer x", "keep-secret"] {
            assert!(!redacted.to_string().contains(secret));
        }
        let pasted = redact_params("paste", &json!({"text": "clipboard secret", "selector": "#x"}));
        assert_eq!(pasted["text"], "[redacted]");
        assert_eq!(pasted["selector"], "#x");
        let evaluated = redact_params(
            "evaluate",
            &json!({"functionBody": "return 1", "args": {"cookie": "c", "value": "v"}}),
        );
        assert_eq!(evaluated["functionBody"], "[redacted]");
        assert_eq!(evaluated["args"]["cookie"], "[redacted]");
        assert_eq!(evaluated["args"]["value"], "[redacted]");
    }
}
