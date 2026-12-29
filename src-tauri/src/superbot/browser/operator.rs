//! Host-controlled browser operator session (ADR 0010, SUPERBOT-BROWSER-02).
//!
//! One browser task owns one dedicated isolated tab through `host::AppHost`,
//! one per-task loopback tool server ([`super::operator_server`]) and the
//! generated native `browser-operator` agent/extension files
//! ([`super::operator_extension`]). The native child only reaches the page
//! through the single `browser` tool, which POSTs `{method, params}` to the
//! host endpoint; the host pins the owned tab, injects the `__guard`, runs the
//! existing bound bridge (`bridge::dispatch_for_target` via `Host`), and
//! re-checks every reply against the legacy planner safety rules:
//!
//! * only `plan::READ_METHODS` + `plan::ACT_METHODS` are accepted; privileged
//!   params (`confirm`, `authorize`, `inputMode`, `taskId`, `audit`, `__guard`,
//!   caller-supplied `tabId`/`tab`, ...) are rejected before the bridge;
//! * `Hidden`/`Lost` tab state, bridge `confirmation_required`/ambiguous/
//!   policy-risk failures, observed password fields and captcha/sensitive page
//!   elements force a handoff; password observations also record a host-derived
//!   `credential_request` (site origin + field metadata, never values);
//! * after a forced handoff no further call is executed;
//! * after every action the host re-observes the bound tab and returns a
//!   bounded `<untrusted_page_data>`-fenced compact observation; page text is
//!   sanitized by the existing `Observation` code, never returned raw;
//! * host progress keeps only method/ok/redacted title+url/step count; params,
//!   values, page text and credentials are never logged or kept.
//!
//! B3 wiring points (all `pub(crate)` on [`BrowserOperatorHost`]):
//! `BrowserOperatorHost::prepare(app, data_dir, catalog_database)` and
//! `prepare_with_previous(..., previous_tab)` open the dedicated tab (reusing the
//! last Super Bot-owned isolated tab when usable, otherwise a fresh one) via
//! `AppHost::prepare_with_previous`, start the tool server and write the generated
//! agent/extension/binding; on any failure the owned tab is closed and no
//! server/files remain. While the native child runs, B3 polls
//! `forced_handoff()`/`credential_request()`/`take_handoff()` and
//! `last_progress()`/`status_snapshot()`, then calls
//! `cleanup(keep_open)` exactly once (`keep_open` for a completed task or
//! handoff; otherwise close only the owned tab). `cleanup` is idempotent (first
//! call wins) and its drop fallback keeps the tab open only when a forced
//! handoff was recorded.
//! [`BROWSER_OPERATOR_TIMEOUT_MS`] is shared with B3 for the dispatch deadline.
//! No Superbot dispatch, PI-04 lifecycle or UI wiring lives here.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anvil_browser_session::{
    AuthDecisionKind, AuthRequiredReason, HostCredentialNotice, OperatorInbound, OperatorEvent,
    SupervisorCommand,
};
use anvil_session::clock::unix_millis;
use serde_json::{Value, json};
use tauri::AppHandle;
use url::Url;

use super::collab::{
    self, COLLAB_CREDENTIAL_FILLED_NOTICE, MAX_COLLAB_NOTICE_CHARS, MAX_COLLAB_SUPERVISOR_NOTICES,
    MAX_COLLAB_WAIT_DELIVERIES, OperatorCollaboration, default_collab_auth_wait,
};
use super::host::{AppHost, Host, TabState, preflight_step};
use super::observation::{self, Observation};
use super::operator_credentials::{self, SavedCredential, SavedCredentialFill};
use super::operator_extension::GeneratedOperatorFiles;
use super::operator_server::{MAX_REQUEST_BODY_BYTES, ToolHandler, ToolServer, random_token};
use super::plan::{self, Step};
use super::Limits;

/// Re-exported for B3: dispatch deadline shared with the generated agent
/// markdown (`timeoutMs`) and the native agent name.
#[allow(unused_imports)]
pub(crate) use super::operator_extension::{BROWSER_OPERATOR_AGENT, BROWSER_OPERATOR_TIMEOUT_MS};

/// Hard bound for every host tool response text (fenced observation + notice).
pub(super) const MAX_TOOL_TEXT_CHARS: usize = 4096;
const MAX_ERROR_CHARS: usize = 300;
const MAX_REASON_CHARS: usize = 400;
const MAX_PROGRESS_TITLE_CHARS: usize = 160;
const MAX_PROGRESS_URL_CHARS: usize = 200;
const MAX_METHOD_CHARS: usize = 40;
const MAX_CODE_CHARS: usize = 40;
/// Bounded extra attempts for a transient `snapshot` observation failure.
pub(super) const MAX_OBSERVATION_RETRIES: u32 = 2;
/// Short grace delay between transient observation retries (500-800 ms).
pub(super) const OBSERVATION_RETRY_DELAY_MS: u64 = 600;
/// Bounded structural settle observations after a model-chosen submit: the
/// first observation is immediate, then up to this total with
/// `LOGIN_SETTLE_POLL_DELAY_MS` between polls (~5.5 s worst case). The host
/// never classifies success/failure from keywords here; it only waits for a
/// page transition or a structural block.
pub(super) const MAX_LOGIN_SETTLE_OBSERVATIONS: u32 = 12;
/// Delay between bounded structural login settle polls on the real host.
pub(super) const LOGIN_SETTLE_POLL_DELAY_MS: u64 = 500;
/// Bounded model-chosen submit clicks/presses per login page/task.
pub(super) const MAX_SAVED_LOGIN_SUBMIT_ATTEMPTS: u32 = 3;

const FENCE_OPEN: &str = "<untrusted_page_data>\n";
const FENCE_CLOSE: &str = "\n</untrusted_page_data>";

const ALLOWED_TOP_KEYS: &[&str] = &["method", "params"];
/// Safe host notice when the host has auto-filled the saved credential and
/// hands submit planning back to the browser-operator model (never a value).
pub(super) const SAVED_LOGIN_PREPARED_NOTICE: &str =
    "已自动填写已保存凭证；请查看快照并选择登录提交控件（browser click 提交按钮或 browser press Enter），再观察结果决定下一步";
/// Bounded host `fill` attempts per saved login field: one retry after a
/// transient bridge/guard/page error (two attempts total; no secret logged).
pub(super) const MAX_SAVED_LOGIN_FILL_ATTEMPTS: u32 = 2;
/// Hard upper bound on browser tool steps for one operator run. Reaching it
/// fails closed to a handoff on the same persistent page instead of letting a
/// model loop indefinitely.
pub(super) const MAX_OPERATOR_STEPS: u64 = 60;
/// Legacy host handoff phrase when a password field needs a human login. It
/// is replaced by [`SAVED_CREDENTIAL_LOGIN_INCOMPLETE_REASON`] whenever the
/// exact-origin saved credential already exists.
pub(super) const LOGIN_HANDOFF_REASON: &str = "页面出现密码输入框，需要用户本人登录";
/// Base reason when a saved credential already exists but auto-login did not
/// complete (never asks the user to re-enter the same credentials).
pub(super) const SAVED_CREDENTIAL_LOGIN_INCOMPLETE_REASON: &str =
    "自动登录尚未完成，已保存凭证未能自动完成登录";
/// Forced-handoff suffix once an exact-origin saved credential exists: state
/// that the saved credential is safe and the page is kept for takeover, and
/// never instruct the user to re-enter the same accounts or fill a card.
pub(super) const SAVED_CREDENTIAL_TAKEOVER_NOTICE: &str =
    "已保存凭证仍安全保存，页面已保留供接管，无需重新输入同一账号密码";
/// Structural handoff reason when the bounded model submit attempts are spent.
pub(super) const SAVED_LOGIN_SUBMIT_CAP_REASON: &str =
    "登录提交后页面仍显示登录表单，已达到提交次数上限";
/// Saved-credential host failure reason once the bounded fill retry is spent.
pub(super) const SAVED_LOGIN_FILL_FAILED_REASON: &str =
    "已保存凭证自动填写失败，未提交登录";

/// Bounded host progress for one browser task (B3 task detail source).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OperatorProgress {
    pub method: String,
    pub ok: bool,
    pub title: String,
    pub url: String,
    pub steps: u64,
    /// Safe optional host notice (for example a saved-credential login); never
    /// page text, field metadata or credential values.
    pub notice: Option<String>,
}

/// Host-side forced handoff plus the observed credential request (if any).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OperatorHandoff {
    pub reason: String,
    pub credential_request: Option<Value>,
}

/// Bounded read-only status snapshot for B3's observer loop. It never carries
/// the tool token or endpoint.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OperatorStatusSnapshot {
    pub tab_id: String,
    pub steps: u64,
    pub forced_handoff: Option<String>,
    pub credential_request: Option<Value>,
    pub last_progress: Option<OperatorProgress>,
    pub cleaned: bool,
    pub server_running: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct OperatorRequest {
    pub method: String,
    pub params: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProtocolError {
    pub status: u16,
    pub code: &'static str,
    pub message: String,
}

fn protocol_error(status: u16, code: &'static str, message: impl Into<String>) -> ProtocolError {
    ProtocolError {
        status,
        code,
        message: bounded_text(&message.into(), MAX_ERROR_CHARS),
    }
}

/// Sanitize + clip any text that leaves the host (reason, error, title):
/// removes control characters, neutralizes angle brackets and the fence label,
/// and bounds by characters.
fn bounded_text(raw: &str, max_chars: usize) -> String {
    observation::sanitize_page_text(raw.trim(), max_chars)
        .trim()
        .to_string()
}

fn supervisor_continue_notice(instruction: Option<String>) -> String {
    match instruction
        .map(|text| bounded_text(&text, MAX_COLLAB_NOTICE_CHARS))
        .filter(|text| !text.is_empty())
    {
        Some(text) => format!("supervisor: continue: {text}"),
        None => String::from("supervisor: continue"),
    }
}

fn supervisor_steer_notice(instruction: &str) -> String {
    let cleaned = bounded_text(instruction, MAX_COLLAB_NOTICE_CHARS);
    if cleaned.is_empty() {
        String::from("supervisor: steer")
    } else {
        format!("supervisor: steer: {cleaned}")
    }
}

fn supervisor_stop_reason(reason: Option<String>) -> String {
    match reason
        .map(|text| bounded_text(&text, MAX_COLLAB_NOTICE_CHARS))
        .filter(|text| !text.is_empty())
    {
        Some(text) => format!("supervisor: stop: {text}"),
        None => String::from("supervisor stopped the run"),
    }
}

fn bounded_method(raw: &str) -> String {
    let cleaned = bounded_text(raw, MAX_METHOD_CHARS);
    if cleaned.is_empty() {
        "unknown".to_string()
    } else {
        cleaned
    }
}

fn bounded_code(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '_' || *ch == '-')
        .take(MAX_CODE_CHARS)
        .collect();
    if cleaned.is_empty() {
        "unknown".to_string()
    } else {
        cleaned
    }
}

