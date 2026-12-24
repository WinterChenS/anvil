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

use crate::browser::{Browser, BrowserError, CallReply};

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

/// A runtime's tool call.
fn dispatch(app: &AppHandle, browser: &Arc<Browser>, body: &str) -> String {
    let parsed: Value = match serde_json::from_str(body) {
        Ok(value) => value,
        Err(error) => return error_response("bad_json", format!("bad json: {error}")),
    };
    let method = parsed
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let params = parsed.get("params").cloned().unwrap_or(Value::Null);
    let result: Result<CallReply, BrowserError> = match method.as_str() {
        // Opening the pane is the app's business; navigating a pane that is
        // already open belongs to the page, because only the page can say what
        // it is about to do before it leaves.
        "open" | "navigate" => {
            let url = params
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("about:blank");
            let new_tab = params
                .get("newTab")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let tab_id = params
                .get("tabId")
                .or_else(|| params.get("tab"))
                .and_then(Value::as_str);
            match crate::browser::parse_url(url) {
                Ok(parsed) => {
                    let target = parsed.to_string();
                    if new_tab {
                        browser
                            .open_new_tab(app, Some(target.clone()))
                            .map(|_| {
                                show_active(app, browser);
                                CallReply::value(json!({
                                    "url": target,
                                    "tabId": browser.active_tab_id(),
                                }))
                            })
                            .map_err(host)
                    } else if let Some(id) = tab_id {
                        browser
                            .navigate_tab(app, Some(id), &target)
                            .map(|()| {
                                show_pane(app, &target, Some(id));
                                CallReply::value(json!({ "url": target, "tabId": id }))
                            })
                            .map_err(host)
                    } else if browser.is_open() {
                        // Fire-and-forget: the page draws the caption and then
                        // leaves, so waiting for an answer would wait for a
                        // document that no longer exists.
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
                Err(error) => Err(BrowserError::new("invalid_url", error)),
            }
        }
        "tabs" => Ok(CallReply::value(browser.tabs_payload())),
        "newTab" => {
            let url = params
                .get("url")
                .and_then(Value::as_str)
                .map(str::to_string);
            browser
                .open_new_tab(app, url)
                .map(|state| {
                    show_active(app, browser);
                    CallReply::value(state)
                })
                .map_err(host)
        }
        "selectTab" | "switchTab" => match browser.resolve_tab_id(&params) {
            Ok(id) => browser
                .select_tab(app, &id)
                .map(|state| {
                    show_active(app, browser);
                    CallReply::new(state, browser.current_post_state())
                })
                .map_err(host),
            Err(error) => Err(error),
        }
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
        "setInputFiles" => browser.set_input_files(&params),
        "dropFiles" => browser.drop_files(&params),
        "setDownloadDir" => browser.set_download_dir(&params),
        "downloads" => browser.downloads(&params),
        "waitForDownload" => browser.wait_for_download(&params),
        "download" => browser.download(&params),
        "cookies" => browser.cookies(&params),
        "storage" => browser.storage(&params),
        "setDialogPolicy" | "dialogs" | "dialog" => browser.call(&method, &params),
        // The picture of the page: what the DOM cannot say — that the layout
        // broke, that a banner covers the button, that the page is blank.
        "screenshot" | "capture" => browser.screenshot(&params),
        "waitFor" => browser.wait_for(&params),
        "waitForFunction" => browser.wait_for_function(&params),
        "evaluate" => browser.evaluate(&params),
        "boundingBox" => browser.bounding_box(&params),
        "paste" => browser.paste(&params),
        // Fire and forget: the page that draws the caption is the page that is
        // about to go away, so waiting for an answer would wait for nothing.
        "back" | "forward" | "reload" => {
            let script = format!(
                "window.__anvilBrowser ? window.__anvilBrowser.act({verb}) : {fallback}",
                verb = serde_json::to_string(&method).unwrap_or_else(|_| "\"reload\"".to_string()),
                fallback = match method.as_str() {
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
        _ => browser.call(&method, &params),
    };
    outcome_json(result)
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
                    || lower == "authorization"
                    || lower == "cookie"
                    || lower == "data"
                    || lower == "base64"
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
//   screenshot         {"path"?,"format"?:"png|jpeg","quality"?,"fullPage"?,"clip"?:{"x","y","w","h"},"selector"?,"snapshotImage"?}
// Misc:
//   scroll {"dy"} | wait {"ms"} | menu {"x"?,"y"?,"selector"?} | hint {"label","x"?,"y"?}
import { readFileSync } from 'node:fs'
import { homedir } from 'node:os'
import { join } from 'node:path'

const usage = `usage: anvil-browser <method> [json-params]
methods: open navigate tabs newTab selectTab switchTab closeTab close back forward reload
         text title url html metrics snapshot boundingBox evaluate waitFor waitForFunction
         click fill hover dblclick longPress mouseMove mouseDown mouseUp drag
         press keyDown keyUp paste screenshot scroll wait menu hint
         setDialogPolicy dialogs dialog setInputFiles dropFiles
         setDownloadDir downloads waitForDownload download cookies storage`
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
// Create and inspect Anvil schedules.
//
//   node anvil-schedule.mjs create '{"name":"每日站会纪要","cron":"0 9 * * 1-5","prompt":"汇总今天的会议记录","agent":"文档助手"}'
//   node anvil-schedule.mjs list
//   node anvil-schedule.mjs pause  '{"id":"sch-..."}'
//   node anvil-schedule.mjs resume '{"id":"sch-..."}'
//   node anvil-schedule.mjs remove '{"id":"sch-..."}'
//
// `cron` is the five-field form: minute hour day-of-month month day-of-week.
// `agent` may be a saved agent's name; omit it to use the default agent.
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
  console.error('usage: anvil-schedule <create|list|pause|resume|remove> [json]')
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
// Use an Anvil connector (mail / Notion / DingTalk docs).
//
//   node anvil-connector.mjs list
//   node anvil-connector.mjs call '{"connector":"cn-1763...","tool":"mail_list","params":{"count":5}}'
//
// The connector id comes from `list`. Tool names and their parameters are
// printed by `list` as well.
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

#[cfg(test)]
mod bridge_tests {
    use super::*;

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
        ] {
            assert!(RENDER_CLI.contains(method), "CLI usage is missing {method}");
        }
        assert!(RENDER_CLI.contains("CSS pixels"));
        assert!(RENDER_CLI.contains("process.exit(2)"));
        assert!(RENDER_CLI.contains("process.exit(data.ok ? 0 : 1)"));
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
}
