//! Zero-compile scripted runtime execution and scaffolding (`runtime = "scripted"` in `engine.toml`).
//!
//! Enables sub-second agent and human iteration loops with zero `cargo` / `rustc` invocation:
//! `kiln feedback`, `kiln test`, `kiln health`, `kiln validate-scenes`, `kiln context`,
//! `kiln scenario`, `kiln simulate`, and `kiln play` run directly in-process via the prebuilt
//! `kiln` binary using `FeaturesPlugin` + `ScriptPlugin` + `Physics2dPlugin` / `PhysicsPlugin`.

use crate::{
    CliError,
    project::Project,
    scenario::{PreparedScenario, ScenarioRequest},
    store::{bounded_file_digest, digest, read_bounded},
    toolchain::{
        MAX_SOURCE_BYTES, ManifestRuntime, TestOptions,
        feedback::{FeedbackCapture, FeedbackCase, compact_passing_cases},
    },
};
use engine_core::ValidationPolicy;
use serde_json::{Value, json};
use std::{path::Path, time::Instant};

pub use engine_cli_toolchain::scripted_scaffold::{ScriptedNewArgs, scaffold_scripted};
const MAX_FAILURE_SUMMARY_ROWS: usize = 16;

pub use engine_cli_core::is_scripted_project;

/// Execute `kiln feedback` / `kiln feedback --batch` directly in-process for a
/// `runtime = "scripted"` project with zero `cargo build` or subprocess spawn.
pub fn run_feedback(
    project: &Project,
    cases: Vec<FeedbackCase>,
    batch: bool,
    compact_passing: bool,
    captures: Vec<FeedbackCapture>,
    validation: ValidationPolicy,
) -> Result<Value, CliError> {
    if !captures.is_empty() {
        return Err(CliError::new(
            "scripted_capture_unsupported",
            "GPU frame captures in scripted feedback are not enabled; run `kiln see` or `kiln play` for visual inspection, or omit --captures for instant CPU feedback.",
            json!({
                "runtime": "scripted",
                "captures_requested": captures.len(),
            }),
        ));
    }
    let started = Instant::now();
    let prep_started = Instant::now();
    let mut case_ids = Vec::with_capacity(cases.len());
    let mut requests = Vec::with_capacity(cases.len());
    for case in cases {
        case_ids.push(case.id);
        requests.push(case.scenario);
    }
    let mut prepared = PreparedScenario::observe_batch(project, requests)?;
    for scenario in &mut prepared {
        scenario.set_validation(validation);
    }
    let preparation_ms = prep_started.elapsed().as_secs_f64() * 1000.0;

    let exec_started = Instant::now();
    let run_one = |id: &str, scenario: &PreparedScenario| {
        let case_started = Instant::now();
        match scenario.execute_selected() {
            Ok(result) => {
                let outcome = if result["passed"] == true {
                    "passed"
                } else {
                    "failed"
                };
                json!({
                    "id": id,
                    "outcome": outcome,
                    "elapsed_ms": case_started.elapsed().as_secs_f64() * 1000.0,
                    "result": result,
                })
            }
            Err(error) => json!({
                "id": id,
                "outcome": "error",
                "elapsed_ms": case_started.elapsed().as_secs_f64() * 1000.0,
                "error": error,
            }),
        }
    };
    let workers = if case_ids.len() > 1 {
        std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(case_ids.len())
            .min(8)
    } else {
        1
    };
    let case_reports: Vec<Value> = if workers <= 1 {
        case_ids
            .iter()
            .zip(prepared.iter())
            .map(|(id, scenario)| run_one(id, scenario))
            .collect()
    } else {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let next = AtomicUsize::new(0);
        let slots: Vec<std::sync::Mutex<Option<Value>>> = (0..case_ids.len())
            .map(|_| std::sync::Mutex::new(None))
            .collect();
        std::thread::scope(|scope| {
            for _ in 0..workers {
                let next_ref = &next;
                let ids_ref = &case_ids;
                let prepared_ref = &prepared;
                let slots_ref = &slots;
                scope.spawn(move || {
                    loop {
                        let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                        if idx >= ids_ref.len() {
                            break;
                        }
                        let report = run_one(&ids_ref[idx], &prepared_ref[idx]);
                        *slots_ref[idx].lock().unwrap_or_else(|e| e.into_inner()) = Some(report);
                    }
                });
            }
        });
        slots
            .into_iter()
            .map(|slot| {
                slot.into_inner()
                    .unwrap_or_else(|e| e.into_inner())
                    .expect("scripted feedback worker produced case report")
            })
            .collect()
    };
    let execution_ms = exec_started.elapsed().as_secs_f64() * 1000.0;

    // Recheck observed scene files so concurrent edits during execution cannot silently pass.
    PreparedScenario::verify_batch_sources(project, &prepared).map_err(|cause| {
        CliError::new(
            "feedback_source_changed",
            "Scenario sources changed during feedback; rerun against current content",
            json!({ "cause": cause }),
        )
    })?;

    let passed = case_reports.iter().all(|c| c["outcome"] == "passed");
    let failure_summary = if !passed {
        let rows = collect_failure_summary(&case_reports);
        (!rows.is_empty()).then_some(rows)
    } else {
        None
    };

    let total_ms = started.elapsed().as_secs_f64() * 1000.0;
    let mut response = json!({
        "passed": passed,
        "scope": if batch { "scripted_feedback_batch" } else { "scripted_feedback" },
        "runtime": "scripted",
        "zero_compile": true,
        "acceptance": false,
        "build_route": "scripted_in_process",
        "worker_launch": "in_process",
        "validation": validation,
        "timings_ms": {
            "dependency_resolution": 0.0,
            "native_cargo": 0.0,
            "preparation": preparation_ms,
            "scenario": execution_ms,
            "total": total_ms,
        },
    });
    if let Some(summary) = failure_summary {
        response["failure_summary"] = Value::Array(summary);
    }
    if batch {
        let cases_value = Value::Array(case_reports);
        response["cases"] = if compact_passing {
            compact_passing_cases(&cases_value)
        } else {
            cases_value
        };
        response["case_count"] = json!(case_ids.len());
    } else {
        let mut first = case_reports.into_iter().next().unwrap_or(Value::Null);
        if first["outcome"] == "error" {
            let err = &first["error"];
            return Err(CliError::new(
                err["code"].as_str().unwrap_or("scripted_feedback_error"),
                err["message"]
                    .as_str()
                    .unwrap_or("Scripted scenario failed"),
                err["details"].clone(),
            ));
        }
        response["scenario"] = first["result"].take();
    }
    Ok(response)
}