fn error_response(code: &str, message: &str) -> Value {
    json!({
        "ok": false,
        "code": bounded_code(code),
        "error": bounded_text(message, MAX_ERROR_CHARS),
    })
}

/// URL for host progress: legitimate http/https origin+path only, query and
/// fragment dropped (they may carry tokens), bounded and sanitized.
fn redacted_url(raw: &str, max_chars: usize) -> String {
    let Ok(parsed) = Url::parse(raw.trim()) else {
        return String::new();
    };
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return String::new();
    }
    let mut out = parsed.origin().ascii_serialization();
    let path = parsed.path();
    if !path.is_empty() && path != "/" {
        out.push_str(path);
    }
    bounded_text(&out, max_chars)
}

fn allowed_method(method: &str) -> bool {
    plan::READ_METHODS.contains(&method) || plan::ACT_METHODS.contains(&method)
}

/// A caller-supplied `tabId`/`tab` param could redirect a bridge call; the host
/// pins the owned tab, so the model may never supply either key.
fn caller_supplied_tab_key(params: &Value) -> Option<String> {
    let object = params.as_object()?;
    for key in ["tabId", "tab"] {
        if object.contains_key(key) {
            return Some(key.to_string());
        }
    }
    None
}

/// Validate one tool request body: strict shape, allowed top-level keys, one
/// of the legacy 12 methods, params object with no privileged/host-owned keys,
/// and the legacy per-method param validation.
pub(super) fn parse_request(body: &str) -> Result<OperatorRequest, ProtocolError> {
    if body.len() > MAX_REQUEST_BODY_BYTES {
        return Err(protocol_error(
            413,
            "request_too_large",
            "request body exceeds limit",
        ));
    }
    let value: Value = serde_json::from_str(body)
        .map_err(|_| protocol_error(400, "bad_json", "request body is not valid JSON"))?;
    let Some(object) = value.as_object() else {
        return Err(protocol_error(
            400,
            "bad_request",
            "request must be a JSON object",
        ));
    };
    for key in object.keys() {
        if !ALLOWED_TOP_KEYS.contains(&key.as_str()) {
            return Err(protocol_error(
                400,
                "bad_request",
                format!("request contains unsupported field {}", bounded_text(key, 40)),
            ));
        }
    }
    let method = object
        .get("method")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|method| !method.is_empty())
        .ok_or_else(|| protocol_error(400, "bad_request", "request is missing method"))?
        .to_string();
    if !allowed_method(&method) {
        return Err(protocol_error(
            400,
            "method_not_allowed",
            format!(
                "method {} is not in the browser operator allowlist",
                bounded_method(&method)
            ),
        ));
    }
    let params = object
        .get("params")
        .cloned()
        .ok_or_else(|| protocol_error(400, "bad_request", "request is missing params"))?;
    if !params.is_object() {
        return Err(protocol_error(
            400,
            "bad_request",
            "params must be a JSON object",
        ));
    }
    if let Some(key) = plan::forbidden_key_present(&params) {
        return Err(protocol_error(
            400,
            "privileged_params",
            format!(
                "params contains host-owned field {}",
                bounded_text(&key, 40)
            ),
        ));
    }
    if let Some(key) = caller_supplied_tab_key(&params) {
        return Err(protocol_error(
            400,
            "privileged_params",
            format!(
                "params field {} is pinned by the host",
                bounded_text(&key, 40)
            ),
        ));
    }
    if let Err(error) = plan::validate_params(&method, &params) {
        // navigate validation echoes the attempted URL; keep only the class.
        let message = if error.starts_with("navigate url 无效") {
            "navigate url 无效".to_string()
        } else {
            error
        };
        return Err(protocol_error(400, "param_error", message));
    }
    Ok(OperatorRequest { method, params })
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum FailureClass {
    /// Risk/confirmation/ambiguous card/browser failure: force a handoff.
    Handoff(String),
    /// Recoverable or policy/scheme/ref error: return a bounded tool error,
    /// keep the safety state and let the child adapt.
    ToolError { code: String, message: String },
}

/// Classify one bridge failure reply. `confirmation_required`, authorization
/// and desktop-input requirements, closed/lost targets, host failures and
/// ambiguous write results force a handoff; URL/scheme/ref/param errors stay
/// bounded tool errors so the child sees the error text instead of a silent
/// success or an unnecessary takeover.
pub(super) fn classify_bridge_failure(reply: &Value) -> FailureClass {
    let code = bounded_code(reply.get("code").and_then(Value::as_str).unwrap_or("unknown"));
    let raw_message = reply
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or(code.as_str());
    let message = bounded_text(raw_message, 200);
    if plan::is_ambiguous_failure(reply) {
        return FailureClass::Handoff(format!(
            "动作结果不确定（{code}：{message}），不会重试，需要用户确认接管"
        ));
    }
    match code.as_str() {
        "confirmation_required" => {
            FailureClass::Handoff(format!("动作需要用户确认：{message}"))
        }
        "authorization_required" => {
            FailureClass::Handoff(format!("动作需要用户授权：{message}"))
        }
        "headed_required" | "trusted_input_unavailable" => {
            FailureClass::Handoff(format!("需要桌面人工输入：{message}"))
        }
        "browser_closed" => {
            FailureClass::Handoff("浏览器页面已关闭，无法继续执行".to_string())
        }
        "target_lost" => FailureClass::Handoff(format!(
            "专属标签目标已失效（{message}），不会在其他标签上执行，交还用户"
        )),
        "host_error" => FailureClass::Handoff(format!("宿主执行失败：{message}")),
        "handoff_required" => FailureClass::Handoff(format!("页面要求人工接管：{message}")),
        _ => FailureClass::ToolError { code, message },
    }
}

/// Classification of a failed host `snapshot` observation. Only page/runtime
/// transition states are retried; safety, lost/hidden/tab-gate, host-block and
/// unknown failures stay permanent and fail closed immediately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ObservationFailureClass {
    PageNotLoaded,
    SnapshotTimeout,
    ChannelSilence,
    NavigationInProgress,
    Permanent,
}

impl ObservationFailureClass {
    #[must_use]
    pub(super) fn is_transient(self) -> bool {
        !matches!(self, Self::Permanent)
    }
}

/// Pure classifier for an observation error string. The production
/// `AppHost::observe` snapshot replies carry the browser silence reasons
/// (`has not finished loading`, `page-to-host channel is broken`, snapshot
/// timeout); host-block/lost/hidden/policy/guard/credential failures are
/// always permanent.
#[must_use]
pub(super) fn classify_observation_failure(error: &str) -> ObservationFailureClass {
    let lower = error.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return ObservationFailureClass::Permanent;
    }
    for permanent in [
        "no longer attached",
        "reopen the browser pane",
        "target_lost",
        "target lost",
        "hidden",
        "lost",
        "tab gate",
        "tab-gate",
        "not allowed",
        "does not belong",
        "不属于",
        "policy",
        "permission",
        "forbidden",
        "unauthorized",
        "refused",
        "stale",
        "guard",
        "captcha",
        "password",
        "credential",
        "sensitive",
        "risk",
        "closed",
        "invalid",
        "已关闭",
        "已隐藏",
        "不可用",
    ] {
        if lower.contains(permanent) {
            return ObservationFailureClass::Permanent;
        }
    }
    if lower.contains("has not finished loading")
        || lower.contains("not finished loading yet")
    {
        return ObservationFailureClass::PageNotLoaded;
    }
    if lower.contains("page-to-host channel is broken")
        || lower.contains("answer never reached the app")
    {
        return ObservationFailureClass::ChannelSilence;
    }
    if lower.contains("navigation in progress")
        || lower.contains("navigation_in_progress")
        || lower.contains("navigation interrupted")
        || lower.contains("page is navigating")
        || lower.contains("still navigating")
        || lower.starts_with("eval:")
        || lower.contains("eval_failed")
        || lower.contains("evaluation failed")
    {
        return ObservationFailureClass::NavigationInProgress;
    }
    if (lower.contains("did not answer `snapshot` in time")
        || lower.contains("did not answer snapshot in time"))
        || (lower.contains("snapshot")
            && (lower.contains("timed out") || lower.contains("timeout")))
    {
        return ObservationFailureClass::SnapshotTimeout;
    }
    ObservationFailureClass::Permanent
}

/// `fill` guard on top of the legacy `step_handoff_reason`: a password-bearing
/// observation always hands off, and a fill targeting a ref that is missing
/// from the current observation or looks like a password/secret/OTP/credential
/// field is blocked before the bridge.
pub(super) fn fill_sensitive_reason(
    step: &Step,
    observation: Option<&Observation>,
) -> Option<String> {
    if step.method != "fill" {
        return None;
    }
    let observation = observation?;
    if observation.has_password {
        return Some("页面出现密码输入框，需要用户本人登录".to_string());
    }
    let ref_id = step
        .params
        .get("ref")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let Some(ref_id) = ref_id else {
        return None;
    };
    let Some(entry) = observation
        .refs
        .iter()
        .find(|entry| entry.id == ref_id)
    else {
        return Some(format!("目标引用 {ref_id} 不在当前观察中，无法安全确认"));
    };
    const SECRET_FIELD_KEYWORDS: &[&str] = &[
        "password", "passwd", "secret", "token", "otp", "2fa", "密码", "验证码", "校验码", "口令",
        "密钥", "凭证",
    ];
    let haystack =
        format!("{} {} {} {}", entry.name, entry.text, entry.kind, entry.role).to_lowercase();
    if entry.kind.eq_ignore_ascii_case("password")
        || plan::contains_captcha_keyword(&entry.name)
        || plan::contains_captcha_keyword(&entry.text)
        || SECRET_FIELD_KEYWORDS
            .iter()
            .any(|keyword| haystack.contains(keyword))
    {
        return Some("填写目标疑似密码/凭证字段，需要用户本人输入".to_string());
    }
    None
}

