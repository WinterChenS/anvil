//! SUPERBOT-WEB-GUARD tests: dedicated target binding, page-document/snapshot
//! guards, host param injection and A/B switch/close/recreate state machine.

use serde_json::{Value, json};

use super::observation::Observation;
use super::plan::parse_plan_output;
use super::Limits;

fn guarded_click_params() -> Value {
    json!({
        "method": "click",
        "params": { "ref": "@1", "__guard": { "documentId": "doc-a", "snapshotId": "1", "fast": true } },
        "tabId": "t-owned"
    })
}

#[test]
fn planner_rejects_host_guard_injection_fields() {
    let raw = json!({ "steps": [guarded_click_params()] }).to_string();
    let result = parse_plan_output(&raw, "t-owned", &Limits::default());
    assert!(
        result.is_err(),
        "planner output must not be able to forge host-injected __guard params: {result:?}"
    );
}

#[test]
fn observation_tracks_document_and_snapshot_identity() {
    let limits = Limits::default();
    let reply = |doc: &str, snap: u64| {
        json!({
            "ok": true,
            "value": null,
            "post_state": {
                "url": "https://example.test/page",
                "title": "报价页",
                "textSummary": "同一页面文本",
                "documentId": doc,
                "snapshotId": snap
            }
        })
    };
    let first = Observation::from_reply(&reply("doc-a", 1), &limits);
    let same = Observation::from_reply(&reply("doc-a", 1), &limits);
    let other_doc = Observation::from_reply(&reply("doc-b", 1), &limits);
    let other_snapshot = Observation::from_reply(&reply("doc-a", 2), &limits);
    assert_eq!(first.fingerprint(), same.fingerprint());
    assert_ne!(
        first.fingerprint(),
        other_doc.fingerprint(),
        "new page document must change observation identity"
    );
    assert_ne!(
        first.fingerprint(),
        other_snapshot.fingerprint(),
        "reassigned snapshot must change observation identity"
    );
}

// --- Host target/guard injection, loop switch/stop/ambiguity, bridge wiring ---

use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, Sender};

use crate::browser::{BrowserProfile, BrowserTarget};

use super::control::ControlEvent;
use super::host::{DEDICATED_GUARD_WAIT_MS, Host, TabState, method_uses_page_guard, step_params_for_target};
use super::observation::{PageGuard, RefEntry};
use super::plan::{PlanRequest, Planner, PlannerError, Step};
use super::runner::run_agent;

const OWNED_A: &str = "t-a";

fn page_observation() -> Observation {
    Observation {
        url: "https://a.test/page".to_string(),
        title: "A 页面".to_string(),
        focused: String::new(),
        text_summary: "同名按钮 查看".to_string(),
        refs: vec![RefEntry {
            id: "@1".to_string(),
            tag: "button".to_string(),
            role: "button".to_string(),
            name: "查看".to_string(),
            text: "查看".to_string(),
            kind: "button".to_string(),
            checked: false,
            selected: false,
            selected_text: String::new(),
            disabled: false,
            visible: true,
        }],
        has_password: false,
        has_captcha: false,
        document_id: "doc-a".to_string(),
        snapshot_id: "1".to_string(),
    }
}

fn success_reply() -> Value {
    json!({
        "ok": true,
        "value": null,
        "post_state": {
            "url": "https://a.test/page",
            "title": "A 页面",
            "textSummary": "同名按钮 查看",
            "documentId": "doc-a",
            "snapshotId": "1"
        }
    })
}

fn batch_plan(steps: Vec<Value>) -> String {
    json!({ "steps": steps }).to_string()
}

fn owned_step(method: &str, params: Value) -> Value {
    json!({ "method": method, "params": params, "tabId": OWNED_A })
}

struct MiniHost {
    tab_id: String,
    executed: Vec<(String, String)>,
    checks: usize,
    lose_after_first: bool,
    reply_on_first: Option<Value>,
    stop_after_first: bool,
    control_tx: Option<Sender<Value>>,
    cleanups: Vec<(String, bool)>,
    other_tab_actions: usize,
}

impl MiniHost {
    fn new() -> Self {
        Self {
            tab_id: OWNED_A.to_string(),
            executed: Vec::new(),
            checks: 0,
            lose_after_first: false,
            reply_on_first: None,
            stop_after_first: false,
            control_tx: None,
            cleanups: Vec::new(),
            other_tab_actions: 0,
        }
    }
}

impl Host for MiniHost {
    fn tab_id(&self) -> &str {
        &self.tab_id
    }

    fn check(&mut self, tab_id: &str) -> TabState {
        self.checks += 1;
        if tab_id != self.tab_id {
            return TabState::Lost(format!("请求的标签 {tab_id} 不是本任务拥有的标签"));
        }
        if self.lose_after_first && !self.executed.is_empty() {
            return TabState::Lost(
                "专属标签 t-a 已切换并返回（活动代次变化），后续计划失效".to_string(),
            );
        }
        TabState::Ready
    }

