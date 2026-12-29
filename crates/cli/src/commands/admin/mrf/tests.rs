use super::*;
use crate::commands::admin::recovery::test_support::*;

fn target() -> TargetArgs {
    TargetArgs {
        alias: "local".into(),
        node_id: NODE.into(),
        responsibility_id: ID.into(),
    }
}

fn page() -> PageArgs {
    PageArgs {
        alias: "local".into(),
        cursor: Some("cursor".into()),
    }
}

fn summary() -> MrfReply {
    MrfReply::Summary {
        summary: serde_json::from_value(serde_json::json!({
            "contractVersion":1, "sampledAtMs":10, "checkpointReadable":true,
            "checkpointOwner":null, "checkpointSequence":null, "activeResponsibilityCount":0,
            "heldCount":1, "legacyGenerationUnknownCount":0, "bucketIncarnationChangedCount":0,
            "operatorAcceptedCount":1, "bestEffortQueueDepth":0, "responsibilityBytes":512
        }))
        .expect("summary fixture"),
    }
}

fn actions() -> Vec<MrfCommands> {
    vec![
        MrfCommands::Refresh(RefreshArgs {
            target: target(),
            expected_bucket_incarnation: Some(INCARNATION.into()),
            request_id: None,
            tracking: ActionTracking::default(),
        }),
        MrfCommands::Recheck(RecheckArgs {
            target: target(),
            expected_bucket_incarnation: INCARNATION.into(),
            request_id: None,
            tracking: ActionTracking::default(),
        }),
        MrfCommands::AcceptRisk(AcceptArgs {
            target: target(),
            expected_bucket_incarnation: INCARNATION.into(),
            tracking: ActionTracking::default(),
            request_id: REQUEST_ID.into(),
            reason: "Operator decision".into(),
            reference: "CASE-3177".into(),
            acknowledge_unverified_data_risk: true,
            acknowledge_unknown_source_incarnation: false,
            acknowledge_bucket_incarnation_mismatch: false,
        }),
    ]
}

#[tokio::test]
async fn status_and_list_keep_complete_partial_and_unsupported_exit_codes_distinct() {
    for command in [
        MrfCommands::Status(page()),
        MrfCommands::List(ListArgs {
            page: page(),
            limit: 32,
        }),
    ] {
        for (state, expected) in [
            ("complete", ExitCode::Success),
            ("partial", ExitCode::GeneralError),
            ("unsupported", ExitCode::UnsupportedFeature),
        ] {
            let api = MockApi::default();
            let reply = match &command {
                MrfCommands::List(_) => MrfReply::List {
                    snapshot: MrfPage {
                        responsibilities: vec![row()],
                        next_cursor: None,
                        metadata: Default::default(),
                    },
                    observed_at_ms: 20,
                },
                _ => summary(),
            };
            let mut response = observation(reply);
            if state == "partial" {
                response.next_cursor = Some("next".into());
            }
            if state == "unsupported" {
                response.nodes[0].state = "unsupported".into();
                response.nodes[0].reply = None;
            }
            api.observations.lock().unwrap().push_back(Ok(response));
            assert_eq!(
                execute_with_api(&command, ENDPOINTS, &api, &formatter()).await,
                expected,
                "{command:?}: {state}"
            );
            let calls = api.calls.lock().unwrap();
            assert_eq!(calls.len(), 1, "no automatic pagination");
            assert_eq!(
                calls[0],
                match command {
                    MrfCommands::Status(_) => Call::Summary(Some("cursor".into())),
                    _ => Call::List(Some("cursor".into()), 32),
                }
            );
        }
    }
}

#[tokio::test]
async fn get_reports_absence_as_unconfirmed_and_preserves_auth_error() {
    for (responsibility, expected) in [
        (Some(row()), ExitCode::Success),
        (None, ExitCode::GeneralError),
    ] {
        let api = MockApi::default();
        api.observations
            .lock()
            .unwrap()
            .push_back(Ok(observation(MrfReply::Get {
                observation: MrfCurrentResponsibility {
                    contract_version: 1,
                    observed_at_ms: 20,
                    responsibility,
                    revision: None,
                },
            })));
        assert_eq!(
            execute_with_api(&MrfCommands::Get(target()), ENDPOINTS, &api, &formatter()).await,
            expected
        );
        assert_eq!(
            *api.calls.lock().unwrap(),
            vec![Call::Get(NODE.into(), ID.into())]
        );
    }
    let api = MockApi::default();
    api.observations
        .lock()
        .unwrap()
        .push_back(Err(Error::Auth("denied".into())));
    assert_eq!(
        execute_with_api(&MrfCommands::Get(target()), ENDPOINTS, &api, &formatter()).await,
        ExitCode::AuthError
    );
}

