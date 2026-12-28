mod support;

use anvil_browser_session::*;
use support::*;

fn password_fields() -> Vec<CredentialFieldMeta> {
    TestEnv::fill_fields(vec![
        ("username".into(), "text".into(), true, false),
        ("password".into(), "password".into(), true, true),
    ])
}

fn auth_required(request_id: &str, origin: &str, reason: AuthRequiredReason) -> OperatorEvent {
    OperatorEvent::AuthRequired {
        request_id: RequestId::from(request_id),
        origin: origin.into(),
        display_site: "Example site".into(),
        reason,
        fields: if reason == AuthRequiredReason::ManualTakeover {
            Vec::new()
        } else {
            password_fields()
        },
        message: Some("operator note".into()),
    }
}

fn start(env: &mut TestEnv) -> (BrowserSessionId, ActivationId) {
    let session = env.session();
    let started = env
        .machine
        .start_activation(
            &session,
            StartActivation::new("log in and inspect").with_url("https://example.test/login"),
        )
        .unwrap();
    (session, started.activation_id)
}

#[test]
fn decide_auth_required_never_asks_for_saved_or_user_supplied_credentials() {
    for state in [CredentialState::Available, CredentialState::UserSupplied] {
        let recommendation = decide_auth_required(AuthRequiredReason::CredentialsMissing, state);
        assert_eq!(recommendation, AuthRecommendation::InjectSavedCredential);
        assert!(recommendation.injects_saved_credential());
        assert!(!recommendation.asks_user_for_credentials());
    }
    let missing = decide_auth_required(
        AuthRequiredReason::CredentialsMissing,
        CredentialState::Missing,
    );
    assert_eq!(missing, AuthRecommendation::AskUserForCredentials);
    assert!(missing.asks_user_for_credentials());
    assert!(!missing.injects_saved_credential());

    assert_eq!(
        decide_auth_required(
            AuthRequiredReason::CredentialsMissing,
            CredentialState::Rejected
        ),
        AuthRecommendation::RequireSupervisorDecision
    );
    for state in [
        CredentialState::Missing,
        CredentialState::Available,
        CredentialState::UserSupplied,
        CredentialState::Rejected,
    ] {
        assert_eq!(
            decide_auth_required(AuthRequiredReason::CredentialsRejected, state),
            AuthRecommendation::RequireSupervisorDecision,
            "rejected credentials must never auto-inject for {state:?}"
        );
    }
    assert_eq!(
        decide_auth_required(
            AuthRequiredReason::VerificationRequired,
            CredentialState::Available
        ),
        AuthRecommendation::RequestUserVerification
    );
    assert_eq!(
        decide_auth_required(
            AuthRequiredReason::ManualTakeover,
            CredentialState::Available
        ),
        AuthRecommendation::ManualTakeOver
    );
}

