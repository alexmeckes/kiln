//! One selected application and one authored observation for a complete test run.
use super::{BuildObservations, manifest, progress, verify_current_status};
use crate::{
    CliError,
    project::Project,
    regression_suite::{self, SuitePin},
    scenario::PreparedScenario,
};
use serde_json::{Value, json};
use std::{fs, io::Write, path::Path, time::Instant};

/// Cargo applies a named target selector to every selected package. Keep the
/// host in the feature graph, but admit only a target owned solely by the game.
pub(super) fn check_rust_target(
    root: &Path,
    name: &str,
    native_host: bool,
) -> Result<(), CliError> {
    let mut command = super::cargo::project_metadata(root);
    command.args(["--no-deps", "--locked"]);
    let output = command
        .output()
        .map_err(|error| super::prerequisites::start_error("cargo_metadata", &command, error))?;
    if !output.status.success() {
        return Err(CliError::new(
            "test_target_metadata",
            "Cargo could not enumerate the game's integration test targets",
            json!({"exit_code":output.status.code(),"stderr":super::output::capture_stream(output.stderr.as_slice(),16*1024)}),
        ));
    }
    let metadata: Value =
        serde_json::from_slice(&output.stdout).map_err(crate::serialization_error)?;
    require_game_target(&metadata, name, native_host)
}

fn require_game_target(metadata: &Value, name: &str, native_host: bool) -> Result<(), CliError> {
    let mut available = Vec::new();
    let mut host_match = false;
    for package in metadata["packages"].as_array().into_iter().flatten() {
        let owner = package["name"].as_str();
        for target in package["targets"].as_array().into_iter().flatten() {
            if target["kind"]
                .as_array()
                .and_then(|kinds| kinds.first())
                .and_then(Value::as_str)
                != Some("test")
            {
                continue;
            }
            if let Some(target) = target["name"].as_str() {
                if owner == Some("game") {
                    available.push(target);
                } else if native_host && owner == Some("engine_project_native") && target == name {
                    host_match = true;
                }
            }
        }
    }
    if !available.contains(&name) || host_match {
        available.sort_unstable();
        let count = available.len();
        available.truncate(32);
        return Err(CliError::new(
            "invalid_rust_target",
            if host_match {
                "The native wrapper also declares this target name"
            } else {
                "The game does not declare this integration test target"
            },
            json!({"rust_target":name,"available_targets":available,"available_count":count}),
        ));
    }
    Ok(())
}

#[derive(Default, Clone, Copy)]
pub struct TestOptions {
    pub compact: bool,
}

impl TestOptions {
    pub(crate) fn from_args(args: &Value) -> Result<Self, CliError> {
        let compact = match args.get("compact") {
            None => false,
            Some(Value::Bool(value)) => *value,
            Some(_) => {
                return Err(CliError::new(
                    "invalid_test_options",
                    "compact must be a boolean",
                    json!({"field":"compact"}),
                ));
            }
        };
        Ok(Self { compact })
    }
}

fn compact_case(result: &mut Value) -> Result<(), CliError> {
    // A declared compact case has already selected its requested snapshot paths.
    if result["response"]["mode"] != "compact" {
        *result = crate::scenario::compact_result(result, &[])?;
    }
    Ok(())
}

/// An independently built older worker can ignore the optional request field.
/// Project its completed evidence without executing gameplay a second time.
pub(super) fn compact_worker_report(report: &mut Value) -> Result<(), CliError> {
    let cases = report
        .get_mut("tests")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| {
            CliError::new(
                "invalid_scenario_evidence",
                "The test worker returned no case list",
                json!({"field":"tests"}),
            )
        })?;
    for case in cases {
        if let Some(result) = case.get_mut("result") {
            compact_case(result)?;
        }
    }
    Ok(())
}

pub(super) fn invalidated(args: &Value, cause: CliError, reports: Vec<Value>) -> Value {
    let mut result = json!({"passed":null,"outcome":"invalidated","build_id":args["build_id"],
        "suite_id":args["suite_id"],"invalidation":cause});
    result["tests"] = Value::Array(reports);
    result
}