#[tokio::test]
async fn every_action_requires_matching_retained_unverified_receipt() {
    for command in actions() {
        let action = command.action().unwrap().unwrap();
        let state = match action.request.action.as_str() {
            "refresh" => "refreshed",
            "recheck" => "active",
            _ => "operatorAcceptedUnverified",
        };
        for (verified, expected) in [(false, ExitCode::Success), (true, ExitCode::GeneralError)] {
            let api = MockApi::default();
            api.observations
                .lock()
                .unwrap()
                .push_back(Ok(observation(MrfReply::Action {
                    action: MrfActionResult {
                        responsibility_id: ID.into(),
                        state: state.into(),
                        data_verified: verified,
                        durable_responsibility_retained: true,
                    },
                })));
            assert_eq!(
                execute_with_api(&command, ENDPOINTS, &api, &formatter()).await,
                expected
            );
            assert_eq!(
                *api.calls.lock().unwrap(),
                vec![Call::Action(serde_json::to_value(&action).unwrap())]
            );
        }
        let api = MockApi::default();
        api.observations
            .lock()
            .unwrap()
            .push_back(Err(Error::Network("ack lost".into())));
        assert_eq!(
            execute_with_api(&command, ENDPOINTS, &api, &formatter()).await,
            ExitCode::GeneralError
        );
        assert_eq!(
            api.calls.lock().unwrap().len(),
            1,
            "ambiguous actions must not retry"
        );
    }
}

#[tokio::test]
async fn versioned_mutation_writes_original_request_before_a_lost_reply_and_never_resends() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("request.json");
    let revision = "a".repeat(64);
    let command = MrfCommands::Recheck(RecheckArgs {
        target: target(),
        expected_bucket_incarnation: INCARNATION.into(),
        request_id: Some(REQUEST_ID.into()),
        tracking: ActionTracking {
            expected_revision: Some(revision.clone()),
            receipt: Some(output.clone()),
        },
    });
    let api = MockApi::default();
    let mut owner = observation(MrfReply::Get {
        observation: MrfCurrentResponsibility {
            contract_version: 1,
            observed_at_ms: 20,
            responsibility: Some(row()),
            revision: Some(revision.clone()),
        },
    });
    owner.deployment_id = None;
    api.observations
        .lock()
        .unwrap()
        .push_back(Ok(owner.clone()));
    assert_eq!(
        execute_with_api(&command, ENDPOINTS, &api, &formatter()).await,
        ExitCode::UnsupportedFeature
    );
    assert!(!output.exists());
    assert_eq!(
        *api.calls.lock().unwrap(),
        [Call::Get(NODE.into(), ID.into())]
    );
    let api = MockApi::default();
    owner.deployment_id = Some(DEPLOYMENT.into());
    api.observations.lock().unwrap().push_back(Ok(owner));
    api.observations
        .lock()
        .unwrap()
        .push_back(Err(Error::Network("ack lost".into())));
    assert_eq!(
        execute_with_api(&command, ENDPOINTS, &api, &formatter()).await,
        ExitCode::GeneralError
    );
    let handoff: Reconciliation = recovery::read_json(&output, 1024 * 1024).unwrap();
    let calls = api.calls.lock().unwrap();
    assert_eq!(handoff.format_version, 2);
    assert_eq!(handoff.endpoint, ENDPOINT);
    assert_eq!(handoff.admin_endpoint.as_deref(), Some(ADMIN));
    assert_eq!(handoff.deployment_id.as_deref(), Some(DEPLOYMENT));
    assert_eq!(
        handoff.expected_revision.as_deref(),
        Some(revision.as_str())
    );
    assert_eq!(handoff.request.request_id.as_deref(), Some(REQUEST_ID));
    assert_eq!(
        *calls,
        vec![
            Call::Get(NODE.into(), ID.into()),
            Call::VersionedAction(serde_json::json!({
                "nodeId": NODE,
                "request": handoff.request,
                "expectedRevision": revision,
            }))
        ]
    );
}

