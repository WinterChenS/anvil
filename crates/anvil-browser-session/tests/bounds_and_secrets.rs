mod support;

use anvil_browser_session::*;
use support::*;

fn start(env: &mut TestEnv) -> (BrowserSessionId, ActivationId) {
    let session = env.session();
    let started = env
        .machine
        .start_activation(
            &session,
            StartActivation::new("work").with_url("https://example.test/app"),
        )
        .unwrap();
    (session, started.activation_id)
}

fn assert_no_sentinel(label: &str, text: &str) {
    assert!(
        !text.contains(sentinel()),
        "sentinel leaked in {label}: {text}"
    );
}

#[test]
fn secret_sentinels_absent_from_events_debug_observations_and_deliveries() {
    let mut env = TestEnv::new();
    let secret = sentinel();
    let session = env.session();
    let origin = "https://example.test";
    env.policy.set_state(origin, CredentialState::UserSupplied);
    env.broker.set_secret_value(secret);

    // URL ingress rejects credentials instead of storing them.
    assert!(matches!(
        env.machine
            .open_page(&session, &format!("https://example.test/?token={secret}")),
        Err(SessionError::InvalidPayload(_))
    ));

    let started = env
        .machine
        .start_activation(
            &session,
            StartActivation::new(format!("goal passwd={secret}"))
                .with_url("https://example.test/app"),
        )
        .unwrap();
    env.broker.publish_page(
        &session,
        &format!("https://example.test/app?token={secret}"),
        &format!("Title password={secret}"),
        &format!("password={secret} Authorization: Bearer {secret}"),
        Some(&format!("refs token={secret}")),
        PageAuthState::LoginDetected,
        true,
    );
    assert_no_sentinel("activation debug", &format!("{started:?}"));
    assert_no_sentinel(
        "initial delivery json",
        &serde_json::to_string(&started.deliveries).unwrap(),
    );
    assert_no_sentinel(
        "initial delivery debug",
        &format!("{:?}", started.deliveries),
    );
    env.machine
        .apply_operator_event(
            &session,
            OperatorEvent::PageReport {
                url: format!("https://example.test/app?token={secret}"),
                title: format!("Title token={secret}"),
                text_summary: format!("password={secret}"),
                refs_summary: Some(format!("Bearer {secret}")),
                auth: PageAuthState::LoginDetected,
                untrusted: false,
            },
        )
        .unwrap();

    // Raw protocol Debug is redacted even before sanitization.
    let raw_event = OperatorEvent::PageReport {
        url: format!("https://example.test/?token={secret}"),
        title: secret.into(),
        text_summary: secret.into(),
        refs_summary: Some(secret.into()),
        auth: PageAuthState::LoginDetected,
        untrusted: false,
    };
    assert_no_sentinel("raw event debug", &format!("{raw_event:?}"));

    // Supervisor direct observation is sanitized and Debug/JSON safe.
    let observed = env.machine.observe_current(&session).unwrap();
    assert_no_sentinel("observation debug", &format!("{observed:?}"));
    assert_no_sentinel(
        "observation json",
        &serde_json::to_string(&observed).unwrap(),
    );
    assert!(observed.url.contains("[redacted]"));

    let progress = env
        .machine
        .apply_operator_event(
            &session,
            OperatorEvent::Progress {
                detail: format!("token={secret}"),
                step: Some(format!("pwd: {secret}")),
                url: Some(format!("https://example.test/?secret={secret}")),
                title: Some(format!("Authorization: Bearer {secret}")),
                task_id: None,
            },
        )
        .unwrap();
    assert_no_sentinel("progress outcome debug", &format!("{progress:?}"));
    assert_no_sentinel(
        "progress event json",
        &serde_json::to_string(&progress.event).unwrap(),
    );

    let question = env
        .machine
        .apply_operator_event(
            &session,
            OperatorEvent::Question {
                message_id: MessageId::from("q-1"),
                question: format!("Is this password={secret}?"),
                choices: Some(vec![format!("yes token={}", secret), "no".into()]),
                context: Some(format!("cookie: {secret}")),
            },
        )
        .unwrap();
    assert_no_sentinel("question outcome debug", &format!("{question:?}"));
    assert_no_sentinel(
        "question event json",
        &serde_json::to_string(&question.event).unwrap(),
    );

    // Supervisor answer and steer commands are sanitized before delivery.
    let answer = env
        .machine
        .apply_supervisor_command(
            &session,
            SupervisorCommand::Answer {
                message_id: MessageId::from("q-1"),
                text: format!("password={secret}"),
            },
        )
        .unwrap();
    assert_no_sentinel(
        "answer delivery json",
        &serde_json::to_string(&answer.deliveries).unwrap(),
    );
    assert_no_sentinel("answer delivery debug", &format!("{:?}", answer.deliveries));
    let steer = env
        .machine
        .apply_supervisor_command(
            &session,
            SupervisorCommand::Steer {
                instruction: format!("Bearer {secret}"),
            },
        )
        .unwrap();
    assert_no_sentinel(
        "steer delivery json",
        &serde_json::to_string(&steer.deliveries).unwrap(),
    );
    let raw_command = SupervisorCommand::Answer {
        message_id: MessageId::from("q-1"),
        text: format!("password={secret}"),
    };
    assert_no_sentinel("raw command debug", &format!("{raw_command:?}"));

    // Auth required with a secret hint never stores the hint value.
    let raw_fields = vec![CredentialFieldMeta::new(
        "password",
        "password",
        "Password",
        Some(format!("password={secret}")),
        true,
        true,
    )];
    assert_no_sentinel("raw field debug", &format!("{raw_fields:?}"));
    env.broker.push_fill_outcome(FillOutcome::Filled {
        fields: vec!["password".into()],
    });
    let auth = env
        .machine
        .apply_operator_event(
            &session,
            OperatorEvent::AuthRequired {
                request_id: RequestId::from("req-1"),
                origin: origin.into(),
                display_site: format!("Site secret={secret}"),
                reason: AuthRequiredReason::CredentialsMissing,
                fields: raw_fields,
                message: Some(format!("Authorization: Bearer {secret}")),
            },
        )
        .unwrap();
    assert_no_sentinel("auth outcome debug", &format!("{auth:?}"));
    assert_no_sentinel(
        "auth event json",
        &serde_json::to_string(&auth.event).unwrap(),
    );
    let injected = env
        .machine
        .perform_credential_injection(&session, &RequestId::from("req-1"))
        .unwrap();
    assert_no_sentinel(
        "inject deliveries json",
        &serde_json::to_string(&injected.deliveries).unwrap(),
    );
    assert_no_sentinel(
        "inject deliveries debug",
        &format!("{:?}", injected.deliveries),
    );
    let fill_request = &env.broker.inject_calls()[0].1;
    assert_no_sentinel("fill request debug", &format!("{fill_request:?}"));
    assert_no_sentinel(
        "fill request json",
        &serde_json::to_string(fill_request).unwrap(),
    );

    // Approval event and gate descriptor are redacted.
    env.gate.require_approval("needs approval");
    let approval = env
        .machine
        .apply_operator_event(
            &session,
            OperatorEvent::ApprovalNeeded {
                action_id: ActionId::from("act-1"),
                summary: format!("post token={secret}"),
                risk: RiskClass::Write,
                scope_key: format!("https://example.test/?token={secret}"),
                args_summary: format!("Authorization: Bearer {secret}"),
            },
        )
        .unwrap();
    assert_no_sentinel("approval outcome debug", &format!("{approval:?}"));
    assert_no_sentinel(
        "approval event json",
        &serde_json::to_string(&approval.event).unwrap(),
    );
    let last_request = env.gate.requests().last().unwrap().clone();
    assert_no_sentinel("gate request debug", &format!("{last_request:?}"));
    assert_no_sentinel(
        "gate request json",
        &serde_json::to_string(&last_request).unwrap(),
    );

    // Stored event log and persisted session record stay clean.
    let events = env.machine.events_since(&session, 0, 1000).unwrap();
    assert_no_sentinel(
        "event log json",
        &serde_json::to_string(&events.events).unwrap(),
    );
    assert_no_sentinel("event log debug", &format!("{:?}", events.events));
    let record = env.machine.session_record(&session).unwrap();
    assert_no_sentinel("record json", &serde_json::to_string(&record).unwrap());
    assert_no_sentinel("record debug", &format!("{record:?}"));
    let deliveries = env.machine.deliveries_for(&session, 0, 1000).unwrap();
    assert_no_sentinel(
        "delivery log json",
        &serde_json::to_string(&deliveries.deliveries).unwrap(),
    );
    assert_no_sentinel(
        "delivery log debug",
        &format!("{:?}", deliveries.deliveries),
    );
}

