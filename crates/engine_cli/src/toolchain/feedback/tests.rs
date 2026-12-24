use super::super::{identity::NativeObservation, manifest};
use super::*;
use crate::{
    scenario::{PreparedScenario, ScenarioMode, ScenarioRequest},
    store::file_digest,
};
use std::{fs, path::PathBuf};

#[test]
fn scene_only_feedback_reports_supported_routes_without_building() {
    let temporary = tempfile::tempdir().unwrap();
    let project = Project::open(temporary.path()).unwrap();
    for captures in [
        vec![],
        vec![FeedbackCapture {
            at: 0,
            output: temporary.path().join("capture.png"),
            width: 320,
            height: 240,
        }],
    ] {
        let error = run(
            &project,
            FeedbackRequest {
                scenario: request(1, 1),
                captures,
                timeout_ms: 1000,
                validation: ValidationPolicy::Full,
            },
        )
        .unwrap_err();
        assert_eq!(error.code, "feedback_requires_manifest");
        assert_eq!(error.details["build_started"], false);
        assert!(
            error.details["alternatives"]["engine_only_browser"]
                .as_str()
                .unwrap()
                .contains("capture-scene.mjs")
        );
        assert!(!temporary.path().join(".engine").exists());
        assert!(!temporary.path().join("capture.png").exists());
    }
    let error = run_batch(
        &project,
        FeedbackBatchRequest {
            cases: vec![FeedbackCase {
                id: "one".into(),
                scenario: request(1, 1),
            }],
            timeout_ms: 1000,
            validation: ValidationPolicy::Full,
            compact_passing: false,
        },
    )
    .unwrap_err();
    assert_eq!(error.code, "feedback_requires_manifest");
    assert!(!temporary.path().join(".engine").exists());
}

#[test]
fn invalid_deadlines_are_rejected_without_building_or_changing_selection() {
    let temporary = tempfile::tempdir().unwrap();
    let project = Project::open(temporary.path()).unwrap();
    fs::create_dir_all(temporary.path().join(".engine")).unwrap();
    let selection = temporary.path().join(".engine/build-status.json");
    fs::write(&selection, b"retained selected publication").unwrap();
    for timeout_ms in [0, 99, 1_800_001] {
        let scenario =
            serde_json::from_value(json!({"path":"main.scene.json","ticks":1,"assertions":[{"path":"/tick","op":"eq","value":1}]}))
                .unwrap();
        let error = run(
            &project,
            FeedbackRequest {
                scenario,
                captures: vec![],
                timeout_ms,
                validation: ValidationPolicy::Full,
            },
        )
        .unwrap_err();
        assert_eq!(error.code, "invalid_timeout");
        assert_eq!(
            fs::read(&selection).unwrap(),
            b"retained selected publication"
        );
        assert!(!temporary.path().join(".engine/target").exists());
    }
}
#[test]
fn ei443_feedback_deadline_ceiling_is_thirty_minutes() {
    validate_timeout(120_001).unwrap();
    validate_timeout(1_800_000).unwrap();
    assert_eq!(
        validate_timeout(1_800_001).unwrap_err().code,
        "invalid_timeout"
    );
    FeedbackBatchRequest {
        cases: vec![FeedbackCase {
            id: "one".into(),
            scenario: request(1, 1),
        }],
        timeout_ms: 1_800_000,
        validation: ValidationPolicy::Full,
        compact_passing: false,
    }
    .validate()
    .unwrap();
    assert_eq!(
        request_schema()["properties"]["timeout_ms"]["maximum"],
        1_800_000
    );
    assert_eq!(
        batch_schema()["properties"]["timeout_ms"]["maximum"],
        1_800_000
    );
}

fn request(ticks: u32, expected: u32) -> ScenarioRequest {
    serde_json::from_value(json!({"path":"main.scene.json","ticks":ticks,
        "checkpoint_at":ticks / 2,
        "assertions":[{"path":"/tick","op":"eq","value":expected}],
        "response":{"mode":"compact","paths":["/tick","/fault"]}}))
    .unwrap()
}

