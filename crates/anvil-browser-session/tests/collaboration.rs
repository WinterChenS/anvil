mod support;

use anvil_browser_session::*;
use support::*;

#[test]
fn main_collaboration_page_report_auth_vault_done_and_same_tab() {
    let mut env = TestEnv::new();
    let session = env.session();
    let origin = "https://example.test";
    let url = "https://example.test/login";
    env.policy.set_state(origin, CredentialState::Available);
    env.policy.set_display_site(origin, "Example Site");

    let started = env
        .machine
        .start_activation(
            &session,
            StartActivation::new("look page")
                .with_url(url)
                .with_cursor(0),
        )
        .unwrap();
    assert!(!started.reused_tab);
    assert_eq!(started.tab.as_ref().unwrap().tab_id, "tab-1");
    assert!(matches!(
        started.deliveries[0].as_command(),
        Some(SupervisorCommand::Continue { instruction: Some(text) }) if text.contains("look page")
    ));
    let activation_id = started.activation_id.clone();

    let report = env
        .machine
        .apply_operator_event(
            &session,
            OperatorEvent::PageReport {
                url: url.into(),
                title: "Example".into(),
                text_summary: "Login page visible".into(),
                refs_summary: Some("e1 username, e2 password, e3 submit".into()),
                auth: PageAuthState::LoginDetected,
                untrusted: false,
            },
        )
        .unwrap();
    let stored = report.event.as_ref().unwrap();
    assert_eq!(stored.agent, AgentId::browser_operator());
    assert!(stored.untrusted, "PageReport is external page data");
    assert!(matches!(
        &stored.payload,
        OperatorEvent::PageReport {
            untrusted: true,
            auth: PageAuthState::LoginDetected,
            ..
        }
    ));
    assert_eq!(
        env.machine
            .activation_status(&session)
            .unwrap()
            .unwrap()
            .status,
        ActivationStatus::Running
    );

    let batch = env.machine.events_since(&session, 0, 10).unwrap();
    assert_eq!(batch.events.len(), 1);
    assert_eq!(batch.events[0].seq, 1);
    assert_eq!(batch.next_cursor, 1);
    let observed = env.machine.observe_current(&session).unwrap();
    assert_eq!(observed.url, url);
    assert_eq!(env.broker.observe_calls().len(), 1);

    env.broker.push_fill_outcome(FillOutcome::Filled {
        fields: vec!["username".into(), "password".into()],
    });
    let fields = TestEnv::fill_fields(vec![
        ("username".into(), "text".into(), true, false),
        ("password".into(), "password".into(), true, true),
    ]);
    let auth_out = env
        .machine
        .apply_operator_event(
            &session,
            OperatorEvent::AuthRequired {
                request_id: RequestId::from("req-1"),
                origin: origin.into(),
                display_site: "Example site".into(),
                reason: AuthRequiredReason::CredentialsMissing,
                fields,
                message: Some("Please sign in".into()),
            },
        )
        .unwrap();
    assert!(
        auth_out
            .actions
            .iter()
            .any(|action| matches!(action, SupervisorAction::InjectSavedCredential { .. }))
    );
    assert!(
        !auth_out
            .actions
            .iter()
            .any(|action| matches!(action, SupervisorAction::AskUserForCredentials { .. }))
    );
    let json = serde_json::to_string(&auth_out.event).unwrap();
    assert!(!json.contains(sentinel()));
    assert_eq!(
        env.machine
            .activation_status(&session)
            .unwrap()
            .unwrap()
            .status,
        ActivationStatus::WaitingSupervisor
    );

    let inject = env
        .machine
        .perform_credential_injection(&session, &RequestId::from("req-1"))
        .unwrap();
    assert_eq!(inject.deliveries.len(), 1);
    match inject.deliveries[0].as_notice().unwrap() {
        HostCredentialNotice::CredentialFilled {
            request_id,
            fields_filled,
            ..
        } => {
            assert_eq!(request_id.as_str(), "req-1");
            assert_eq!(
                fields_filled,
                &vec!["username".to_string(), "password".to_string()]
            );
        }
        other => panic!("unexpected notice: {other:?}"),
    }
    assert_eq!(
        env.machine
            .activation_status(&session)
            .unwrap()
            .unwrap()
            .status,
        ActivationStatus::Running
    );
    assert_eq!(env.broker.inject_calls().len(), 1);

    assert!(matches!(
        env.machine
            .perform_credential_injection(&session, &RequestId::from("req-1")),
        Err(SessionError::RequestNotPending(_))
    ));

    env.machine
        .apply_operator_event(
            &session,
            OperatorEvent::Progress {
                detail: "submitted form".into(),
                step: Some("login".into()),
                url: Some(url.into()),
                title: Some("Example".into()),
                task_id: None,
            },
        )
        .unwrap();
    let done = env
        .machine
        .apply_operator_event(
            &session,
            OperatorEvent::Done {
                summary: "report ready".into(),
            },
        )
        .unwrap();
    assert!(done.actions.iter().any(|action| matches!(
        action,
        SupervisorAction::ActivationEnded {
            status: ActivationStatus::Done,
            ..
        }
    )));
    assert!(env.machine.activation_status(&session).unwrap().is_none());
    let record = env.machine.session_record(&session).unwrap();
    assert_eq!(record.state, SessionState::Active);
    assert_eq!(record.tab.as_ref().unwrap().tab_id, "tab-1");
    assert_eq!(record.last_url, url);
    assert!(env.broker.close_calls().is_empty());

    let open_count = env.broker.open_calls().len();
    let follow_up = env
        .machine
        .continue_activation(&session, Some("check the dashboard".into()))
        .unwrap();
    assert_ne!(follow_up.activation_id, activation_id);
    assert!(follow_up.reused_tab);
    assert_eq!(follow_up.tab.as_ref().unwrap().tab_id, "tab-1");
    assert_eq!(env.broker.open_calls().len(), open_count);
    assert_eq!(follow_up.observation.as_ref().unwrap().url, url);
    env.machine
        .apply_operator_event(
            &session,
            OperatorEvent::Done {
                summary: "follow-up done".into(),
            },
        )
        .unwrap();

    let third = env
        .machine
        .start_activation(&session, StartActivation::new("summarize page"))
        .unwrap();
    assert!(third.reused_tab);
    assert_eq!(third.tab.unwrap().tab_id, "tab-1");
    assert_eq!(env.broker.open_calls().len(), 1);
    assert!(matches!(
        third.deliveries[0].as_command(),
        Some(SupervisorCommand::Continue {
            instruction: Some(_)
        })
    ));
}