    fn execute(&mut self, step: &Step) -> Value {
        if step.tab_id == self.tab_id {
            self.executed.push((step.tab_id.clone(), step.method.clone()));
        } else {
            self.other_tab_actions += 1;
        }
        if self.stop_after_first
            && self.executed.len() == 1
            && let Some(tx) = &self.control_tx
        {
            let _ = tx.send(json!({ "type": "stop" }));
        }
        self.reply_on_first
            .clone()
            .unwrap_or_else(success_reply)
    }

    fn observe(&mut self, _tab_id: &str, _limits: &Limits) -> Result<Observation, String> {
        Ok(page_observation())
    }

    fn cleanup(&mut self, tab_id: &str, keep_open: bool) {
        self.cleanups.push((tab_id.to_string(), keep_open));
    }
}

struct OneBatchPlanner {
    raw: String,
    requests: Vec<PlanRequest>,
    shutdowns: usize,
}

impl OneBatchPlanner {
    fn new(raw: String) -> Self {
        Self {
            raw,
            requests: Vec::new(),
            shutdowns: 0,
        }
    }
}

impl Planner for OneBatchPlanner {
    fn decide(
        &mut self,
        request: &PlanRequest,
        _poll: &mut dyn FnMut() -> ControlEvent,
    ) -> Result<String, PlannerError> {
        self.requests.push(request.clone());
        Ok(self.raw.clone())
    }

    fn shutdown(&mut self) {
        self.shutdowns += 1;
    }

    fn process_starts(&self) -> u64 {
        1
    }
}

fn run_once(
    host: MiniHost,
    planner: OneBatchPlanner,
    control: &Receiver<Value>,
) -> (Result<Value, String>, MiniHost, OneBatchPlanner, Vec<Value>) {
    let mut host = host;
    let mut planner = planner;
    let mut events = Vec::new();
    let result = {
        let mut progress = |value: Value| events.push(value);
        run_agent(
            &mut host,
            &mut planner,
            "比较同名按钮的报价",
            control,
            &mut progress,
            &Limits::default(),
        )
    };
    (result, host, planner, events)
}

#[test]
fn step_params_bind_host_target_and_guard_only_for_actions() {
    let target = BrowserTarget {
        tab_id: "t-owned".to_string(),
        active_generation: 7,
        profile: BrowserProfile::Isolated,
    };
    let guard = PageGuard {
        document_id: "doc-a".to_string(),
        snapshot_id: "3".to_string(),
    };
    assert!(method_uses_page_guard("click"));
    assert!(method_uses_page_guard("fill"));
    assert!(method_uses_page_guard("press"));
    assert!(method_uses_page_guard("hover"));
    assert!(method_uses_page_guard("scroll"));
    assert!(method_uses_page_guard("navigate"));
    assert!(!method_uses_page_guard("text"));
    assert!(!method_uses_page_guard("snapshot"));
    assert!(!method_uses_page_guard("waitFor"));

    let click = Step {
        method: "click".to_string(),
        params: json!({
            "ref": "@1",
            "tabId": "t-foreign",
            "__guard": { "documentId": "forged", "snapshotId": "forged" }
        }),
        tab_id: "t-owned".to_string(),
    };
    let params = step_params_for_target(&click, &target, Some(&guard));
    assert_eq!(params["tabId"], "t-owned");
    assert_eq!(params["__guard"]["documentId"], "doc-a");
    assert_eq!(params["__guard"]["snapshotId"], "3");
    assert_eq!(params["__guard"]["fast"], true);
    assert_eq!(params["__guard"]["waitMs"], json!(DEDICATED_GUARD_WAIT_MS));
    assert!(DEDICATED_GUARD_WAIT_MS >= 50 && DEDICATED_GUARD_WAIT_MS <= 1000);

    let text = Step {
        method: "text".to_string(),
        params: json!({}),
        tab_id: "t-owned".to_string(),
    };
    let text_params = step_params_for_target(&text, &target, Some(&guard));
    assert_eq!(text_params["tabId"], "t-owned");
    assert!(text_params.get("__guard").is_none(), "reads must not bind snapshot");

    let no_guard = step_params_for_target(&click, &target, None);
    assert_eq!(no_guard["tabId"], "t-owned");
    assert!(no_guard.get("__guard").is_none());
}

#[test]
fn observation_page_guard_requires_both_identities_and_is_not_model_visible() {
    let limits = Limits::default();
    let full = Observation::from_reply(
        &json!({
            "ok": true,
            "value": null,
            "post_state": {
                "url": "https://a.test/page",
                "title": "A 页面",
                "textSummary": "文本",
                "documentId": "doc-a",
                "snapshotId": 4
            }
        }),
        &limits,
    );
    let guard = full.page_guard().expect("guard present");
    assert_eq!(guard.document_id, "doc-a");
    assert_eq!(guard.snapshot_id, "4");
    let compact = full.compact_json(4096);
    assert!(!compact.contains("__guard"), "guard must stay host-injected");
    assert!(!compact.contains("documentId"), "internal document token need not reach model");

    for post_state in [
        json!({ "url": "https://a.test/page", "title": "A 页面" }),
        json!({ "url": "https://a.test/page", "documentId": "doc-a", "snapshotId": "" }),
        json!({ "url": "https://a.test/page", "documentId": "", "snapshotId": "4" }),
    ] {
        let partial = Observation::from_reply(
            &json!({ "ok": true, "value": null, "post_state": post_state }),
            &limits,
        );
        assert!(partial.page_guard().is_none(), "partial identity must not guard");
    }
}

