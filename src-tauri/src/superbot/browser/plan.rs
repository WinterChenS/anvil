//! 受限的浏览器计划协议：解析并校验 Pi 子代理输出的结构化 JSON。
//!
//! 子代理没有通用工具；它只能输出一个受限 JSON 对象，由宿主逐项校验后再
//! 通过现有浏览器 bridge 执行。这里负责所有“模型文本不可信任”的边界：
//! 允许的方法、批次与计划上限、动作必须绑定专属 tabId、禁止授权字段、
//! 禁止危险方法，以及对页面观察触发的登录/验证码/提交类人工接管。

use std::time::Instant;

use serde_json::{Map, Value};

use super::control::ControlEvent;
use super::observation::Observation;
use super::Limits;

/// 单次规划输出的硬上限，防止模型回显整页内容或堆叠指令。
pub(super) const MAX_RAW_OUTPUT: usize = 16 * 1024;

/// 只读观察方法。
pub(crate) const READ_METHODS: &[&str] = &[
    "snapshot",
    "text",
    "title",
    "url",
    "metrics",
    "waitFor",
];

/// 允许宿主执行的会改变页面状态的方法。其余方法（evaluate、cookies、
/// storage、上传下载、弹窗、切换标签、关闭标签、handOff 等）一律拒绝，
/// 需要时由子代理输出 `handoff` 字段交还用户。
pub(crate) const ACT_METHODS: &[&str] = &[
    "navigate",
    "click",
    "fill",
    "press",
    "scroll",
    "hover",
];

/// 模型不得自行填写的参数键：确认、授权、输入模式、配置文件、任务隔离与
/// 审计截图都必须由宿主或用户决定，不能来自模型文本。
const FORBIDDEN_PARAM_KEYS: &[&str] = &[
    "confirm",
    "authorize",
    "inputMode",
    "trusted",
    "headed",
    "profile",
    "isolated",
    "taskId",
    "newTab",
    "audit",
    "screenshotBefore",
    "screenshotAfter",
    "__guard",
];

const ALLOWED_TOP_KEYS: &[&str] = &["plan", "step", "steps", "summary", "done", "handoff"];

const ALLOWED_STEP_KEYS: &[&str] = &["method", "params", "tabId"];

/// 网页目标文本里出现这些词时，任何点击/填写/按键都将被移交用户处理。
const SENSITIVE_KEYWORDS: &[&str] = &[
    "登录",
    "登陆",
    "注册",
    "验证码",
    "人机验证",
    "安全验证",
    "二次验证",
    "支付",
    "付款",
    "下单",
    "购买",
    "提交订单",
    "确认订单",
    "确认支付",
    "转账",
    "发送",
    "提交",
    "删除",
    "授权",
    "权限",
    "密码",
    "sign in",
    "signin",
    "log in",
    "login",
    "sign up",
    "signup",
    "captcha",
    "pay now",
    "checkout",
    "payment",
    "submit",
    "send",
    "delete",
    "remove",
    "authorize",
    "grant",
    "password",
];

const CAPTCHA_KEYWORDS: &[&str] = &["验证码", "人机验证", "安全验证", "captcha", "recaptcha"];

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Step {
    pub method: String,
    pub params: Value,
    pub tab_id: String,
}