#[test]
fn active_activation_blocks_second_start_but_continue_resumes() {
    let mut env = TestEnv::new();
    let session = env.session();
    let started = env
        .machine
        .start_activation(
            &session,
            StartActivation::new("goal").with_url("https://example.test/"),
        )
        .unwrap();
    assert!(matches!(
        env.machine
            .start_activation(&session, StartActivation::new("other")),
        Err(SessionError::ActivationActive(_))
    ));
    let resumed = env
        .machine
        .continue_activation(&session, Some("keep going".into()))
        .unwrap();
    assert_eq!(resumed.activation_id, started.activation_id);
    assert!(resumed.reused_tab);
    assert_eq!(env.broker.open_calls().len(), 1);
    assert_eq!(
        env.machine
            .activation_status(&session)
            .unwrap()
            .unwrap()
            .status,
        ActivationStatus::Running
    );
}

#[test]
fn closed_tab_is_replaced_only_after_loss_and_keeps_last_url() {
    let mut env = TestEnv::new();
    let session = env.session();
    let url = "https://example.test/app";
    env.machine
        .start_activation(&session, StartActivation::new("open").with_url(url))
        .unwrap();
    env.machine
        .apply_operator_event(
            &session,
            OperatorEvent::Done {
                summary: "opened".into(),
            },
        )
        .unwrap();
    let record = env.machine.session_record(&session).unwrap();
    assert_eq!(record.tab.as_ref().unwrap().tab_id, "tab-1");

    env.broker.lose_tab(&session);
    env.machine.on_tab_closed(&session).unwrap();
    let record = env.machine.session_record(&session).unwrap();
    assert!(record.tab.is_none());
    assert_eq!(record.last_url, url);
    assert_eq!(record.state, SessionState::Active);

    let next = env
        .machine
        .start_activation(&session, StartActivation::new("reopen"))
        .unwrap();
    assert!(!next.reused_tab);
    assert_eq!(next.tab.as_ref().unwrap().tab_id, "tab-2");
    assert_eq!(env.broker.open_calls().len(), 2);
    assert_eq!(env.broker.open_calls()[1].1, url);
    assert_eq!(next.observation.as_ref().unwrap().url, url);
}

