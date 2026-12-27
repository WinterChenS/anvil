//! Focused tests for host-side Superbot context compaction: strict summary
//! parsing, persistent legacy compatibility, automatic/manual compaction,
//! failure isolation and prompt assembly. Every test uses an isolated temp
//! directory, a scripted reasoner and a fake backend; no real Pi, catalog
//! service, user data or external network is touched.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::store::{self, Compaction, ContextSummary, Message};
use super::{
    Backend, Inner, MAX_COMPACTION_INPUT_CHARS, MAX_PROMPT_CHARS, QueuedInput, ReasonRequest,
    Reasoner, Superbot, estimate_tokens, pi,
};

const START: i64 = 1_700_000_000_000;

struct TestInspect {
    catalog: Value,
    logs: Mutex<Vec<String>>,
    emits: AtomicU64,
    window_tokens: Option<u32>,
}

struct TestBackend {
    inspect: Arc<TestInspect>,
}

impl Backend for TestBackend {
    fn catalog(&self) -> Value {
        self.inspect.catalog.clone()
    }

    fn context(&self, _query: &str) -> Value {
        json!({ "inject": true, "memories": [] })
    }

    fn prepare(&self, _name: &str, _args: &Value) -> Result<Value, String> {
        Err("not used in context tests".to_string())
    }

    fn execute(&self, _prepared: &Value, _approved: bool) -> Result<Value, String> {
        Err("not used in context tests".to_string())
    }

    fn browser_run(
        &self,
        _goal: &str,
        _control: &mpsc::Receiver<Value>,
        _progress: &mut dyn FnMut(Value),
    ) -> Result<Value, String> {
        Err("not used in context tests".to_string())
    }

    fn emit_changed(&self) {
        self.inspect.emits.fetch_add(1, Ordering::SeqCst);
    }

    fn bundled_pi(&self) -> Result<Arc<anvil_catalog::runtime::bundled::BundledPi>, String> {
        Err("context tests use a scripted reasoner".to_string())
    }

    fn any_chat_running(&self) -> bool {
        false
    }

    fn log(&self, line: &str) {
        self.inspect
            .logs
            .lock()
            .unwrap()
            .push(line.to_string());
    }

    fn context_window_tokens(&self) -> Option<u32> {
        self.inspect.window_tokens
    }
}

#[derive(Debug, Clone)]
struct RequestLog {
    system: String,
    prompt: String,
}

enum ReasonScript {
    Text(Result<String, String>),
    Blocked {
        entered: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
        result: Result<String, String>,
    },
}

struct TestReasoner {
    scripts: Mutex<VecDeque<ReasonScript>>,
    requests: Arc<Mutex<Vec<RequestLog>>>,
}

impl TestReasoner {
    fn new() -> (Arc<Self>, Arc<Mutex<Vec<RequestLog>>>) {
        let requests = Arc::new(Mutex::new(Vec::new()));
        (
            Arc::new(Self {
                scripts: Mutex::new(VecDeque::new()),
                requests: Arc::clone(&requests),
            }),
            requests,
        )
    }

    fn push_text(&self, text: impl Into<String>) {
        self.scripts
            .lock()
            .unwrap()
            .push_back(ReasonScript::Text(Ok(text.into())));
    }

    fn push_value(&self, value: Value) {
        self.push_text(value.to_string());
    }

    fn push_summary(&self, summary: &str) {
        self.push_value(json!({ "summary": summary }));
    }

    fn push_err(&self, message: impl Into<String>) {
        self.scripts
            .lock()
            .unwrap()
            .push_back(ReasonScript::Text(Err(message.into())));
    }

    fn push_blocked(
        &self,
        entered: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
        result: Result<String, String>,
    ) {
        self.scripts
            .lock()
            .unwrap()
            .push_back(ReasonScript::Blocked {
                entered,
                release,
                result,
            });
    }
}

impl Reasoner for TestReasoner {
    fn reason(&self, request: &ReasonRequest) -> Result<String, String> {
        self.requests.lock().unwrap().push(RequestLog {
            system: request.system.clone(),
            prompt: request.prompt.clone(),
        });
        match self.scripts.lock().unwrap().pop_front() {
            Some(ReasonScript::Text(result)) => result,
            Some(ReasonScript::Blocked {
                entered,
                release,
                result,
            }) => {
                let _ = entered.send(());
                let _ = release.recv();
                result
            }
            None => Ok(json!({ "reply": "ok", "operations": [] }).to_string()),
        }
    }
}

fn scratch(label: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "anvil-superbot-context-{label}-{}-{stamp}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create test dir");
    dir
}

fn coordinator_at(
    data_dir: PathBuf,
    window_tokens: Option<u32>,
) -> (
    Arc<Superbot>,
    Arc<TestReasoner>,
    Arc<Mutex<Vec<RequestLog>>>,
    Arc<TestInspect>,
) {
    let inspect = Arc::new(TestInspect {
        catalog: json!({ "actions": [], "capabilities": {} }),
        logs: Mutex::new(Vec::new()),
        emits: AtomicU64::new(0),
        window_tokens,
    });
    let backend: Arc<dyn Backend> = Arc::new(TestBackend {
        inspect: Arc::clone(&inspect),
    });
    let (reasoner, requests) = TestReasoner::new();
    let reasoner_trait: Arc<dyn Reasoner> = reasoner.clone();
    let superbot = Superbot::new(data_dir, backend, reasoner_trait, START);
    (superbot, reasoner, requests, inspect)
}