fn fenced_observation(observation: &Observation, max_chars: usize) -> String {
    let fence_chars = FENCE_OPEN.len() + FENCE_CLOSE.len();
    let budget = max_chars.saturating_sub(fence_chars).max(160);
    let compact = observation.compact_json(budget);
    format!("{FENCE_OPEN}{compact}{FENCE_CLOSE}")
}

/// Header/notice outside the untrusted fence plus the bounded compact
/// observation inside it; the total never exceeds [`MAX_TOOL_TEXT_CHARS`].
fn build_text(prefix: &str, observation: Option<&Observation>) -> String {
    let prefix = bounded_text(prefix, 600);
    match observation {
        Some(observation) => {
            let remaining = MAX_TOOL_TEXT_CHARS
                .saturating_sub(prefix.chars().count())
                .saturating_sub(1)
                .max(220);
            let fenced = fenced_observation(observation, remaining);
            let mut text = String::with_capacity(prefix.len() + 1 + fenced.len());
            text.push_str(&prefix);
            text.push('\n');
            text.push_str(&fenced);
            if text.chars().count() > MAX_TOOL_TEXT_CHARS {
                text = text.chars().take(MAX_TOOL_TEXT_CHARS).collect();
            }
            text
        }
        None => prefix,
    }
}

/// Model-driven saved-login phase state. `Prepared` means the host filled the
/// saved credential and the model chooses the submit control; `Submitted`
/// means a model-chosen submit was accepted and the host is in its bounded
/// structural settle wait; `Done` means the login page was left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SavedLoginPhase {
    Prepared,
    Submitted,
    Done,
}

enum SavedLoginPrepOutcome {
    Unavailable,
    Prepared(Observation),
    Failed {
        reason: String,
        observation: Observation,
    },
}

/// Bounded still-login notice returned to the model after a model-chosen
/// submit/settle where the page is still a login form. The model judges error,
/// verification or handoff from the actual page content.
fn still_login_notice(remaining: u32) -> String {
    bounded_text(
        &format!(
            "提交后页面仍显示登录表单，请根据页面内容判断错误/验证/是否需要 handoff；可再次选择提交控件（剩余 {remaining} 次）或调用 structured_output handoff"
        ),
        180,
    )
}

/// Verify a re-observed login page is still the same document and exact
/// origin, has a usable document/snapshot guard, carries no captcha/OTP and
/// maps the same deterministic field slots; returns the fresh slot->ref plan
/// so every host fill/submit binds to the latest snapshot guard.
fn verified_login_fills(
    fresh: &Observation,
    base_document_id: &str,
    saved: &SavedCredential,
    planned: &[SavedCredentialFill],
) -> Result<Vec<SavedCredentialFill>, String> {
    let origin = observation::credential_site(&fresh.url).map(|(site, _)| site);
    if origin.as_deref() != Some(saved.site()) {
        return Err("登录页来源已变化，已中止自动填写/提交，交还用户".to_string());
    }
    if fresh.page_guard().is_none() {
        return Err("登录页缺少文档/快照守卫，已中止自动填写/提交，交还用户".to_string());
    }
    if fresh.document_id != base_document_id {
        return Err("登录页文档已变化，已中止自动填写/提交，交还用户".to_string());
    }
    if fresh.has_captcha || fresh.has_verification_field() {
        return Err("登录页出现验证码/二次验证，已中止自动登录，交还用户".to_string());
    }
    let fresh_fills = saved
        .fill_refs_for_observation(fresh)
        .map_err(|_| "登录页字段已变化，已中止自动填写/提交，交还用户".to_string())?;
    let same_plan = fresh_fills.len() == planned.len()
        && fresh_fills.iter().zip(planned).all(|(fresh, planned)| {
            fresh.key == planned.key
                && fresh.field_type == planned.field_type
                && fresh.required == planned.required
                && fresh.secret == planned.secret
        });
    if !same_plan {
        return Err("登录页字段已变化，已中止自动填写/提交，交还用户".to_string());
    }
    Ok(fresh_fills)
}

/// The pure safety state machine over an injected `Host`. Tests drive it with
/// a fake host; production wraps `AppHost`.
pub(super) struct OperatorCore<H: Host> {
    host: H,
    limits: Limits,
    tab_id: String,
    observation: Option<Observation>,
    forced_handoff: Option<String>,
    /// Latest sanitized credential metadata (site + observed field metadata,
    /// never values) from login observations. Exposed as a handoff card by
    /// `credential_request()` only when no exact-origin saved credential
    /// exists, and as `credential_update_request()` for a model-requested
    /// `requestCredential:true` update handoff.
    credential_request: Option<Value>,
    steps: u64,
    last_progress: Option<OperatorProgress>,
    cleaned: bool,
    /// Host catalog database used for exact-origin saved credential lookup;
    /// `None` disables reuse and preserves the existing password handoff.
    credential_database: Option<PathBuf>,
    /// Whether the exact-origin saved credential presence was already checked
    /// once for this task (never re-read/decrypt every snapshot).
    saved_credential_checked: bool,
    /// True once the user already supplied/saved a credential for the exact
    /// origin of this task's login page. Then no host handoff attaches an
    /// automatic credential card; only the model may request an update.
    saved_credential_present: bool,
    /// The single loaded saved credential kept between the presence check and
    /// `prepare_saved_login` (host memory only, never serialized/logged).
    saved_credential: Option<SavedCredential>,
    /// At most one saved-credential host fill attempt per browser task/page.
    saved_login_attempted: bool,
    /// Model-driven saved-login phase (Prepared/Submitted/Done) when a saved
    /// credential is driving this login page; `None` otherwise.
    saved_login_phase: Option<SavedLoginPhase>,
    /// Bounded model-chosen submit clicks/presses for this login page/task.
    saved_login_submit_attempts: u32,
    /// Latest observation that showed a password field; kept so a
    /// later verification/captcha page can still attach a fresh credential
    /// request from the real login form (never values).
    last_login_observation: Option<Observation>,
    /// One-shot safe notice consumed by the next tool response/progress.
    saved_login_notice: Option<String>,
    /// Optional ARCH-03 collaboration sink (opt-in). When `None` this core
    /// keeps the exact legacy behavior (saved credential fill, forced handoff
    /// cards and the existing tests).
    collaboration: Option<Arc<dyn OperatorCollaboration>>,
    /// Bounded wait for a supervisor credential decision / host credential
    /// notice after the operator reported `auth_required` (tests use zero).
    collab_auth_wait: Duration,
    /// Pending collaborative auth request guarded against duplicate emission.
    collab_auth: Option<CollabAuthPending>,
    /// Queued bounded supervisor notices carried into the next tool response.
    collab_notices: VecDeque<String>,
}

/// Pending collaborative auth request (request id + exact origin).
#[derive(Debug, Clone)]
struct CollabAuthPending {
    request_id: String,
    origin: String,
}

/// Outcome of one collaborative auth wait for supervisor/host deliveries.
enum CollabAuthOutcome {
    Filled,
    VerificationRequired,
    Rejected,
    Unavailable,
    TakeOver,
    Cancelled,
    Stop(Option<String>),
    TimedOut,
}

impl<H: Host> OperatorCore<H> {
    pub(super) fn new(host: H, limits: Limits) -> Self {
        Self::with_credentials(host, limits, None)
    }

    pub(super) fn with_credentials(
        host: H,
        limits: Limits,
        credential_database: Option<PathBuf>,
    ) -> Self {
        let tab_id = host.tab_id().to_string();
        Self {
            host,
            limits,
            tab_id,
            observation: None,
            forced_handoff: None,
            credential_request: None,
            steps: 0,
            last_progress: None,
            cleaned: false,
            credential_database,
            saved_credential_checked: false,
            saved_credential_present: false,
            saved_credential: None,
            saved_login_attempted: false,
            saved_login_phase: None,
            saved_login_submit_attempts: 0,
            last_login_observation: None,
            saved_login_notice: None,
            collaboration: None,
            collab_auth_wait: default_collab_auth_wait(),
            collab_auth: None,
            collab_notices: VecDeque::new(),
        }
    }

    /// Attaches the ARCH-03 collaboration sink (opt-in). Without a sink the
    /// core keeps its exact legacy behavior and emits no collaboration events.
    pub(super) fn with_collaboration(
        mut self,
        collaboration: Arc<dyn OperatorCollaboration>,
    ) -> Self {
        self.collaboration = Some(collaboration);
        self
    }

    /// Sets the bounded auth wait used after emitting `auth_required` (tests
    /// use a zero wait to fail closed without blocking).
    pub(super) fn with_collab_auth_wait(mut self, wait: Duration) -> Self {
        self.collab_auth_wait = wait;
        self
    }

    fn emit_collab_event(&self, event: OperatorEvent) {
        if let Some(collaboration) = &self.collaboration {
            collaboration.emit_operator_event(event);
        }
    }

    fn queue_collab_notice(&mut self, text: &str) {
        let cleaned = bounded_text(text, MAX_COLLAB_NOTICE_CHARS);
        if cleaned.is_empty() {
            return;
        }
        while self.collab_notices.len() >= MAX_COLLAB_SUPERVISOR_NOTICES {
            self.collab_notices.pop_front();
        }
        self.collab_notices.push_back(cleaned);
    }

    /// Collaboration observation hook: emits the page report, requests auth
    /// collaboration on login/verification pages (waiting boundedly for a
    /// supervisor decision or host credential notice) and otherwise drains one
    /// queued supervisor command. Returns `None` when the page is handed back
    /// to the normal response path.
    fn handle_collab_observation(
        &mut self,
        method: &str,
        observation: &Observation,
    ) -> Option<(u16, Value)> {
        if self.collaboration.is_none() {
            return None;
        }
        let reason = if observation.has_captcha || observation.has_verification_field() {
            Some(AuthRequiredReason::VerificationRequired)
        } else if observation.has_password {
            match self.saved_login_phase {
                None => Some(AuthRequiredReason::CredentialsMissing),
                Some(SavedLoginPhase::Done) => Some(AuthRequiredReason::ManualTakeover),
                Some(SavedLoginPhase::Prepared | SavedLoginPhase::Submitted) => None,
            }
        } else {
            None
        };
        if let Some(reason) = reason {
            return self.handle_collab_auth(method, observation, reason);
        }
        self.drain_collab_inbox_once(method)
    }