#[test]
fn worker_checks_compiled_identities_outside_the_project_lock() {
    use engine_core::EngineBuilder;
    use std::cell::OnceCell;

    thread_local! {
        static FACTORY: OnceCell<(PathBuf, super::super::identity::Identities)> = const { OnceCell::new() };
    }
    fn application() -> Result<EngineBuilder, String> {
        FACTORY.with(|slot| {
            let (path, expected) = slot.get().unwrap();
            let lock = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(path)
                .unwrap();
            // Other factory calls may validate authored content under its
            // guard. Only the three identity checks compare this value.
            let authoring = if fs2::FileExt::try_lock_exclusive(&lock).is_ok() {
                &expected.authoring
            } else {
                &expected.simulation
            };
            let mut builder = EngineBuilder::new();
            builder.set_application_identity(&expected.simulation)?;
            builder.set_authoring_identity(authoring)?;
            Ok(builder)
        })
    }
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("fixture");
    fs::create_dir_all(root.join("game")).unwrap();
    fs::create_dir(temporary.path().join("sdk")).unwrap();
    fs::write(root.join("engine.toml"), "format_version=1\nname='fixture'\nentry_scene='main.scene.json'\ngame_crate='game'\nengine_path='../sdk'").unwrap();
    let scene =
        json!({"schema_version":1,"id":uuid::Uuid::new_v4(),"label":"Fixture","entities":{}});
    fs::write(root.join("main.scene.json"), scene.to_string()).unwrap();
    let (root, manifest) = manifest(&root).unwrap();
    let inputs = NativeObservation::resolve(&root, &manifest).unwrap().inputs;
    assert_ne!(inputs.identities.simulation, inputs.identities.authoring);
    drop(Project::open(&root).unwrap().observation_guard().unwrap());
    FACTORY.with(|slot| {
        slot.set((root.join(".engine/project.lock"), inputs.identities.clone()))
            .unwrap()
    });
    engine_runtime::install_application(application).unwrap();
    let request = WorkerRequest {
        project: root,
        inputs,
        executable_hash: file_digest(&std::env::current_exe().unwrap()).unwrap(),
        cargo_executable: None,
        published: false,
        cases: vec![FeedbackCase {
            id: "tick".into(),
            scenario: request(1, 1),
        }],
        batch: false,
        compact_passing: false,
        captures: Vec::new(),
        validation: ValidationPolicy::Full,
        progress_file: None,
    };
    let mut observation = None;
    for _ in 0..2 {
        assert_eq!(
            execute_request(&request, &mut observation, 0.).unwrap()["passed"],
            true
        );
    }
}

#[test]
fn batch_bounds_reject_before_building() {
    let temporary = tempfile::tempdir().unwrap();
    let project = Project::open(temporary.path()).unwrap();
    let valid = FeedbackCase {
        id: "one".into(),
        scenario: request(1, 1),
    };
    let mut duplicate = valid.clone();
    duplicate.id = "one".into();
    for cases in [
        Vec::new(),
        (0..=MAX_BATCH_CASES)
            .map(|i| FeedbackCase {
                id: format!("c{i}"),
                ..valid.clone()
            })
            .collect(),
        vec![valid.clone(), duplicate],
        vec![FeedbackCase {
            id: " ".into(),
            ..valid.clone()
        }],
        vec![FeedbackCase {
            id: "x".repeat(129),
            ..valid.clone()
        }],
        (0..11)
            .map(|i| FeedbackCase {
                id: format!("t{i}"),
                scenario: request(100_000, 100_000),
            })
            .collect(),
    ] {
        assert!(
            run_batch(
                &project,
                FeedbackBatchRequest {
                    cases,
                    timeout_ms: 1000,
                    validation: ValidationPolicy::Full,
                    compact_passing: false,
                }
            )
            .is_err()
        );
        assert!(!temporary.path().join(".engine").exists());
    }
    let mut unknown = serde_json::to_value(FeedbackBatchRequest {
        cases: vec![valid],
        timeout_ms: 1000,
        validation: ValidationPolicy::Full,
        compact_passing: false,
    })
    .unwrap();
    unknown["unrecognized"] = json!(true);
    assert!(serde_json::from_value::<FeedbackBatchRequest>(unknown).is_err());
}

