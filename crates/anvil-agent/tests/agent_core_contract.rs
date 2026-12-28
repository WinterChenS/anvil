//! Cross-module contract tests for `anvil-agent`.
//!
//! These exercise the public API the way ARCH-03/04 adapters will: workspace +
//! tools + policy + audit + events + credentials together, using only temp
//! directories under the system temp dir.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anvil_agent::{
    AgentId, ApprovalDecision, AuditDecision, AuditLog, Authorization, CredentialBroker,
    CredentialFieldMeta, CredentialSecrets, CredentialState, EventDraft, EventKind, FillOutcome,
    Grant, GrantKind, InMemoryCredentialBroker, InMemoryPolicyEngine, MessageBus, MessageDraft,
    MessageKind, Plan, PlanStatus, PolicyDecision, PolicyEngine, PolicyRequest, RiskClass,
    SecretString, TaskList, TaskRecord, TaskStatus, ToolCall, ToolRegistry, ToolResult,
    WorkspaceAuditLog, WorkspaceStore, append_plan_updated, append_task_status,
};

static SERIAL: AtomicU64 = AtomicU64::new(1);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "anvil-agent-contract-{tag}-{}-{nanos}-{serial}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn read_dir_text(path: &Path) -> String {
    match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(_) => String::new(),
    }
}

#[test]
fn workspace_tool_policy_audit_and_replay_flow() {
    let dir = TempDir::new("policy-workspace");
    let now = 1_700_000_000_000;
    let clock = Arc::new(anvil_agent::ManualClock::new(now));
    let mut workspace =
        WorkspaceStore::open_with_clock(dir.path(), "workspace-default", clock.clone())
            .expect("workspace");
    let mut engine = InMemoryPolicyEngine::with_audit(
        clock.clone(),
        Box::new(WorkspaceAuditLog::for_workspace(&workspace)),
    );
    let registry = ToolRegistry::with_builtin_catalog().expect("catalog");

    let call = ToolCall::new(
        "call-1",
        "workspace.write",
        serde_json::json!({ "path": "notes.md", "content": "hello world" }),
    );
    let spec = registry.validate_call(&call).expect("valid call");
    assert_eq!(spec.risk, RiskClass::Write);
    assert!(spec.requires_approval);

    let request = PolicyRequest::new(
        AgentId::anvi(),
        &call.name,
        spec.risk,
        "workspace:workspace-default",
    )
    .with_task_id("task-1")
    .with_args_value(&call.arguments)
    .with_idempotency_key("write-notes-1");
    let Authorization::RequireApproval {
        approval_id,
        summary,
        ..
    } = engine.authorize(&request).expect("authorize")
    else {
        panic!("write should require approval");
    };
    assert!(summary.contains("workspace.write"));
    assert_eq!(engine.pending_approvals().len(), 1);
    // Model cannot self-approve.
    assert!(
        engine
            .approve(&approval_id, GrantKind::Once, "anvi")
            .is_err()
    );

    let decision =
        ApprovalDecision::approve(&approval_id, Some(GrantKind::Once)).expect("decision");
    let grant = engine
        .approve(
            &decision.approval_id,
            decision.scope_kind.unwrap_or(GrantKind::Once),
            "user",
        )
        .expect("approve");
    assert_eq!(grant.risk, RiskClass::Write);

    let Authorization::Execute { grant_id } = engine.authorize(&request).expect("authorize") else {
        panic!("approved write should execute");
    };
    assert_eq!(grant_id.as_deref(), Some(grant.id.as_str()));

    // Host executes the validated call and records the idempotent result.
    let path = call.arguments["path"].as_str().expect("path");
    let content = call.arguments["content"].as_str().expect("content");
    workspace.write_file(path, content).expect("write file");
    engine
        .record_result(&request, true, "wrote notes.md")
        .expect("record result");

    let replay = engine.authorize(&request).expect("replay authorize");
    assert_eq!(
        replay,
        Authorization::Replay {
            ok: true,
            result_summary: "wrote notes.md".to_string()
        }
    );
    assert_eq!(engine.pending_approvals().len(), 0);

    let task = TaskRecord::new("task-1", "Write notes", now)
        .expect("task")
        .with_status(TaskStatus::Completed)
        .with_agent(AgentId::anvi());
    let task_draft = task.event_draft(&AgentId::host()).expect("task event");
    workspace
        .append_event(task_draft)
        .expect("append task event");
    let plan = Plan::new("plan-1", "Collaborate with the browser operator", now).expect("plan");
    let draft = plan.event_draft(&AgentId::anvi()).expect("plan event");
    workspace.append_event(draft).expect("append plan event");
    // The standalone helpers also work against an in-memory log.
    let mut log = anvil_agent::EventLog::in_memory(clock);
    append_task_status(&mut log, &task, &AgentId::host()).expect("task event");
    append_plan_updated(&mut log, &plan, &AgentId::anvi()).expect("plan event");
    assert_eq!(log.latest_seq(), 2);
    workspace
        .append_event(
            EventDraft::new(
                EventKind::ToolResult,
                AgentId::host(),
                serde_json::json!({ "callId": "call-1", "ok": true }),
            )
            .expect("draft"),
        )
        .expect("append tool result");

    let entries = engine.audit().list(100).expect("audit");
    let decisions: Vec<AuditDecision> = entries.iter().map(|entry| entry.decision).collect();
    assert_eq!(
        decisions,
        vec![
            AuditDecision::RequireApproval,
            AuditDecision::Allow,
            AuditDecision::Allow,
            AuditDecision::Replay
        ]
    );
    assert_eq!(entries[1].grant_id.as_deref(), Some(grant.id.as_str()));
    assert_eq!(entries[2].grant_id.as_deref(), Some(grant.id.as_str()));
    assert_eq!(entries[3].decision, AuditDecision::Replay);

    let audit_path = workspace.audit_log_path();
    let persisted = WorkspaceAuditLog::new(&audit_path)
        .list(100)
        .expect("persist audit");
    assert_eq!(persisted.len(), 4);
    assert!(audit_path.is_file());

    let snapshot = workspace.snapshot().expect("snapshot");
    assert_eq!(snapshot.files, vec!["notes.md".to_string()]);
}

