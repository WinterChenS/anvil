//! Evidence that a refused prompt ends its turn instead of hanging it.
//!
//! The bug this pins down: in rpc mode pi answers a refused prompt with a
//! `response` receipt and then stays alive waiting for the next command. The
//! reader loop only ended on `agent_settled`, so the turn — and the session
//! writer lock behind it — never finished. The app went unresponsive, was
//! closed, and the next launch found the run still marked running and every
//! delegated child still "working".
//!
//! Needs `pi` on `PATH`; it never reaches a provider (the model has no key on
//! purpose), so it makes no network calls:
//!
//! `cargo test -p anvil-session --test refused_prompt_live -- --ignored --nocapture`

use std::time::{Duration, Instant};

use anvil_session::{
    RunStatus, SessionContext, SessionService, SessionSpec, Store, default_registry,
};

#[test]
#[ignore = "requires pi on PATH"]
fn a_refused_prompt_fails_the_turn_instead_of_hanging_it() {
    let root = std::env::temp_dir().join(format!("anvil-refused-live-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let agent_dir = root.join("agent");
    let state_dir = root.join("state");
    std::fs::create_dir_all(&agent_dir).expect("agent dir");
    std::fs::create_dir_all(&state_dir).expect("state dir");

    // One provider with one model and no credential: pi refuses the prompt with
    // "No API key found", which is the cheapest way to reach the refusal path.
    std::fs::write(
        agent_dir.join("models.json"),
        br#"{"providers":{"b-two":{"api":"openai-completions","baseUrl":"https://example.com/v1","models":[{"id":"m","name":"m"}]}}}"#,
    )
    .expect("models");

    // `pi` reads its config from this variable; the adapter passes its own
    // environment through to the child. One process, one test.
    unsafe {
        std::env::set_var("PI_CODING_AGENT_DIR", &agent_dir);
    }

    let mut service = SessionService::new(
        Store::open_in_memory().expect("store"),
        default_registry(),
        SessionContext {
            state_dir,
            // A regression would hit this instead of hanging the test suite; the
            // assertion below is what tells the two apart.
            run_timeout: Some(Duration::from_secs(40)),
        },
    );
    let session = service
        .open(&SessionSpec {
            runtime_id: "pi".into(),
            model: "m".into(),
            cwd: String::new(),
            title: None,
            native_id: None,
            allow_tools: false,
            tools: Vec::new(),
            ..Default::default()
        })
        .expect("open");

    let started = Instant::now();
    let outcome = service.send(&session.id, "hi").expect("send");
    let elapsed = started.elapsed();

    assert_eq!(outcome.run.status, RunStatus::Failed, "{outcome:?}");
    let error = outcome.run.error.unwrap_or_default();
    assert!(
        error.contains("No API key"),
        "the refusal reason must reach the ledger: {error:?}"
    );
    assert!(
        elapsed < Duration::from_secs(20),
        "a refused prompt is answered in seconds, not minutes: {elapsed:?}"
    );

    // Nothing is left running: the session can take the next turn at once.
    let detail = service.detail(&session.id).expect("detail");
    assert_eq!(detail.session.status, anvil_session::SessionStatus::Failed);

    let _ = service.abort(&session.id);
    let _ = std::fs::remove_dir_all(&root);
}