#[test]
fn saved_or_user_supplied_credentials_inject_saved_credential_without_card() {
    for state in [CredentialState::Available, CredentialState::UserSupplied] {
        let mut env = TestEnv::new();
        let (session, _) = start(&mut env);
        let origin = "https://example.test";
        env.policy.set_state(origin, state);
        env.broker.set_secret_value(sentinel());
        env.broker.push_fill_outcome(FillOutcome::Filled {
            fields: vec!["username".into(), "password".into()],
        });

        let out = env
            .machine
            .apply_operator_event(
                &session,
                auth_required("req-1", origin, AuthRequiredReason::CredentialsMissing),
            )
            .unwrap();
        assert_eq!(
            out.actions.len(),
            1,
            "exactly one supervisor action: {out:?}"
        );
        assert!(
            matches!(
                &out.actions[0],
                SupervisorAction::InjectSavedCredential { request_id, fields, .. }
                    if request_id.as_str() == "req-1" && fields.len() == 2
            ),
            "available credentials must choose vault injection, got {:?}",
            out.actions
        );
        assert!(!out.actions.iter().any(|action| matches!(
            action,
            SupervisorAction::AskUserForCredentials { .. }
                | SupervisorAction::RequestCredentialUpdate { .. }
                | SupervisorAction::RequestUserTakeOver { .. }
                | SupervisorAction::SupervisorDecisionRequired { .. }
        )));
        assert!(
            out.deliveries.is_empty(),
            "saved credentials must not trigger a credential-card decision delivery"
        );
        assert!(env.broker.inject_calls().is_empty());
        assert_eq!(
            env.machine
                .activation_status(&session)
                .unwrap()
                .unwrap()
                .status,
            ActivationStatus::WaitingSupervisor
        );
        let event_json = serde_json::to_string(&out.event).unwrap();
        assert!(!event_json.contains(sentinel()));
        assert!(event_json.contains(SECRET_MASK));

        let injected = env
            .machine
            .perform_credential_injection(&session, &RequestId::from("req-1"))
            .unwrap();
        assert_eq!(injected.deliveries.len(), 1);
        match injected.deliveries[0].as_notice().unwrap() {
            HostCredentialNotice::CredentialFilled {
                request_id,
                fields_filled,
                ..
            } => {
                assert_eq!(request_id.as_str(), "req-1");
                assert_eq!(fields_filled.len(), 2);
                assert!(!format!("{fields_filled:?}").contains(sentinel()));
            }
            other => panic!("expected credential filled, got {other:?}"),
        }
        assert_eq!(env.broker.inject_calls().len(), 1);
        assert_eq!(
            env.machine
                .activation_status(&session)
                .unwrap()
                .unwrap()
                .status,
            ActivationStatus::Running
        );
        let inject_request = &env.broker.inject_calls()[0].1;
        assert!(!format!("{inject_request:?}").contains(sentinel()));
        assert!(
            !serde_json::to_string(inject_request)
                .unwrap()
                .contains(sentinel())
        );

        // Completing the flow keeps the same page/session.
        env.machine
            .apply_operator_event(
                &session,
                OperatorEvent::Done {
                    summary: "logged in".into(),
                },
            )
            .unwrap();
        let record = env.machine.session_record(&session).unwrap();
        assert_eq!(record.state, SessionState::Active);
        assert_eq!(record.tab.as_ref().unwrap().tab_id, "tab-1");
        assert!(env.broker.close_calls().is_empty());
    }
}

#[test]
fn missing_credentials_ask_user_then_supply_and_fill() {
    let mut env = TestEnv::new();
    let (session, _) = start(&mut env);
    let origin = "https://example.test";
    env.policy.set_state(origin, CredentialState::Missing);

    let out = env
        .machine
        .apply_operator_event(
            &session,
            auth_required("req-1", origin, AuthRequiredReason::CredentialsMissing),
        )
        .unwrap();
    assert!(out.actions.iter().any(|action| matches!(
        action,
        SupervisorAction::AskUserForCredentials { request_id, origin: action_origin, fields, .. }
            if request_id.as_str() == "req-1" && action_origin == origin && fields.len() == 2
    )));
    assert_eq!(
        env.machine
            .activation_status(&session)
            .unwrap()
            .unwrap()
            .status,
        ActivationStatus::WaitingUser
    );
    assert!(
        env.broker.inject_calls().is_empty(),
        "missing creds must not call broker"
    );

    // Host asks the user but the policy has not stored anything yet.
    assert!(matches!(
        env.machine
            .user_supplied_credentials(&session, &RequestId::from("req-1")),
        Err(SessionError::CredentialsMissing(_))
    ));
    assert!(env.broker.inject_calls().is_empty());

    env.policy.set_state(origin, CredentialState::UserSupplied);
    env.broker.push_fill_outcome(FillOutcome::Filled {
        fields: vec!["username".into(), "password".into()],
    });
    let supplied = env
        .machine
        .user_supplied_credentials(&session, &RequestId::from("req-1"))
        .unwrap();
    assert!(matches!(
        supplied.deliveries[0].as_notice(),
        Some(HostCredentialNotice::CredentialFilled { .. })
    ));
    assert_eq!(
        env.machine
            .activation_status(&session)
            .unwrap()
            .unwrap()
            .status,
        ActivationStatus::Running
    );
    assert_eq!(env.broker.inject_calls().len(), 1);
}