    fn drain_collab_inbox_once(&mut self, method: &str) -> Option<(u16, Value)> {
        let collaboration = self.collaboration.clone()?;
        let Some(delivery) = collaboration.wait_for_delivery(Duration::ZERO) else {
            return None;
        };
        match delivery.payload {
            OperatorInbound::Command { command } => match command {
                SupervisorCommand::Continue { instruction } => {
                    let notice = supervisor_continue_notice(instruction);
                    self.queue_collab_notice(&notice);
                    None
                }
                SupervisorCommand::Steer { instruction } => {
                    let notice = supervisor_steer_notice(&instruction);
                    self.queue_collab_notice(&notice);
                    None
                }
                SupervisorCommand::Answer { text, .. } => {
                    let notice = format!(
                        "supervisor: answer: {}",
                        bounded_text(&text, MAX_COLLAB_NOTICE_CHARS)
                    );
                    self.queue_collab_notice(&notice);
                    None
                }
                // No pending auth request: decisions cannot stop this operator.
                SupervisorCommand::AuthDecision { .. } => None,
                SupervisorCommand::Stop { reason } => {
                    let reason = supervisor_stop_reason(reason);
                    let observation = self.observation.clone();
                    Some(self.force_handoff(method, &reason, observation))
                }
            },
            OperatorInbound::HostNotice { .. } => None,
        }
    }

    fn handle_collab_auth(
        &mut self,
        method: &str,
        observation: &Observation,
        reason: AuthRequiredReason,
    ) -> Option<(u16, Value)> {
        let fallback_reason = || {
            observation
                .requires_handoff()
                .unwrap_or_else(|| String::from(LOGIN_HANDOFF_REASON))
        };
        let Some((origin, _display)) = collab::observation_site(observation) else {
            let reason = fallback_reason();
            return Some(self.force_handoff(method, &reason, Some(observation.clone())));
        };
        let request_id = collab::next_auth_request_id(&self.tab_id);
        let Some(event) = collab::auth_required_event(observation, &request_id, reason) else {
            let reason = fallback_reason();
            return Some(self.force_handoff(method, &reason, Some(observation.clone())));
        };
        self.emit_collab_event(event);
        self.collab_auth = Some(CollabAuthPending { request_id, origin });
        let outcome = self.wait_collab_auth_delivery();
        self.collab_auth = None;
        match outcome {
            CollabAuthOutcome::Filled => {
                self.saved_login_phase = Some(SavedLoginPhase::Prepared);
                self.saved_login_submit_attempts = 0;
                self.last_login_observation = Some(observation.clone());
                self.saved_login_notice = Some(bounded_text(
                    &format!(
                        "supervisor: host filled saved credential fields；{COLLAB_CREDENTIAL_FILLED_NOTICE}"
                    ),
                    480,
                ));
                None
            }
            CollabAuthOutcome::VerificationRequired => {
                let reason =
                    String::from("页面需要人工验证/接管，已保留同一页面等待用户在页面上完成验证");
                Some(self.force_handoff(method, &reason, Some(observation.clone())))
            }
            CollabAuthOutcome::TakeOver => {
                let reason = String::from("supervisor: take over，已保留同一页面供用户接管");
                Some(self.force_handoff(method, &reason, Some(observation.clone())))
            }
            CollabAuthOutcome::Cancelled => {
                let reason = String::from("supervisor canceled the auth request，已保留同一页面");
                Some(self.force_handoff(method, &reason, Some(observation.clone())))
            }
            CollabAuthOutcome::Rejected => {
                let reason = String::from(
                    "已保存凭证被目标站点拒绝，需要 supervisor 决定；页面已保留且不再自动重试",
                );
                Some(self.force_handoff(method, &reason, Some(observation.clone())))
            }
            CollabAuthOutcome::Unavailable => {
                let reason = String::from(
                    "宿主无法注入凭证或页面状态已变化，页面已保留供 supervisor 决定",
                );
                Some(self.force_handoff(method, &reason, Some(observation.clone())))
            }
            CollabAuthOutcome::Stop(reason) => {
                let reason = supervisor_stop_reason(reason);
                Some(self.force_handoff(method, &reason, Some(observation.clone())))
            }
            CollabAuthOutcome::TimedOut => {
                let base = match reason {
                    AuthRequiredReason::VerificationRequired => String::from(
                        "页面需要人工验证/接管，等待 supervisor 决定超时，已保留同一页面供用户接管",
                    ),
                    _ => String::from(
                        "等待 supervisor 凭证决定或宿主凭证填写超时，已保留同一页面供用户接管",
                    ),
                };
                let reason = self.saved_credential_handoff_reason(&base);
                Some(self.force_handoff(method, &reason, Some(observation.clone())))
            }
        }
    }

    fn wait_collab_auth_delivery(&mut self) -> CollabAuthOutcome {
        let Some(pending) = self.collab_auth.clone() else {
            return CollabAuthOutcome::TimedOut;
        };
        let deadline = Instant::now() + self.collab_auth_wait;
        let mut processed = 0usize;
        loop {
            if processed >= MAX_COLLAB_WAIT_DELIVERIES {
                return CollabAuthOutcome::TimedOut;
            }
            let Some(collaboration) = self.collaboration.clone() else {
                return CollabAuthOutcome::TimedOut;
            };
            let remaining = deadline.saturating_duration_since(Instant::now());
            let Some(delivery) = collaboration.wait_for_delivery(remaining) else {
                return CollabAuthOutcome::TimedOut;
            };
            processed = processed.saturating_add(1);
            match delivery.payload {
                OperatorInbound::HostNotice { notice } => match notice {
                    HostCredentialNotice::CredentialFilled {
                        request_id,
                        origin,
                        ..
                    } => {
                        if origin == pending.origin || request_id.as_str() == pending.request_id {
                            return CollabAuthOutcome::Filled;
                        }
                    }
                    HostCredentialNotice::CredentialUnavailable {
                        request_id,
                        origin,
                        ..
                    } => {
                        if origin == pending.origin || request_id.as_str() == pending.request_id {
                            return CollabAuthOutcome::Unavailable;
                        }
                    }
                    HostCredentialNotice::CredentialRejected { request_id, origin } => {
                        if origin == pending.origin || request_id.as_str() == pending.request_id {
                            return CollabAuthOutcome::Rejected;
                        }
                    }
                    HostCredentialNotice::VerificationRequired {
                        request_id,
                        origin,
                        ..
                    } => {
                        if origin == pending.origin || request_id.as_str() == pending.request_id {
                            return CollabAuthOutcome::VerificationRequired;
                        }
                    }
                },
                OperatorInbound::Command { command } => match command {
                    SupervisorCommand::Stop { reason } => {
                        return CollabAuthOutcome::Stop(reason);
                    }
                    SupervisorCommand::AuthDecision { decision, .. } => match decision {
                        AuthDecisionKind::TakeOver => return CollabAuthOutcome::TakeOver,
                        AuthDecisionKind::Cancel => return CollabAuthOutcome::Cancelled,
                        AuthDecisionKind::UseVault | AuthDecisionKind::AskUser => {}
                    },
                    SupervisorCommand::Continue { instruction } => {
                        let notice = supervisor_continue_notice(instruction);
                        self.queue_collab_notice(&notice);
                    }
                    SupervisorCommand::Steer { instruction } => {
                        let notice = supervisor_steer_notice(&instruction);
                        self.queue_collab_notice(&notice);
                    }
                    SupervisorCommand::Answer { text, .. } => {
                        let notice = format!(
                            "supervisor: answer: {}",
                            bounded_text(&text, MAX_COLLAB_NOTICE_CHARS)
                        );
                        self.queue_collab_notice(&notice);
                    }
                },
            }
        }
    }

    /// Reports the child's structured terminal outcome to the collaboration
    /// sink when attached. Returns `false` in legacy mode (no sink attached).
    pub(super) fn report_collaboration_terminal(&self, outcome: &str, text: &str) -> bool {
        let Some(collaboration) = &self.collaboration else {
            return false;
        };
        collaboration.emit_operator_event(collab::terminal_event(outcome, text));
        true
    }

    pub(super) fn tab_id(&self) -> &str {
        &self.tab_id
    }

    pub(super) fn steps(&self) -> u64 {
        self.steps
    }

    pub(super) fn forced_handoff(&self) -> Option<String> {
        self.forced_handoff.clone()
    }

    /// Sanitized credential metadata a host handoff may attach as a card.
    /// Suppressed once an exact-origin saved credential exists: the user
    /// already supplied credentials, so host handoffs never ask again.
    pub(super) fn credential_request(&self) -> Option<Value> {
        if self.saved_credential_present {
            None
        } else {
            self.credential_request.clone()
        }
    }

    /// Latest sanitized credential metadata (site + observed field metadata,
    /// never values) kept for a model-requested credential update handoff.
    pub(super) fn credential_update_request(&self) -> Option<Value> {
        self.credential_request.clone()
    }

    /// Whether an exact-origin saved credential exists for this task.
    pub(super) fn saved_credential_present(&self) -> bool {
        self.saved_credential_present
    }

    pub(super) fn last_progress(&self) -> Option<OperatorProgress> {
        self.last_progress.clone()
    }

    pub(super) fn is_cleaned(&self) -> bool {
        self.cleaned
    }

    /// Close only the owned tab once; idempotent (first call wins).
    pub(super) fn close_owned(&mut self, keep_open: bool) {
        if self.cleaned {
            return;
        }
        self.cleaned = true;
        // Restore the normal auto-hide overlay before the tab is closed or
        // kept open for the user, so a handed-back tab is an ordinary tab.
        self.host.set_persistent_pointer(false);
        self.host.cleanup(&self.tab_id, keep_open);
    }