#[tokio::test]
async fn reconciliation_is_read_only_and_rejects_a_different_endpoint_or_action() {
    for variant in [
        "same",
        "bound",
        "other_admin",
        "other_cluster",
        "other_endpoint",
        "other_action",
        "missing_digest",
        "tampered_reason",
        "legacy",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("request.json");
        let revision = "a".repeat(64);
        let commands = actions();
        let index = if variant == "tampered_reason" { 2 } else { 1 };
        let mut action = commands[index].action().unwrap().unwrap();
        action.request.request_id = Some(REQUEST_ID.into());
        let actor = "operator";
        let digest = action.request.receipt_digest(&revision, actor).unwrap();
        let state = action.request.acknowledged_state().unwrap();
        if variant == "tampered_reason" {
            action.request.reason = Some("changed after acknowledgement".into());
        }
        let bound = matches!(variant, "bound" | "other_admin" | "other_cluster");
        let package = Reconciliation {
            kind: "mrf-reconciliation".into(),
            format_version: if bound { 2 } else { 1 },
            admin_endpoint: bound.then(|| {
                if variant == "other_admin" {
                    "http://other:9001/"
                } else {
                    ADMIN
                }
                .to_string()
            }),
            deployment_id: bound.then(|| {
                if variant == "other_cluster" {
                    ID
                } else {
                    DEPLOYMENT
                }
                .to_string()
            }),
            endpoint: if variant == "other_endpoint" {
                "http://other:9000/".into()
            } else {
                ENDPOINT.into()
            },
            node_id: NODE.into(),
            request: action.request,
            expected_revision: (variant != "legacy").then_some(revision.clone()),
        };
        recovery::save_receipt(recovery::prepare_receipt(&input).unwrap(), &input, &package)
            .unwrap();
        let api = MockApi::default();
        let reply = if variant == "legacy" {
            MrfReply::Get {
                observation: MrfCurrentResponsibility {
                    contract_version: 1,
                    observed_at_ms: 10,
                    responsibility: None,
                    revision: None,
                },
            }
        } else {
            MrfReply::Receipt {
                receipt: MrfActionReceipt {
                    contract_version: 1,
                    responsibility_id: ID.into(),
                    request_id: REQUEST_ID.into(),
                    action: Some(MrfActionResult {
                        responsibility_id: ID.into(),
                        state: if variant == "other_action" {
                            "refreshed".into()
                        } else {
                            state.into()
                        },
                        data_verified: false,
                        durable_responsibility_retained: true,
                    }),
                    actor: Some(actor.into()),
                    expected_revision: Some(revision),
                    request_digest: (variant != "missing_digest").then_some(digest),
                },
            }
        };
        api.observations
            .lock()
            .unwrap()
            .push_back(Ok(observation(reply)));
        let command = MrfCommands::Reconcile(ReconcileArgs {
            alias: "local".into(),
            receipt: input,
        });
        assert_eq!(
            execute_with_api(&command, ENDPOINTS, &api, &formatter()).await,
            match variant {
                "same" | "bound" => ExitCode::Success,
                "legacy" => ExitCode::GeneralError,
                _ => ExitCode::Conflict,
            },
        );
        let calls = api.calls.lock().unwrap();
        assert_eq!(
            *calls,
            match variant {
                "other_endpoint" | "other_admin" => vec![],
                "legacy" => vec![Call::Get(NODE.into(), ID.into())],
                _ => vec![Call::Receipt(NODE.into(), ID.into(), REQUEST_ID.into())],
            }
        );
    }
}

#[tokio::test]
async fn malformed_saved_dispositions_fail_before_any_request() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("request.json");
    let api = MockApi::default();
    for revision in [None, Some("b".repeat(64))] {
        for invalid in [
            "reason",
            "acknowledgment",
            "incarnation",
            "request_id",
            "audit_on_recheck",
        ] {
            let mut request = actions()[2].action().unwrap().unwrap().request;
            match invalid {
                "reason" => request.reason = Some("   ".into()),
                "acknowledgment" => request.acknowledge_unverified_data_risk = Some(false),
                "incarnation" => request.expected_bucket_incarnation_id = None,
                "request_id" => request.request_id = None,
                _ => request.action = "recheck".into(),
            }
            let saved = Reconciliation {
                kind: "mrf-reconciliation".into(),
                format_version: 1,
                admin_endpoint: None,
                deployment_id: None,
                endpoint: ENDPOINT.into(),
                node_id: NODE.into(),
                request,
                expected_revision: revision.clone(),
            };
            std::fs::write(&input, serde_json::to_vec(&saved).unwrap()).unwrap();
            assert!(
                reconcile(&input, ENDPOINTS, &api).await.is_err(),
                "{invalid}"
            );
            assert!(api.calls.lock().unwrap().is_empty());
        }
    }
}