// Keep the scripted per-document limit. No copies of the raw tapes survive
// preparation. The manifest revision also covers test removal or reordering.
struct TestSources(Vec<(String, String)>);

impl TestSources {
    fn observe(project: &Project) -> Result<(Self, Vec<FeedbackCase>), CliError> {
        let _guard = project.observation_guard()?;
        let revision = project.manifest_revision()?;
        let (root, manifest) = crate::toolchain::manifest(project.root())?;
        let Some(revision) = revision.filter(|_| manifest.runtime == ManifestRuntime::Scripted)
        else {
            return Err(Self::changed("engine.toml"));
        };
        let mut sources = vec![("engine.toml".to_owned(), revision)];
        let mut cases = Vec::with_capacity(manifest.tests.len());
        for id in manifest.tests {
            let abs = crate::project::confined_path(&root, &id, false)?;
            let bytes = read_bounded(&abs, MAX_SOURCE_BYTES)?;
            let scenario: ScenarioRequest = serde_json::from_slice(&bytes).map_err(|err| {
                CliError::new(
                    "invalid_scenario",
                    format!("Failed to parse scenario '{id}': {err}"),
                    json!({"path":id}),
                )
            })?;
            sources.push((id.clone(), digest(&bytes)));
            cases.push(FeedbackCase { id, scenario });
        }
        Ok((Self(sources), cases))
    }

    fn changed(path: &str) -> CliError {
        CliError::new(
            "test_inputs_changed",
            "The scripted test declaration changed. Rerun against the current project.",
            json!({"path":path}),
        )
    }