#[test]
fn batch_runtime_isolation_failed_case_continuation_and_original_sources() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("main.scene.json");
    let mut scene =
        json!({"schema_version":1,"id":uuid::Uuid::new_v4(),"label":"Before","entities":{}});
    fs::write(&path, serde_json::to_vec(&scene).unwrap()).unwrap();
    let project = Project::open(directory.path()).unwrap();
    let cases = vec![
        FeedbackCase {
            id: "before".into(),
            scenario: request(5, 5),
        },
        FeedbackCase {
            id: "failed".into(),
            scenario: request(2, 99),
        },
        FeedbackCase {
            id: "after".into(),
            scenario: request(5, 5),
        },
    ];
    let prepared = cases
        .iter()
        .map(|case| PreparedScenario::observe(&project, case.scenario.clone()).unwrap())
        .collect::<Vec<_>>();
    verify_sources(&project, &prepared).unwrap();
    let reports = execute_cases(&cases, &prepared, true).unwrap();
    assert_eq!(
        reports
            .iter()
            .map(|v| v["outcome"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["passed", "failed", "passed"]
    );
    assert_eq!(reports[0]["result"], reports[2]["result"]);
    assert_eq!(reports[0]["result"]["continuation"]["passed"], true);
    // Executing a failed middle case must not repin or mutate admitted sources.
    scene["label"] = json!("After");
    fs::write(&path, serde_json::to_vec(&scene).unwrap()).unwrap();
    assert_eq!(
        verify_sources(&project, &prepared).unwrap_err().code,
        "feedback_source_changed"
    );
    fs::remove_file(&path).unwrap();
    assert_eq!(
        verify_sources(&project, &prepared).unwrap_err().code,
        "feedback_source_changed"
    );
}

fn fixture_project() -> (tempfile::TempDir, Project) {
    let directory = tempfile::tempdir().unwrap();
    let scene =
        json!({"schema_version":1,"id":uuid::Uuid::new_v4(),"label":"Policy","entities":{}});
    fs::write(
        directory.path().join("main.scene.json"),
        serde_json::to_vec(&scene).unwrap(),
    )
    .unwrap();
    let project = Project::open(directory.path()).unwrap();
    (directory, project)
}

fn periodic(every: u32) -> ValidationPolicy {
    ValidationPolicy::Periodic { every }
}

#[test]
fn ei443_periodic_feedback_replays_identically() {
    let (_directory, project) = fixture_project();
    let cases = vec![
        FeedbackCase {
            id: "plain".into(),
            scenario: request(20, 20),
        },
        FeedbackCase {
            id: "failed".into(),
            scenario: request(9, 99),
        },
        FeedbackCase {
            id: "checkpoint".into(),
            scenario: request(30, 30),
        },
    ];
    let strip = |mut reports: Vec<Value>| {
        for report in &mut reports {
            report.as_object_mut().unwrap().remove("elapsed_ms");
        }
        reports
    };
    let run_under = |policy| {
        let (prepared, applied) = prepare_cases(
            &project,
            cases.iter().map(|case| case.scenario.clone()),
            policy,
        )
        .unwrap();
        assert_eq!(applied, policy);
        (execute_cases(&cases, &prepared, true).unwrap(), prepared)
    };
    let (full, full_prepared) = run_under(ValidationPolicy::Full);
    let (periodic_reports, periodic_prepared) = run_under(periodic(7));
    assert_eq!(strip(full.clone()), strip(periodic_reports));
    assert_eq!(full[2]["result"]["continuation"]["passed"], true);
    // Equal results alone would also hold if the policy were never applied.
    let receipt = |prepared: &PreparedScenario| {
        let mut run = prepared.start().unwrap();
        for _ in 0..prepared.request.ticks {
            assert!(run.step(Default::default()));
        }
        let crate::scenario::ScenarioRuntime::Scene(simulation) = &run.runtime else {
            unreachable!()
        };
        simulation.engine().validation_receipt()
    };
    assert!(receipt(&periodic_prepared[0]).partial_steps > 0);
    assert_eq!(receipt(&full_prepared[0]).partial_steps, 0);
}

#[test]
fn feedback_prepare_cases_applies_policy() {
    let (_directory, project) = fixture_project();
    let scenarios = || [request(3, 3), request(4, 4)];
    let (prepared, applied) = prepare_cases(&project, scenarios(), periodic(300)).unwrap();
    assert_eq!(applied, periodic(300));
    assert_eq!(prepared.len(), 2);
    for scenario in &prepared {
        let run = scenario.start().unwrap();
        let crate::scenario::ScenarioRuntime::Scene(simulation) = &run.runtime else {
            unreachable!()
        };
        assert_eq!(simulation.engine().validation_policy(), periodic(300));
    }
    let (prepared, applied) = prepare_cases(&project, scenarios(), ValidationPolicy::Full).unwrap();
    assert_eq!(applied, ValidationPolicy::Full);
    for scenario in &prepared {
        let run = scenario.start().unwrap();
        let crate::scenario::ScenarioRuntime::Scene(simulation) = &run.runtime else {
            unreachable!()
        };
        assert_eq!(
            simulation.engine().validation_policy(),
            ValidationPolicy::Full
        );
    }
    // The echo is the worker's value; a worker without the field ran Full.
    assert_eq!(
        applied_echo(&json!({"validation":{"periodic":300}})),
        json!({"periodic":300})
    );
    assert_eq!(applied_echo(&json!({})), json!("full"));
}

#[test]
fn feedback_validation_defaults_to_full_and_is_omitted() {
    let request: FeedbackRequest = serde_json::from_value(
        json!({"scenario":{"path":"main.scene.json","ticks":1,"assertions":[]}}),
    )
    .unwrap();
    assert_eq!(request.validation, ValidationPolicy::Full);
    assert!(
        serde_json::to_value(&request)
            .unwrap()
            .get("validation")
            .is_none()
    );
    let batch: FeedbackBatchRequest = serde_json::from_value(json!({"cases":[]})).unwrap();
    assert_eq!(batch.validation, ValidationPolicy::Full);
    assert!(
        serde_json::to_value(&batch)
            .unwrap()
            .get("validation")
            .is_none()
    );
    let periodic: FeedbackBatchRequest =
        serde_json::from_value(json!({"cases":[],"validation":{"periodic":300}})).unwrap();
    assert_eq!(
        periodic.validation,
        ValidationPolicy::Periodic { every: 300 }
    );
    assert_eq!(
        request_schema()["properties"]["validation"]["default"],
        "full"
    );
    assert_eq!(
        batch_schema()["properties"]["validation"]["default"],
        "full"
    );
}

#[test]
fn feedback_validation_refusals_happen_before_building() {
    let temporary = tempfile::tempdir().unwrap();
    let project = Project::open(temporary.path()).unwrap();
    let mut session = request(1, 1);
    session.mode = ScenarioMode::Session;
    let mut platform = request(1, 1);
    platform.platform = Some(serde_json::from_value(json!({"policy":{}})).unwrap());
    for (policy, scenario) in [
        (periodic(0), request(1, 1)),
        (periodic(601), request(1, 1)),
        (periodic(7), session),
        (periodic(7), platform),
    ] {
        let error = run(
            &project,
            FeedbackRequest {
                scenario: scenario.clone(),
                captures: vec![],
                timeout_ms: 1000,
                validation: policy,
            },
        )
        .unwrap_err();
        assert_eq!(error.code, "feedback_validation");
        let error = run_batch(
            &project,
            FeedbackBatchRequest {
                cases: vec![FeedbackCase {
                    id: "one".into(),
                    scenario,
                }],
                timeout_ms: 1000,
                validation: policy,
                compact_passing: false,
            },
        )
        .unwrap_err();
        assert_eq!(error.code, "feedback_validation");
        assert!(!temporary.path().join(".engine").exists());
    }
}

#[test]
fn feedback_cli_validation_flag_parses_and_rejects() {
    use clap::Parser;
    let parse = |value: &str| {
        crate::Cli::try_parse_from([
            "engine",
            "feedback",
            "--request",
            "request.json",
            "--validation",
            value,
        ])
        .unwrap()
    };
    let crate::Command::Feedback { validation, .. } = parse("periodic:300").command else {
        unreachable!()
    };
    assert_eq!(
        ValidationPolicy::parse(&validation.unwrap()).unwrap(),
        periodic(300)
    );
    let directory = tempfile::tempdir().unwrap();
    let cli = crate::Cli::try_parse_from([
        "engine",
        "feedback",
        "--project",
        directory.path().to_str().unwrap(),
        "--request",
        "missing.json",
        "--validation",
        "sometimes",
    ])
    .unwrap();
    assert_eq!(crate::execute(cli).unwrap_err().code, "invalid_request");
}

#[test]
fn failure_summary_and_compact_passing_summarize_without_dropping_failures() {
    let cases = vec![
        json!({
            "id": "pass_case",
            "outcome": "passed",
            "elapsed_ms": 1.25,
            "result": {"passed": true, "tick": 12, "snapshot": {"huge": [1, 2, 3]}}
        }),
        json!({
            "id": "assert_fail",
            "outcome": "failed",
            "elapsed_ms": 2.5,
            "result": {
                "passed": false,
                "tick": 10,
                "fault": null,
                "assertions": [
                    {"passed": true, "path": "/tick", "op": "eq", "expected": 10, "actual": 10},
                    {"passed": false, "path": "/score", "op": "eq", "expected": 5, "actual": 2}
                ]
            }
        }),
        json!({
            "id": "err_case",
            "outcome": "error",
            "elapsed_ms": 0.5,
            "error": {"code": "invalid_scene", "message": "boom"}
        }),
    ];
    let summary = collect_failure_summary(&cases);
    assert_eq!(summary.len(), 2);
    assert_eq!(summary[0]["case_id"], "assert_fail");
    assert_eq!(summary[0]["kind"], "assertion");
    assert_eq!(summary[0]["path"], "/score");
    assert_eq!(summary[1]["case_id"], "err_case");
    assert_eq!(summary[1]["kind"], "error");
    assert_eq!(summary[1]["code"], "invalid_scene");

    let compacted = compact_passing_cases(&Value::Array(cases));
    assert_eq!(compacted[0]["id"], "pass_case");
    assert_eq!(compacted[0]["tick"], 12);
    assert!(compacted[0].get("result").is_none());
    assert_eq!(compacted[1]["id"], "assert_fail");
    assert!(compacted[1]["result"]["assertions"].is_array());
    assert_eq!(compacted[2]["error"]["code"], "invalid_scene");
}

#[test]
fn default_timeout_scales_with_ticks_and_honors_explicit_overrides() {
    assert_eq!(default_timeout_for_ticks(0), 30_000);
    assert_eq!(default_timeout_for_ticks(360), 30_000);
    assert_eq!(default_timeout_for_ticks(1_000), 60_000);
    assert_eq!(default_timeout_for_ticks(100_000), MAX_TIMEOUT_MS);

    let single: FeedbackRequest = serde_json::from_value(json!({
        "scenario": {
            "path": "main.scene.json",
            "ticks": 1_000,
            "assertions": [{"path": "/tick", "op": "eq", "value": 1_000}]
        }
    }))
    .unwrap();
    assert_eq!(single.timeout_ms, 60_000);

    let explicit: FeedbackRequest = serde_json::from_value(json!({
        "scenario": {
            "path": "main.scene.json",
            "ticks": 1_000,
            "assertions": [{"path": "/tick", "op": "eq", "value": 1_000}]
        },
        "timeout_ms": 5_000
    }))
    .unwrap();
    assert_eq!(explicit.timeout_ms, 5_000);

    let explicit_zero: FeedbackRequest = serde_json::from_value(json!({
        "scenario": {
            "path": "main.scene.json",
            "ticks": 1,
            "assertions": [{"path": "/tick", "op": "eq", "value": 1}]
        },
        "timeout_ms": 0
    }))
    .unwrap();
    assert_eq!(
        validate_timeout(explicit_zero.timeout_ms).unwrap_err().code,
        "invalid_timeout"
    );

    let batch: FeedbackBatchRequest = serde_json::from_value(json!({
        "cases": [
            {"id": "a", "scenario": {"path": "main.scene.json", "ticks": 600, "assertions": [{"path": "/tick", "op": "eq", "value": 600}]}},
            {"id": "b", "scenario": {"path": "main.scene.json", "ticks": 600, "assertions": [{"path": "/tick", "op": "eq", "value": 600}]}}
        ]
    }))
    .unwrap();
    assert_eq!(batch.timeout_ms, 70_000);
}

#[test]
fn batch_limits_accept_up_to_500_cases_and_1m_ticks() {
    let cases_120: Vec<FeedbackCase> = (0..120)
        .map(|i| FeedbackCase {
            id: format!("case-{i}"),
            scenario: request(10, 10),
        })
        .collect();
    FeedbackBatchRequest {
        cases: cases_120,
        timeout_ms: default_timeout_for_ticks(1_200),
        validation: ValidationPolicy::Full,
        compact_passing: false,
    }
    .validate()
    .unwrap();

    let ten_big_cases: Vec<FeedbackCase> = (0..10)
        .map(|i| FeedbackCase {
            id: format!("big-{i}"),
            scenario: request(100_000, 100_000),
        })
        .collect();
    FeedbackBatchRequest {
        cases: ten_big_cases,
        timeout_ms: MAX_TIMEOUT_MS,
        validation: ValidationPolicy::Full,
        compact_passing: true,
    }
    .validate()
    .unwrap();
    assert_eq!(
        batch_schema()["properties"]["cases"]["maxItems"],
        MAX_BATCH_CASES
    );
}

#[test]
fn timeout_progress_attaches_stage_and_completed_ticks_to_debug_timeout() {
    let temp = tempfile::NamedTempFile::new().unwrap();
    let mut writer = WorkerProgressWriter::new(Some(temp.path()), 2);
    writer.stage("admission", 0);
    writer.tick(0, "horde", 0, 145, 360, true);
    let timeout = CliError::new(
        "debug_timeout",
        "Game worker exceeded its deadline",
        json!({"timeout_ms": 30_000}),
    );
    let enriched = attach_timeout_progress(timeout, Some(temp.path()));
    assert_eq!(enriched.code, "debug_timeout");
    assert!(enriched.message.contains("completed 145/360 ticks"));
    assert_eq!(enriched.details["progress"]["stage"], "executing");
    assert_eq!(enriched.details["progress"]["case_id"], "horde");
    assert_eq!(enriched.details["progress"]["completed_ticks"], 145);
    assert_eq!(enriched.details["progress"]["requested_ticks"], 360);
}

#[test]
fn compact_passing_batch_skips_passing_snapshots_and_preserves_full_failure_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let scene = json!({
        "schema_version": 1,
        "id": uuid::Uuid::new_v4().to_string(),
        "label": "Batch Compact Passing",
        "entities": {}
    });
    fs::write(
        dir.path().join("main.scene.json"),
        serde_json::to_vec(&scene).unwrap(),
    )
    .unwrap();
    let project = Project::open(dir.path()).unwrap();
    let cases = vec![
        FeedbackCase {
            id: "pass_case".into(),
            scenario: serde_json::from_value(json!({
                "path": "main.scene.json",
                "ticks": 2,
                "assertions": [{"path": "/tick", "op": "eq", "value": 2}]
            }))
            .unwrap(),
        },
        FeedbackCase {
            id: "fail_case".into(),
            scenario: serde_json::from_value(json!({
                "path": "main.scene.json",
                "ticks": 2,
                "assertions": [{"path": "/tick", "op": "eq", "value": 99}]
            }))
            .unwrap(),
        },
    ];
    let (prepared, _) = prepare_cases(
        &project,
        cases.iter().map(|c| c.scenario.clone()),
        ValidationPolicy::Full,
    )
    .unwrap();
    // Shared scene preparation reuses the same underlying source across cases.
    assert_eq!(prepared.len(), 2);
    assert_eq!(prepared[0].identity(), prepared[1].identity());

    let reports = execute_cases_with_options(&cases, &prepared, true, true).unwrap();
    assert_eq!(reports.len(), 2);
    // Passing case took the zero-DOM compact fast path (no snapshot).
    assert_eq!(reports[0]["id"], "pass_case");
    assert_eq!(reports[0]["outcome"], "passed");
    assert_eq!(reports[0]["result"]["passed"], true);
    assert_eq!(reports[0]["result"]["tick"], 2);
    assert!(reports[0]["result"].get("snapshot").is_none());
    // Failing case fell back to full authored evidence (retaining snapshot + assertions).
    assert_eq!(reports[1]["id"], "fail_case");
    assert_eq!(reports[1]["outcome"], "failed");
    assert_eq!(reports[1]["result"]["passed"], false);
    assert!(reports[1]["result"].get("snapshot").is_some());
    assert_eq!(reports[1]["result"]["assertions"][0]["expected"], 99);
    assert_eq!(reports[1]["result"]["assertions"][0]["actual"], 2);

    let compacted = compact_passing_cases(&Value::Array(reports));
    assert_eq!(compacted[0]["passed"], true);
    assert_eq!(compacted[0]["tick"], 2);
    assert!(compacted[0].get("result").is_none());
    assert!(compacted[1]["result"].get("snapshot").is_some());
}