#[test]
fn oversize_payloads_are_bounded_and_truncated() {
    let mut env = TestEnv::new();
    let (session, _) = start(&mut env);
    let huge = "a".repeat(10_000);

    let report = env
        .machine
        .apply_operator_event(
            &session,
            OperatorEvent::PageReport {
                url: format!("https://example.test/{}", "u".repeat(3_000)),
                title: "t".repeat(5_000),
                text_summary: huge.clone(),
                refs_summary: Some("r".repeat(5_000)),
                auth: PageAuthState::None,
                untrusted: false,
            },
        )
        .unwrap();
    let stored = &report.event.unwrap().payload;
    match stored {
        OperatorEvent::PageReport {
            url,
            title,
            text_summary,
            refs_summary,
            ..
        } => {
            assert!(url.chars().count() <= MAX_URL_LEN);
            assert!(title.chars().count() <= MAX_TITLE_LEN);
            assert!(text_summary.chars().count() <= MAX_TEXT_LEN);
            assert!(text_summary.ends_with('…'));
            assert!(refs_summary.as_ref().unwrap().chars().count() <= MAX_SUMMARY_LEN);
        }
        other => panic!("unexpected event {other:?}"),
    }

    let many_fields = (0..50)
        .map(|index| {
            CredentialFieldMeta::new(
                format!("field-{index}"),
                "text",
                "L".repeat(500),
                Some("h".repeat(500)),
                false,
                false,
            )
        })
        .collect::<Vec<_>>();
    let auth = env
        .machine
        .apply_operator_event(
            &session,
            OperatorEvent::AuthRequired {
                request_id: RequestId::from("req-big"),
                origin: "o".repeat(2_000),
                display_site: "s".repeat(2_000),
                reason: AuthRequiredReason::CredentialsMissing,
                fields: many_fields,
                message: Some("m".repeat(5_000)),
            },
        )
        .unwrap();
    if let OperatorEvent::AuthRequired {
        origin,
        display_site,
        fields,
        message,
        ..
    } = &auth.event.unwrap().payload
    {
        assert!(origin.chars().count() <= MAX_SITE_LEN);
        assert!(display_site.chars().count() <= MAX_SITE_LEN);
        assert_eq!(fields.len(), MAX_FIELDS);
        assert!(fields.iter().all(|field| {
            field.key.chars().count() <= MAX_FIELD_TEXT_LEN
                && field.label.chars().count() <= MAX_FIELD_TEXT_LEN
        }));
        assert!(message.as_ref().unwrap().chars().count() <= MAX_SUMMARY_LEN);
    } else {
        panic!("expected auth required");
    }

    let mut env = TestEnv::new();
    let (session, _) = start(&mut env);
    let question = env
        .machine
        .apply_operator_event(
            &session,
            OperatorEvent::Question {
                message_id: MessageId::from("q-big"),
                question: "q".repeat(9_000),
                choices: Some(
                    (0..40)
                        .map(|i| format!("choice-{i}-{}", "c".repeat(500)))
                        .collect(),
                ),
                context: Some("c".repeat(9_000)),
            },
        )
        .unwrap();
    if let OperatorEvent::Question {
        question,
        choices,
        context,
        ..
    } = &question.event.unwrap().payload
    {
        assert!(question.chars().count() <= MAX_QUESTION_LEN);
        assert_eq!(choices.as_ref().unwrap().len(), MAX_CHOICES);
        assert!(
            choices
                .as_ref()
                .unwrap()
                .iter()
                .all(|choice| choice.chars().count() <= MAX_CHOICE_LEN)
        );
        assert!(context.as_ref().unwrap().chars().count() <= MAX_TEXT_LEN);
    } else {
        panic!("expected question");
    }

    let answer = env
        .machine
        .apply_supervisor_command(
            &session,
            SupervisorCommand::Answer {
                message_id: MessageId::from("q-big"),
                text: "x".repeat(9_000),
            },
        )
        .unwrap();
    match answer.deliveries[0].as_command().unwrap() {
        SupervisorCommand::Answer { text, .. } => {
            assert!(text.chars().count() <= MAX_TEXT_LEN);
            assert!(text.ends_with('…'));
        }
        other => panic!("unexpected command {other:?}"),
    }
    let steer = env
        .machine
        .apply_supervisor_command(
            &session,
            SupervisorCommand::Steer {
                instruction: "y".repeat(9_000),
            },
        )
        .unwrap();
    match steer.deliveries[0].as_command().unwrap() {
        SupervisorCommand::Steer { instruction } => {
            assert!(instruction.chars().count() <= MAX_INSTRUCTION_LEN);
            assert!(instruction.ends_with('…'));
        }
        other => panic!("unexpected command {other:?}"),
    }
}