    fn verify(&self, project: &Project) -> Result<(), CliError> {
        let _guard = project.observation_guard()?;
        for (name, expected) in &self.0 {
            let path = crate::project::confined_path(project.root(), name, false)?;
            if bounded_file_digest(&path, MAX_SOURCE_BYTES)?.0 != *expected {
                return Err(Self::changed(name));
            }
        }
        Ok(())
    }
}

/// Run the scenarios declared by a scripted project without compiling Rust.
pub fn run_test_suite(root: &Path, options: TestOptions) -> Result<Value, CliError> {
    let started = Instant::now();
    let project = Project::open(root)?;
    let (sources, cases) = TestSources::observe(&project)?;
    let mut report = if cases.is_empty() {
        json!({
            "passed": true,
            "runtime": "scripted",
            "zero_compile": true,
            "cases": [],
            "case_count": 0,
        })
    } else {
        run_feedback(
            &project,
            cases,
            true,
            options.compact,
            Vec::new(),
            ValidationPolicy::Full,
        )?
    };
    sources.verify(&project)?;
    report["scope"] = json!("scripted_tests");
    report["rust_tests"] = json!("skipped_scripted");
    report["test_timings_seconds"] = json!({
        "rust": 0.0,
        "scenarios": started.elapsed().as_secs_f64(),
    });
    Ok(report)
}