#[test]
fn explicit_ask_user_decision_marks_waiting_user_and_resolves_on_supply() {
    let mut env = TestEnv::new();
    let (session, _) = start(&mut env);
    let origin = "https://example.test";
    env.policy.set_state(origin, CredentialState::Missing);
    env.machine
        .apply_operator_event(
            &session,
            auth_required("req-1", origin, AuthRequiredReason::CredentialsMissing),
        )
        .unwrap();

    let decision = env
        .machine
        .apply_supervisor_command(
            &session,
            SupervisorCommand::AuthDecision {
                request_id: RequestId::from("req-1"),
                decision: AuthDecisionKind::AskUser,
                note: Some("credential card shown".into()),
            },
        )
        .unwrap();
    assert!(matches!(
        decision.deliveries[0].as_command(),
        Some(SupervisorCommand::AuthDecision {
            decision: AuthDecisionKind::AskUser,
            ..
        })
    ));
    assert!(decision.actions.iter().any(|action| matches!(
        action,
        SupervisorAction::WaitingForUser { request_id, reason: AuthRequiredReason::CredentialsMissing }
            if request_id.as_str() == "req-1"
    )));
    assert_eq!(
        env.machine
            .activation_status(&session)
            .unwrap()
            .unwrap()
            .status,
        ActivationStatus::WaitingUser
    );
    // Continue/steer cannot bypass a waiting-user activation.
    assert!(matches!(
        env.machine.apply_supervisor_command(
            &session,
            SupervisorCommand::Continue {
                instruction: Some("skip".into())
            }
        ),
        Err(SessionError::InvalidActivationState(
            ActivationStatus::WaitingUser
        ))
    ));

    env.policy.set_state(origin, CredentialState::UserSupplied);
    env.broker.push_fill_outcome(FillOutcome::Filled {
        fields: vec!["username".into(), "password".into()],
    });
    let supplied = env
        .machine
        .user_supplied_credentials(&session, &RequestId::from("req-1"))
        .unwrap();
    assert!(matches!(
        supplied.deliveries[0].as_notice(),
        Some(HostCredentialNotice::CredentialFilled { .. })
    ));
    // Duplicate decision on a filled request is rejected (no second injection).
    assert!(matches!(
        env.machine.apply_supervisor_command(
            &session,
            SupervisorCommand::AuthDecision {
                request_id: RequestId::from("req-1"),
                decision: AuthDecisionKind::UseVault,
                note: None,
            }
        ),
        Err(SessionError::RequestNotPending(_))
    ));
    assert_eq!(env.broker.inject_calls().len(), 1);
}

#[test]
fn rejected_credentials_require_explicit_supervisor_decision_and_no_auto_reinject() {
    let mut env = TestEnv::new();
    let (session, _) = start(&mut env);
    let origin = "https://example.test";
    env.policy.set_state(origin, CredentialState::Available);

    let out = env
        .machine
        .apply_operator_event(
            &session,
            auth_required("req-1", origin, AuthRequiredReason::CredentialsRejected),
        )
        .unwrap();
    assert!(out.actions.iter().any(|action| matches!(
        action,
        SupervisorAction::SupervisorDecisionRequired { request_id, reason: AuthRequiredReason::CredentialsRejected, .. }
            if request_id.as_str() == "req-1"
    )));
    assert!(
        !out.actions
            .iter()
            .any(|action| matches!(action, SupervisorAction::InjectSavedCredential { .. }))
    );
    assert!(out.deliveries.iter().all(|delivery| !matches!(
        delivery.as_notice(),
        Some(HostCredentialNotice::CredentialFilled { .. })
    )));
    assert!(env.broker.inject_calls().is_empty());
    assert_eq!(
        env.machine
            .activation_status(&session)
            .unwrap()
            .unwrap()
            .status,
        ActivationStatus::WaitingSupervisor
    );

    // Supervisor explicitly requests an update through the user card.
    let ask = env
        .machine
        .apply_supervisor_command(
            &session,
            SupervisorCommand::AuthDecision {
                request_id: RequestId::from("req-1"),
                decision: AuthDecisionKind::AskUser,
                note: Some("please update".into()),
            },
        )
        .unwrap();
    assert!(
        ask.actions
            .iter()
            .any(|action| matches!(action, SupervisorAction::WaitingForUser { .. }))
    );
    env.policy.set_state(origin, CredentialState::UserSupplied);
    env.broker.push_fill_outcome(FillOutcome::Filled {
        fields: vec!["username".into(), "password".into()],
    });
    let filled = env
        .machine
        .user_supplied_credentials(&session, &RequestId::from("req-1"))
        .unwrap();
    assert!(matches!(
        filled.deliveries[0].as_notice(),
        Some(HostCredentialNotice::CredentialFilled { .. })
    ));
    assert_eq!(env.broker.inject_calls().len(), 1);
}