#[test]
fn switch_away_and_back_does_not_continue_old_plan_or_touch_other_tab() {
    let (_tx, rx) = mpsc::channel::<Value>();
    let host = MiniHost {
        lose_after_first: true,
        ..MiniHost::new()
    };
    let planner = OneBatchPlanner::new(batch_plan(vec![
        owned_step("click", json!({ "ref": "@1" })),
        owned_step("text", json!({})),
    ]));
    let (result, host, planner, events) = run_once(host, planner, &rx);
    let value = result.expect("lost target is a handoff");
    assert_eq!(value.get("handoff").and_then(Value::as_bool), Some(true));
    assert!(value["summary"].as_str().unwrap().contains("切换"));
    assert_eq!(host.executed.len(), 1, "remaining old plan must not run");
    assert_eq!(host.executed[0], (OWNED_A.to_string(), "click".to_string()));
    assert_eq!(host.other_tab_actions, 0, "no action may land on another tab");
    assert_eq!(planner.requests.len(), 1, "no replan that could resume old plan");
    assert_eq!(planner.shutdowns, 1);
    assert_eq!(host.cleanups, vec![(OWNED_A.to_string(), true)]);
    assert_eq!(value["metrics"]["steps"], json!(1));
    assert_eq!(value["metrics"]["handoffs"], json!(1));
    assert!(events.last().and_then(|event| event.get("status")).and_then(Value::as_str) == Some("handoff"));
}

#[test]
fn stop_mid_batch_after_first_action_never_runs_remaining_steps() {
    let (tx, rx) = mpsc::channel::<Value>();
    let host = MiniHost {
        stop_after_first: true,
        control_tx: Some(tx),
        ..MiniHost::new()
    };
    let planner = OneBatchPlanner::new(batch_plan(vec![
        owned_step("click", json!({ "ref": "@1" })),
        owned_step("fill", json!({ "ref": "@1", "value": "x" })),
    ]));
    let (result, host, planner, _events) = run_once(host, planner, &rx);
    let error = result.expect_err("stop returns error");
    assert!(error.contains("停止"), "{error}");
    assert_eq!(host.executed.len(), 1);
    assert_eq!(host.executed[0], (OWNED_A.to_string(), "click".to_string()));
    assert_eq!(host.other_tab_actions, 0);
    assert_eq!(planner.requests.len(), 1);
    assert_eq!(host.cleanups, vec![(OWNED_A.to_string(), false)]);
}

#[test]
fn ambiguous_write_reply_is_never_replayed() {
    let (_tx, rx) = mpsc::channel::<Value>();
    let host = MiniHost {
        reply_on_first: Some(json!({
            "ok": false,
            "code": "timeout",
            "error": "page call timed out",
            "disposition": { "delivered": "maybe_delivered", "retry": "unsafe" },
            "post_state": { "url": "https://a.test/page", "documentId": "doc-a", "snapshotId": "1" }
        })),
        ..MiniHost::new()
    };
    let planner = OneBatchPlanner::new(batch_plan(vec![
        owned_step("click", json!({ "ref": "@1" })),
        owned_step("click", json!({ "ref": "@1" })),
    ]));
    let (result, host, planner, _events) = run_once(host, planner, &rx);
    let value = result.expect("ambiguous write is a safe handoff");
    assert_eq!(value.get("handoff").and_then(Value::as_bool), Some(true));
    assert!(value["summary"].as_str().unwrap().contains("不会重试"));
    assert_eq!(host.executed.len(), 1, "ambiguous write must never be replayed");
    assert_eq!(planner.requests.len(), 1, "must not re-plan/retry ambiguous write");
    assert_eq!(host.cleanups, vec![(OWNED_A.to_string(), true)]);
}

#[test]
fn target_lost_reply_hands_off_instead_of_reobserving_or_substituting() {
    let (_tx, rx) = mpsc::channel::<Value>();
    let host = MiniHost {
        reply_on_first: Some(json!({
            "ok": false,
            "code": "target_lost",
            "error": "专属标签已被切换",
            "disposition": { "delivered": "not_delivered", "retry": "safe" }
        })),
        ..MiniHost::new()
    };
    let planner = OneBatchPlanner::new(batch_plan(vec![
        owned_step("click", json!({ "ref": "@1" })),
        owned_step("text", json!({})),
    ]));
    let (result, host, planner, _events) = run_once(host, planner, &rx);
    let value = result.expect("target_lost is a handoff");
    assert_eq!(value.get("handoff").and_then(Value::as_bool), Some(true));
    assert!(value["summary"].as_str().unwrap().contains("目标已失效"));
    assert_eq!(host.executed.len(), 1, "must not continue after target loss");
    assert_eq!(planner.requests.len(), 1, "target loss must not reobserve/replan");
    assert_eq!(host.other_tab_actions, 0);
}