    /// Observe through the host, then best-effort re-assert the persistent
    /// pointer overlay. Observations only succeed after the current document's
    /// page runtime answered, so this shows the pointer on the first snapshot
    /// and re-enables it after every action, navigation or reload. A pointer
    /// failure is dropped and retried on the next observation.
    ///
    /// Transient page-load/snapshot-timeout/channel-silence/navigation errors
    /// are retried at most [`MAX_OBSERVATION_RETRIES`] times with a short
    /// bounded delay; safety/lost/hidden/tab-gate/host-block failures are never
    /// retried (the host block is rechecked before every retry).
    fn observe_with_pointer(&mut self) -> Result<Observation, String> {
        let mut retries = 0u32;
        loop {
            let outcome = self.host.observe(&self.tab_id, &self.limits);
            match outcome {
                Ok(observation) => {
                    self.host.set_persistent_pointer(true);
                    return Ok(observation);
                }
                Err(error) => {
                    if !classify_observation_failure(&error).is_transient()
                        || retries >= MAX_OBSERVATION_RETRIES
                        || self.host_block_reason().is_some()
                    {
                        return Err(error);
                    }
                    retries = retries.saturating_add(1);
                    std::thread::sleep(Duration::from_millis(OBSERVATION_RETRY_DELAY_MS));
                    if self.host_block_reason().is_some() {
                        return Err(error);
                    }
                }
            }
        }
    }

    fn host_block_reason(&mut self) -> Option<String> {
        match self.host.check(&self.tab_id) {
            TabState::Ready => None,
            TabState::Lost(reason) => Some(reason),
            TabState::Hidden(reason) => Some(format!("{reason}，已暂停网页动作")),
        }
    }

    /// Check the exact-origin saved credential presence at most once per task
    /// on the first password-bearing observation. The loaded value stays in
    /// host memory only (`self.saved_credential`) so `prepare_saved_login` does
    /// not decrypt again on every snapshot; later observations only read the
    /// cached boolean.
    fn note_saved_credential_presence(&mut self, observation: &Observation) {
        if self.saved_credential_checked || !observation.has_password {
            return;
        }
        self.saved_credential_checked = true;
        let loaded =
            SavedCredential::for_observation(self.credential_database.as_deref(), observation);
        self.saved_credential_present = loaded.is_some();
        self.saved_credential = loaded;
    }

    /// Handoff reason for this core. With an exact-origin saved credential
    /// present, the legacy re-login phrase becomes an "auto-login incomplete"
    /// message and every forced handoff states that the saved credential is
    /// safe and the kept page is for takeover; the user is never asked to
    /// re-enter the same account/password or fill a card.
    fn saved_credential_handoff_reason(&self, reason: &str) -> String {
        if !self.saved_credential_present {
            return reason.to_string();
        }
        if reason.contains(SAVED_CREDENTIAL_TAKEOVER_NOTICE) {
            return reason.to_string();
        }
        let base = if reason == LOGIN_HANDOFF_REASON {
            SAVED_CREDENTIAL_LOGIN_INCOMPLETE_REASON
        } else {
            reason
        };
        format!("{base}；{SAVED_CREDENTIAL_TAKEOVER_NOTICE}")
    }

    fn record_progress(
        &mut self,
        method: &str,
        ok: bool,
        observation: Option<&Observation>,
        notice: Option<&str>,
    ) {
        let (title, url) = match observation {
            Some(observation) => (
                bounded_text(&observation.title, MAX_PROGRESS_TITLE_CHARS),
                redacted_url(&observation.url, MAX_PROGRESS_URL_CHARS),
            ),
            None => (String::new(), String::new()),
        };
        self.last_progress = Some(OperatorProgress {
            method: bounded_method(method),
            ok,
            title,
            url,
            steps: self.steps,
            notice: notice.map(|text| bounded_text(text, 160)),
        });
        if let Some(collaboration) = &self.collaboration {
            collaboration.emit_operator_event(collab::progress_event(
                method,
                ok,
                observation,
                notice,
            ));
        }
    }

    fn handoff_payload(&mut self, method: &str, reason: &str) -> (u16, Value) {
        let reason = match bounded_text(reason, MAX_REASON_CHARS) {
            empty if empty.is_empty() => "浏览器操作需要用户接管".to_string(),
            cleaned => cleaned,
        };
        let prefix = format!(
            "HANDOFF REQUIRED: {reason}. 停止网页操作，并调用 structured_output 输出 outcome \"handoff\"。"
        );
        let observation = self.observation.clone();
        let text = build_text(&prefix, observation.as_ref());
        self.record_progress(method, false, observation.as_ref(), None);
        (
            200,
            json!({
                "ok": true,
                "handoff": true,
                "reason": reason,
                "text": text,
                "details": {
                    "step": self.steps,
                    "method": bounded_method(method),
                    "handoff": true,
                },
            }),
        )
    }

    /// Force a handoff: keep the first reason, record the observation and the
    /// latest sanitized credential metadata when the page shows a password
    /// field, and answer with a bounded handoff-required response. A card is
    /// attached by [`Self::credential_request`] only when no exact-origin
    /// saved credential exists, so a user who already supplied credentials is
    /// never asked again.
    pub(super) fn force_handoff(
        &mut self,
        method: &str,
        reason: &str,
        observation: Option<Observation>,
    ) -> (u16, Value) {
        if let Some(observation) = observation {
            if observation.has_password
                && self.collaboration.is_none()
                && let Some(request) = observation.credential_request("", unix_millis())
            {
                self.credential_request = Some(request);
            }
            self.observation = Some(observation);
        }
        let reason = match self.forced_handoff.clone() {
            Some(existing) => existing,
            None => {
                let stored = match bounded_text(reason, MAX_REASON_CHARS) {
                    empty if empty.is_empty() => "浏览器操作需要用户接管".to_string(),
                    cleaned => cleaned,
                };
                self.forced_handoff = Some(stored.clone());
                stored
            }
        };
        self.handoff_payload(method, &reason)
    }

    fn tool_error(&mut self, method: &str, code: &str, message: &str) -> (u16, Value) {
        let code = bounded_code(code);
        let message = bounded_text(message, MAX_ERROR_CHARS);
        let text = bounded_text(
            &format!(
                "browser action failed ({code}): {message}. 页面状态未确认成功；请根据最新观察调整，不要假定成功。"
            ),
            MAX_TOOL_TEXT_CHARS,
        );
        let observation = self.observation.clone();
        self.record_progress(method, false, observation.as_ref(), None);
        (
            200,
            json!({
                "ok": false,
                "code": code,
                "error": message,
                "text": text,
                "details": {
                    "step": self.steps,
                    "method": bounded_method(method),
                    "handoff": false,
                },
            }),
        )
    }

    fn ok_response(
        &mut self,
        method: &str,
        observation: &Observation,
        refreshed: bool,
    ) -> (u16, Value) {
        let mut notice_parts: Vec<String> = Vec::new();
        if let Some(notice) = self.saved_login_notice.take() {
            notice_parts.push(notice);
        }
        while let Some(notice) = self.collab_notices.pop_front() {
            notice_parts.push(notice);
        }
        let notice = if notice_parts.is_empty() {
            None
        } else {
            Some(bounded_text(&notice_parts.join("；"), 480))
        };
        let prefix = match notice.as_deref() {
            Some(notice) => format!("browser: {method} ok step={} ({notice})", self.steps),
            None => format!("browser: {method} ok step={}", self.steps),
        };
        let text = build_text(&prefix, Some(observation));
        self.record_progress(method, true, Some(observation), notice.as_deref());
        (
            200,
            json!({
                "ok": true,
                "handoff": false,
                "text": text,
                "details": {
                    "step": self.steps,
                    "method": bounded_method(method),
                    "refreshed": refreshed,
                },
            }),
        )
    }

    /// Accept a fresh observation: store it, derive a credential request when
    /// the page has password fields, re-check host state and structural handoff rules.
    ///
    /// Saved-login flow is model-planned: when an exact-origin saved host
    /// credential exists, the host only loads/fills it once and returns the
    /// filled observation with a bounded notice; the browser-operator model
    /// chooses submit controls and judges the result from the page. The host
    /// forces handoff only on structural host blocks: captcha, verification
    /// fields, invalid URLs, a host block, or the bounded submit-attempt cap.
    fn accept_observation(
        &mut self,
        method: &str,
        observation: Observation,
    ) -> Option<(u16, Value)> {
        if let Some(collaboration) = &self.collaboration {
            collaboration.emit_operator_event(collab::page_report_event(&observation));
        }
        if observation.has_password {
            self.note_saved_credential_presence(&observation);
            if self.collaboration.is_none()
                && let Some(request) = observation.credential_request("", unix_millis())
            {
                self.credential_request = Some(request);
            }
            self.last_login_observation = Some(observation.clone());
        }
        let password_handoff = observation.requires_handoff();
        self.observation = Some(observation.clone());
        if let Some(reason) = self.host_block_reason() {
            return Some(self.force_handoff(method, &reason, None));
        }
        if self.collaboration.is_some()
            && let Some(response) = self.handle_collab_observation(method, &observation)
        {
            return Some(response);
        }
        let phase = self.saved_login_phase;
        if observation.has_captcha {
            return Some(self.force_structured_login_handoff(
                method,
                "页面出现验证码/人机验证，需要用户接管",
                &observation,
            ));
        }
        if observation.has_verification_field()
            && matches!(
                phase,
                Some(SavedLoginPhase::Prepared | SavedLoginPhase::Submitted)
            )
        {
            return Some(self.force_structured_login_handoff(
                method,
                "页面出现验证码/二次验证字段，需要用户接管",
                &observation,
            ));
        }
        if observation.has_password {
            match phase {
                Some(SavedLoginPhase::Prepared | SavedLoginPhase::Submitted) => {
                    // The model is driving: read-only observations and its
                    // structurally validated submit actions are allowed; no
                    // password-field/keyword handoff here.
                    None
                }
                Some(SavedLoginPhase::Done) => {
                    let base = if self.saved_credential_present {
                        String::from("页面再次要求登录，需要用户接管")
                    } else {
                        password_handoff
                            .unwrap_or_else(|| String::from(LOGIN_HANDOFF_REASON))
                    };
                    Some(self.force_structured_login_handoff(method, &base, &observation))
                }
                None => {
                    if !self.saved_login_attempted {
                        match self.prepare_saved_login(&observation) {
                            SavedLoginPrepOutcome::Unavailable => {
                                let base = if self.saved_credential_present {
                                    String::from(SAVED_CREDENTIAL_LOGIN_INCOMPLETE_REASON)
                                } else {
                                    password_handoff
                                        .unwrap_or_else(|| String::from(LOGIN_HANDOFF_REASON))
                                };
                                let reason = self.saved_credential_handoff_reason(&base);
                                Some(self.force_handoff(method, &reason, None))
                            }
                            SavedLoginPrepOutcome::Prepared(filled) => {
                                if let Some(request) =
                                    filled.credential_request("", unix_millis())
                                {
                                    self.credential_request = Some(request);
                                }
                                self.last_login_observation = Some(filled.clone());
                                self.saved_login_phase = Some(SavedLoginPhase::Prepared);
                                self.saved_login_notice =
                                    Some(SAVED_LOGIN_PREPARED_NOTICE.to_owned());
                                self.observation = Some(filled);
                                None
                            }
                            SavedLoginPrepOutcome::Failed {
                                reason,
                                observation,
                            } => Some(self.force_structured_login_handoff(
                                method,
                                &reason,
                                &observation,
                            )),
                        }
                    } else {
                        let base = if self.saved_credential_present {
                            String::from(SAVED_CREDENTIAL_LOGIN_INCOMPLETE_REASON)
                        } else {
                            password_handoff
                                .unwrap_or_else(|| String::from(LOGIN_HANDOFF_REASON))
                        };
                        let reason = self.saved_credential_handoff_reason(&base);
                        Some(self.force_handoff(method, &reason, None))
                    }
                }
            }
        } else {
            match phase {
                Some(SavedLoginPhase::Prepared | SavedLoginPhase::Submitted) => {
                    if observation::credential_site(&observation.url).is_none() {
                        return Some(self.force_structured_login_handoff(
                            method,
                            "页面地址无效，无法确认登录结果，需要用户接管",
                            &observation,
                        ));
                    }
                    self.saved_login_phase = Some(SavedLoginPhase::Done);
                    self.credential_request = None;
                    self.last_login_observation = None;
                    self.saved_login_notice = None;
                    None
                }
                Some(SavedLoginPhase::Done) | None => match password_handoff {
                    Some(reason) => Some(self.force_handoff(method, &reason, None)),
                    None => None,
                },
            }
        }
    }