#[tokio::test]
async fn legacy_reconciliation_requires_the_expected_generation_state_and_audit_fields() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("request.json");
    for (index, status) in [
        (0, "held_unverified_legacy"),
        (1, "active"),
        (2, "operator_accepted_unverified"),
    ] {
        let saved = Reconciliation {
            kind: "mrf-reconciliation".into(),
            format_version: 1,
            admin_endpoint: None,
            deployment_id: None,
            endpoint: ENDPOINT.into(),
            node_id: NODE.into(),
            request: actions()[index].action().unwrap().unwrap().request,
            expected_revision: None,
        };
        std::fs::write(&input, serde_json::to_vec(&saved).unwrap()).unwrap();
        let base = serde_json::json!({
            "responsibilityId": ID, "bucket":"bucket", "object":"key", "status":status,
            "sourceBucketIncarnationId": INCARNATION,
            "bucketIncarnationId": if index == 1 { None } else { Some(INCARNATION) },
            "accepted": {
                "requestId":REQUEST_ID, "reason":"Operator decision", "reference":"CASE-3177",
                "acknowledgedUnknownSourceIncarnation":false, "acknowledgedIncarnationMismatch":false
            }
        });
        let mut variants = vec!["same", "generation", "identity"];
        if index != 0 {
            variants.push("state");
        }
        if index == 2 {
            variants.extend([
                "requestId",
                "reason",
                "reference",
                "acknowledgedUnknownSourceIncarnation",
                "acknowledgedIncarnationMismatch",
                "missing",
            ]);
        }
        for variant in variants {
            let mut row = base.clone();
            match variant {
                "same" => {}
                "generation" => {
                    row[if index == 1 {
                        "sourceBucketIncarnationId"
                    } else {
                        "bucketIncarnationId"
                    }] = ID.into()
                }
                "identity" => row["responsibilityId"] = INCARNATION.into(),
                "state" => row["status"] = "held_unverified_legacy".into(),
                "missing" => row["accepted"] = serde_json::Value::Null,
                key => row["accepted"][key] = serde_json::json!(true),
            }
            let api = MockApi::default();
            api.observations
                .lock()
                .unwrap()
                .push_back(Ok(observation(MrfReply::Get {
                    observation: MrfCurrentResponsibility {
                        contract_version: 1,
                        observed_at_ms: 7,
                        responsibility: Some(serde_json::from_value(row).unwrap()),
                        revision: None,
                    },
                })));
            let result = reconcile(&input, ENDPOINTS, &api).await;
            if variant == "same" {
                assert!(result.is_ok(), "{status}");
            } else {
                assert!(
                    matches!(result, Err(Error::Conflict(_))),
                    "{status} {variant}"
                );
            }
            assert_eq!(
                *api.calls.lock().unwrap(),
                vec![Call::Get(NODE.into(), ID.into())]
            );
        }
    }
}

#[test]
fn owning_node_rejection_keeps_the_legacy_status_and_explains_the_retry_boundary() {
    let action = actions()[1].action().unwrap().unwrap();
    let mut response = observation(MrfReply::Error {
        code: "stale_generation".into(),
    });
    response.nodes[0].state = "error".into();
    let (exit, status, message) = outcome(&response, Some(&action));
    assert_eq!(exit, ExitCode::GeneralError);
    assert_eq!(status, "unknown");
    assert!(message.contains("rejected"));
    response.nodes[0].reply = Some(MrfReply::Error {
        code: "persistence_failed".into(),
    });
    let (_, _, message) = outcome(&response, Some(&action));
    assert!(message.contains("not confirmed"));
}

#[tokio::test]
async fn risk_acceptance_invalid_acknowledgment_does_not_call_api() {
    let MrfCommands::AcceptRisk(mut args) = actions().pop().unwrap() else {
        panic!("risk action fixture")
    };
    args.acknowledge_unverified_data_risk = false;
    let api = MockApi::default();
    assert_eq!(
        execute_with_api(
            &MrfCommands::AcceptRisk(args),
            ENDPOINTS,
            &api,
            &formatter()
        )
        .await,
        ExitCode::UsageError
    );
    assert!(api.calls.lock().unwrap().is_empty());
}