#[test]
fn rejected_fill_outcome_reports_rejection_without_blind_retry() {
    let mut env = TestEnv::new();
    let (session, _) = start(&mut env);
    let origin = "https://example.test";
    env.policy.set_state(origin, CredentialState::UserSupplied);

    let out = env
        .machine
        .apply_operator_event(
            &session,
            auth_required("req-1", origin, AuthRequiredReason::CredentialsRejected),
        )
        .unwrap();
    assert!(out.actions.iter().any(|action| matches!(
        action,
        SupervisorAction::SupervisorDecisionRequired {
            reason: AuthRequiredReason::CredentialsRejected,
            ..
        }
    )));
    assert!(
        !out.actions
            .iter()
            .any(|action| matches!(action, SupervisorAction::InjectSavedCredential { .. }))
    );

    // Explicit UseVault attempts once, broker reports rejection.
    env.broker.push_fill_outcome(FillOutcome::Rejected);
    let attempt = env
        .machine
        .apply_supervisor_command(
            &session,
            SupervisorCommand::AuthDecision {
                request_id: RequestId::from("req-1"),
                decision: AuthDecisionKind::UseVault,
                note: None,
            },
        )
        .unwrap();
    assert_eq!(
        env.broker.inject_calls().len(),
        1,
        "exactly one explicit attempt"
    );
    assert!(attempt.deliveries.iter().any(|delivery| matches!(
        delivery.as_command(),
        Some(SupervisorCommand::AuthDecision {
            decision: AuthDecisionKind::UseVault,
            ..
        })
    )));
    assert!(attempt.deliveries.iter().any(|delivery| matches!(
        delivery.as_notice(),
        Some(HostCredentialNotice::CredentialRejected { .. })
    )));
    assert!(attempt.actions.iter().any(|action| matches!(
        action,
        SupervisorAction::RequestCredentialUpdate {
            reason: AuthRequiredReason::CredentialsRejected,
            ..
        }
    )));
    assert_eq!(env.policy.state(origin), CredentialState::Rejected);
    assert_eq!(
        env.machine
            .activation_status(&session)
            .unwrap()
            .unwrap()
            .status,
        ActivationStatus::WaitingSupervisor
    );
    // No hidden automatic retry.
    assert_eq!(env.broker.inject_calls().len(), 1);
    assert!(env.machine.activation_status(&session).unwrap().is_some());
    let record = env.machine.session_record(&session).unwrap();
    assert_eq!(record.tab.as_ref().unwrap().tab_id, "tab-1");
}

#[test]
fn verification_required_requests_user_takeover_on_same_page_and_resumes() {
    let mut env = TestEnv::new();
    let (session, _) = start(&mut env);
    let origin = "https://example.test";
    env.policy.set_state(origin, CredentialState::Available);
    let url = "https://example.test/login";

    let out = env
        .machine
        .apply_operator_event(
            &session,
            OperatorEvent::AuthRequired {
                request_id: RequestId::from("req-verify"),
                origin: origin.into(),
                display_site: "Example site".into(),
                reason: AuthRequiredReason::VerificationRequired,
                fields: TestEnv::fill_fields(vec![("captcha".into(), "text".into(), true, false)]),
                message: Some("Solve the captcha".into()),
            },
        )
        .unwrap();
    assert!(out.actions.iter().any(|action| matches!(
        action,
        SupervisorAction::RequestUserTakeOver { request_id, reason: AuthRequiredReason::VerificationRequired, .. }
            if request_id.as_str() == "req-verify"
    )));
    assert!(out.deliveries.iter().any(|delivery| matches!(
        delivery.as_command(),
        Some(SupervisorCommand::AuthDecision {
            decision: AuthDecisionKind::TakeOver,
            ..
        })
    )));
    assert_eq!(
        env.machine
            .activation_status(&session)
            .unwrap()
            .unwrap()
            .status,
        ActivationStatus::WaitingUser
    );
    assert!(env.broker.inject_calls().is_empty());
    assert_eq!(env.broker.open_calls().len(), 1);

    assert!(env.broker.inject_calls().is_empty());
    let resumed = env
        .machine
        .user_completed_verification(&session, &RequestId::from("req-verify"))
        .unwrap();
    assert!(matches!(
        resumed.deliveries[0].as_command(),
        Some(SupervisorCommand::Continue { instruction: Some(text) }) if text.contains("verification")
    ));
    assert_eq!(
        env.machine
            .activation_status(&session)
            .unwrap()
            .unwrap()
            .status,
        ActivationStatus::Running
    );
    assert_eq!(
        env.broker.open_calls().len(),
        1,
        "no new tab on verification resume"
    );
    let record = env.machine.session_record(&session).unwrap();
    assert_eq!(record.tab.as_ref().unwrap().tab_id, "tab-1");
    assert_eq!(record.last_url, url);
    assert!(matches!(
        env.machine
            .user_completed_verification(&session, &RequestId::from("req-verify")),
        Err(SessionError::RequestNotPending(_))
    ));

    env.machine
        .apply_operator_event(
            &session,
            OperatorEvent::Progress {
                detail: "post-verification page".into(),
                step: None,
                url: None,
                title: None,
                task_id: None,
            },
        )
        .unwrap();
}