    /// Force a structural login handoff with fresh host-derived sanitized
    /// credential metadata from the latest login observation (never values),
    /// a saved-credential-aware reason, and no auto-attached card once an
    /// exact-origin saved credential exists.
    fn force_structured_login_handoff(
        &mut self,
        method: &str,
        reason: &str,
        latest: &Observation,
    ) -> (u16, Value) {
        let reason = self.saved_credential_handoff_reason(reason);
        if let Some(collaboration) = &self.collaboration {
            if reason == SAVED_LOGIN_SUBMIT_CAP_REASON {
                let request_id = collab::next_auth_request_id(&self.tab_id);
                if let Some(event) = collab::auth_required_event(
                    latest,
                    &request_id,
                    AuthRequiredReason::CredentialsRejected,
                ) {
                    collaboration.emit_operator_event(event);
                }
            }
        } else {
            let fresh = if latest.has_password {
                latest.credential_request("", unix_millis())
            } else {
                self.last_login_observation
                    .as_ref()
                    .filter(|observation| observation.has_password)
                    .and_then(|observation| observation.credential_request("", unix_millis()))
            };
            if let Some(request) = fresh {
                self.credential_request = Some(request);
            }
        }
        self.force_handoff(method, &reason, Some(latest.clone()))
    }

    /// Host-only saved-credential fill preparation. Returns `Unavailable`
    /// without touching the host when the store/credential is absent, invalid
    /// or the page is not an eligible exact-origin login page. Once host fills
    /// begin, `saved_login_attempted` is set so one page/task never fills
    /// twice; the host never clicks/submits here and never keyword-classifies
    /// the page. The filled (pre-submit verified) observation is returned to
    /// the model for submit planning.
    fn prepare_saved_login(&mut self, base: &Observation) -> SavedLoginPrepOutcome {
        // The presence check loaded the credential once for this task; reuse
        // it here (no second decrypt). The reload fallback only covers a
        // direct call that bypassed the observation-time check.
        let saved = match self.saved_credential.take() {
            Some(saved) => saved,
            None => {
                let Some(saved) =
                    SavedCredential::for_observation(self.credential_database.as_deref(), base)
                else {
                    return SavedLoginPrepOutcome::Unavailable;
                };
                self.saved_credential_present = true;
                saved
            }
        };
        let fills = match saved.fill_refs_for_observation(base) {
            Ok(fills) => fills,
            Err(_) => return SavedLoginPrepOutcome::Unavailable,
        };
        if base.page_guard().is_none() || base.document_id.is_empty() {
            self.saved_login_attempted = true;
            return SavedLoginPrepOutcome::Failed {
                reason: String::from("登录页缺少文档/快照守卫，未自动填写"),
                observation: base.clone(),
            };
        }
        let base_document_id = base.document_id.clone();
        self.saved_login_attempted = true;
        self.saved_login_submit_attempts = 0;

        for fill in &fills {
            let mut attempt = 1u32;
            loop {
                if let Some(reason) = self.host_block_reason() {
                    return SavedLoginPrepOutcome::Failed {
                        reason,
                        observation: base.clone(),
                    };
                }
                let fresh = match self.observe_with_pointer() {
                    Ok(observation) => observation,
                    Err(error) => {
                        return SavedLoginPrepOutcome::Failed {
                            reason: format!(
                                "自动填写前无法重新观察登录页（{}），已安全中止",
                                bounded_text(&error, 120)
                            ),
                            observation: base.clone(),
                        };
                    }
                };
                if let Some(reason) = self.host_block_reason() {
                    return SavedLoginPrepOutcome::Failed {
                        reason,
                        observation: fresh,
                    };
                }
                let fresh_fills =
                    match verified_login_fills(&fresh, &base_document_id, &saved, &fills) {
                        Ok(fresh_fills) => fresh_fills,
                        Err(reason) => {
                            return SavedLoginPrepOutcome::Failed {
                                reason,
                                observation: fresh,
                            };
                        }
                    };
                let Some(fresh_fill) =
                    fresh_fills.iter().find(|candidate| candidate.key == fill.key)
                else {
                    return SavedLoginPrepOutcome::Failed {
                        reason: String::from("登录页字段已变化，已中止自动填写"),
                        observation: fresh,
                    };
                };
                let step = Step {
                    method: String::from("fill"),
                    params: json!({ "ref": fresh_fill.ref_id, "value": fresh_fill.value }),
                    tab_id: self.tab_id.clone(),
                };
                let reply = self.host.execute(&step);
                if let Some(reason) = self.host_block_reason() {
                    return SavedLoginPrepOutcome::Failed {
                        reason,
                        observation: fresh,
                    };
                }
                if reply.get("ok").and_then(Value::as_bool) == Some(true) {
                    break;
                }
                if attempt >= MAX_SAVED_LOGIN_FILL_ATTEMPTS {
                    return SavedLoginPrepOutcome::Failed {
                        reason: String::from(SAVED_LOGIN_FILL_FAILED_REASON),
                        observation: fresh,
                    };
                }
                // Bounded retry: the next loop re-observes and re-validates
                // the same document/origin/fields before retrying this fill.
                attempt = attempt.saturating_add(1);
            }
        }

        // Existing fresh pre-submit verification: same document, exact origin,
        // guard present, no captcha/OTP and same deterministic field slots. The
        // fresh filled observation is returned to the model for submit planning.
        if let Some(reason) = self.host_block_reason() {
            return SavedLoginPrepOutcome::Failed {
                reason,
                observation: base.clone(),
            };
        }
        let fresh = match self.observe_with_pointer() {
            Ok(observation) => observation,
            Err(error) => {
                return SavedLoginPrepOutcome::Failed {
                    reason: format!(
                        "自动填写后无法重新观察登录页（{}），已安全中止，需要用户接管",
                        bounded_text(&error, 120)
                    ),
                    observation: base.clone(),
                };
            }
        };
        if let Some(reason) = self.host_block_reason() {
            return SavedLoginPrepOutcome::Failed {
                reason,
                observation: fresh,
            };
        }
        match verified_login_fills(&fresh, &base_document_id, &saved, &fills) {
            Ok(_) => SavedLoginPrepOutcome::Prepared(fresh),
            Err(reason) => SavedLoginPrepOutcome::Failed {
                reason,
                observation: fresh,
            },
        }
    }

    fn observation_failure(&mut self, method: &str, error: &str) -> (u16, Value) {
        let reason = self.host_block_reason().unwrap_or_else(|| {
            format!(
                "无法观察专属标签页面（{}），已安全暂停",
                bounded_text(error, 120)
            )
        });
        self.force_handoff(method, &reason, None)
    }

    /// Entry for one raw request body; the session handler locks the core and
    /// calls this. Bounded, never panics on malformed input.
    pub(super) fn handle_body(&mut self, body: &[u8]) -> (u16, Value) {
        if body.len() > MAX_REQUEST_BODY_BYTES {
            return (
                413,
                error_response("request_too_large", "request body exceeds limit"),
            );
        }
        let Ok(text) = std::str::from_utf8(body) else {
            return (
                400,
                error_response("bad_json", "request body must be UTF-8 JSON"),
            );
        };
        let request = match parse_request(text) {
            Ok(request) => request,
            Err(error) => return (error.status, error_response(error.code, &error.message)),
        };
        self.execute_request(request)
    }

    fn execute_request(&mut self, request: OperatorRequest) -> (u16, Value) {
        let method = request.method;
        let params = request.params;
        if self.cleaned {
            return (
                400,
                error_response("closed", "browser operator session is closed"),
            );
        }
        if let Some(reason) = self.forced_handoff.clone() {
            // After a forced handoff nothing is executed: no page actions, no
            // observation, no host check — only the bounded handoff answer.
            return self.handoff_payload(&method, &reason);
        }
        if self.steps >= MAX_OPERATOR_STEPS {
            let reason = format!(
                "browser-operator 达到步骤上限 {MAX_OPERATOR_STEPS}，已停止当前任务并保留同一页面供 supervisor/用户接管"
            );
            return self.force_handoff(&method, &reason, None);
        }
        if let Some(reason) = self.host_block_reason() {
            return self.force_handoff(&method, &reason, None);
        }
        let step = Step {
            method: method.clone(),
            params,
            tab_id: self.tab_id.clone(),
        };
        if plan::ACT_METHODS.contains(&method.as_str()) {
            self.execute_act(&method, &step)
        } else if method == "snapshot" {
            self.execute_snapshot(&method)
        } else {
            self.execute_read(&method, &step)
        }
    }