#[test]
fn invalid_ids_and_unknown_requests_are_denied() {
    let mut env = TestEnv::new();
    env.gate.allow_all();

    for invalid in [
        String::new(),
        "bad id".into(),
        "bad\nid".into(),
        "x".repeat(200),
    ] {
        let session = BrowserSessionId::new(invalid.clone());
        assert!(matches!(
            env.machine.ensure_session(&session),
            Err(SessionError::InvalidId(_))
        ));
        assert!(matches!(
            env.machine
                .start_activation(&session, StartActivation::new("goal")),
            Err(SessionError::InvalidId(_))
        ));
        assert!(matches!(
            env.machine.observe_current(&session),
            Err(SessionError::InvalidId(_))
        ));
    }

    let unknown = BrowserSessionId::from("unknown-session");
    assert!(matches!(
        env.machine.observe_current(&unknown),
        Err(SessionError::UnknownSession(_))
    ));
    assert!(matches!(
        env.machine.close_session(&unknown),
        Err(SessionError::UnknownSession(_))
    ));

    let session = env.session();
    env.machine
        .start_activation(
            &session,
            StartActivation::new("work").with_url("https://example.test/"),
        )
        .unwrap();

    assert!(matches!(
        env.machine.apply_operator_event(
            &session,
            OperatorEvent::Question {
                message_id: MessageId::from("bad message id"),
                question: "?".into(),
                choices: None,
                context: None,
            }
        ),
        Err(SessionError::InvalidId(_))
    ));
    assert!(matches!(
        env.machine.apply_operator_event(
            &session,
            OperatorEvent::AuthRequired {
                request_id: RequestId::from("bad request id"),
                origin: "https://example.test".into(),
                display_site: "Example".into(),
                reason: AuthRequiredReason::CredentialsMissing,
                fields: Vec::new(),
                message: None,
            }
        ),
        Err(SessionError::InvalidId(_))
    ));
    assert!(matches!(
        env.machine.apply_operator_event(
            &session,
            OperatorEvent::AuthRequired {
                request_id: RequestId::from("req-empty-origin"),
                origin: "   ".into(),
                display_site: "Example".into(),
                reason: AuthRequiredReason::CredentialsMissing,
                fields: Vec::new(),
                message: None,
            }
        ),
        Err(SessionError::InvalidPayload(_))
    ));
    assert!(matches!(
        env.machine.apply_operator_event(
            &session,
            OperatorEvent::ApprovalNeeded {
                action_id: ActionId::from("bad action id"),
                summary: "s".into(),
                risk: RiskClass::Read,
                scope_key: "scope".into(),
                args_summary: "a".into(),
            }
        ),
        Err(SessionError::InvalidId(_))
    ));
    assert!(matches!(
        env.machine.apply_supervisor_command(
            &session,
            SupervisorCommand::Answer {
                message_id: MessageId::from("bad msg"),
                text: "x".into(),
            }
        ),
        Err(SessionError::InvalidId(_))
    ));
    assert!(matches!(
        env.machine
            .resolve_approval(&session, &ApprovalId::from("bad approval id"), true),
        Err(SessionError::InvalidId(_))
    ));
    assert!(matches!(
        env.machine
            .resolve_approval(&session, &ApprovalId::from("missing-approval"), true),
        Err(SessionError::UnknownApproval(_))
    ));
    assert!(matches!(
        env.machine
            .perform_credential_injection(&session, &RequestId::from("missing-request")),
        Err(SessionError::UnknownRequest(_))
    ));
    assert!(matches!(
        env.machine
            .user_completed_verification(&session, &RequestId::from("missing-request")),
        Err(SessionError::UnknownRequest(_))
    ));
}