pub(super) fn failure(args: &Value, cause: CliError) -> Value {
    if matches!(
        cause.code.as_str(),
        "build_not_fresh" | "test_build_conflict"
    ) {
        return invalidated(args, cause, Vec::new());
    }
    json!({"passed":null,"outcome":"error","build_id":args["build_id"],
        "suite_id":args["suite_id"],"error":cause,"tests":[]})
}

fn verify_build(
    project: &Project,
    args: &Value,
    sources: &mut BuildObservations,
) -> Result<(), CliError> {
    let (root, manifest) = manifest(project.root())?;
    let build = verify_current_status(&root, sources.status(&root, &manifest)?)?;
    let current = std::env::current_exe()
        .and_then(fs::canonicalize)
        .map_err(|cause| CliError::new("test_executable", cause.to_string(), json!({})))?;
    let selected = build["native"]
        .as_str()
        .and_then(|path| fs::canonicalize(path).ok());
    if build["build_id"] != args["build_id"] || selected.as_ref() != Some(&current) {
        return Err(CliError::new(
            "test_build_conflict",
            "Selected application changed; rerun the complete test suite",
            json!({"expected_build_id":args["build_id"],"actual_build_id":build["build_id"]}),
        ));
    }
    Ok(())
}

fn observe_suite(project: &Project, args: &Value) -> Result<SuitePin, CliError> {
    let suite = regression_suite::observe(project.root()).map_err(|cause| {
        CliError::new(
            "test_suite_conflict",
            "Declared regression sources no longer match the original suite observation",
            json!({"expected_suite_id":args["suite_id"],"cause":cause}),
        )
    })?;
    if suite.suite_id != args["suite_id"] {
        return Err(CliError::new(
            "test_suite_conflict",
            "Declared regression sources changed; rerun the complete test suite",
            json!({"expected_suite_id":args["suite_id"],"actual_suite_id":suite.suite_id}),
        ));
    }
    Ok(suite)
}

pub(super) fn verify_sources(
    project: &Project,
    prepared: &[PreparedScenario],
) -> Result<(), CliError> {
    PreparedScenario::verify_batch_sources(project, prepared)
}