#[test]
fn lost_tab_detected_on_follow_up_reopens_new_binding() {
    let mut env = TestEnv::new();
    let session = env.session();
    let url = "https://example.test/app";
    env.machine
        .start_activation(&session, StartActivation::new("open").with_url(url))
        .unwrap();
    env.machine
        .apply_operator_event(
            &session,
            OperatorEvent::Done {
                summary: "opened".into(),
            },
        )
        .unwrap();
    env.broker.lose_tab(&session);
    let follow_up = env.machine.continue_activation(&session, None).unwrap();
    assert!(!follow_up.reused_tab);
    assert_eq!(follow_up.tab.as_ref().unwrap().tab_id, "tab-2");
    assert_eq!(follow_up.observation.as_ref().unwrap().url, url);
    assert_eq!(env.broker.open_calls().len(), 2);
}

#[test]
fn stop_disconnect_and_close_keep_or_end_page_explicitly() {
    let mut env = TestEnv::new();
    let session = env.session();
    let url = "https://example.test/page";
    env.machine
        .start_activation(&session, StartActivation::new("work").with_url(url))
        .unwrap();
    env.machine
        .apply_operator_event(
            &session,
            OperatorEvent::Question {
                message_id: MessageId::from("q-1"),
                question: "Which option?".into(),
                choices: Some(vec!["A".into(), "B".into()]),
                context: None,
            },
        )
        .unwrap();

    let stopped = env
        .machine
        .stop_activation(&session, Some("user pressed stop"))
        .unwrap();
    assert!(stopped.deliveries.iter().any(|d| matches!(
        d.as_command(),
        Some(SupervisorCommand::Stop { reason: Some(_) })
    )));
    assert!(stopped.actions.iter().any(|action| matches!(
        action,
        SupervisorAction::ActivationEnded {
            status: ActivationStatus::Stopped,
            ..
        }
    )));
    let batch = env.machine.events_since(&session, 0, 20).unwrap();
    assert!(batch.events.iter().any(|event| {
        event.agent == AgentId::host()
            && matches!(event.payload, OperatorEvent::Blocked { ref reason } if reason.contains("stop"))
    }));
    let record = env.machine.session_record(&session).unwrap();
    assert_eq!(record.state, SessionState::Active);
    assert_eq!(record.tab.as_ref().unwrap().tab_id, "tab-1");
    let observed = env.machine.observe_current(&session).unwrap();
    assert_eq!(observed.url, url);
    assert_eq!(env.broker.close_calls().len(), 0);

    env.machine
        .start_activation(&session, StartActivation::new("after stop"))
        .unwrap();
    let disconnected = env.machine.disconnect_operator(&session).unwrap();
    assert!(disconnected.actions.iter().any(|action| matches!(
        action,
        SupervisorAction::ActivationEnded {
            status: ActivationStatus::Blocked,
            ..
        }
    )));
    assert!(env.machine.activation_status(&session).unwrap().is_none());
    let record = env.machine.session_record(&session).unwrap();
    assert_eq!(record.state, SessionState::Active);
    assert_eq!(record.tab.as_ref().unwrap().tab_id, "tab-1");
    assert_eq!(env.machine.observe_current(&session).unwrap().url, url);

    env.machine.close_session(&session).unwrap();
    let record = env.machine.session_record(&session).unwrap();
    assert_eq!(record.state, SessionState::Closed);
    assert!(record.tab.is_none());
    assert_eq!(env.broker.close_calls(), vec!["default".to_string()]);
    assert!(matches!(
        env.machine.ensure_session(&session),
        Err(SessionError::SessionClosed(_))
    ));
    assert!(matches!(
        env.machine
            .start_activation(&session, StartActivation::new("nope")),
        Err(SessionError::SessionClosed(_))
    ));
    assert!(matches!(
        env.machine.observe_current(&session),
        Err(SessionError::SessionClosed(_))
    ));
}