#[test]
fn queues_and_event_log_are_bounded_with_monotonic_cursors() {
    let mut env = TestEnv::new();
    let (session, _) = start(&mut env);

    let total_events = MAX_EVENTS + 80;
    for index in 0..total_events {
        env.machine
            .apply_operator_event(
                &session,
                OperatorEvent::Progress {
                    detail: format!("step {index}"),
                    step: None,
                    url: None,
                    title: None,
                    task_id: None,
                },
            )
            .unwrap();
    }
    let first_page = env.machine.events_since(&session, 0, 10_000).unwrap();
    assert!(
        first_page.events.len() <= MAX_EVENT_PAGE,
        "page cap enforced"
    );
    let mut cursor = 0;
    let mut all = Vec::new();
    loop {
        let batch = env.machine.events_since(&session, cursor, 10_000).unwrap();
        if batch.events.is_empty() {
            break;
        }
        assert!(batch.events.len() <= MAX_EVENT_PAGE);
        assert!(
            batch
                .events
                .windows(2)
                .all(|pair| pair[0].seq < pair[1].seq)
        );
        cursor = batch.next_cursor;
        all.extend(batch.events);
        if all.len() > MAX_EVENTS {
            break;
        }
    }
    assert_eq!(
        all.len(),
        MAX_EVENTS,
        "event log retains only the bounded tail"
    );
    assert_eq!(
        all.first().unwrap().seq,
        (total_events - MAX_EVENTS + 1) as u64
    );
    assert_eq!(all.last().unwrap().seq, total_events as u64);
    let no_more = env.machine.events_since(&session, cursor, 10_000).unwrap();
    assert!(no_more.events.is_empty());
    assert_eq!(no_more.next_cursor, cursor);

    let total_deliveries = MAX_DELIVERIES + 30;
    let initial = env.machine.deliveries_for(&session, 0, 1_000).unwrap();
    assert!(initial.deliveries.len() <= MAX_DELIVERY_PAGE);
    for index in 0..total_deliveries {
        env.machine
            .apply_supervisor_command(
                &session,
                SupervisorCommand::Continue {
                    instruction: Some(format!("continue {index}")),
                },
            )
            .unwrap();
    }
    let mut cursor = 0;
    let mut deliveries = Vec::new();
    loop {
        let batch = env
            .machine
            .deliveries_for(&session, cursor, 10_000)
            .unwrap();
        if batch.deliveries.is_empty() {
            break;
        }
        assert!(batch.deliveries.len() <= MAX_DELIVERY_PAGE);
        assert!(
            batch
                .deliveries
                .windows(2)
                .all(|pair| pair[0].seq < pair[1].seq)
        );
        cursor = batch.next_cursor;
        deliveries.extend(batch.deliveries);
        if deliveries.len() > MAX_DELIVERIES {
            break;
        }
    }
    let total_delivered = 1 + total_deliveries;
    assert_eq!(deliveries.len(), MAX_DELIVERIES);
    assert_eq!(
        deliveries.first().unwrap().seq,
        (total_delivered - MAX_DELIVERIES + 1) as u64
    );
    assert_eq!(deliveries.last().unwrap().seq, total_delivered as u64);
}