pub(super) fn execute(project: &Project, args: &Value) -> Result<Value, CliError> {
    let options = TestOptions::from_args(args)?;
    let mut build_sources = BuildObservations::default();
    let admission = (|| {
        // Dispatch precedes this guard. Nested observations share it, and all
        // source locks are released before trusted startup/stepping callbacks.
        let _guard = project.observation_guard()?;
        verify_build(project, args, &mut build_sources)?;
        let suite = observe_suite(project, args)?;
        for case in &suite.scenarios {
            crate::scenario::validate_request(&case.request)?;
        }
        let prepared = PreparedScenario::observe_batch(
            project,
            suite.scenarios.iter().map(|case| case.request.clone()),
        )?;
        // External writers do not honor project locks. Detect changes during
        // admission as well as changes during execution; never refresh a pin.
        verify_build(project, args, &mut build_sources)?;
        observe_suite(project, args)?;
        verify_sources(project, &prepared)?;
        Ok::<_, CliError>((suite, prepared))
    })();
    let (suite, prepared) = match admission {
        Ok(value) => value,
        Err(cause)
            if matches!(
                cause.code.as_str(),
                "build_not_fresh"
                    | "test_build_conflict"
                    | "test_suite_conflict"
                    | "test_source_conflict"
                    | "invalid_regression_suite"
            ) =>
        {
            return Ok(invalidated(args, cause, Vec::new()));
        }
        Err(cause) => return Ok(failure(args, cause)),
    };
    let mut reports = Vec::new();
    let mut evidence_bytes = EvidenceBytes(0);
    let workers = super::feedback::batch_worker_count(prepared.len());
    if workers > 1 {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let next = AtomicUsize::new(0);
        let total = prepared.len();
        let mut ordered: Vec<Option<(Result<Value, CliError>, f64)>> =
            (0..total).map(|_| None).collect();
        type CaseOutcome = (usize, Result<Value, CliError>, f64);
        let app_factory = engine_runtime::installed_application();
        let chunks: Result<Vec<Vec<CaseOutcome>>, CliError> = std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(workers);
            for _ in 0..workers {
                let next_ref = &next;
                let scenarios_ref = &suite.scenarios;
                let prepared_ref = &prepared;
                let compact = options.compact;
                let handle = std::thread::Builder::new()
                    .name("test-suite-case".into())
                    .spawn_scoped(scope, move || -> Result<Vec<CaseOutcome>, CliError> {
                        if let Some(factory) = app_factory {
                            engine_runtime::install_application(factory).map_err(|error| {
                                CliError::new("application_install", error, json!({}))
                            })?;
                        }
                        let mut local = Vec::new();
                        loop {
                            let index = next_ref.fetch_add(1, Ordering::Relaxed);
                            if index >= total {
                                break;
                            }
                            let case = &scenarios_ref[index];
                            let scenario = &prepared_ref[index];
                            let started = Instant::now();
                            progress::emit(json!({
                                "phase": "scenario",
                                "status": "started",
                                "path": case.path(),
                                "index": index + 1,
                                "total": total
                            }));
                            let result = if compact {
                                scenario.execute_compact_default()
                            } else {
                                scenario.execute_selected()
                            };
                            let seconds = started.elapsed().as_secs_f64();
                            let outcome = match &result {
                                Ok(value) if value["passed"] == true => "passed",
                                Ok(_) => "failed",
                                Err(_) => "error",
                            };
                            progress::emit(json!({
                                "phase": "scenario",
                                "status": "finished",
                                "path": case.path(),
                                "index": index + 1,
                                "total": total,
                                "seconds": seconds,
                                "passed": result.as_ref().ok().map(|value| value["passed"] == true),
                                "outcome": outcome,
                                "error": result.as_ref().err()
                            }));
                            local.push((index, result, seconds));
                        }
                        Ok(local)
                    })
                    .map_err(|e| {
                        CliError::new(
                            "test_worker_spawn",
                            format!("Could not spawn test suite worker thread: {e}"),
                            json!({}),
                        )
                    })?;
                handles.push(handle);
            }
            let mut collected = Vec::with_capacity(handles.len());
            for handle in handles {
                let local = handle.join().map_err(|_| {
                    CliError::new(
                        "test_worker_panic",
                        "Test suite worker thread panicked",
                        json!({}),
                    )
                })??;
                collected.push(local);
            }
            Ok(collected)
        });
        for local in chunks? {
            for (idx, result, seconds) in local {
                ordered[idx] = Some((result, seconds));
            }
        }
        for (case, slot) in suite.scenarios.iter().zip(ordered) {
            let (result, seconds) = slot.expect("every suite case completed");
            let outcome = match &result {
                Ok(value) if value["passed"] == true => "passed",
                Ok(_) => "failed",
                Err(_) => "error",
            };
            let mut report = json!({"path":case.path(),"seconds":seconds,"outcome":outcome});
            match result {
                Ok(value) => report["result"] = value,
                Err(error) => report["error"] = json!(error),
            }
            if serde_json::to_writer(&mut evidence_bytes, &report).is_err() {
                let mut failed = failure(
                    args,
                    CliError::new(
                        "test_evidence_limit",
                        "Suite evidence exceeds 96 MiB; select compact scenario responses",
                        json!({"maximum_bytes":96*1024*1024,"completed_cases":reports.len()}),
                    ),
                );
                failed["tests"] = Value::Array(reports);
                return Ok(failed);
            }
            reports.push(report);
        }
    } else {
        for (index, (case, scenario)) in suite.scenarios.iter().zip(&prepared).enumerate() {
            let started = Instant::now();
            progress::emit(
                json!({"phase":"scenario","status":"started","path":case.path(),
                "index":index+1,"total":prepared.len()}),
            );
            // Direct execution consumes the prepared source, never Project.scenario
            // (which could redispatch and rebuild a different selected application).
            let result = if options.compact {
                scenario.execute_compact_default()
            } else {
                scenario.execute_selected()
            };
            let seconds = started.elapsed().as_secs_f64();
            let outcome = match &result {
                Ok(value) if value["passed"] == true => "passed",
                Ok(_) => "failed",
                Err(_) => "error",
            };
            progress::emit(
                json!({"phase":"scenario","status":"finished","path":case.path(),
                "index":index+1,"total":prepared.len(),"seconds":seconds,
                "passed":result.as_ref().ok().map(|value| value["passed"] == true),
                "outcome":outcome,"error":result.as_ref().err()}),
            );
            let mut report = json!({"path":case.path(),"seconds":seconds,"outcome":outcome});
            match result {
                Ok(value) => report["result"] = value,
                Err(error) => report["error"] = json!(error),
            }
            if serde_json::to_writer(&mut evidence_bytes, &report).is_err() {
                let mut failed = failure(
                    args,
                    CliError::new(
                        "test_evidence_limit",
                        "Suite evidence exceeds 96 MiB; select compact scenario responses",
                        json!({"maximum_bytes":96*1024*1024,"completed_cases":reports.len()}),
                    ),
                );
                failed["tests"] = Value::Array(reports);
                return Ok(failed);
            }
            reports.push(report);
        }
    }
    let verification = (|| {
        let _guard = project.observation_guard()?;
        verify_build(project, args, &mut build_sources)?;
        observe_suite(project, args)?;
        verify_sources(project, &prepared)
    })();
    if let Err(cause) = verification {
        return Ok(invalidated(args, cause, reports));
    }
    let errored = reports.iter().any(|case| case["outcome"] == "error");
    let passed = !reports.is_empty() && reports.iter().all(|case| case["result"]["passed"] == true);
    let mut result = json!({
        "passed": if errored { Value::Null } else { Value::Bool(passed) },
        "outcome": if errored { "error" } else if passed { "passed" } else { "failed" },
        "build_id": args["build_id"],
        "suite_id": suite.suite_id
    });
    result["tests"] = Value::Array(reports);
    Ok(result)
}