#[test]
fn workspace_state_plan_tasks_and_events_survive_restart() {
    let dir = TempDir::new("restart");
    let clock = Arc::new(anvil_agent::ManualClock::new(1_700_000_000_000));
    {
        let mut workspace =
            WorkspaceStore::open_with_clock(dir.path(), "workspace-default", clock.clone())
                .expect("workspace");
        workspace.set_title("Persistent Anvi").expect("title");
        workspace
            .record_browser_visit("https://login.example.test", "Sign in")
            .expect("visit");
        workspace
            .write_file("notes.md", "remember this")
            .expect("write");
        let mut plan = Plan::new("plan-1", "Inspect site", 1_700_000_000_000).expect("plan");
        plan.add_step("step-1", "Observe page", 1_700_000_000_001)
            .expect("step");
        plan.update_step(
            "step-1",
            Some(anvil_agent::StepStatus::Done),
            Some("page observed"),
            1_700_000_000_002,
        )
        .expect("update");
        plan.set_status(PlanStatus::Active, 1_700_000_000_003);
        workspace.save_plan(&plan).expect("save plan");
        let mut tasks = TaskList::new();
        tasks
            .upsert(
                TaskRecord::new("task-1", "Observe", 1_700_000_000_000)
                    .expect("task")
                    .with_session_id("default")
                    .with_status(TaskStatus::WaitingAgent),
            )
            .expect("task");
        workspace.save_tasks(&tasks).expect("save tasks");
        workspace
            .append_event(
                EventDraft::new(
                    EventKind::UserMessage,
                    AgentId::user(),
                    serde_json::json!({ "text": "please inspect the site" }),
                )
                .expect("draft"),
            )
            .expect("event");
    }

    let later = Arc::new(anvil_agent::ManualClock::new(1_700_000_005_000));
    let mut reopened =
        WorkspaceStore::open_with_clock(dir.path(), "workspace-default", later).expect("reopen");
    let snapshot = reopened.snapshot().expect("snapshot");
    assert_eq!(snapshot.title, "Persistent Anvi");
    assert_eq!(snapshot.browser.last_url, "https://login.example.test");
    assert_eq!(snapshot.browser.session_id, "default");
    assert_eq!(
        reopened.read_file("notes.md").expect("read"),
        "remember this"
    );
    let plan = reopened.load_plan().expect("plan");
    assert_eq!(plan.id, "plan-1");
    assert_eq!(plan.progress().done, 1);
    assert_eq!(plan.progress().percent, 100);
    let tasks = reopened.load_tasks().expect("tasks");
    assert_eq!(
        tasks.get("task-1").map(|task| task.status),
        Some(TaskStatus::WaitingAgent)
    );
    assert_eq!(reopened.latest_event_seq(), 1);
    let events = reopened.events_since(0, 10).expect("events");
    assert_eq!(events[0].kind, EventKind::UserMessage);
    let next = reopened
        .append_event(
            EventDraft::new(EventKind::Audit, AgentId::host(), serde_json::json!({}))
                .expect("draft"),
        )
        .expect("append after restart");
    assert_eq!(next.seq, 2);
}