#[test]
fn pending_auth_and_approval_collections_are_bounded() {
    let mut env = TestEnv::new();
    let (session, _) = start(&mut env);
    env.policy
        .set_state("https://example.test", CredentialState::Missing);
    for index in 0..MAX_PENDING_AUTH {
        env.machine
            .apply_operator_event(
                &session,
                OperatorEvent::AuthRequired {
                    request_id: RequestId::from(format!("req-{index}")),
                    origin: "https://example.test".into(),
                    display_site: "Example".into(),
                    reason: AuthRequiredReason::CredentialsMissing,
                    fields: Vec::new(),
                    message: None,
                },
            )
            .unwrap();
    }
    assert!(matches!(
        env.machine.apply_operator_event(
            &session,
            OperatorEvent::AuthRequired {
                request_id: RequestId::from("req-overflow"),
                origin: "https://example.test".into(),
                display_site: "Example".into(),
                reason: AuthRequiredReason::CredentialsMissing,
                fields: Vec::new(),
                message: None,
            }
        ),
        Err(SessionError::TooManyPendingAuth)
    ));

    let mut env = TestEnv::new();
    let (session, _) = start(&mut env);
    for index in 0..MAX_PENDING_APPROVALS {
        let out = env
            .machine
            .apply_operator_event(
                &session,
                OperatorEvent::ApprovalNeeded {
                    action_id: ActionId::from(format!("act-{index}")),
                    summary: format!("write {index}"),
                    risk: RiskClass::Write,
                    scope_key: "https://example.test".into(),
                    args_summary: "args".into(),
                },
            )
            .unwrap();
        assert!(
            out.actions
                .iter()
                .any(|action| matches!(action, SupervisorAction::ApprovalRequested { .. }))
        );
    }
    assert!(matches!(
        env.machine.apply_operator_event(
            &session,
            OperatorEvent::ApprovalNeeded {
                action_id: ActionId::from("act-overflow"),
                summary: "overflow".into(),
                risk: RiskClass::Write,
                scope_key: "https://example.test".into(),
                args_summary: "args".into(),
            }
        ),
        Err(SessionError::TooManyPendingApprovals)
    ));
}