#[test]
fn continue_and_steer_route_to_operator_and_terminal_commands_are_rejected() {
    let mut env = TestEnv::new();
    let session = env.session();
    env.machine
        .start_activation(
            &session,
            StartActivation::new("work").with_url("https://example.test/"),
        )
        .unwrap();
    let continue_out = env
        .machine
        .apply_supervisor_command(
            &session,
            SupervisorCommand::Continue {
                instruction: Some("next step".into()),
            },
        )
        .unwrap();
    assert!(matches!(
        continue_out.deliveries[0].as_command(),
        Some(SupervisorCommand::Continue {
            instruction: Some(text)
        }) if text == "next step"
    ));
    let steer_out = env
        .machine
        .apply_supervisor_command(
            &session,
            SupervisorCommand::Steer {
                instruction: "avoid the ads".into(),
            },
        )
        .unwrap();
    assert!(matches!(
        steer_out.deliveries[0].as_command(),
        Some(SupervisorCommand::Steer { instruction }) if instruction == "avoid the ads"
    ));
    assert!(matches!(
        env.machine.apply_supervisor_command(
            &session,
            SupervisorCommand::Steer {
                instruction: String::new()
            }
        ),
        Err(SessionError::InvalidPayload(_))
    ));
    assert!(matches!(
        env.machine.apply_supervisor_command(
            &session,
            SupervisorCommand::Answer {
                message_id: MessageId::from("missing"),
                text: "x".into()
            }
        ),
        Err(SessionError::UnknownMessage(_))
    ));

    let cursor = env
        .machine
        .deliveries_for(&session, 0, 100)
        .unwrap()
        .next_cursor;
    env.machine
        .apply_supervisor_command(
            &session,
            SupervisorCommand::Stop {
                reason: Some("done".into()),
            },
        )
        .unwrap();
    assert!(env.machine.activation_status(&session).unwrap().is_none());
    assert!(matches!(
        env.machine.apply_supervisor_command(
            &session,
            SupervisorCommand::Continue {
                instruction: Some("too late".into())
            }
        ),
        Err(SessionError::NoActiveActivation)
    ));
    let stop_again = env
        .machine
        .apply_supervisor_command(&session, SupervisorCommand::Stop { reason: None })
        .unwrap();
    assert!(stop_again.deliveries.is_empty() && stop_again.actions.is_empty());
    assert!(cursor >= 2);
    let deliveries = env.machine.deliveries_for(&session, 0, 1000).unwrap();
    assert!(
        deliveries
            .deliveries
            .iter()
            .any(|d| matches!(d.as_command(), Some(SupervisorCommand::Stop { .. })))
    );
}

#[test]
fn blocked_and_failed_are_terminal_but_do_not_close_session() {
    let mut env = TestEnv::new();
    let session = env.session();
    for (event, expected) in [
        (
            OperatorEvent::Blocked {
                reason: "blocked page".into(),
            },
            ActivationStatus::Blocked,
        ),
        (
            OperatorEvent::Failed {
                reason: "failed page".into(),
            },
            ActivationStatus::Failed,
        ),
    ] {
        env.machine
            .start_activation(
                &session,
                StartActivation::new("work").with_url("https://example.test/"),
            )
            .unwrap();
        let out = env.machine.apply_operator_event(&session, event).unwrap();
        assert!(out.actions.iter().any(|action| matches!(
            action,
            SupervisorAction::ActivationEnded { status, .. } if *status == expected
        )));
        let record = env.machine.session_record(&session).unwrap();
        assert_eq!(record.state, SessionState::Active);
        assert_eq!(record.tab.as_ref().unwrap().tab_id, "tab-1");
    }
    assert_eq!(env.broker.open_calls().len(), 1);
    assert!(env.broker.close_calls().is_empty());
}

