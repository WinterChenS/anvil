//! SUPERBOT-WEB-GUARD browser state-machine tests (child module of
//! `crate::browser`, so they exercise the real tab table and target binding
//! helpers without a Tauri AppHandle, WebView or desktop).

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;

use super::*;

fn create_target(
    browser: &Browser,
    url: &str,
    title: &str,
    profile: BrowserProfile,
    activate: bool,
) -> BrowserTarget {
    let (target, _old) = browser
        .create_tab_record(url.to_string(), activate, profile)
        .expect("create tab record");
    if !title.is_empty() {
        let mut table = browser.tabs.lock().expect("tabs");
        if let Some(tab) = table.tabs.iter_mut().find(|tab| tab.id == target.tab_id) {
            tab.title = title.to_string();
        }
    }
    target
}

#[test]
fn dedicated_creation_returns_exact_identity_and_switch_invalidates_binding() {
    let browser = Browser::new();
    let a = create_target(
        &browser,
        "https://a.test/page",
        "A 页面",
        BrowserProfile::Isolated,
        true,
    );
    assert_eq!(a.tab_id, "t1");
    assert_eq!(a.active_generation, 1);
    assert_eq!(a.profile, BrowserProfile::Isolated);
    assert!(browser.check_target_binding(&a).is_ok());

    let b = create_target(
        &browser,
        "https://b.test/page",
        "B 页面",
        BrowserProfile::Shared,
        true,
    );
    assert_eq!(b.tab_id, "t2");
    assert_eq!(b.active_generation, 2);
    assert_ne!(a.tab_id, b.tab_id);

    let error = browser
        .check_target_binding(&a)
        .expect_err("switching to B must invalidate A");
    assert_eq!(error.code, "target_lost");
    assert_eq!(error.delivered, "not_delivered");
    assert_eq!(error.retry, "safe");
    assert_eq!(
        error
            .post_state
            .as_ref()
            .and_then(|state| state["url"].as_str()),
        Some("https://a.test/page"),
        "target error post_state must stay pinned to target A"
    );
    assert_eq!(
        browser
            .current_post_state()
            .and_then(|state| state["url"].as_str().map(str::to_string)),
        Some("https://b.test/page".to_string())
    );

    let reply = browser
        .call_on_target_with_timeout(&a, "metrics", &json!({}), Duration::from_millis(50))
        .expect_err("dedicated command must never run on active B");
    assert_eq!(reply.code, "target_lost");
    assert_eq!(
        reply
            .post_state
            .as_ref()
            .and_then(|state| state["url"].as_str()),
        Some("https://a.test/page"),
        "error post_state must be target A, not active B"
    );
    // Ordinary path semantics are unchanged: it still resolves active_tab.
    let ordinary = browser.call_with_timeout(
        "metrics",
        &json!({ "tabId": a.tab_id }),
        Duration::from_millis(50),
    );
    assert_eq!(ordinary.expect_err("active B has no WebView").code, "browser_closed");
}

#[test]
fn switch_away_and_back_does_not_revive_old_generation_or_old_plan() {
    let browser = Browser::new();
    let a = create_target(
        &browser,
        "https://a.test/page",
        "A 页面",
        BrowserProfile::Isolated,
        true,
    );
    let b = create_target(
        &browser,
        "https://b.test/page",
        "B 页面",
        BrowserProfile::Shared,
        true,
    );
    {
        let mut table = browser.tabs.lock().expect("tabs");
        table.set_active(Some(a.tab_id.clone()));
    }
    let payload = browser.tabs_payload();
    assert_eq!(payload["activeId"], a.tab_id);
    let error = browser
        .check_target_binding(&a)
        .expect_err("A -> B -> A must not match the captured generation");
    assert_eq!(error.code, "target_lost");
    assert_eq!(
        error
            .post_state
            .as_ref()
            .and_then(|state| state["url"].as_str()),
        Some("https://a.test/page")
    );
    let started = Instant::now();
    let wait = browser
        .call_on_target_with_timeout(&a, "wait", &json!({ "ms": 40 }), Duration::from_millis(100))
        .expect_err("stale binding cannot sleep/act");
    assert_eq!(wait.code, "target_lost");
    assert!(started.elapsed() < Duration::from_millis(35), "stale binding must fail before sleeping");
    assert!(
        browser
            .pending_replies
            .lock()
            .expect("pending")
            .is_empty(),
        "no page command may be queued on any substitute tab"
    );
    assert_eq!(b.active_generation, 2);
}