#[test]
fn parallel_and_serial_feedback_batches_produce_identical_results_and_ordering() {
    let dir = tempfile::tempdir().unwrap();
    let scene = json!({
        "schema_version": 1,
        "id": uuid::Uuid::new_v4().to_string(),
        "label": "Parallel Parity",
        "entities": {}
    });
    fs::write(
        dir.path().join("main.scene.json"),
        serde_json::to_vec(&scene).unwrap(),
    )
    .unwrap();
    let project = Project::open(dir.path()).unwrap();
    let cases: Vec<FeedbackCase> = (0..6)
        .map(|i| {
            let ticks = (i as u32 + 1) * 2;
            let expected_tick = if i == 3 { 999 } else { ticks };
            FeedbackCase {
                id: format!("case_{i}"),
                scenario: serde_json::from_value(json!({
                    "path": "main.scene.json",
                    "ticks": ticks,
                    "seed": i + 1,
                    "checkpoint_at": ticks / 2,
                    "assertions": [{"path": "/tick", "op": "eq", "value": expected_tick}]
                }))
                .unwrap(),
            }
        })
        .collect();
    let (prepared, _) = prepare_cases(
        &project,
        cases.iter().map(|c| c.scenario.clone()),
        ValidationPolicy::Full,
    )
    .unwrap();
    for compact_passing in [false, true] {
        let mut obs_s = capture::Observer::new_disabled();
        let mut prog_s = WorkerProgressWriter::new(None, cases.len());
        let mut serial = execute_cases_observed_with_workers(
            &cases,
            &prepared,
            true,
            compact_passing,
            1,
            &mut obs_s,
            &mut prog_s,
        )
        .unwrap();
        let mut obs_p = capture::Observer::new_disabled();
        let mut prog_p = WorkerProgressWriter::new(None, cases.len());
        let mut parallel = execute_cases_observed_with_workers(
            &cases,
            &prepared,
            true,
            compact_passing,
            4,
            &mut obs_p,
            &mut prog_p,
        )
        .unwrap();
        assert_eq!(serial.len(), 6);
        assert_eq!(parallel.len(), 6);
        for (s, p) in serial.iter_mut().zip(parallel.iter_mut()) {
            // Strip non-deterministic wall-clock elapsed_ms before exact comparison.
            s.as_object_mut().unwrap().remove("elapsed_ms");
            p.as_object_mut().unwrap().remove("elapsed_ms");
            assert_eq!(s, p);
        }
    }
}