    fn execute_snapshot(&mut self, method: &str) -> (u16, Value) {
        let outcome = self.observe_with_pointer();
        self.steps = self.steps.saturating_add(1);
        match outcome {
            Ok(observation) => match self.accept_observation(method, observation) {
                Some(response) => response,
                None => {
                    let observation = self.observation.clone().expect("observation");
                    self.ok_response(method, &observation, true)
                }
            },
            Err(error) => self.observation_failure(method, &error),
        }
    }

    fn execute_read(&mut self, method: &str, step: &Step) -> (u16, Value) {
        if let Err(error) = preflight_step(&self.tab_id, step) {
            return (400, error_response("param_error", &error));
        }
        let reply = self.host.execute(step);
        self.steps = self.steps.saturating_add(1);
        if let Some(reason) = self.host_block_reason() {
            return self.force_handoff(method, &reason, None);
        }
        if reply.get("ok").and_then(Value::as_bool) != Some(true) {
            return match classify_bridge_failure(&reply) {
                FailureClass::Handoff(reason) => self.force_handoff(method, &reason, None),
                FailureClass::ToolError { code, message } => self.tool_error(method, &code, &message),
            };
        }
        // A successful read proves the page runtime answered; re-assert the
        // pointer in case a wait crossed a navigation.
        self.host.set_persistent_pointer(true);
        let mut observation = self.observation.clone().unwrap_or_default();
        observation.apply_reply(&reply, &self.limits);
        match self.accept_observation(method, observation) {
            Some(response) => response,
            None => {
                let observation = self.observation.clone().expect("observation");
                self.ok_response(method, &observation, true)
            }
        }
    }

    fn execute_act(&mut self, method: &str, step: &Step) -> (u16, Value) {
        // Every action starts from a fresh host observation of the owned tab:
        // it grounds refs/guard, re-checks password/captcha, and updates the
        // host page guard before `Host::execute` injects `__guard`.
        match self.observe_with_pointer() {
            Ok(observation) => {
                if let Some(response) = self.accept_observation(method, observation) {
                    return response;
                }
            }
            Err(error) => return self.observation_failure(method, &error),
        }
        if self.saved_login_notice.is_some() {
            // The host auto-filled the saved credential while grounding this
            // action; the child action was planned for the old login page, so
            // return the fresh filled observation instead of executing it.
            let observation = self.observation.clone().expect("observation");
            return self.ok_response(method, &observation, true);
        }
        if let Err(error) = preflight_step(&self.tab_id, step) {
            return (400, error_response("param_error", &error));
        }
        let login_phase_active = matches!(
            self.saved_login_phase,
            Some(SavedLoginPhase::Prepared | SavedLoginPhase::Submitted)
        );
        if login_phase_active {
            let observation = self.observation.clone().expect("observation");
            return self.execute_login_phase_act(method, step, &observation);
        }
        if let Some(reason) = plan::step_handoff_reason(step, self.observation.as_ref()) {
            return self.force_handoff(method, &reason, self.observation.clone());
        }
        if let Some(reason) = fill_sensitive_reason(step, self.observation.as_ref()) {
            return self.force_handoff(method, &reason, self.observation.clone());
        }
        let reply = self.host.execute(step);
        self.steps = self.steps.saturating_add(1);
        if let Some(reason) = self.host_block_reason() {
            return self.force_handoff(method, &reason, None);
        }
        if reply.get("ok").and_then(Value::as_bool) != Some(true) {
            return match classify_bridge_failure(&reply) {
                FailureClass::Handoff(reason) => self.force_handoff(method, &reason, None),
                FailureClass::ToolError { code, message } => self.tool_error(method, &code, &message),
            };
        }
        // A bound `navigate` returns as soon as the WebView starts loading and
        // a click/fill/press can start a navigation too. Wait (bounded) for
        // the new document to commit before re-observing so the model never
        // receives the previous document as the action result and a commit
        // race cannot turn into a forced handoff.
        if !self.host.wait_for_navigation_commit(method) {
            if let Some(reason) = self.host_block_reason() {
                return self.force_handoff(method, &reason, None);
            }
            if method == "navigate" {
                return self.tool_error(
                    method,
                    "navigation_timeout",
                    "页面导航在限定时间内未提交新文档（网络缓慢或页面阻塞），未确认新页面已打开；请稍后重试 snapshot 或 waitFor",
                );
            }
            // A landed click/fill/press whose page transition never committed
            // is ambiguous: hand off instead of inviting a duplicate action.
            return self.force_handoff(
                method,
                "动作后的页面导航未在限定时间内提交，未确认页面结果，需要用户接管",
                None,
            );
        }
        // Re-observe through the bound bridge after the change so the child
        // gets fresh refs and the host re-checks a sensitive page even when
        // the action navigated. Failure to re-observe fails closed to handoff.
        match self.observe_with_pointer() {
            Ok(observation) => match self.accept_observation(method, observation) {
                Some(response) => response,
                None => {
                    let observation = self.observation.clone().expect("observation");
                    self.ok_response(method, &observation, true)
                }
            },
            Err(error) => self.observation_failure(method, &error),
        }
    }

    /// Model-driven saved-login phase action handling. Only a structurally
    /// valid submit click/press is executed; any other action or an invalid
    /// target returns a normal tool error (no automatic handoff) so the model
    /// can re-observe and replan. The generic password/keyword handoff
    /// is bypassed only for this structurally allowed submit action.
    fn execute_login_phase_act(
        &mut self,
        method: &str,
        step: &Step,
        observation: &Observation,
    ) -> (u16, Value) {
        if !matches!(method, "click" | "press") {
            return self.tool_error(
                method,
                "login_action_blocked",
                "已保存凭证登录阶段只允许只读观察、提交控件 click 或在账号/密码输入框上 press Enter；请重新观察并选择登录提交控件",
            );
        }
        if let Err(reason) = operator_credentials::validate_model_login_action(step, observation) {
            return self.tool_error(method, "login_action_blocked", &reason);
        }
        if self.saved_login_submit_attempts >= MAX_SAVED_LOGIN_SUBMIT_ATTEMPTS {
            return self.force_structured_login_handoff(
                method,
                SAVED_LOGIN_SUBMIT_CAP_REASON,
                observation,
            );
        }
        self.saved_login_submit_attempts = self.saved_login_submit_attempts.saturating_add(1);
        self.saved_login_phase = Some(SavedLoginPhase::Submitted);
        let reply = self.host.execute(step);
        self.steps = self.steps.saturating_add(1);
        if let Some(reason) = self.host_block_reason() {
            return self.force_handoff(method, &reason, None);
        }
        if reply.get("ok").and_then(Value::as_bool) != Some(true) {
            return match classify_bridge_failure(&reply) {
                FailureClass::Handoff(reason) => {
                    let latest = self.observation.clone().unwrap_or_else(|| observation.clone());
                    self.force_structured_login_handoff(method, &reason, &latest)
                }
                FailureClass::ToolError { code, message } => {
                    if self.saved_login_submit_attempts >= MAX_SAVED_LOGIN_SUBMIT_ATTEMPTS {
                        let latest = self.observation.clone().unwrap_or_else(|| observation.clone());
                        return self.force_structured_login_handoff(
                            method,
                            SAVED_LOGIN_SUBMIT_CAP_REASON,
                            &latest,
                        );
                    }
                    self.saved_login_phase = Some(SavedLoginPhase::Prepared);
                    self.tool_error(method, &code, &message)
                }
            };
        }
        if !self.host.wait_for_navigation_commit(method) {
            if let Some(reason) = self.host_block_reason() {
                return self.force_handoff(method, &reason, None);
            }
            let latest = self.observation.clone().unwrap_or_else(|| observation.clone());
            return self.force_structured_login_handoff(
                method,
                "动作后的页面导航未在限定时间内提交，未确认页面结果，需要用户接管",
                &latest,
            );
        }
        self.settle_after_login_submit(method)
    }

    /// Bounded structural settle after an allowed model submit click/press.
    /// No keyword classification: stop on a host block, observation error,
    /// captcha/verification field, invalid URL, page transition away from the
    /// password field, or attempt/settle caps. A still-login page is
    /// returned to the model with a bounded notice and the remaining attempt
    /// count; the model decides error/verification/handoff from page content.
    fn settle_after_login_submit(&mut self, method: &str) -> (u16, Value) {
        let mut attempt = 1u32;
        loop {
            let after = match self.observe_with_pointer() {
                Ok(observation) => observation,
                Err(error) => return self.observation_failure(method, &error),
            };
            if let Some(reason) = self.host_block_reason() {
                return self.force_handoff(method, &reason, None);
            }
            if after.has_captcha {
                return self.force_structured_login_handoff(
                    method,
                    "页面出现验证码/人机验证，需要用户接管",
                    &after,
                );
            }
            if after.has_verification_field() {
                return self.force_structured_login_handoff(
                    method,
                    "页面出现验证码/二次验证字段，需要用户接管",
                    &after,
                );
            }
            if observation::credential_site(&after.url).is_none() {
                return self.force_structured_login_handoff(
                    method,
                    "页面地址无效，无法确认登录结果，需要用户接管",
                    &after,
                );
            }
            if !after.has_password {
                self.saved_login_phase = Some(SavedLoginPhase::Done);
                self.credential_request = None;
                self.last_login_observation = None;
                self.saved_login_notice = None;
                self.observation = Some(after.clone());
                return self.ok_response(method, &after, true);
            }
            // Still a login page: keep the freshest credential request from
            // the real login form; the model judges the result.
            if self.collaboration.is_none()
                && let Some(request) = after.credential_request("", unix_millis())
            {
                self.credential_request = Some(request);
            }
            self.last_login_observation = Some(after.clone());
            self.observation = Some(after.clone());
            if self.saved_login_submit_attempts >= MAX_SAVED_LOGIN_SUBMIT_ATTEMPTS {
                return self.force_structured_login_handoff(
                    method,
                    SAVED_LOGIN_SUBMIT_CAP_REASON,
                    &after,
                );
            }
            if attempt >= MAX_LOGIN_SETTLE_OBSERVATIONS {
                self.saved_login_phase = Some(SavedLoginPhase::Prepared);
                let remaining = MAX_SAVED_LOGIN_SUBMIT_ATTEMPTS
                    .saturating_sub(self.saved_login_submit_attempts);
                self.saved_login_notice = Some(still_login_notice(remaining));
                return self.ok_response(method, &after, true);
            }
            self.host.wait_between_login_polls();
            if let Some(reason) = self.host_block_reason() {
                return self.force_handoff(method, &reason, None);
            }
            attempt = attempt.saturating_add(1);
        }
    }
}