fn collect_failure_summary(cases: &[Value]) -> Vec<Value> {
    let mut rows = Vec::new();
    for case in cases {
        if rows.len() >= MAX_FAILURE_SUMMARY_ROWS {
            break;
        }
        let case_id = case["id"].as_str().unwrap_or("scenario");
        if case["outcome"] == "error" {
            rows.push(json!({
                "case_id": case_id,
                "kind": "error",
                "code": case["error"]["code"],
                "message": case["error"]["message"],
            }));
            continue;
        }
        let scenario = &case["result"];
        if scenario["passed"] == true {
            continue;
        }
        if !scenario["fault"].is_null() && rows.len() < MAX_FAILURE_SUMMARY_ROWS {
            rows.push(json!({
                "case_id": case_id,
                "kind": "fault",
                "fault": scenario["fault"],
            }));
        }
        if let Some(assertions) = scenario["assertions"].as_array() {
            for assertion in assertions {
                if rows.len() >= MAX_FAILURE_SUMMARY_ROWS {
                    break;
                }
                if assertion["passed"] != true {
                    rows.push(json!({
                        "case_id": case_id,
                        "kind": "assertion",
                        "path": assertion["path"],
                        "op": assertion["op"],
                        "expected": assertion["expected"],
                        "actual": assertion["actual"],
                    }));
                }
            }
        }
        if let Some(save) = scenario
            .get("continuation")
            .or_else(|| scenario.get("save_continuation"))
            && save["passed"] == false
            && rows.len() < MAX_FAILURE_SUMMARY_ROWS
        {
            rows.push(json!({
                "case_id": case_id,
                "kind": "save_continuation",
                "save_continuation": save,
            }));
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Cli, Command, context::build_project_context, health::build_project_health,
        toolchain::feedback::FeedbackRequest, validate_scenes::validate_project_scenes,
    };
    use clap::Parser;
    use std::fs;
    use std::path::PathBuf;

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap()
    }

    #[test]
    fn scripted_suites_reject_rust_scopes_and_changed_declarations() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let project = Project::open(root).unwrap();
        let config = r#"format_version = 1
name = "Test"
runtime = "scripted"
entry_scene = "scene.json"
tests = ["one.scenario.json", "two.scenario.json"]
"#;
        fs::write(root.join("engine.toml"), config).unwrap();
        fs::write(root.join("scene.json"), "{}").unwrap();
        let mut case = json!({"path":"scene.json","ticks":1,
            "assertions":[{"op":"eq","path":"/tick","value":1}]});
        for path in ["one.scenario.json", "two.scenario.json"] {
            fs::write(root.join(path), case.to_string()).unwrap();
        }
        let target = crate::toolchain::test_rust_target(root, "absent").unwrap_err();
        assert_eq!(target.code, "scripted_rust_tests_unsupported");
        assert_eq!(target.details["rust_target"], "absent");
        assert_eq!(
            crate::toolchain::test_rust_project(root).unwrap_err().code,
            target.code
        );

        let (sources, cases) = TestSources::observe(&project).unwrap();
        assert_eq!(cases[1].id, "two.scenario.json");
        sources.verify(&project).unwrap();
        case["assertions"][0]["value"] = json!(2);
        fs::write(root.join("two.scenario.json"), case.to_string()).unwrap();
        let error = sources.verify(&project).unwrap_err();
        assert_eq!(error.code, "test_inputs_changed");
        assert_eq!(error.details["path"], "two.scenario.json");
        let (sources, _) = TestSources::observe(&project).unwrap();
        let reordered = config.replace(
            r#""one.scenario.json", "two.scenario.json""#,
            r#""two.scenario.json", "one.scenario.json""#,
        );
        fs::write(root.join("engine.toml"), reordered).unwrap();
        let error = sources.verify(&project).unwrap_err();
        assert_eq!(error.code, "test_inputs_changed");
        assert_eq!(error.details["path"], "engine.toml");
    }

    fn assert_no_rust_files(dir: &Path) {
        assert!(!dir.join("Cargo.toml").exists());
        assert!(!dir.join("Cargo.lock").exists());
        assert!(!dir.join("game").exists());
        fn walk(p: &Path) {
            for entry in fs::read_dir(p).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                if path.is_dir() {
                    walk(&path);
                } else {
                    assert_ne!(
                        path.extension().and_then(|e| e.to_str()),
                        Some("rs"),
                        "unexpected Rust file in scripted project: {}",
                        path.display()
                    );
                }
            }
        }
        walk(dir);
    }

    #[test]
    fn cli_parses_new_scripted_flags() {
        std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let parsed =
                    Cli::try_parse_from(["kiln", "new", "my-arcade", "--scripted"]).unwrap();
                assert!(matches!(
                    parsed.command,
                    Command::New {
                        scripted_args: ScriptedNewArgs {
                            scripted: true,
                            dim_2d: false,
                            dim_3d: false,
                        },
                        ..
                    }
                ));
                let parsed_3d =
                    Cli::try_parse_from(["kiln", "new", "my-3d", "--scripted", "--3d"]).unwrap();
                assert!(matches!(
                    parsed_3d.command,
                    Command::New {
                        scripted_args: ScriptedNewArgs {
                            scripted: true,
                            dim_3d: true,
                            ..
                        },
                        ..
                    }
                ));
                let parsed_2d =
                    Cli::try_parse_from(["kiln", "new", "my-2d", "--scripted", "--2d"]).unwrap();
                assert!(matches!(
                    parsed_2d.command,
                    Command::New {
                        scripted_args: ScriptedNewArgs {
                            scripted: true,
                            dim_2d: true,
                            dim_3d: false,
                        },
                        ..
                    }
                ));
                assert!(Cli::try_parse_from(["kiln", "new", "bad", "--3d"]).is_err());
                assert!(
                    Cli::try_parse_from(["kiln", "new", "bad", "--scripted", "--2d", "--3d"])
                        .is_err()
                );
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn scaffold_scripted_2d_and_3d_pass_health_context_validate_feedback_and_test_zero_compile() {
        for is_3d in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path().join(if is_3d { "demo-3d" } else { "demo-2d" });
            let receipt = scaffold_scripted(&dir, is_3d).unwrap();
            assert_eq!(receipt["created"], true);
            assert_eq!(receipt["runtime"], "scripted");
            assert_eq!(receipt["zero_compile"], true);
            assert_eq!(receipt["dimension"], if is_3d { "3d" } else { "2d" });
            assert_no_rust_files(&dir);
            assert!(is_scripted_project(&dir));

            let validation = validate_project_scenes(&dir, None).unwrap();
            assert_eq!(validation["passed"], true, "{validation}");
            assert_eq!(validation["total_errors"], 0, "{validation}");

            let health = build_project_health(&dir, 10).unwrap();
            assert_eq!(health["passed"], true, "{health}");
            assert_eq!(health["issue_count"], 0, "{health}");
            assert_eq!(health["performance"]["advisory_count"], 0, "{health}");

            let ctx = build_project_context(&dir).unwrap();
            assert_eq!(ctx["project"]["runtime"], "scripted");
            assert_eq!(ctx["project"]["has_manifest"], true);

            let scenario_bytes = fs::read(dir.join("tests/smoke.scenario.json")).unwrap();
            let scenario: ScenarioRequest = serde_json::from_slice(&scenario_bytes).unwrap();
            let project = Project::open(&dir).unwrap();
            let fb = project
                .feedback(FeedbackRequest {
                    scenario,
                    captures: vec![],
                    timeout_ms: 10_000,
                    validation: ValidationPolicy::Full,
                })
                .unwrap();
            assert_eq!(fb["passed"], true, "{fb}");
            assert_eq!(fb["runtime"], "scripted");
            assert_eq!(fb["zero_compile"], true);
            assert_eq!(fb["timings_ms"]["native_cargo"], 0.0);
            assert_eq!(fb["scenario"]["continuation"]["passed"], true, "{fb}");

            let suite = crate::toolchain::test_project(&dir).unwrap();
            assert_eq!(suite["passed"], true, "{suite}");
            assert_eq!(suite["runtime"], "scripted");
            assert_eq!(suite["rust_tests"], "skipped_scripted");
        }
    }

    #[test]
    fn example_scripted_arcade_runs_zero_compile_end_to_end() {
        let dir = repo_root().join("examples/scripted-arcade");
        assert!(dir.is_dir(), "missing {}", dir.display());
        assert_no_rust_files(&dir);
        assert!(is_scripted_project(&dir));

        let validation = validate_project_scenes(&dir, None).unwrap();
        assert_eq!(validation["passed"], true, "{validation}");
        assert_eq!(validation["total_errors"], 0, "{validation}");

        let health = build_project_health(&dir, 10).unwrap();
        assert_eq!(health["passed"], true, "{health}");
        assert_eq!(health["issue_count"], 0, "{health}");

        let ctx = build_project_context(&dir).unwrap();
        assert_eq!(ctx["project"]["runtime"], "scripted");
        assert_eq!(ctx["project"]["name"], "Prism Dash");

        let scenario_bytes = fs::read(dir.join("tests/playthrough.scenario.json")).unwrap();
        let scenario: ScenarioRequest = serde_json::from_slice(&scenario_bytes).unwrap();
        let project = Project::open(&dir).unwrap();
        let started = Instant::now();
        let fb = project
            .feedback(FeedbackRequest {
                scenario,
                captures: vec![],
                timeout_ms: 10_000,
                validation: ValidationPolicy::Full,
            })
            .unwrap();
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(fb["passed"], true, "{fb}");
        assert_eq!(fb["runtime"], "scripted");
        assert_eq!(fb["zero_compile"], true);
        assert_eq!(fb["timings_ms"]["native_cargo"], 0.0);
        assert_eq!(fb["scenario"]["continuation"]["passed"], true, "{fb}");
        assert!(
            elapsed_ms < 5_000.0,
            "zero-compile feedback unexpectedly slow: {elapsed_ms}ms"
        );

        let suite = crate::toolchain::test_project(&dir).unwrap();
        assert_eq!(suite["passed"], true, "{suite}");
        assert_eq!(suite["case_count"], 2, "{suite}");
        assert_eq!(suite["rust_tests"], "skipped_scripted");
    }

    #[test]
    fn ember_vault_parallel_scripted_test_suite_preserves_order_and_passes_zero_compile() {
        let dir = repo_root().join("examples/ember-vault");
        if !dir.is_dir() {
            return;
        }
        assert!(is_scripted_project(&dir));
        let suite = crate::toolchain::test_project(&dir).unwrap();
        assert_eq!(suite["passed"], true, "{suite}");
        assert_eq!(suite["runtime"], "scripted");
        assert_eq!(suite["zero_compile"], true);
        assert_eq!(suite["rust_tests"], "skipped_scripted");
        assert_eq!(suite["case_count"], 4, "{suite}");
        let ids: Vec<&str> = suite["cases"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            vec![
                "tests/escape_win.scenario.json",
                "tests/hazard_loss.scenario.json",
                "tests/dash_combo.scenario.json",
                "tests/iframes_checkpoint.scenario.json",
            ]
        );
    }
}