#[test]
fn close_and_recreate_uses_new_id_and_never_returns_active_post_state() {
    let browser = Browser::new();
    let a = create_target(
        &browser,
        "https://a.test/page",
        "A 页面",
        BrowserProfile::Isolated,
        true,
    );
    let _b = create_target(
        &browser,
        "https://b.test/page",
        "B 页面",
        BrowserProfile::Shared,
        true,
    );
    let removed = browser.remove_tab_record(&a.tab_id).expect("close old A");
    assert_eq!(removed.0.id, a.tab_id);
    let recreated = create_target(
        &browser,
        "https://a.test/page",
        "A 重建页面",
        BrowserProfile::Isolated,
        true,
    );
    assert_ne!(recreated.tab_id, a.tab_id, "tab ids must not be reused");
    assert!(browser.check_target_binding(&recreated).is_ok());
    let lost = browser
        .call_on_target_with_timeout(&a, "wait", &json!({ "ms": 1 }), Duration::from_millis(50))
        .expect_err("closed/recreated target must stay lost");
    assert_eq!(lost.code, "target_lost");
    assert!(
        lost.post_state.is_none(),
        "closed target must not borrow the recreated/active tab post_state"
    );
    assert!(browser.target_post_state(&a).is_none());
    assert!(
        browser
            .target_post_state(&recreated)
            .and_then(|state| state["url"].as_str().map(str::to_string))
            .is_some()
    );
}

#[test]
fn valid_target_without_webview_errors_are_pinned_to_that_target() {
    let browser = Browser::new();
    let a = create_target(
        &browser,
        "https://a.test/page",
        "A 页面",
        BrowserProfile::Isolated,
        true,
    );
    let error = browser
        .call_on_target_with_timeout(&a, "text", &json!({}), Duration::from_millis(50))
        .expect_err("no webview handle yet");
    assert_eq!(error.code, "browser_closed");
    assert_eq!(
        error
            .post_state
            .as_ref()
            .and_then(|state| state["title"].as_str()),
        Some("A 页面")
    );
    let _b = create_target(
        &browser,
        "https://b.test/page",
        "B 页面",
        BrowserProfile::Shared,
        true,
    );
    let lost = browser
        .call_on_target_with_timeout(&a, "text", &json!({}), Duration::from_millis(50))
        .expect_err("active changed");
    assert_eq!(lost.code, "target_lost");
    assert_eq!(
        lost.post_state
            .as_ref()
            .and_then(|state| state["title"].as_str()),
        Some("A 页面"),
        "error post_state must not follow active B"
    );
}

#[test]
fn wait_validates_target_without_holding_table_lock_across_sleep() {
    let browser = Arc::new(Browser::new());
    let a = create_target(
        &browser,
        "https://a.test/page",
        "A 页面",
        BrowserProfile::Isolated,
        true,
    );
    let b = create_target(
        &browser,
        "https://b.test/page",
        "B 页面",
        BrowserProfile::Shared,
        false,
    );
    let worker_browser = Arc::clone(&browser);
    let target = a.clone();
    let handle = thread::spawn(move || {
        worker_browser.call_on_target_with_timeout(
            &target,
            "wait",
            &json!({ "ms": 80 }),
            Duration::from_secs(1),
        )
    });
    thread::sleep(Duration::from_millis(15));
    let switch_started = Instant::now();
    {
        let mut table = browser.tabs.lock().expect("tabs must be free during wait");
        table.set_active(Some(b.tab_id.clone()));
    }
    let switch_elapsed = switch_started.elapsed();
    assert!(
        switch_elapsed < Duration::from_millis(60),
        "wait held the tabs lock for {switch_elapsed:?}; async waits must not hold locks"
    );
    let error = handle
        .join()
        .expect("wait thread")
        .expect_err("switch during wait must invalidate target");
    assert_eq!(error.code, "target_lost");
    assert_eq!(
        error
            .post_state
            .as_ref()
            .and_then(|state| state["url"].as_str()),
        Some("https://a.test/page")
    );
}