/// Generic session wrapper: one `OperatorCore<H>` + loopback tool server +
/// generated files. Tests drive it with a fake host; production binds
/// [`BrowserOperatorHost`].
pub(super) struct OperatorSession<H: Host + Send + 'static> {
    core: Arc<Mutex<OperatorCore<H>>>,
    server: ToolServer,
    files: GeneratedOperatorFiles,
    tab_id: String,
}

impl<H: Host + Send + 'static> OperatorSession<H> {
    /// Start one tool session for `host`'s owned tab: fresh token, loopback
    /// server, generated agent/extension/binding under the isolated native
    /// agent dir. On failure the owned tab is closed and no server/files
    /// remain (fail-closed).
    pub(super) fn prepare_with(host: H, data_dir: &Path) -> Result<Self, String> {
        Self::prepare_with_credentials(host, data_dir, None)
    }

    /// Prepare one session with an optional host catalog database used for
    /// exact-origin saved credential lookup. `None` keeps the legacy password
    /// handoff path unchanged.
    pub(super) fn prepare_with_credentials(
        host: H,
        data_dir: &Path,
        credential_database: Option<PathBuf>,
    ) -> Result<Self, String> {
        Self::prepare_inner(host, data_dir, credential_database, None)
    }

    /// Like [`Self::prepare_with_credentials`] but attaches the ARCH-03
    /// collaboration sink so an operator mounted on the persistent Anvi
    /// session tab forwards sanitized events and polls supervisor/host
    /// deliveries. Without a sink the legacy behavior is unchanged.
    pub(super) fn prepare_with_collaboration(
        host: H,
        data_dir: &Path,
        credential_database: Option<PathBuf>,
        collaboration: Arc<dyn OperatorCollaboration>,
    ) -> Result<Self, String> {
        Self::prepare_inner(host, data_dir, credential_database, Some(collaboration))
    }

    fn prepare_inner(
        host: H,
        data_dir: &Path,
        credential_database: Option<PathBuf>,
        collaboration: Option<Arc<dyn OperatorCollaboration>>,
    ) -> Result<Self, String> {
        let tab_id = host.tab_id().to_string();
        if tab_id.trim().is_empty() {
            let mut host = host;
            host.cleanup(&tab_id, false);
            return Err("browser operator: owned tab id is empty".to_string());
        }
        let mut core = OperatorCore::with_credentials(
            host,
            Limits::default(),
            credential_database,
        );
        if let Some(collaboration) = collaboration {
            core = core.with_collaboration(collaboration);
        }
        let core = Arc::new(Mutex::new(core));
        let fail = |core: &Arc<Mutex<OperatorCore<H>>>, tab_id: &str| {
            let mut guard = core
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.close_owned(false);
            let _ = tab_id;
        };
        let token = match random_token() {
            Ok(token) => token,
            Err(error) => {
                fail(&core, &tab_id);
                return Err(error);
            }
        };
        let handler_core = core.clone();
        let handler: ToolHandler = Arc::new(move |body: &[u8]| {
            let mut guard = match handler_core.lock() {
                Ok(guard) => guard,
                // A panic while holding the state lock poisons it; fail closed
                // instead of continuing with a half-updated safety state.
                Err(_) => {
                    return (
                        500,
                        error_response("internal_error", "browser operator state is unavailable"),
                    );
                }
            };
            guard.handle_body(body)
        });
        let server = match ToolServer::start(handler, &token) {
            Ok(server) => server,
            Err(error) => {
                fail(&core, &tab_id);
                return Err(error);
            }
        };
        let files = match GeneratedOperatorFiles::write(data_dir, server.endpoint(), &token) {
            Ok(files) => files,
            Err(error) => {
                server.stop();
                fail(&core, &tab_id);
                return Err(error);
            }
        };
        Ok(Self {
            core,
            server,
            files,
            tab_id,
        })
    }

    pub(super) fn endpoint(&self) -> &str {
        self.server.endpoint()
    }

    pub(super) fn tab_id(&self) -> &str {
        &self.tab_id
    }

    fn lock_core(&self) -> std::sync::MutexGuard<'_, OperatorCore<H>> {
        self.core
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(super) fn status_snapshot(&self) -> OperatorStatusSnapshot {
        let guard = self.lock_core();
        OperatorStatusSnapshot {
            tab_id: self.tab_id.clone(),
            steps: guard.steps(),
            forced_handoff: guard.forced_handoff(),
            credential_request: guard.credential_request(),
            last_progress: guard.last_progress(),
            cleaned: guard.is_cleaned(),
            server_running: self.server.is_running(),
        }
    }

    pub(super) fn last_progress(&self) -> Option<OperatorProgress> {
        self.lock_core().last_progress()
    }

    pub(super) fn forced_handoff(&self) -> Option<String> {
        self.lock_core().forced_handoff()
    }

    pub(super) fn credential_request(&self) -> Option<Value> {
        self.lock_core().credential_request()
    }

    /// Latest sanitized credential metadata for a model-requested update
    /// handoff (`requestCredential:true`); never carries values.
    pub(super) fn credential_update_request(&self) -> Option<Value> {
        self.lock_core().credential_update_request()
    }

    /// Whether an exact-origin saved credential exists for this task.
    pub(super) fn saved_credential_present(&self) -> bool {
        self.lock_core().saved_credential_present()
    }

    /// Reports the child's structured terminal outcome (`done|blocked|failed`)
    /// to the collaboration sink when attached. Returns `false` in legacy mode.
    pub(super) fn report_collaboration_terminal(&self, outcome: &str, text: &str) -> bool {
        self.lock_core().report_collaboration_terminal(outcome, text)
    }

    /// Snapshot of the forced handoff + credential request. Idempotent: the
    /// host-side record is not cleared, so repeated observer polls see the
    /// same handoff until the session is cleaned up.
    pub(super) fn take_handoff(&self) -> Option<OperatorHandoff> {
        let guard = self.lock_core();
        guard.forced_handoff().map(|reason| OperatorHandoff {
            reason,
            credential_request: guard.credential_request(),
        })
    }

    /// Stop the tool server and in-flight handlers, close only the owned tab
    /// unless `keep_open` (handoff), and delete the generated agent/extension/
    /// binding files. Idempotent: the first call wins.
    pub(super) fn cleanup(&self, keep_open: bool) {
        self.server.stop();
        self.lock_core().close_owned(keep_open);
        self.files.cleanup();
    }
}

impl<H: Host + Send + 'static> Drop for OperatorSession<H> {
    fn drop(&mut self) {
        // Fail-safe default: a recorded forced handoff keeps the owned tab
        // open for the user; everything else closes it. An explicit
        // `cleanup(keep_open)` call is authoritative.
        let keep_open = self.lock_core().forced_handoff().is_some();
        self.cleanup(keep_open);
    }
}

/// B3-facing host handle: production `prepare` opens the dedicated isolated
/// tab via `AppHost::prepare`, then starts the per-task loopback tool server
/// and writes the generated browser-operator agent/extension/binding files.
pub(crate) struct BrowserOperatorHost {
    inner: OperatorSession<AppHost>,
}

impl BrowserOperatorHost {
    /// Open one dedicated isolated tab and prepare the host-bound browser tool
    /// session. `data_dir` is the app data dir; every generated file lands
    /// under `<data_dir>/pi-subagents/agent`. On failure the owned tab is
    /// closed and no server or generated file remains.
    pub(crate) fn prepare(
        app: &AppHandle,
        data_dir: &Path,
        catalog_database: Option<&Path>,
    ) -> Result<Self, String> {
        Self::prepare_with_previous(app, data_dir, catalog_database, None)
    }

    /// Like [`Self::prepare`], but lets the native follow-up task hand over the
    /// last Super Bot-owned isolated tab id for reuse. `None` keeps the fresh
    /// dedicated tab behavior.
    pub(crate) fn prepare_with_previous(
        app: &AppHandle,
        data_dir: &Path,
        catalog_database: Option<&Path>,
        previous_tab: Option<&str>,
    ) -> Result<Self, String> {
        let host = AppHost::prepare_with_previous(app, previous_tab)?;
        let inner = OperatorSession::prepare_with_credentials(
            host,
            data_dir,
            catalog_database.map(Path::to_path_buf),
        )?;
        Ok(Self { inner })
    }

    pub(crate) fn endpoint(&self) -> &str {
        self.inner.endpoint()
    }

    pub(crate) fn tab_id(&self) -> &str {
        self.inner.tab_id()
    }

    pub(crate) fn status_snapshot(&self) -> OperatorStatusSnapshot {
        self.inner.status_snapshot()
    }

    pub(crate) fn last_progress(&self) -> Option<OperatorProgress> {
        self.inner.last_progress()
    }

    pub(crate) fn forced_handoff(&self) -> Option<String> {
        self.inner.forced_handoff()
    }

    pub(crate) fn credential_request(&self) -> Option<Value> {
        self.inner.credential_request()
    }

    /// Latest sanitized credential metadata for a model-requested update
    /// handoff (`requestCredential:true`); never carries values.
    pub(crate) fn credential_update_request(&self) -> Option<Value> {
        self.inner.credential_update_request()
    }

    /// Whether an exact-origin saved credential exists for this task.
    pub(crate) fn saved_credential_present(&self) -> bool {
        self.inner.saved_credential_present()
    }

    /// Forced handoff snapshot (reason + host-derived credential request if
    /// the observed page showed a password field). Idempotent: not cleared.
    pub(crate) fn take_handoff(&self) -> Option<OperatorHandoff> {
        self.inner.take_handoff()
    }

    /// Stop the tool server, delete the generated files and close only the
    /// owned tab unless `keep_open`. Idempotent (first call wins); B3 calls it
    /// once on every terminal path with `keep_open = handoff`.
    pub(crate) fn cleanup(&self, keep_open: bool) {
        self.inner.cleanup(keep_open);
    }

    /// Remove stale generated browser-operator files under the isolated agent
    /// dir (startup/restart cleanup in B3). Only the three owned relative
    /// paths are touched and symlinked dir components fail closed.
    pub(crate) fn cleanup_stale(data_dir: &Path) -> Result<(), String> {
        super::operator_extension::cleanup_stale_files(data_dir)
    }
}