#[test]
fn vault_fill_verification_required_switches_to_waiting_user_and_manual_takeover_works() {
    let mut env = TestEnv::new();
    let (session, _) = start(&mut env);
    let origin = "https://example.test";
    env.policy.set_state(origin, CredentialState::UserSupplied);
    env.machine
        .apply_operator_event(
            &session,
            auth_required("req-1", origin, AuthRequiredReason::CredentialsMissing),
        )
        .unwrap();
    env.broker
        .push_fill_outcome(FillOutcome::VerificationRequired {
            fields: Some(TestEnv::fill_fields(vec![(
                "otp".into(),
                "text".into(),
                true,
                false,
            )])),
        });
    let injected = env
        .machine
        .perform_credential_injection(&session, &RequestId::from("req-1"))
        .unwrap();
    assert!(injected.deliveries.iter().any(|delivery| matches!(
        delivery.as_notice(),
        Some(HostCredentialNotice::VerificationRequired { .. })
    )));
    assert!(injected.actions.iter().any(|action| matches!(
        action,
        SupervisorAction::RequestUserTakeOver {
            reason: AuthRequiredReason::VerificationRequired,
            ..
        }
    )));
    assert_eq!(
        env.machine
            .activation_status(&session)
            .unwrap()
            .unwrap()
            .status,
        ActivationStatus::WaitingUser
    );
    let resumed = env
        .machine
        .user_completed_verification(&session, &RequestId::from("req-1"))
        .unwrap();
    assert!(matches!(
        resumed.deliveries[0].as_command(),
        Some(SupervisorCommand::Continue { .. })
    ));
    env.machine
        .apply_operator_event(
            &session,
            OperatorEvent::Done {
                summary: "done".into(),
            },
        )
        .unwrap();

    // Manual takeover request from the operator.
    env.machine
        .start_activation(&session, StartActivation::new("manual login"))
        .unwrap();
    let manual = env
        .machine
        .apply_operator_event(
            &session,
            auth_required("req-2", origin, AuthRequiredReason::ManualTakeover),
        )
        .unwrap();
    assert!(manual.actions.iter().any(|action| matches!(
        action,
        SupervisorAction::RequestUserTakeOver {
            reason: AuthRequiredReason::ManualTakeover,
            fields: None,
            ..
        }
    )));
    assert!(manual.deliveries.iter().any(|delivery| matches!(
        delivery.as_command(),
        Some(SupervisorCommand::AuthDecision {
            decision: AuthDecisionKind::TakeOver,
            ..
        })
    )));
    let resumed = env
        .machine
        .user_completed_verification(&session, &RequestId::from("req-2"))
        .unwrap();
    assert!(matches!(
        resumed.deliveries[0].as_command(),
        Some(SupervisorCommand::Continue { .. })
    ));
    assert_eq!(env.broker.open_calls().len(), 1);
}