#[test]
fn wait_for_on_target_refuses_lost_target_without_active_fallback() {
    let browser = Browser::new();
    let a = create_target(
        &browser,
        "https://a.test/page",
        "A 页面",
        BrowserProfile::Isolated,
        true,
    );
    let no_pane = browser
        .wait_for_on_target(&a, &json!({ "url": "a.test/page", "timeoutMs": 30 }))
        .expect_err("valid target without a WebView is still browser_closed");
    assert_eq!(no_pane.code, "browser_closed");
    assert_eq!(
        no_pane
            .post_state
            .as_ref()
            .and_then(|state| state["url"].as_str()),
        Some("https://a.test/page")
    );
    let _b = create_target(
        &browser,
        "https://b.test/page",
        "B 页面",
        BrowserProfile::Shared,
        true,
    );
    let error = browser
        .wait_for_on_target(&a, &json!({ "text": "x", "timeoutMs": 30 }))
        .expect_err("waitFor on lost target must fail closed");
    assert_eq!(error.code, "target_lost");
    assert_eq!(
        error
            .post_state
            .as_ref()
            .and_then(|state| state["url"].as_str()),
        Some("https://a.test/page")
    );
    // Ordinary waitFor still resolves the active pane and preserves its error.
    assert_eq!(
        browser
            .wait_for(&json!({ "text": "x", "timeoutMs": 30 }))
            .expect_err("active B has no WebView")
            .code,
        "browser_closed"
    );
}

#[test]
fn bridge_preflight_preserves_policy_checks_and_pins_target_post_state() {
    let browser = Browser::new();
    browser
        .set_policy(&json!({
            "requireConfirm": true,
            "allowedDomains": ["allowed.test"],
            "audit": true
        }))
        .expect("policy");
    let a = create_target(
        &browser,
        "https://a.test/page",
        "A 页面",
        BrowserProfile::Isolated,
        true,
    );
    let _b = create_target(
        &browser,
        "https://b.test/page",
        "B 页面",
        BrowserProfile::Shared,
        false,
    );
    // Evaluate without confirm: existing confirmation policy applies and the
    // bound error post_state is target A.
    let confirmation = crate::bridge::preflight_dispatch(
        &browser,
        "evaluate",
        &json!({ "expression": "1", "tabId": a.tab_id }),
        Some(&a),
    )
    .expect_err("confirmation required");
    assert_eq!(confirmation.code, "confirmation_required");
    assert_eq!(confirmation.retry, "safe");
    assert_eq!(
        confirmation
            .post_state
            .as_ref()
            .and_then(|state| state["url"].as_str()),
        Some("https://a.test/page")
    );
    assert!(crate::bridge::preflight_dispatch(
        &browser,
        "evaluate",
        &json!({ "expression": "1", "tabId": a.tab_id, "confirm": true }),
        Some(&a),
    )
    .is_ok());

    // URL policy is still enforced on bound navigate, pinned to target A.
    let blocked = crate::bridge::preflight_dispatch(
        &browser,
        "navigate",
        &json!({ "url": "https://blocked.test/x", "tabId": a.tab_id }),
        Some(&a),
    )
    .expect_err("blocked domain");
    assert_eq!(blocked.code, "policy_denied");
    assert_eq!(
        blocked
            .post_state
            .as_ref()
            .and_then(|state| state["url"].as_str()),
        Some("https://a.test/page")
    );

    // Bound path rejects methods that would manage tabs or capture active page.
    for method in ["newTab", "selectTab", "closeTab", "screenshot", "paste", "close"] {
        let error = crate::bridge::preflight_dispatch(
            &browser,
            method,
            &json!({ "tabId": a.tab_id }),
            Some(&a),
        )
        .expect_err("bound method must be rejected");
        assert_eq!(error.code, "param_error", "{method}: {error:?}");
        assert_eq!(
            error
                .post_state
                .as_ref()
                .and_then(|state| state["url"].as_str()),
            Some("https://a.test/page"),
            "{method} error post_state must stay pinned"
        );
    }
    // Bound navigate cannot open/switch tabs or change profile.
    assert_eq!(
        crate::bridge::preflight_dispatch(
            &browser,
            "navigate",
            &json!({ "url": "https://allowed.test/", "newTab": true, "tabId": a.tab_id }),
            Some(&a),
        )
        .expect_err("newTab rejected")
        .code,
        "param_error"
    );
    assert_eq!(
        crate::bridge::preflight_dispatch(
            &browser,
            "click",
            &json!({ "selector": "#x", "tabId": "t-foreign" }),
            Some(&a),
        )
        .expect_err("foreign tabId rejected")
        .code,
        "param_error"
    );
    assert_eq!(
        crate::bridge::preflight_dispatch(
            &browser,
            "click",
            &json!({ "selector": "#x", "tabId": a.tab_id, "inputMode": "trusted" }),
            Some(&a),
        )
        .expect_err("trusted input rejected on bound target")
        .code,
        "trusted_input_unavailable"
    );
    assert_eq!(
        crate::bridge::preflight_dispatch(
            &browser,
            "click",
            &json!({ "selector": "#x", "tabId": a.tab_id, "audit": { "before": true } }),
            Some(&a),
        )
        .expect_err("audit screenshot rejected on bound target")
        .code,
        "param_error"
    );

    // Stale target fails before policy/confirmation with target A state.
    let _c = create_target(
        &browser,
        "https://c.test/page",
        "C 页面",
        BrowserProfile::Shared,
        true,
    );
    let lost = crate::bridge::preflight_dispatch(
        &browser,
        "click",
        &json!({ "selector": "#x", "tabId": a.tab_id }),
        Some(&a),
    )
    .expect_err("stale target");
    assert_eq!(lost.code, "target_lost");
    assert_eq!(
        lost.post_state
            .as_ref()
            .and_then(|state| state["url"].as_str()),
        Some("https://a.test/page")
    );
    // Ordinary preflight keeps old semantics: active C state on policy errors.
    browser
        .set_policy(&json!({ "allowedDomains": ["allowed.test"], "requireConfirm": false }))
        .expect("policy reset");
    let ordinary = crate::bridge::preflight_dispatch(
        &browser,
        "navigate",
        &json!({ "url": "https://blocked.test/x" }),
        None,
    )
    .expect_err("ordinary policy denied");
    assert_eq!(ordinary.code, "policy_denied");
    assert_eq!(
        ordinary
            .post_state
            .as_ref()
            .and_then(|state| state["url"].as_str()),
        Some("https://c.test/page")
    );
}