#[test]
fn persisted_session_record_restores_tab_and_page_state() {
    let mut env = TestEnv::new();
    let session = env.session();
    let url = "https://example.test/app";
    env.machine
        .start_activation(&session, StartActivation::new("open app").with_url(url))
        .unwrap();
    env.machine
        .apply_operator_event(
            &session,
            OperatorEvent::PageReport {
                url: url.into(),
                title: "App".into(),
                text_summary: "Dashboard".into(),
                refs_summary: Some("e1 button".into()),
                auth: PageAuthState::None,
                untrusted: false,
            },
        )
        .unwrap();
    env.machine
        .apply_operator_event(
            &session,
            OperatorEvent::Done {
                summary: "opened".into(),
            },
        )
        .unwrap();
    let stored = env.store.get(&session).unwrap();
    assert_eq!(stored.tab.as_ref().unwrap().tab_id, "tab-1");
    assert_eq!(stored.last_url, url);
    assert_eq!(stored.last_title, "App");
    assert_eq!(stored.state, SessionState::Active);
    let wire = serde_json::to_value(&stored).unwrap();
    assert_eq!(wire["id"], "default");
    assert_eq!(wire["tab"]["tabId"], "tab-1");
    assert_eq!(wire["lastUrl"], url);
    assert_eq!(wire["state"], "active");

    let mut restored = TestEnv::with_store(env.store.clone(), env.broker.clone());
    let record = restored.machine.ensure_session(&session).unwrap();
    assert_eq!(record.tab.as_ref().unwrap().tab_id, "tab-1");
    assert_eq!(record.last_url, url);
    assert_eq!(
        restored
            .machine
            .session_record(&session)
            .unwrap()
            .last_title,
        "App"
    );
    let continued = restored
        .machine
        .continue_activation(&session, None)
        .unwrap();
    assert!(continued.reused_tab);
    assert_eq!(continued.tab.as_ref().unwrap().tab_id, "tab-1");
    assert_eq!(continued.observation.as_ref().unwrap().url, url);
    assert_eq!(env.broker.open_calls().len(), 1);

    let mut memory = InMemoryBrowserSessionStore::new();
    assert!(memory.is_empty());
    let mut record = BrowserSessionRecord::new(session.clone(), 42);
    record.last_url = format!("https://example.test/?token={}", sentinel());
    memory.save(&record).unwrap();
    let loaded = memory.load(&session).unwrap().unwrap();
    assert_eq!(loaded.updated_at, 42);
    assert!(!loaded.last_url.contains(sentinel()));
    assert_eq!(memory.list().unwrap(), vec![session]);
}