impl Step {
    pub(super) fn detail(&self) -> String {
        let target = ["text", "selector", "ref", "key", "url"]
            .iter()
            .find_map(|key| {
                self.params
                    .get(*key)
                    .and_then(Value::as_str)
                    .map(|value| format!("{key}={value}"))
            })
            .unwrap_or_else(|| {
                self.params
                    .get("dy")
                    .map(|value| format!("dy={value}"))
                    .unwrap_or_default()
            });
        if target.is_empty() {
            format!("{} {}", self.method, self.tab_id)
        } else {
            format!("{} {} ({})", self.method, self.tab_id, clip(&target, 80))
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct PlanOutput {
    pub plan: Vec<String>,
    pub step: Option<u64>,
    pub steps: Vec<Step>,
    pub summary: Option<String>,
    pub done: bool,
    pub handoff: Option<String>,
}

#[derive(Debug, Clone)]
pub(super) struct PlanRequest {
    pub goal: String,
    pub tab_id: String,
    pub plan: Vec<String>,
    pub step: Option<u64>,
    pub observation: Option<String>,
    pub observation_summary: Option<String>,
    pub steering: Vec<String>,
    pub note: Option<String>,
    pub max_batch_steps: usize,
    pub max_plan_steps: usize,
    pub deadline: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PlannerError {
    /// 被用户/宿主打断或时间预算耗尽；`tag` 为 `stop` / `handoff` /
    /// `hidden` / `disconnect` / `budget`。
    Stopped(String),
    Failed(String),
}

pub(super) trait Planner {
    fn decide(
        &mut self,
        request: &PlanRequest,
        poll: &mut dyn FnMut() -> ControlEvent,
    ) -> Result<String, PlannerError>;

    fn shutdown(&mut self) {}

    /// 本次浏览器任务启动的本机 Pi 进程数（正常应为 1，而不是每步一个）。
    fn process_starts(&self) -> u64 {
        0
    }
}

fn clip(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

fn strip_code_fence(raw: &str) -> &str {
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix("```") else {
        return trimmed;
    };
    let Some(close) = rest.rfind("```") else {
        return trimmed;
    };
    if !rest[close + 3..].trim().is_empty() {
        return trimmed;
    }
    let body = &rest[..close];
    let (first, remainder) = match body.find('\n') {
        Some(index) => (&body[..index], &body[index + 1..]),
        None => (body, ""),
    };
    let label = first.trim();
    if label.is_empty() || label.eq_ignore_ascii_case("json") {
        remainder.trim()
    } else {
        trimmed
    }
}

/// Whether any nested params key is host/user-owned and therefore refused.
pub(super) fn forbidden_key_present(value: &Value) -> Option<String> {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                if FORBIDDEN_PARAM_KEYS.contains(&key.as_str()) {
                    return Some(key.clone());
                }
                if let Some(found) = forbidden_key_present(child) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(items) => items.iter().find_map(forbidden_key_present),
        _ => None,
    }
}

fn parse_step(value: &Value, expected_tab_id: &str) -> Result<Step, String> {
    let object = value
        .as_object()
        .ok_or_else(|| "步骤必须是对象".to_string())?;
    for key in object.keys() {
        if !ALLOWED_STEP_KEYS.contains(&key.as_str()) {
            return Err(format!("步骤包含不允许的字段 {key}"));
        }
    }
    let method = object
        .get("method")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|method| !method.is_empty())
        .ok_or_else(|| "步骤缺少 method".to_string())?
        .to_string();
    if !READ_METHODS.contains(&method.as_str()) && !ACT_METHODS.contains(&method.as_str()) {
        return Err(format!("方法 {method} 不在浏览器子代理允许清单内"));
    }
    let tab_id = object
        .get("tabId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "步骤必须精确指定 tabId".to_string())?
        .to_string();
    if tab_id != expected_tab_id {
        return Err(format!(
            "步骤 tabId {} 与专属标签 {} 不一致",
            tab_id, expected_tab_id
        ));
    }
    let mut params = object
        .get("params")
        .cloned()
        .ok_or_else(|| "步骤缺少 params 对象".to_string())?;
    if !params.is_object() {
        return Err("步骤 params 必须是对象".to_string());
    }
    if let Some(found) = forbidden_key_present(&params) {
        return Err(format!("步骤包含不允许自行授权的参数 {found}"));
    }
    let params_object: &mut Map<String, Value> = params
        .as_object_mut()
        .ok_or_else(|| "步骤 params 必须是对象".to_string())?;
    if let Some(explicit) = params_object.get("tabId") {
        let explicit = explicit.as_str().unwrap_or_default();
        if explicit != expected_tab_id {
            return Err("步骤 params.tabId 与专属标签不一致".to_string());
        }
        params_object.remove("tabId");
    }
    validate_params(&method, &params)?;
    Ok(Step {
        method,
        params,
        tab_id,
    })
}

fn non_empty_str<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

pub(crate) fn validate_params(method: &str, params: &Value) -> Result<(), String> {
    let object = params
        .as_object()
        .ok_or_else(|| "params 必须是对象".to_string())?;
    match method {
        "navigate" => {
            let url = non_empty_str(params, "url").ok_or_else(|| "navigate 缺少 url".to_string())?;
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                return Err("navigate 只允许 http/https 地址".to_string());
            }
            let parsed = crate::browser::parse_url(url).map_err(|error| format!("navigate url 无效：{error}"))?;
            if !matches!(parsed.scheme(), "http" | "https") {
                return Err("navigate 只允许 http/https 地址".to_string());
            }
            if object.contains_key("newTab") {
                return Err("navigate 不允许 newTab".to_string());
            }
        }
        "snapshot" => {
            if let Some(limit) = object.get("limit") {
                let value = limit
                    .as_u64()
                    .ok_or_else(|| "snapshot.limit 必须是非负整数".to_string())?;
                if value == 0 || value > 128 {
                    return Err("snapshot.limit 超出 1..=128".to_string());
                }
            }
        }
        "waitFor" => {
            if non_empty_str(params, "selector").is_none()
                && non_empty_str(params, "text").is_none()
                && non_empty_str(params, "url").is_none()
                && params.get("condition").is_none()
            {
                return Err("waitFor 需要 selector/text/url/condition 之一".to_string());
            }
            for key in ["timeoutMs", "intervalMs"] {
                if let Some(value) = object.get(key) {
                    let raw = value
                        .as_u64()
                        .ok_or_else(|| format!("waitFor.{key} 必须是非负整数"))?;
                    if raw > 60_000 {
                        return Err(format!("waitFor.{key} 超出上限"));
                    }
                }
            }
        }
        "click" | "hover" | "fill" => {
            let targeted = non_empty_str(params, "ref").is_some()
                || non_empty_str(params, "selector").is_some()
                || non_empty_str(params, "text").is_some()
                || (method == "click"
                    && params.get("x").is_some_and(Value::is_number)
                    && params.get("y").is_some_and(Value::is_number));
            if !targeted {
                return Err(format!("{method} 需要 ref、selector 或 text 精确指定目标"));
            }
            if method == "fill" && !params.get("value").is_some_and(Value::is_string) {
                return Err("fill 需要字符串 value".to_string());
            }
        }
        "dblclick" => {
            let targeted = non_empty_str(params, "ref").is_some()
                || non_empty_str(params, "selector").is_some()
                || non_empty_str(params, "text").is_some();
            if !targeted {
                return Err("dblclick 需要 ref、selector 或 text 精确指定目标".to_string());
            }
        }
        "back" | "forward" | "reload" => {}
        "press" => {
            let key = non_empty_str(params, "key").ok_or_else(|| "press 缺少 key".to_string())?;
            if key.chars().count() > 32 {
                return Err("press.key 过长".to_string());
            }
        }
        "scroll" => {
            if let Some(dy) = object.get("dy")
                && !dy.is_number()
            {
                return Err("scroll.dy 必须是数字".to_string());
            }
        }
        _ => {}
    }
    Ok(())
}

/// 解析并严格校验一次规划输出。
pub(super) fn parse_plan_output(
    raw: &str,
    expected_tab_id: &str,
    limits: &Limits,
) -> Result<PlanOutput, String> {
    if raw.len() > MAX_RAW_OUTPUT {
        return Err(format!("规划输出超过 {MAX_RAW_OUTPUT} 字节上限"));
    }
    let body = strip_code_fence(raw);
    if body.is_empty() {
        return Err("规划输出为空".to_string());
    }
    let value: Value = serde_json::from_str(body).map_err(|error| format!("规划输出不是合法 JSON：{error}"))?;
    let object = value.as_object().ok_or_else(|| "规划输出必须是单个 JSON 对象".to_string())?;
    for key in object.keys() {
        if !ALLOWED_TOP_KEYS.contains(&key.as_str()) {
            return Err(format!("规划输出包含不允许的字段 {key}"));
        }
    }

    let plan = match object.get("plan") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => {
            if items.len() > limits.max_plan_steps {
                return Err(format!("计划条目超过上限 {}", limits.max_plan_steps));
            }
            let mut plan = Vec::with_capacity(items.len());
            for item in items {
                let text = item
                    .as_str()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .ok_or_else(|| "plan 只能包含非空字符串".to_string())?;
                if text.chars().count() > 240 {
                    return Err("计划条目过长".to_string());
                }
                plan.push(text.to_string());
            }
            plan
        }
        Some(_) => return Err("plan 必须是字符串数组".to_string()),
    };

    let summary = match object.get("summary") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.chars().count() > 1200 {
                return Err("summary 过长".to_string());
            }
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Some(_) => return Err("summary 必须是字符串".to_string()),
    };

    let handoff = match object.get("handoff") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Err("handoff 不能为空字符串".to_string());
            }
            if trimmed.chars().count() > 600 {
                return Err("handoff 理由过长".to_string());
            }
            Some(trimmed.to_string())
        }
        Some(_) => return Err("handoff 必须是字符串".to_string()),
    };

    let done = match object.get("done") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => return Err("done 必须是布尔值".to_string()),
    };

    let step = match object.get("step") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_u64()
                .ok_or_else(|| "step 必须是非负整数".to_string())?,
        ),
    };

    let steps = match object.get("steps") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => {
            if items.len() > limits.max_batch_steps {
                return Err(format!("单批步骤超过上限 {}", limits.max_batch_steps));
            }
            let mut steps = Vec::with_capacity(items.len());
            for item in items {
                steps.push(parse_step(item, expected_tab_id)?);
            }
            steps
        }
        Some(_) => return Err("steps 必须是数组".to_string()),
    };

    if handoff.is_some() && (!steps.is_empty() || done) {
        return Err("handoff 不能与 steps/done 同时出现".to_string());
    }
    if done && !steps.is_empty() {
        return Err("done 为真时不能再带步骤".to_string());
    }

    Ok(PlanOutput {
        plan,
        step,
        steps,
        summary,
        done,
        handoff,
    })
}