// Count serialized evidence without allocating another copy of large snapshots.
#[derive(Default)]
pub(super) struct EvidenceBytes(usize);
impl Write for EvidenceBytes {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(bytes.len());
        if self.0 > 96 * 1024 * 1024 {
            return Err(std::io::Error::other("suite evidence limit"));
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn rust_target_must_belong_to_the_game_and_be_unambiguous() {
        let game = json!({"name":"game","targets":[{"name":"audio","kind":["test"]},{"name":"util","kind":["lib"]}]});
        let wrapper =
            json!({"name":"engine_project_native","targets":[{"name":"audio","kind":["test"]}]});
        let graph = json!({"packages":[game,wrapper]});
        require_game_target(&graph, "audio", false).unwrap();
        assert_eq!(
            require_game_target(&graph, "audio", true).unwrap_err().code,
            "invalid_rust_target"
        );
        let error = require_game_target(&graph, "util", false).unwrap_err();
        assert_eq!(error.details["available_targets"], json!(["audio"]));
    }
    #[test]
    fn compact_test_options_are_opt_in_and_require_a_boolean() {
        for args in [Value::Null, json!({}), json!({"compact": false})] {
            assert!(!TestOptions::from_args(&args).unwrap().compact);
        }
        assert!(
            TestOptions::from_args(&json!({"compact":true}))
                .unwrap()
                .compact
        );
        for value in [Value::Null, json!("yes"), json!(1)] {
            assert!(TestOptions::from_args(&json!({"compact":value})).is_err());
        }
    }

    #[test]
    fn compact_suite_preserves_partial_results_declared_paths_and_errors() {
        let full = json!({"passed":false,"assertions":[{"path":"/tick","passed":false,"actual":2,"expected":1}],
            "snapshot":{"tick":2},"state_hash":"original","continuation":{"passed":true,"checkpoint_at":0,"continued_input_frames":2}});
        let authored = crate::scenario::compact_result(&full, &["/tick".into()]).unwrap();
        let failed_case =
            json!({"path":"bad.json","outcome":"error","error":{"code":"test_error"}});
        let mut report = json!({"passed":null,"outcome":"invalidated","suite_id":"original","invalidation":{"code":"test_source_conflict"},
            "tests":[{"result":full},{"result":authored},failed_case]});
        compact_worker_report(&mut report).unwrap();
        let rows = &report["tests"];
        assert_eq!(report["outcome"], "invalidated");
        assert_eq!(report["suite_id"], "original");
        assert_eq!(rows[0]["result"]["assertions"][0]["actual"], 2);
        assert_eq!(rows[0]["result"]["assertion_summary"]["failed"], 1);
        assert_eq!(rows[0]["result"]["continuation"]["passed"], true);
        assert!(rows[0]["result"].get("snapshot").is_none());
        assert_eq!(rows[1]["result"], authored);
        assert_eq!(rows[1]["result"]["fields"][0]["value"], 2);
        assert_eq!(rows[2], failed_case);
        let old = report.clone();
        compact_worker_report(&mut report).unwrap();
        assert_eq!(report, old);
        let mut empty = json!({"outcome":"failed","passed":false,"tests":[]});
        let original = empty.clone();
        compact_worker_report(&mut empty).unwrap();
        assert_eq!(empty, original);
        let mut malformed = json!({"tests":[{"result":{"snapshot":{}}}]});
        assert_eq!(
            compact_worker_report(&mut malformed).unwrap_err().code,
            "invalid_scenario_evidence"
        );
    }

    #[test]
    fn prepared_suite_keeps_original_scene_and_invalidates_changed_sources() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("main.scene.json");
        let scene =
            json!({"schema_version":1,"id":uuid::Uuid::new_v4(),"label":"Before","entities":{}});
        fs::write(&path, serde_json::to_vec(&scene).unwrap()).unwrap();
        let project = Project::open(directory.path()).unwrap();
        let request = serde_json::from_value(json!({"path":"main.scene.json","ticks":0,
            "assertions":[{"path":"/tick","op":"eq","value":0}],
            "response":{"mode":"compact","paths":[]}}))
        .unwrap();
        let prepared = vec![PreparedScenario::observe(&project, request).unwrap()];
        let original = prepared[0].identity().clone();
        verify_sources(&project, &prepared).unwrap();
        let mut edited = scene;
        edited["label"] = json!("After");
        fs::write(&path, serde_json::to_vec(&edited).unwrap()).unwrap();
        assert_eq!(
            verify_sources(&project, &prepared).unwrap_err().code,
            "test_source_conflict"
        );
        assert_eq!(prepared[0].identity(), &original);
        // Even the second case's execution uses the original admission, and
        // compact response selection remains part of its original request.
        let result = prepared[0].execute_selected().unwrap();
        assert_eq!(result["document_revision"], original["document_revision"]);
        assert_eq!(result["passed"], true);
        assert!(result.get("snapshot").is_none());
        fs::write(&path, b"{malformed").unwrap();
        assert_eq!(
            verify_sources(&project, &prepared).unwrap_err().code,
            "test_source_conflict"
        );
        fs::remove_file(path).unwrap();
        let error = verify_sources(&project, &prepared).unwrap_err();
        assert_eq!(error.code, "test_source_conflict");
        assert_eq!(
            invalidated(&json!({}), error, vec![])["outcome"],
            "invalidated"
        );
    }