#[test]
fn independent_sessions_have_separate_tabs_records_and_activations() {
    let mut env = TestEnv::new();
    let session_a = BrowserSessionId::from("workspace-a");
    let session_b = BrowserSessionId::from("workspace-b");
    let a = env
        .machine
        .start_activation(
            &session_a,
            StartActivation::new("goal a").with_url("https://a.example.test/"),
        )
        .unwrap();
    let b = env
        .machine
        .start_activation(
            &session_b,
            StartActivation::new("goal b").with_url("https://b.example.test/"),
        )
        .unwrap();
    assert_ne!(a.activation_id, b.activation_id);
    assert_ne!(
        a.tab.as_ref().unwrap().tab_id,
        b.tab.as_ref().unwrap().tab_id
    );
    assert_eq!(a.tab.as_ref().unwrap().tab_id, "tab-1");
    assert_eq!(b.tab.as_ref().unwrap().tab_id, "tab-2");
    assert_eq!(
        env.machine.session_record(&session_a).unwrap().last_url,
        "https://a.example.test/"
    );
    assert_eq!(
        env.machine.session_record(&session_b).unwrap().last_url,
        "https://b.example.test/"
    );
    env.machine
        .apply_operator_event(
            &session_a,
            OperatorEvent::Done {
                summary: "a done".into(),
            },
        )
        .unwrap();
    // Finishing A leaves B active and untouched.
    assert!(env.machine.activation_status(&session_a).unwrap().is_none());
    assert_eq!(
        env.machine
            .activation_status(&session_b)
            .unwrap()
            .unwrap()
            .id,
        b.activation_id
    );
    let observed_b = env.machine.observe_current(&session_b).unwrap();
    assert_eq!(observed_b.url, "https://b.example.test/");
    assert_eq!(
        env.machine.observe_current(&session_a).unwrap().url,
        "https://a.example.test/"
    );
}

#[test]
fn on_tab_closed_blocks_active_activation_and_next_open_gets_new_binding() {
    let mut env = TestEnv::new();
    let session = env.session();
    let url = "https://example.test/app";
    env.machine
        .start_activation(&session, StartActivation::new("open").with_url(url))
        .unwrap();
    env.machine
        .apply_operator_event(
            &session,
            OperatorEvent::Question {
                message_id: MessageId::from("q-1"),
                question: "Continue?".into(),
                choices: None,
                context: None,
            },
        )
        .unwrap();
    env.broker.lose_tab(&session);
    let closed = env.machine.on_tab_closed(&session).unwrap();
    assert!(closed.actions.iter().any(|action| matches!(
        action,
        SupervisorAction::ActivationEnded {
            status: ActivationStatus::Blocked,
            ..
        }
    )));
    assert!(
        closed
            .deliveries
            .iter()
            .any(|delivery| matches!(delivery.as_command(), Some(SupervisorCommand::Stop { .. })))
    );
    assert!(env.machine.activation_status(&session).unwrap().is_none());
    let record = env.machine.session_record(&session).unwrap();
    assert!(record.tab.is_none());
    assert_eq!(record.last_url, url);
    assert_eq!(record.state, SessionState::Active);
    let next = env
        .machine
        .start_activation(&session, StartActivation::new("reopen"))
        .unwrap();
    assert!(!next.reused_tab);
    assert_eq!(next.tab.as_ref().unwrap().tab_id, "tab-2");
    assert_eq!(next.observation.as_ref().unwrap().url, url);
}