/// 页面观察本身触发的接管条件。
pub(super) fn observation_handoff_reason(observation: &Observation) -> Option<String> {
    if observation.has_password {
        return Some("页面出现密码输入框，需要用户本人登录".to_string());
    }
    if observation.has_captcha {
        return Some("页面出现验证码/人机验证，需要用户接管".to_string());
    }
    None
}

/// 执行前对单步的接管判定：目标文本命中登录/验证码/付款/发送/提交等风险词。
pub(super) fn step_handoff_reason(step: &Step, observation: Option<&Observation>) -> Option<String> {
    if !matches!(step.method.as_str(), "click" | "press" | "fill" | "hover") {
        return None;
    }
    if let Some(observation) = observation {
        if let Some(reason) = observation_handoff_reason(observation) {
            return Some(reason);
        }
    }
    let mut haystack = String::new();
    for key in ["text", "selector"] {
        if let Some(value) = step.params.get(key).and_then(Value::as_str) {
            haystack.push(' ');
            haystack.push_str(value);
        }
    }
    if let Some(ref_id) = step.params.get("ref").and_then(Value::as_str)
        && let Some(observation) = observation
    {
        if let Some(entry) = observation.refs.iter().find(|entry| entry.id == ref_id) {
            haystack.push(' ');
            haystack.push_str(&entry.name);
            haystack.push(' ');
            haystack.push_str(&entry.text);
            haystack.push(' ');
            haystack.push_str(&entry.role);
        } else {
            return Some(format!("目标引用 {ref_id} 不在当前观察中，无法安全确认"));
        }
    }
    if step.method == "press" {
        let key = step.params.get("key").and_then(Value::as_str).unwrap_or("");
        if matches!(key, "Enter" | "Return") && let Some(observation) = observation {
            let mut haystack_press = String::new();
            for entry in &observation.refs {
                haystack_press.push(' ');
                haystack_press.push_str(&entry.name);
                haystack_press.push(' ');
                haystack_press.push_str(&entry.text);
            }
            haystack.push(' ');
            haystack.push_str(&haystack_press);
        }
    }
    let lower = haystack.to_lowercase();
    for keyword in SENSITIVE_KEYWORDS {
        if lower.contains(keyword) {
            return Some(format!("动作可能触发「{keyword}」类风险操作，需要用户确认接管"));
        }
    }
    None
}