#[test]
fn auth_decision_cancel_stops_activation_but_keeps_same_page() {
    let mut env = TestEnv::new();
    let (session, _) = start(&mut env);
    let origin = "https://example.test";
    env.policy.set_state(origin, CredentialState::Missing);
    env.machine
        .apply_operator_event(
            &session,
            auth_required("req-1", origin, AuthRequiredReason::CredentialsMissing),
        )
        .unwrap();
    let cancelled = env
        .machine
        .apply_supervisor_command(
            &session,
            SupervisorCommand::AuthDecision {
                request_id: RequestId::from("req-1"),
                decision: AuthDecisionKind::Cancel,
                note: Some("user cancelled login".into()),
            },
        )
        .unwrap();
    assert!(cancelled.deliveries.iter().any(|delivery| matches!(
        delivery.as_command(),
        Some(SupervisorCommand::AuthDecision {
            decision: AuthDecisionKind::Cancel,
            ..
        })
    )));
    assert!(
        cancelled
            .deliveries
            .iter()
            .any(|delivery| matches!(delivery.as_command(), Some(SupervisorCommand::Stop { .. })))
    );
    assert!(cancelled.actions.iter().any(|action| matches!(
        action,
        SupervisorAction::ActivationEnded {
            status: ActivationStatus::Stopped,
            ..
        }
    )));
    assert!(env.machine.activation_status(&session).unwrap().is_none());
    let record = env.machine.session_record(&session).unwrap();
    assert_eq!(record.state, SessionState::Active);
    assert_eq!(record.tab.as_ref().unwrap().tab_id, "tab-1");
    assert_eq!(
        env.machine.observe_current(&session).unwrap().url,
        "https://example.test/login"
    );
    assert!(matches!(
        env.machine.apply_supervisor_command(
            &session,
            SupervisorCommand::AuthDecision {
                request_id: RequestId::from("req-1"),
                decision: AuthDecisionKind::Cancel,
                note: None,
            }
        ),
        Err(SessionError::RequestNotPending(_))
    ));
    let next = env
        .machine
        .start_activation(&session, StartActivation::new("try again"))
        .unwrap();
    assert!(next.reused_tab);
    assert_eq!(env.broker.open_calls().len(), 1);
}

#[test]
fn broker_fill_error_fails_closed_and_keeps_page() {
    let mut env = TestEnv::new();
    let (session, _) = start(&mut env);
    let origin = "https://example.test";
    env.policy.set_state(origin, CredentialState::UserSupplied);
    env.machine
        .apply_operator_event(
            &session,
            auth_required("req-1", origin, AuthRequiredReason::CredentialsMissing),
        )
        .unwrap();
    env.broker
        .fail_next_fill(BrokerError::Failed("webview crashed".into()));
    let outcome = env
        .machine
        .perform_credential_injection(&session, &RequestId::from("req-1"))
        .unwrap();
    assert!(outcome.deliveries.iter().any(|delivery| matches!(
        delivery.as_notice(),
        Some(HostCredentialNotice::CredentialUnavailable { .. })
    )));
    assert!(outcome.actions.iter().any(|action| matches!(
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
    assert_eq!(env.broker.open_calls().len(), 1);
}

#[test]
fn unknown_and_invalid_auth_requests_are_denied() {
    let mut env = TestEnv::new();
    let (session, _) = start(&mut env);
    let origin = "https://example.test";
    env.policy.set_state(origin, CredentialState::Missing);

    assert!(matches!(
        env.machine.apply_supervisor_command(
            &session,
            SupervisorCommand::AuthDecision {
                request_id: RequestId::from("req-unknown"),
                decision: AuthDecisionKind::UseVault,
                note: None,
            }
        ),
        Err(SessionError::UnknownRequest(_))
    ));
    assert!(matches!(
        env.machine.apply_supervisor_command(
            &session,
            SupervisorCommand::AuthDecision {
                request_id: RequestId::from("bad request id"),
                decision: AuthDecisionKind::UseVault,
                note: None,
            }
        ),
        Err(SessionError::InvalidId(_))
    ));
    assert!(matches!(
        env.machine
            .perform_credential_injection(&session, &RequestId::from("req-unknown")),
        Err(SessionError::UnknownRequest(_))
    ));
    env.machine
        .apply_operator_event(
            &session,
            auth_required("req-1", origin, AuthRequiredReason::CredentialsMissing),
        )
        .unwrap();
    assert!(matches!(
        env.machine.apply_operator_event(
            &session,
            auth_required("req-1", origin, AuthRequiredReason::CredentialsMissing)
        ),
        Err(SessionError::DuplicateRequestId(_))
    ));
}