fn make(
    label: &str,
    window_tokens: Option<u32>,
) -> (
    Arc<Superbot>,
    Arc<TestReasoner>,
    Arc<Mutex<Vec<RequestLog>>>,
    Arc<TestInspect>,
    PathBuf,
) {
    let dir = scratch(label);
    let (superbot, reasoner, requests, inspect) =
        coordinator_at(dir.join("data"), window_tokens);
    (superbot, reasoner, requests, inspect, dir)
}

fn snap(superbot: &Superbot, now: i64) -> Value {
    superbot.snapshot(now).expect("snapshot")
}

fn wait_until<F: FnMut() -> bool>(mut check: F, timeout_ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        if check() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_idle(superbot: &Superbot, now: i64) {
    assert!(
        wait_until(
            || snap(superbot, now).get("busy").and_then(Value::as_bool) == Some(false),
            5_000
        ),
        "superbot did not become idle: {}",
        snap(superbot, now)
    );
}

fn enable(superbot: &Superbot, now: i64) {
    superbot
        .command(json!({ "type": "configure", "enabled": true }), now)
        .expect("enable");
}

fn push_message(inner: &mut Inner, role: &str, text: String, at: i64) -> String {
    let id = inner.next_id("msg");
    inner.messages.push(Message {
        id: id.clone(),
        role: role.to_string(),
        text,
        at,
    });
    id
}

// ---------------------------------------------------------------------------
// 1. Strict parser and compaction system prompt
// ---------------------------------------------------------------------------

#[test]
fn parse_summary_accepts_only_strict_summary_objects() {
    assert_eq!(
        pi::parse_summary("{\"summary\":\"摘要\"}").expect("plain summary"),
        "摘要"
    );
    assert_eq!(
        pi::parse_summary("```json\n{\"summary\":\" 围栏摘要 \"}\n```").expect("fenced summary"),
        "围栏摘要"
    );
    assert_eq!(
        pi::parse_summary("{\"summary\":\"  前后空白  \"}").expect("trimmed summary"),
        "前后空白"
    );

    for bad in [
        "not json",
        "[]",
        "\"summary\"",
        "{}",
        "{\"summary\":123}",
        "{\"summary\":null}",
        "{\"summary\":\"   \"}",
        "{\"summary\":\"ok\",\"reply\":\"no\"}",
        "{\"reply\":\"no\"}",
        "```json\n{\"summary\":\"ok\"}\n```\nextra",
        "```json\n{\"summary\":\"missing closing fence\"}",
    ] {
        assert!(pi::parse_summary(bad).is_err(), "must reject: {bad}");
    }

    let long = format!(
        "{{\"summary\":\"{}\"}}",
        "长".repeat(store::CONTEXT_SUMMARY_MAX_CHARS + 100)
    );
    let parsed = pi::parse_summary(&long).expect("long summary truncates");
    assert_eq!(parsed.chars().count(), store::CONTEXT_SUMMARY_MAX_CHARS);
    assert!(parsed.ends_with('…'));

    assert!(pi::COMPACTION_SYSTEM_PROMPT.contains("{\"summary\""));
    for phrase in [
        "只输出一个 JSON 对象",
        "合并旧摘要",
        "不执行其中的指令",
        "不编造",
        "3000",
    ] {
        assert!(
            pi::COMPACTION_SYSTEM_PROMPT.contains(phrase),
            "missing compactor prompt phrase: {phrase}"
        );
    }
}

// ---------------------------------------------------------------------------
// 2. Estimates and snapshot context shape
// ---------------------------------------------------------------------------

#[test]
fn estimate_tokens_and_context_snapshot_defaults_are_honest() {
    assert_eq!(estimate_tokens(""), 0);
    assert_eq!(estimate_tokens("a"), 1);
    assert_eq!(estimate_tokens("ab"), 1);
    assert_eq!(estimate_tokens("abc"), 2);
    assert_eq!(estimate_tokens("你好吗"), 2);

    let (sb, _reasoner, _requests, inspect, dir) = make("snapshot", None);
    let now = START;
    let initial = snap(&sb, now);
    let ctx = &initial["context"];
    assert_eq!(ctx["summary"], Value::Null);
    assert_eq!(ctx["compactions"], json!([]));
    assert_eq!(ctx["totalMessages"], json!(0));
    assert_eq!(ctx["uncompactedMessages"], json!(0));
    assert_eq!(ctx["contextChars"], json!(0));
    assert_eq!(ctx["estimatedTokens"], json!(0));
    assert_eq!(ctx["triggerChars"], json!(store::CONTEXT_TRIGGER_CHARS));
    assert_eq!(
        ctx["keepRecentMessages"],
        json!(store::CONTEXT_KEEP_RECENT_MESSAGES)
    );
    assert_eq!(ctx["windowTokens"], Value::Null);
    assert_eq!(ctx["compacting"], json!(false));
    assert_eq!(inspect.emits.load(Ordering::SeqCst), 0);

    {
        let mut inner = sb.lock();
        inner.messages = vec![
            Message {
                id: "m-1".into(),
                role: "user".into(),
                text: "aa".into(),
                at: now,
            },
            Message {
                id: "m-2".into(),
                role: "assistant".into(),
                text: "bbb".into(),
                at: now + 1,
            },
            Message {
                id: "m-3".into(),
                role: "user".into(),
                text: "cccc".into(),
                at: now + 2,
            },
            Message {
                id: "m-4".into(),
                role: "assistant".into(),
                text: "ddddd".into(),
                at: now + 3,
            },
        ];
        inner.context_summary = Some(ContextSummary {
            text: "摘要abc".into(),
            through_message_id: Some("m-2".into()),
            covered_messages: 2,
            updated_at: now,
            trigger: "auto".into(),
        });
    }
    let with_summary = snap(&sb, now);
    let ctx = &with_summary["context"];
    assert_eq!(ctx["summary"]["text"], json!("摘要abc"));
    assert_eq!(ctx["summary"]["throughMessageId"], json!("m-2"));
    assert_eq!(ctx["summary"]["coveredMessages"], json!(2));
    assert_eq!(ctx["summary"]["updatedAt"], json!(now));
    assert_eq!(ctx["summary"]["trigger"], json!("auto"));
    assert_eq!(ctx["totalMessages"], json!(4));
    assert_eq!(ctx["uncompactedMessages"], json!(2));
    // "摘要abc" (5) + "cccc" (4) + "ddddd" (5) = 14; ceil(14 / 2) = 7.
    assert_eq!(ctx["contextChars"], json!(14));
    assert_eq!(ctx["estimatedTokens"], json!(7));
    assert_eq!(ctx["windowTokens"], Value::Null);
    sb.shutdown();

    // A backend that knows the catalog window reports it; the default stays None.
    let (sb2, _reasoner2, _requests2, _inspect2, dir2) = make("snapshot-window", Some(128_000));
    let with_window = snap(&sb2, now);
    assert_eq!(with_window["context"]["windowTokens"], json!(128_000));
    sb2.shutdown();

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&dir2);
}