/// 页面是否存在验证码类元素。
pub(super) fn contains_captcha_keyword(text: &str) -> bool {
    let lower = text.to_lowercase();
    CAPTCHA_KEYWORDS.iter().any(|keyword| lower.contains(keyword))
}

/// 动作失败后的归属。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum FailureAction {
    /// 需要人工接管（策略拒绝、需确认、无可见性、标签失效等）。
    Handoff(String),
    /// 已不可知是否送达的写操作：绝不重试，交还用户确认。
    Ambiguous(String),
    /// 安全的可重观察失败（陈旧引用、目标不存在、模型参数错误等）：中止本批，
    /// 刷新观察后重新规划。
    Reobserve(String),
}

/// 判断一次失败结果是否属于“结果不明，不能重试”。
pub(super) fn is_ambiguous_failure(reply: &Value) -> bool {
    if reply.get("ok").and_then(Value::as_bool) == Some(true) {
        return false;
    }
    let disposition = reply.get("disposition");
    let delivered = disposition
        .and_then(|value| value.get("delivered"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let retry = disposition
        .and_then(|value| value.get("retry"))
        .and_then(Value::as_str)
        .unwrap_or("");
    delivered == "maybe_delivered" || retry == "unsafe"
}

/// 对 bridge 失败结果分类。
pub(super) fn classify_failure(reply: &Value) -> FailureAction {
    let code = reply.get("code").and_then(Value::as_str).unwrap_or("unknown");
    let message = reply
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or(code)
        .to_string();
    if is_ambiguous_failure(reply) {
        return FailureAction::Ambiguous(format!(
            "动作结果不确定（{code}：{}），不会重试，需要用户确认接管",
            clip(&message, 160)
        ));
    }
    match code {
        "confirmation_required" => {
            FailureAction::Handoff(format!("动作需要用户确认：{}", clip(&message, 160)))
        }
        "authorization_required" => {
            FailureAction::Handoff(format!("动作需要用户授权：{}", clip(&message, 160)))
        }
        "policy_denied" => {
            FailureAction::Handoff(format!("浏览器策略拒绝了动作：{}", clip(&message, 160)))
        }
        "headed_required" | "trusted_input_unavailable" => {
            FailureAction::Handoff(format!("需要桌面人工输入：{}", clip(&message, 160)))
        }
        "browser_closed" => FailureAction::Handoff("浏览器页面已关闭，无法继续执行".to_string()),
        "target_lost" => FailureAction::Handoff(format!(
            "专属标签目标已失效（{}），不会在其他标签上执行，交还用户",
            clip(&message, 160)
        )),
        "host_error" => FailureAction::Handoff(format!("宿主执行失败：{}", clip(&message, 160))),
        "stale_ref" | "target_not_found" | "param_error" | "invalid_url" | "timeout" | "unsupported"
        | "expression_error" | "navigation_failed" | "page_error" => {
            FailureAction::Reobserve(format!("动作失败（{code}：{}），将重新观察", clip(&message, 120)))
        }
        _ => FailureAction::Reobserve(format!("动作失败（{code}），将重新观察")),
    }
}

/// 校验一个步骤参数对象是否仍只包含允许字段；供测试与宿主复用。
pub(crate) fn params_are_unprivileged(params: &Value) -> bool {
    forbidden_key_present(params).is_none()
}