#[test]
fn ordinary_dispatch_params_strip_host_guard_while_bound_keeps_it() {
    let browser = Browser::new();
    let a = create_target(
        &browser,
        "https://a.test/page",
        "A 页面",
        BrowserProfile::Isolated,
        true,
    );
    let params = json!({
        "ref": "@1",
        "__guard": { "documentId": "doc-a", "snapshotId": "1", "fast": true }
    });
    let ordinary = crate::bridge::normalize_dispatch_params(params.clone(), None);
    assert!(ordinary.get("__guard").is_none(), "ordinary path must ignore __guard");
    assert_eq!(ordinary["ref"], "@1");
    let bound = crate::bridge::normalize_dispatch_params(params, Some(&a));
    assert_eq!(bound["__guard"]["documentId"], "doc-a");
}


#[test]
fn parked_or_unplaced_view_is_not_an_open_dedicated_target() {
    assert!(!view_placed(None));
    assert!(!view_placed(Some((0.0, 0.0, 0.0, 0.0))));
    assert!(!view_placed(Some((0.0, 0.0, 1.0, 300.0))));
    assert!(!view_placed(Some((0.0, 0.0, 300.0, 1.0))));
    assert!(view_placed(Some((10.0, 20.0, 300.0, 200.0))));

    // Without a real WebView a dedicated target is never open, even if a rect
    // was reported; the predicate above is what closes the parked-pane gap.
    let browser = Browser::new();
    let target = create_target(
        &browser,
        "https://a.test/page",
        "A 页面",
        BrowserProfile::Isolated,
        true,
    );
    assert!(!browser.target_is_open(&target));
}