#[test]
fn credential_values_never_reach_events_audit_results_or_files() {
    let secret_value = "sentinel-secret-value-9f3";
    let origin = "https://login.example.test";
    let dir = TempDir::new("credentials");
    let clock = Arc::new(anvil_agent::ManualClock::new(1_700_000_000_000));
    let mut workspace =
        WorkspaceStore::open_with_clock(dir.path(), "workspace-default", clock.clone())
            .expect("workspace");
    let mut broker = InMemoryCredentialBroker::new(clock.clone());
    let status = broker
        .store_user_credentials(
            origin,
            CredentialSecrets::from_pairs([
                ("username", SecretString::new("alice")),
                ("password", SecretString::new(secret_value)),
            ])
            .expect("secrets"),
        )
        .expect("store");
    assert_eq!(status.state, CredentialState::UserSupplied);
    assert!(status.has_saved_credentials());

    let fields = vec![
        CredentialFieldMeta::new("username", "text", "Username", true, false).expect("field"),
        CredentialFieldMeta::new("password", "password", "password", true, true).expect("field"),
    ];
    let outcome = broker
        .fill_saved_login(origin, "req-1", &fields, None)
        .expect("fill");
    assert_eq!(
        outcome,
        FillOutcome::Filled {
            fields_filled: vec!["username".to_string(), "password".to_string()]
        }
    );
    assert!(!format!("{broker:?}").contains(secret_value));
    assert!(!format!("{:?}", status).contains(secret_value));
    assert!(
        !serde_json::to_string(&status)
            .expect("status wire")
            .contains(secret_value)
    );
    assert!(
        !serde_json::to_string(&outcome)
            .expect("fill wire")
            .contains(secret_value)
    );

    let event = workspace
        .append_event(
            EventDraft::new(
                EventKind::BrowserAuthRequired,
                AgentId::browser_operator(),
                serde_json::json!({
                    "origin": origin,
                    "displaySite": "login.example.test",
                    "reason": "credentials_missing",
                    "password": secret_value,
                    "fields": [{ "key": "username", "secret": false }],
                }),
            )
            .expect("event draft"),
        )
        .expect("event");
    let event_wire = serde_json::to_string(&event).expect("event wire");
    assert!(!event_wire.contains(secret_value));
    assert_eq!(event.payload["password"], "[redacted]");

    let mut engine = InMemoryPolicyEngine::new(clock);
    let request = PolicyRequest::new(
        AgentId::browser_operator(),
        "browser.act",
        RiskClass::SensitiveWrite,
        "browser:default",
    )
    .with_args_value(&serde_json::json!({
        "action": "fill",
        "password": secret_value,
        "username": "alice"
    }))
    .untrusted();
    assert!(!request.args_summary_redacted.contains(secret_value));
    engine.authorize(&request).expect("authorize");
    let audit = engine.audit().list(10).expect("audit");
    assert_eq!(audit.len(), 1);
    let audit_wire = serde_json::to_string(&audit[0]).expect("audit wire");
    assert!(!audit_wire.contains(secret_value));

    let result = ToolResult::success(
        "call-1",
        "credential_filled username=password",
        Some("filled username; secret stored host-side"),
    );
    let result_wire = serde_json::to_string(&result).expect("result wire");
    assert!(!result_wire.contains(secret_value));

    // No persisted workspace/audit file contains the secret value.
    for relative in ["workspace.json", "events.jsonl"] {
        let text = read_dir_text(&workspace.root().join(relative));
        assert!(!text.contains(secret_value), "leak in {relative}");
    }
    assert!(!read_dir_text(&workspace.audit_log_path()).contains(secret_value));
}