#[test]
fn parallel_feedback_batch_propagates_application_factory_to_workers() {
    // Run on a dedicated thread so thread-local APPLICATION never leaks into other tests.
    std::thread::spawn(|| {
        #[derive(
            engine_core::Component, Clone, Debug, Default, serde::Serialize, serde::Deserialize,
        )]
        #[serde(default, deny_unknown_fields)]
        struct CustomBatchCounter {
            count: u32,
        }

        const CUSTOM_COMPONENT: &str = "test_batch.custom_counter@1";

        fn custom_application() -> Result<engine_core::EngineBuilder, String> {
            let mut builder = engine_core::EngineBuilder::new();
            builder.register_component::<CustomBatchCounter>(
                CUSTOM_COMPONENT,
                json!({
                    "description": "Regression test custom game component for #218",
                    "fields": { "count": { "type": "integer", "default": 0 } }
                }),
                |_| Ok(()),
            )?;
            Ok(builder)
        }

        engine_runtime::install_application(custom_application).unwrap();

        let dir = tempfile::tempdir().unwrap();
        let entity_id = "e2180000-0000-4000-8000-000000000001";
        let scene = json!({
            "schema_version": 1,
            "id": "e2180000-0000-4000-8000-000000000000",
            "label": "Custom Component Batch Fixture (#218)",
            "entities": {
                entity_id: {
                    "label": "CounterHolder",
                    "parent": null,
                    "components": {
                        CUSTOM_COMPONENT: { "count": 7 }
                    }
                }
            }
        });
        fs::write(
            dir.path().join("main.scene.json"),
            serde_json::to_vec(&scene).unwrap(),
        )
        .unwrap();

        let project = Project::open(dir.path()).unwrap();
        let cases = vec![
            FeedbackCase {
                id: "case_one".into(),
                scenario: serde_json::from_value(json!({
                    "path": "main.scene.json",
                    "ticks": 2,
                    "assertions": [
                        {"path": "/tick", "op": "eq", "value": 2},
                        {"path": format!("/scene/entities/{entity_id}/components/{CUSTOM_COMPONENT}/count"), "op": "eq", "value": 7}
                    ]
                }))
                .unwrap(),
            },
            FeedbackCase {
                id: "case_two".into(),
                scenario: serde_json::from_value(json!({
                    "path": "main.scene.json",
                    "ticks": 3,
                    "assertions": [
                        {"path": "/tick", "op": "eq", "value": 3},
                        {"path": format!("/scene/entities/{entity_id}/components/{CUSTOM_COMPONENT}/count"), "op": "eq", "value": 7}
                    ]
                }))
                .unwrap(),
            },
        ];
        let (prepared, _) = prepare_cases(
            &project,
            cases.iter().map(|c| c.scenario.clone()),
            ValidationPolicy::Full,
        )
        .unwrap();

        for compact_passing in [false, true] {
            let mut obs = capture::Observer::new_disabled();
            let mut prog = WorkerProgressWriter::new(None, cases.len());
            let reports = execute_cases_observed_with_workers(
                &cases,
                &prepared,
                true,
                compact_passing,
                2,
                &mut obs,
                &mut prog,
            )
            .unwrap();
            assert_eq!(reports.len(), 2);
            for (report, expected_id) in reports.iter().zip(["case_one", "case_two"]) {
                assert_eq!(report["id"], expected_id);
                assert_eq!(
                    report["outcome"], "passed",
                    "parallel worker must preserve installed ApplicationFactory (report={report})"
                );
                assert_eq!(report["result"]["passed"], true);
            }
        }
    })
    .join()
    .unwrap();
}