    #[test]
    fn suite_changes_are_conflicts_instead_of_new_requests() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join("engine.toml"),
            "format_version=1\nname='fixture'\ngame_crate='game'\nengine_path='.'\nentry_scene='main.scene.json'\ntests=['case.json']\n").unwrap();
        fs::write(directory.path().join("case.json"),
            r#"{"path":"main.scene.json","ticks":0,"assertions":[{"path":"/tick","op":"eq","value":0}]}"#).unwrap();
        let project = Project::open(directory.path()).unwrap();
        let suite = regression_suite::observe(project.root()).unwrap();
        let args = json!({"suite_id":suite.suite_id,"build_id":"original"});
        observe_suite(&project, &args).unwrap();
        fs::write(directory.path().join("case.json"),
            r#"{"path":"main.scene.json","ticks":1,"assertions":[{"path":"/tick","op":"eq","value":1}]}"#).unwrap();
        let error = observe_suite(&project, &args).unwrap_err();
        assert_eq!(error.code, "test_suite_conflict");
        let result = invalidated(&args, error, vec![]);
        assert_eq!(result["passed"], Value::Null);
        assert_eq!(result["outcome"], "invalidated");
        assert_eq!(suite.scenarios[0].request.ticks, 0);
        fs::remove_file(directory.path().join("case.json")).unwrap();
        assert_eq!(
            observe_suite(&project, &args).unwrap_err().code,
            "test_suite_conflict"
        );
    }
}