#[test]
fn message_bus_and_event_log_share_the_collaboration_cursors() {
    let dir = TempDir::new("bus-events");
    let clock = Arc::new(anvil_agent::ManualClock::new(1_700_000_000_000));
    let mut workspace =
        WorkspaceStore::open_with_clock(dir.path(), "workspace-default", clock.clone())
            .expect("workspace");
    let mut bus = MessageBus::with_clock(clock);
    let operator = AgentId::browser_operator();
    let anvi = AgentId::anvi();
    bus.subscribe(&operator).expect("subscribe");

    let request = bus
        .send(
            MessageDraft::new(
                anvi.clone(),
                operator.clone(),
                MessageKind::Request,
                "observe the page",
            )
            .with_task_id("task-1")
            .with_correlation_id("corr-1"),
        )
        .expect("send request");
    workspace
        .append_event(
            EventDraft::new(
                EventKind::ToolCall,
                anvi.clone(),
                serde_json::json!({ "tool": "browser.operator.start", "messageId": request.id }),
            )
            .expect("draft")
            .with_task_id("task-1"),
        )
        .expect("event");
    let inbox = bus.take_for(&operator, 10).expect("take");
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].body, "observe the page");
    assert_eq!(bus.take_for(&operator, 10).expect("empty").len(), 0);

    let outcome = bus
        .wait_for_message(&operator, bus.cursor(&operator), 0, 10)
        .expect("poll");
    assert!(outcome.timed_out);
    assert!(!outcome.ready());

    bus.send_to(
        &operator,
        &anvi,
        MessageKind::Reply,
        "page_report: sign-in form",
    )
    .expect("reply");
    let reply = bus
        .wait_for_message(&anvi, 0, 5_000, 10)
        .expect("poll reply");
    assert!(reply.ready());
    assert_eq!(reply.messages[0].body, "page_report: sign-in form");
    workspace
        .append_event(
            EventDraft::new(
                EventKind::BrowserPageReport,
                operator,
                serde_json::json!({ "title": "Sign in", "auth": "login_detected" }),
            )
            .expect("draft")
            .with_task_id("task-1")
            .with_session_id("default")
            .untrusted(),
        )
        .expect("event");
    assert_eq!(workspace.latest_event_seq(), 2);
    let events = workspace.events_since(1, 10).expect("events");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, EventKind::BrowserPageReport);
    assert!(events[0].untrusted);
    assert_eq!(events[0].session_id.as_deref(), Some("default"));
}

#[test]
fn catalog_risk_metadata_and_argument_validation_feed_policy() {
    let registry = ToolRegistry::with_builtin_catalog().expect("catalog");
    let mut engine =
        InMemoryPolicyEngine::new(Arc::new(anvil_agent::ManualClock::new(1_700_000_000_000)));

    // Read tool: auto-allowed.
    let read = ToolCall::new(
        "c1",
        "workspace.read",
        serde_json::json!({ "path": "notes.md" }),
    );
    let spec = registry.validate_call(&read).expect("valid read");
    let request = PolicyRequest::new(AgentId::anvi(), &read.name, spec.risk, "workspace:default");
    assert_eq!(
        engine.decide(&request).expect("decide"),
        PolicyDecision::Allow
    );

    // Browser interaction is a Write action: allowed under a host-issued
    // session grant for the exact browser scope.
    let act = ToolCall::new(
        "c2",
        "browser.act",
        serde_json::json!({ "action": "click", "ref": "e12" }),
    );
    let spec = registry.validate_call(&act).expect("valid act");
    assert_eq!(spec.risk, RiskClass::Write);
    engine
        .record_grant(
            Grant::new(
                "browser:default",
                RiskClass::Write,
                GrantKind::Session,
                1_700_000_000_000,
                "host",
            )
            .expect("grant"),
        )
        .expect("record grant");
    let request = PolicyRequest::new(AgentId::anvi(), &act.name, spec.risk, "browser:default");
    assert_eq!(
        engine.decide(&request).expect("decide"),
        PolicyDecision::Allow
    );

    // SensitiveWrite (declared by the operator/machine path, not by any
    // currently registered builtin tool) always requires explicit one-shot
    // approval and standing grants never cover it.
    let sensitive = PolicyRequest::new(
        AgentId::anvi(),
        "browser.operator",
        RiskClass::SensitiveWrite,
        "browser:default",
    )
    .untrusted();
    let PolicyDecision::RequireApproval {
        approval_id, risk, ..
    } = engine.decide(&sensitive).expect("decide")
    else {
        panic!("sensitive write requires approval");
    };
    assert_eq!(risk, RiskClass::SensitiveWrite);
    assert!(
        engine
            .approve(&approval_id, GrantKind::Session, "user")
            .is_err()
    );
    let grant = engine
        .approve(&approval_id, GrantKind::Once, "user")
        .expect("approve once");
    assert_eq!(
        engine.authorize(&sensitive).expect("authorize"),
        Authorization::Execute {
            grant_id: Some(grant.id)
        }
    );
    assert!(matches!(
        engine.decide(&sensitive).expect("decide"),
        PolicyDecision::RequireApproval { .. }
    ));

    // Invalid call never reaches policy: validation fails first.
    let invalid = ToolCall::new(
        "c3",
        "browser.act",
        serde_json::json!({ "action": "fill", "value": "secret-not-allowed" }),
    );
    assert!(registry.validate_call(&invalid).is_err());
    let unknown = ToolCall::new("c4", "shell.exec", serde_json::json!({ "cmd": "rm -rf /" }));
    assert!(registry.validate_call(&unknown).is_err());
}