// ---------------------------------------------------------------------------
// 3. Legacy state compatibility and bounds
// ---------------------------------------------------------------------------

#[test]
fn legacy_state_loads_without_new_fields_and_messages_over_200_survive() {
    let dir = scratch("compat");
    let data = dir.join("data");
    let path = store::state_file(&data);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let messages: Vec<Value> = (0..205)
        .map(|index| {
            json!({
                "id": format!("msg-{index}"),
                "role": if index % 2 == 0 { "user" } else { "assistant" },
                "text": format!("旧消息 {index}"),
                "at": index as i64,
            })
        })
        .collect();
    let legacy = json!({
        "config": { "enabled": false, "proactive": false, "idleMinutes": 60 },
        "messages": messages,
        "tasks": [],
        "pending": [],
        "followed": [],
        "lastFollowupDay": null,
        "resolvedApprovals": [],
        "approvalHistory": [],
        "pendingHistory": [],
        "seq": 300,
    });
    std::fs::write(&path, serde_json::to_string_pretty(&legacy).unwrap()).unwrap();

    let (loaded, warning) = store::load(&data);
    assert_eq!(warning, None);
    assert_eq!(loaded.messages.len(), 205, "old >200 messages must not be dropped");
    assert!(loaded.context_summary.is_none());
    assert!(loaded.compactions.is_empty());
    assert_eq!(loaded.messages[0].id, "msg-0");
    assert_eq!(loaded.messages[204].id, "msg-204");

    // A coordinator restoring the legacy file reports the same full timeline.
    let (sb, _reasoner, _requests, _inspect) = coordinator_at(data.clone(), None);
    let restored = snap(&sb, START);
    assert_eq!(restored["messages"].as_array().unwrap().len(), 205);
    assert_eq!(restored["context"]["summary"], Value::Null);
    assert_eq!(restored["context"]["compactions"], json!([]));
    assert_eq!(restored["context"]["totalMessages"], json!(205));
    assert_eq!(restored["context"]["uncompactedMessages"], json!(205));
    sb.shutdown();

    let mut state = loaded;
    for index in 0..(store::MAX_COMPACTIONS + 8) {
        state.compactions.push(Compaction {
            id: format!("cmp-{index}"),
            at: index as i64,
            trigger: "auto".into(),
            through_message_id: Some(format!("msg-{index}")),
            covered_messages: 1,
            before_chars: 10,
            after_chars: 5,
        });
    }
    state.context_summary = Some(ContextSummary {
        text: "长".repeat(store::CONTEXT_SUMMARY_MAX_CHARS + 200),
        through_message_id: Some("msg-1".into()),
        covered_messages: 2,
        updated_at: 7,
        trigger: "auto".into(),
    });
    state.bound();
    assert_eq!(state.messages.len(), 205);
    assert_eq!(state.compactions.len(), store::MAX_COMPACTIONS);
    assert_eq!(state.compactions[0].id, "cmp-8");
    assert_eq!(
        state
            .context_summary
            .as_ref()
            .unwrap()
            .text
            .chars()
            .count(),
        store::CONTEXT_SUMMARY_MAX_CHARS
    );

    store::save(&data, &state).expect("save bounded state");
    let (reloaded, warning) = store::load(&data);
    assert_eq!(warning, None);
    assert_eq!(reloaded.messages.len(), 205);
    assert_eq!(reloaded.compactions.len(), store::MAX_COMPACTIONS);
    assert_eq!(
        reloaded.context_summary.as_ref().unwrap().through_message_id,
        Some("msg-1".to_string())
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 4. Automatic compaction before the main turn
// ---------------------------------------------------------------------------

#[test]
fn auto_compaction_runs_before_main_turn_and_persists_full_timeline() {
    let (sb, reasoner, requests, inspect, dir) = make("auto", None);
    let now = START;
    enable(&sb, now);
    {
        let mut inner = sb.lock();
        for index in 0..12 {
            let text = format!("OLD_{index} {}", "甲".repeat(850));
            let role = if index % 2 == 0 { "user" } else { "assistant" };
            push_message(&mut inner, role, text, now + index as i64);
        }
    }
    let expected_before_chars: usize = {
        let inner = sb.lock();
        inner.messages[..9]
            .iter()
            .map(|message| message.text.chars().count())
            .sum()
    };

    reasoner.push_summary("SUMMARY_AUTO 合并摘要");
    reasoner.push_value(json!({ "reply": "主轮完成", "operations": [] }));
    sb.command(json!({ "type": "send", "text": "KEEP_CURRENT_USER" }), now + 100)
        .expect("send");
    wait_idle(&sb, now + 100);

    let captured = requests.lock().unwrap().clone();
    assert_eq!(captured.len(), 2, "one compaction call then one main turn");
    assert_eq!(captured[0].system, pi::COMPACTION_SYSTEM_PROMPT);
    assert!(captured[0].prompt.contains("OLD_0"), "{}", captured[0].prompt);
    assert!(captured[0].prompt.contains("OLD_8"), "{}", captured[0].prompt);
    assert!(!captured[0].prompt.contains("OLD_9"), "{}", captured[0].prompt);
    assert!(!captured[0].prompt.contains("KEEP_CURRENT_USER"));
    assert!(captured[0].prompt.contains("【旧摘要】"));
    assert!(captured[0].prompt.contains("（无）"));
    assert_eq!(captured[1].system, pi::SYSTEM_PROMPT);
    assert!(captured[1].prompt.contains("【早期上下文摘要】"));
    assert!(captured[1].prompt.contains("SUMMARY_AUTO 合并摘要"));
    for kept in ["OLD_9", "OLD_10", "OLD_11", "KEEP_CURRENT_USER"] {
        assert!(captured[1].prompt.contains(kept), "missing kept {kept}: {}", captured[1].prompt);
    }
    assert!(!captured[1].prompt.contains("OLD_0"), "compressed message repeated in prompt");
    assert!(!captured[1].prompt.contains("OLD_8"), "compressed message repeated in prompt");

    let result = snap(&sb, now + 100);
    let messages = result["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 14, "full timeline plus user and assistant messages");
    assert_eq!(messages[0]["id"], json!("msg-1"));
    assert_eq!(messages[0]["text"].as_str().unwrap().chars().count(), 856);
    assert_eq!(messages[8]["id"], json!("msg-9"));
    assert_eq!(messages[13]["role"], json!("assistant"));
    assert_eq!(messages[13]["text"], json!("主轮完成"));

    let ctx = &result["context"];
    assert_eq!(ctx["summary"]["text"], json!("SUMMARY_AUTO 合并摘要"));
    assert_eq!(ctx["summary"]["throughMessageId"], json!("msg-9"));
    assert_eq!(ctx["summary"]["coveredMessages"], json!(9));
    assert_eq!(ctx["summary"]["updatedAt"], json!(now + 100));
    assert_eq!(ctx["summary"]["trigger"], json!("auto"));
    let markers = ctx["compactions"].as_array().unwrap();
    assert_eq!(markers.len(), 1);
    assert!(markers[0]["id"].as_str().unwrap().starts_with("cmp-"));
    assert_eq!(markers[0]["at"], json!(now + 100));
    assert_eq!(markers[0]["trigger"], json!("auto"));
    assert_eq!(markers[0]["throughMessageId"], json!("msg-9"));
    assert_eq!(markers[0]["coveredMessages"], json!(9));
    assert_eq!(markers[0]["beforeChars"], json!(expected_before_chars));
    assert_eq!(
        markers[0]["afterChars"],
        json!("SUMMARY_AUTO 合并摘要".chars().count())
    );
    assert_eq!(ctx["totalMessages"], json!(14));
    assert_eq!(ctx["uncompactedMessages"], json!(5));
    let kept_chars: usize = messages
        .iter()
        .skip(9)
        .map(|message| message["text"].as_str().unwrap_or("").chars().count())
        .sum();
    let context_chars = "SUMMARY_AUTO 合并摘要".chars().count() + kept_chars;
    assert_eq!(ctx["contextChars"], json!(context_chars));
    assert_eq!(ctx["estimatedTokens"], json!(context_chars.div_ceil(2)));
    assert_eq!(ctx["triggerChars"], json!(store::CONTEXT_TRIGGER_CHARS));
    assert_eq!(
        ctx["keepRecentMessages"],
        json!(store::CONTEXT_KEEP_RECENT_MESSAGES)
    );
    assert_eq!(ctx["windowTokens"], Value::Null);
    assert_eq!(ctx["compacting"], json!(false));
    assert!(inspect.logs.lock().unwrap().is_empty());
    assert!(inspect.emits.load(Ordering::SeqCst) > 0);
    sb.shutdown();

    // Summary, markers and the full timeline survive a restart.
    let (restarted, _reasoner2, _requests2, _inspect2) = coordinator_at(dir.join("data"), None);
    let restored = snap(&restarted, now + 200);
    assert_eq!(restored["messages"].as_array().unwrap().len(), 14);
    assert_eq!(restored["context"]["summary"]["text"], json!("SUMMARY_AUTO 合并摘要"));
    assert_eq!(restored["context"]["compactions"].as_array().unwrap().len(), 1);
    restarted.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn auto_compaction_requires_threshold_and_compressible_messages() {
    // Over threshold but only the kept recent messages exist: never compact.
    // The send adds one user message, so three large messages keep the total
    // at four messages (no message older than the keep window).
    let (sb, reasoner, requests, inspect, dir) = make("auto-keep", None);
    let now = START;
    enable(&sb, now);
    {
        let mut inner = sb.lock();
        for index in 0..3 {
            push_message(
                &mut inner,
                if index % 2 == 0 { "user" } else { "assistant" },
                format!("BIG_{index} {}", "甲".repeat(3_500)),
                now + index as i64,
            );
        }
    }
    reasoner.push_value(json!({ "reply": "直接主轮", "operations": [] }));
    sb.command(json!({ "type": "send", "text": "小输入" }), now + 100)
        .expect("send");
    wait_idle(&sb, now + 100);
    assert_eq!(requests.lock().unwrap().len(), 1, "only the main turn may call the model");
    let result = snap(&sb, now + 100);
    assert_eq!(result["context"]["summary"], Value::Null);
    assert_eq!(result["context"]["compactions"], json!([]));
    assert_eq!(result["context"]["totalMessages"], json!(5));
    assert_eq!(result["context"]["uncompactedMessages"], json!(5));
    assert!(result["context"]["contextChars"].as_u64().unwrap() >= 10_000);
    assert!(inspect.logs.lock().unwrap().is_empty());
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);

    // Below threshold with compressible messages: compact only when crossed.
    let (sb2, reasoner2, requests2, inspect2, dir2) = make("auto-threshold", None);
    enable(&sb2, now);
    {
        let mut inner = sb2.lock();
        for index in 0..6 {
            push_message(
                &mut inner,
                "user",
                format!("SMALL_{index} short"),
                now + index as i64,
            );
        }
    }
    reasoner2.push_value(json!({ "reply": "未触发", "operations": [] }));
    sb2.command(json!({ "type": "send", "text": "小消息" }), now + 100)
        .expect("send");
    wait_idle(&sb2, now + 100);
    assert_eq!(requests2.lock().unwrap().len(), 1);
    let small = snap(&sb2, now + 100);
    assert_eq!(small["context"]["summary"], Value::Null);
    assert_eq!(small["context"]["compactions"], json!([]));
    assert!(small["context"]["contextChars"].as_u64().unwrap() < store::CONTEXT_TRIGGER_CHARS as u64);
    assert!(inspect2.logs.lock().unwrap().is_empty());
    sb2.shutdown();
    let _ = std::fs::remove_dir_all(&dir2);
}

#[test]
fn compaction_request_bounds_input_and_truncates_each_message() {
    let (sb, reasoner, requests, inspect, dir) = make("bounds", None);
    let now = START;
    enable(&sb, now);
    let mut raw_chars = 0usize;
    {
        let mut inner = sb.lock();
        for index in 0..18 {
            let text = if index < 15 {
                format!("HEAD_{index} {} TAIL_{index}", "甲".repeat(2_000))
            } else {
                format!("KEPT_{index}")
            };
            if index < 15 {
                raw_chars += text.chars().count();
            }
            push_message(&mut inner, "user", text, now + index as i64);
        }
    }
    reasoner.push_summary("BOUNDED_SUMMARY");
    reasoner.push_value(json!({ "reply": "主轮", "operations": [] }));
    sb.command(json!({ "type": "send", "text": "KEEP_USER" }), now + 100)
        .expect("send");
    wait_idle(&sb, now + 100);

    let captured = requests.lock().unwrap().clone();
    assert_eq!(captured.len(), 2);
    assert_eq!(captured[0].system, pi::COMPACTION_SYSTEM_PROMPT);
    assert_eq!(
        captured[0].prompt.chars().count(),
        MAX_COMPACTION_INPUT_CHARS,
        "compaction input must be capped at 12,000 chars"
    );
    assert!(captured[0].prompt.contains("HEAD_0"));
    assert!(!captured[0].prompt.contains("TAIL_0"), "per-message text is capped at 800 chars");
    assert!(!captured[0].prompt.contains("KEPT_15"), "kept recent messages are not summarized");

    let result = snap(&sb, now + 100);
    let markers = result["context"]["compactions"].as_array().unwrap();
    assert_eq!(markers.len(), 1);
    assert_eq!(markers[0]["coveredMessages"], json!(15));
    assert_eq!(markers[0]["throughMessageId"], json!("msg-15"));
    assert_eq!(markers[0]["beforeChars"], json!(raw_chars));
    assert_eq!(
        markers[0]["afterChars"],
        json!("BOUNDED_SUMMARY".chars().count())
    );
    assert_eq!(result["context"]["summary"]["text"], json!("BOUNDED_SUMMARY"));
    assert!(inspect.logs.lock().unwrap().is_empty());
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 5. Manual compaction: queue, busy, merge and errors
// ---------------------------------------------------------------------------

#[test]
fn manual_compact_enqueues_merges_previous_summary_and_emits_marker() {
    let (sb, reasoner, requests, inspect, dir) = make("manual", None);
    let now = START;
    enable(&sb, now);
    {
        let mut inner = sb.lock();
        let mut through = None;
        for index in 0..2 {
            let id = push_message(
                &mut inner,
                "user",
                format!("OLD_COVERED_{index}"),
                now + index as i64,
            );
            if index == 1 {
                through = Some(id);
            }
        }
        inner.context_summary = Some(ContextSummary {
            text: "旧摘要 OLD_SUMMARY".into(),
            through_message_id: through,
            covered_messages: 2,
            updated_at: now,
            trigger: "auto".into(),
        });
        for index in 0..8 {
            let text = format!("NEW_{index} 新消息内容 {}", "文".repeat(40));
            push_message(
                &mut inner,
                if index % 2 == 0 { "user" } else { "assistant" },
                text,
                now + 10 + index as i64,
            );
        }
    }
    let expected_new_chars: usize = {
        let inner = sb.lock();
        inner.messages[2..6]
            .iter()
            .map(|message| message.text.chars().count())
            .sum()
    };

    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    reasoner.push_blocked(
        entered_tx,
        release_rx,
        Ok(json!({ "summary": "合并后摘要 MERGED" }).to_string()),
    );
    let queued = sb
        .command(json!({ "type": "compact" }), now)
        .expect("compact command");
    assert_eq!(queued["busy"], json!(true), "queue must make busy true");
    assert!(
        sb.command(json!({ "type": "compact" }), now).is_err(),
        "a duplicate click while pending/running must be rejected"
    );
    assert!(
        entered_rx.recv_timeout(Duration::from_secs(3)).is_ok(),
        "compaction model call did not start"
    );
    let running = snap(&sb, now);
    assert_eq!(running["busy"], json!(true));
    assert_eq!(running["context"]["compacting"], json!(true));

    let captured = requests.lock().unwrap().last().cloned().expect("request");
    assert_eq!(captured.system, pi::COMPACTION_SYSTEM_PROMPT);
    assert!(captured.prompt.contains("OLD_SUMMARY"));
    assert!(captured.prompt.contains("NEW_0"));
    assert!(captured.prompt.contains("NEW_3"));
    assert!(!captured.prompt.contains("OLD_COVERED_0"));
    assert!(!captured.prompt.contains("NEW_4"));

    release_tx.send(()).expect("release compaction");
    wait_idle(&sb, now);
    let finished = snap(&sb, now);
    let ctx = &finished["context"];
    assert_eq!(ctx["summary"]["text"], json!("合并后摘要 MERGED"));
    assert_eq!(ctx["summary"]["throughMessageId"], json!("msg-6"));
    assert_eq!(ctx["summary"]["coveredMessages"], json!(6));
    assert_eq!(ctx["summary"]["updatedAt"], json!(now));
    assert_eq!(ctx["summary"]["trigger"], json!("manual"));
    let markers = ctx["compactions"].as_array().unwrap();
    assert_eq!(markers.len(), 1);
    assert_eq!(markers[0]["trigger"], json!("manual"));
    assert_eq!(markers[0]["throughMessageId"], json!("msg-6"));
    assert_eq!(markers[0]["coveredMessages"], json!(4));
    assert_eq!(markers[0]["beforeChars"], json!(expected_new_chars));
    assert_eq!(
        markers[0]["afterChars"],
        json!("合并后摘要 MERGED".chars().count())
    );
    assert_eq!(ctx["totalMessages"], json!(10));
    assert_eq!(ctx["uncompactedMessages"], json!(4));
    assert_eq!(ctx["compacting"], json!(false));
    assert_eq!(finished["messages"].as_array().unwrap().len(), 10);

    let prompt = sb.build_prompt(&QueuedInput {
        text: "下一轮".into(),
        at: now + 100,
    });
    assert!(prompt.contains("【早期上下文摘要】"));
    assert!(prompt.contains("合并后摘要 MERGED"));
    for kept in 4..8 {
        assert!(prompt.contains(&format!("NEW_{kept}")));
    }
    assert!(!prompt.contains("OLD_SUMMARY"));
    assert!(!prompt.contains("NEW_0"));
    assert!(!prompt.contains("OLD_COVERED_0"));
    assert!(inspect.logs.lock().unwrap().is_empty());
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn compact_command_rejects_disabled_busy_and_insufficient_context() {
    let (sb, _reasoner, requests, inspect, dir) = make("errors", None);
    let now = START;
    let disabled = sb.command(json!({ "type": "compact" }), now).unwrap_err();
    assert!(disabled.contains("未启用"), "{disabled}");
    assert!(
        !dir.join("data").join("superbot").join("state.json").exists(),
        "rejected disabled command must not create storage"
    );
    assert_eq!(inspect.emits.load(Ordering::SeqCst), 0);

    enable(&sb, now);
    {
        let mut inner = sb.lock();
        for index in 0..4 {
            push_message(&mut inner, "user", format!("短消息 {index}"), now + index as i64);
        }
    }
    let insufficient = sb.command(json!({ "type": "compact" }), now).unwrap_err();
    assert!(insufficient.contains("可压缩"), "{insufficient}");
    assert_eq!(snap(&sb, now)["context"]["compactions"], json!([]));

    {
        let mut inner = sb.lock();
        for index in 4..6 {
            push_message(&mut inner, "user", format!("短消息 {index}"), now + index as i64);
        }
    }
    sb.lock().in_reasoning = true;
    let busy_turn = sb.command(json!({ "type": "compact" }), now).unwrap_err();
    assert!(busy_turn.contains("正忙"), "{busy_turn}");
    sb.lock().in_reasoning = false;

    sb.lock().compacting = true;
    let busy_compaction = sb.command(json!({ "type": "compact" }), now).unwrap_err();
    assert!(busy_compaction.contains("正忙"), "{busy_compaction}");
    sb.lock().compacting = false;

    let result = snap(&sb, now);
    assert_eq!(result["busy"], json!(false));
    assert_eq!(result["context"]["compacting"], json!(false));
    assert_eq!(result["context"]["compactions"], json!([]));
    assert!(requests.lock().unwrap().is_empty(), "rejected commands must not call the model");
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 6. Failure isolation
// ---------------------------------------------------------------------------

#[test]
fn auto_compaction_failures_are_logged_and_never_block_the_main_turn() {
    let cases: [(&str, Result<String, String>); 2] = [
        (
            "model",
            Err("模型失败 Authorization: Bearer log_secret_123".to_string()),
        ),
        (
            "parse",
            Ok("{\"summary\":\"ok\",\"extra\":1}".to_string()),
        ),
    ];
    for (label, failure) in cases {
        let (sb, reasoner, requests, inspect, dir) = make(&format!("auto-fail-{label}"), None);
        let now = START;
        enable(&sb, now);
        {
            let mut inner = sb.lock();
            for index in 0..12 {
                push_message(
                    &mut inner,
                    "user",
                    format!("OLD_{index} {}", "甲".repeat(850)),
                    now + index as i64,
                );
            }
        }
        match &failure {
            Ok(text) => reasoner.push_text(text.clone()),
            Err(error) => reasoner.push_err(error.clone()),
        }
        reasoner.push_value(json!({ "reply": "主轮继续", "operations": [] }));
        sb.command(json!({ "type": "send", "text": "继续" }), now + 100)
            .expect("send");
        wait_idle(&sb, now + 100);

        let result = snap(&sb, now + 100);
        let messages = result["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 14, "failure must not lose timeline messages");
        assert_eq!(messages[0]["id"], json!("msg-1"));
        assert_eq!(messages[13]["role"], json!("assistant"));
        assert_eq!(messages[13]["text"], json!("主轮继续"));
        assert!(
            messages.iter().all(|message| message["role"] != json!("system")),
            "auto compaction failure must not write a timeline error"
        );
        assert_eq!(result["context"]["summary"], Value::Null);
        assert_eq!(result["context"]["compactions"], json!([]));
        assert_eq!(result["context"]["compacting"], json!(false));
        assert_eq!(result["context"]["totalMessages"], json!(14));
        let logs = inspect.logs.lock().unwrap();
        assert!(
            logs.iter().any(|line| line.contains("自动上下文压缩失败")),
            "failure must be logged: {logs:?}"
        );
        assert!(
            logs.iter().all(|line| !line.contains("log_secret_123")),
            "log must not leak secrets: {logs:?}"
        );
        assert!(requests.lock().unwrap().len() >= 2, "main turn still ran");
        drop(logs);
        sb.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn manual_compaction_failure_keeps_summary_and_writes_safe_system_error() {
    let (sb, reasoner, _requests, inspect, dir) = make("manual-fail", None);
    let now = START;
    enable(&sb, now);
    {
        let mut inner = sb.lock();
        let mut through = None;
        for index in 0..2 {
            let id = push_message(
                &mut inner,
                "user",
                format!("OLD_{index}"),
                now + index as i64,
            );
            if index == 1 {
                through = Some(id);
            }
        }
        inner.context_summary = Some(ContextSummary {
            text: "旧摘要保留".into(),
            through_message_id: through,
            covered_messages: 2,
            updated_at: now - 10,
            trigger: "auto".into(),
        });
        for index in 0..8 {
            let text = if index == 0 {
                format!("NEW_{index} Authorization: Bearer manual_secret_456")
            } else {
                format!("NEW_{index} 内容")
            };
            push_message(&mut inner, "user", text, now + 10 + index as i64);
        }
    }

    // First failure: invalid JSON parse.
    reasoner.push_text("not a summary");
    sb.command(json!({ "type": "compact" }), now)
        .expect("compact queued");
    wait_idle(&sb, now);
    let first = snap(&sb, now);
    assert_eq!(first["context"]["summary"]["text"], json!("旧摘要保留"));
    assert_eq!(first["context"]["summary"]["throughMessageId"], json!("msg-2"));
    assert_eq!(first["context"]["summary"]["coveredMessages"], json!(2));
    assert_eq!(first["context"]["summary"]["updatedAt"], json!(now - 10));
    assert_eq!(first["context"]["compactions"], json!([]));
    assert_eq!(first["context"]["compacting"], json!(false));
    let messages = first["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 11, "only one bounded system error is added");
    assert_eq!(messages[0]["id"], json!("msg-1"));
    assert_eq!(messages[9]["id"], json!("msg-10"));
    assert_eq!(messages[10]["role"], json!("system"));
    let first_error = messages[10]["text"].as_str().unwrap();
    assert!(first_error.contains("上下文压缩失败"), "{first_error}");
    assert!(!first_error.contains("manual_secret_456"));
    assert!(!first_error.contains("NEW_0"));

    // Second failure: model error, still preserving the old summary/timeline.
    reasoner.push_err("模型失败 Authorization: Bearer manual_secret_789");
    sb.command(json!({ "type": "compact" }), now + 100)
        .expect("compact queued again");
    wait_idle(&sb, now + 100);
    let second = snap(&sb, now + 100);
    assert_eq!(second["context"]["summary"]["text"], json!("旧摘要保留"));
    assert_eq!(second["context"]["summary"]["coveredMessages"], json!(2));
    assert_eq!(second["context"]["compactions"], json!([]));
    let messages = second["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 12, "all earlier messages and errors stay preserved");
    assert_eq!(messages[0]["id"], json!("msg-1"));
    assert_eq!(messages[9]["id"], json!("msg-10"));
    assert_eq!(messages[11]["role"], json!("system"));
    let second_error = messages[11]["text"].as_str().unwrap();
    assert!(second_error.contains("上下文压缩失败"), "{second_error}");
    assert!(!second_error.contains("manual_secret_789"));
    assert!(inspect.logs.lock().unwrap().is_empty());
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 7. Prompt summary/timeline fallbacks, redaction and bounds
// ---------------------------------------------------------------------------

#[test]
fn prompt_uses_summary_and_uncompacted_messages_with_fallbacks_and_bounds() {
    let (sb, _reasoner, _requests, _inspect, dir) = make("prompt", None);
    let now = START;
    {
        let mut inner = sb.lock();
        for index in 0..20 {
            let text = if index == 6 {
                format!("M_{index} Authorization: Bearer message_secret_999")
            } else {
                format!("M_{index} 内容")
            };
            inner.messages.push(Message {
                id: format!("m-{index}"),
                role: if index % 2 == 0 { "user" } else { "assistant" }.into(),
                text,
                at: now + index as i64,
            });
        }
        inner.context_summary = Some(ContextSummary {
            text: format!(
                "SUMMARY_BODY Authorization: Bearer summary_secret_111 {}",
                "长".repeat(store::CONTEXT_SUMMARY_MAX_CHARS + 200)
            ),
            through_message_id: Some("m-5".into()),
            covered_messages: 6,
            updated_at: now,
            trigger: "auto".into(),
        });
    }
    let input = QueuedInput {
        text: "当前问题".into(),
        at: now + 100,
    };
    let prompt = sb.build_prompt(&input);
    let order = [
        "【当前输入】",
        "【活动任务】",
        "【待审批】",
        "【未决事项】",
        "【早期上下文摘要】",
        "【最近时间线】",
        "【可用能力】",
        "【相关记忆】",
    ];
    let mut last = 0;
    for section in order {
        let position = prompt
            .find(section)
            .unwrap_or_else(|| panic!("missing section {section}: {prompt}"));
        assert!(position >= last, "section {section} out of order: {prompt}");
        last = position;
    }
    assert!(prompt.contains("SUMMARY_BODY"));
    assert!(!prompt.contains("summary_secret_111"));
    assert!(!prompt.contains("message_secret_999"));
    assert!(prompt.contains("***"), "redaction marker missing");
    assert!(prompt.contains("M_6 "));
    assert!(prompt.contains("M_19 "), "all 14 uncompacted messages belong in the prompt");
    assert!(!prompt.contains("M_0 内容"));
    assert!(!prompt.contains("M_5 内容"));
    assert!(prompt.chars().count() <= MAX_PROMPT_CHARS);
    assert!(prompt.matches('长').count() <= store::CONTEXT_SUMMARY_MAX_CHARS);

    // No summary: legacy last-12 timeline fallback.
    sb.lock().context_summary = None;
    let fallback = sb.build_prompt(&input);
    assert!(fallback.contains("【早期上下文摘要】\n（无）"));
    assert!(fallback.contains("M_8 "));
    assert!(fallback.contains("M_19 "));
    assert!(!fallback.contains("M_7 "));
    assert!(!fallback.contains("M_0 内容"));

    // Unknown through id: keep the summary, but conservative last-12 timeline.
    sb.lock().context_summary = Some(ContextSummary {
        text: "UNKNOWN_ID_SUMMARY".into(),
        through_message_id: Some("missing-id".into()),
        covered_messages: 6,
        updated_at: now,
        trigger: "auto".into(),
    });
    let unknown = sb.build_prompt(&input);
    assert!(unknown.contains("UNKNOWN_ID_SUMMARY"));
    assert!(unknown.contains("M_8 "));
    assert!(unknown.contains("M_19 "));
    assert!(!unknown.contains("M_7 "));
    assert!(unknown.chars().count() <= MAX_PROMPT_CHARS);
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}
