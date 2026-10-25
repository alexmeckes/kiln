//! Native development feedback never publishes or selects a native/Wasm bundle.
//! Cargo still owns dependency reuse. Each invocation observes fresh sources and
//! executes the reported artifact under the ordinary scenario/save contract.
use super::{
    BuildProfile, artifact_path,
    cargo::{self, CargoPhase},
    guard_build_selection,
    identity::{self, BuildInputs},
    manifest, prerequisites, require_unchanged_inputs,
};
use crate::{
    CliError,
    project::Project,
    scenario::{PreparedScenario, ScenarioRequest},
    store::digest,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs, path::PathBuf, process::Command, time::Instant};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FeedbackRequest {
    pub scenario: ScenarioRequest,
    #[serde(default = "default_timeout")]
    pub timeout_ms: u64,
}
fn default_timeout() -> u64 {
    10_000
}

/// One explicit scenario in a batch; IDs are caller-owned result correlation keys.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FeedbackCase {
    pub id: String,
    pub scenario: ScenarioRequest,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FeedbackBatchRequest {
    pub cases: Vec<FeedbackCase>,
    /// One deadline for registration, admission, all cases and final validation.
    #[serde(default = "default_timeout")]
    pub timeout_ms: u64,
}

impl FeedbackBatchRequest {
    pub fn validate(&self) -> Result<(), CliError> {
        validate_timeout(self.timeout_ms)?;
        if self.cases.is_empty() || self.cases.len() > 50 {
            return Err(CliError::new(
                "invalid_feedback_batch",
                "Provide 1–50 cases",
                json!({}),
            ));
        }
        let mut ids = BTreeSet::new();
        for case in &self.cases {
            if case.id.trim().is_empty() || case.id.len() > 128 || !ids.insert(&case.id) {
                return Err(CliError::new(
                    "invalid_feedback_batch",
                    "Case IDs must be unique, nonblank and at most 128 UTF-8 bytes",
                    json!({"id":case.id}),
                ));
            }
            crate::scenario::validate_request(&case.scenario)?;
        }
        if self.total_ticks() > 100_000 {
            return Err(CliError::new(
                "invalid_ticks",
                "A feedback batch is limited to 100000 total input ticks",
                json!({}),
            ));
        }
        Ok(())
    }

    pub fn total_ticks(&self) -> u64 {
        self.cases
            .iter()
            .map(|case| u64::from(case.scenario.ticks))
            .sum()
    }
}

fn validate_timeout(timeout_ms: u64) -> Result<(), CliError> {
    if !(100..=120_000).contains(&timeout_ms) {
        return Err(CliError::new(
            "invalid_timeout",
            "Native feedback timeout must be 100–120000 milliseconds",
            json!({}),
        ));
    }
    Ok(())
}

pub fn batch_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["cases"],"properties":{
        "cases":{"type":"array","minItems":1,"maxItems":50,"items":{
            "type":"object","additionalProperties":false,"required":["id","scenario"],"properties":{
                "id":{"type":"string","minLength":1,"maxLength":128},
                "scenario":crate::scenario::request_schema()}}},
        "timeout_ms":{"type":"integer","minimum":100,"maximum":120000,"default":10000}}})
}

#[derive(Deserialize, Serialize)]
struct WorkerRequest {
    project: PathBuf,
    inputs: BuildInputs,
    executable_hash: String,
    cases: Vec<FeedbackCase>,
    batch: bool,
}

pub fn run(project: &Project, request: FeedbackRequest) -> Result<Value, CliError> {
    crate::scenario::validate_request(&request.scenario)?;
    validate_timeout(request.timeout_ms)?;
    run_cases(
        project,
        vec![FeedbackCase {
            id: "scenario".into(),
            scenario: request.scenario,
        }],
        request.timeout_ms,
        false,
    )
}

pub fn run_batch(project: &Project, request: FeedbackBatchRequest) -> Result<Value, CliError> {
    request.validate()?;
    run_cases(project, request.cases, request.timeout_ms, true)
}

fn run_cases(
    project: &Project,
    cases: Vec<FeedbackCase>,
    timeout_ms: u64,
    batch: bool,
) -> Result<Value, CliError> {
    let started = Instant::now();
    let (root, manifest) = manifest(project.root())?;
    // Same project-private Cargo output as paired builds, serialized against
    // managed publication and held until this worker has exited. No scene lock
    // spans game callbacks. Direct external edits are checked again afterward.
    let _selection = guard_build_selection(&root)?;
    let resolving = Instant::now();
    let mut command = Command::new("cargo");
    command
        .arg(prerequisites::rust_selector())
        .args(["metadata", "--locked", "--format-version", "1"])
        .env_remove(super::cache_seed::SOURCE_VARIABLE)
        .current_dir(&root);
    manifest.build.apply(&mut command);
    let metadata = command
        .output()
        .map_err(|cause| prerequisites::start_error("cargo_metadata", &command, cause))?;
    if !metadata.status.success() {
        return Err(CliError::new(
            "build_failed",
            "Cargo could not resolve the locked project",
            json!({"phase":"dependency_resolution","exit_code":metadata.status.code(),"stderr":super::output::capture_stream(metadata.stderr.as_slice(), 16 * 1024)}),
        ));
    }
    let graph: Value =
        serde_json::from_slice(&metadata.stdout).map_err(crate::serialization_error)?;
    super::validate_dependency_roots(&root, &manifest, &graph)?;
    let resolution_ms = resolving.elapsed().as_secs_f64() * 1000.;
    let integrity_started = Instant::now();
    let inputs = identity::observe(&root, &manifest, BuildProfile::Dev)?;
    let mut integrity_ms = integrity_started.elapsed().as_secs_f64() * 1000.;
    let compile_started = Instant::now();
    let mut diagnostics = Vec::new();
    let artifacts = cargo::run_cargo(
        &root,
        &["build", "--locked", "-p", "engine_project_native"],
        &inputs.identities.simulation,
        &inputs.identities.authoring,
        &mut diagnostics,
        BuildProfile::Dev,
        CargoPhase::NativeBuild,
    )?;
    let native_ms = compile_started.elapsed().as_secs_f64() * 1000.;
    let integrity_started = Instant::now();
    require_unchanged_inputs(&root, &manifest, BuildProfile::Dev, &inputs.source_hash)?;
    let native = artifact_path(&root, artifacts.native.clone(), "native")?;
    let executable_hash = digest(&fs::read(&native).map_err(|cause| CliError::io(&native, cause))?);
    integrity_ms += integrity_started.elapsed().as_secs_f64() * 1000.;
    let worker = WorkerRequest {
        project: root.clone(),
        inputs: inputs.clone(),
        executable_hash: executable_hash.clone(),
        cases,
        batch,
    };
    let execution_started = Instant::now();
    let result = crate::debug::process::invoke_json(
        &native,
        &executable_hash,
        "feedback-worker",
        &worker,
        timeout_ms,
        120_000,
        Some(&mut |_| Ok(crate::debug::process::WorkerControl::Continue)),
    )?;
    let worker_roundtrip_ms = execution_started.elapsed().as_secs_f64() * 1000.;
    let integrity_started = Instant::now();
    require_unchanged_inputs(&root, &manifest, BuildProfile::Dev, &inputs.source_hash)?;
    verify_executable(&native, &executable_hash)?;
    integrity_ms += integrity_started.elapsed().as_secs_f64() * 1000.;
    let mut response = json!({"passed":result["passed"],
        "scope":if batch {"native_feedback_batch"} else {"native_feedback"},"acceptance":false,
        "profile":"dev","source_hash":inputs.source_hash,"identities":inputs.identities,
        "native_sha256":executable_hash,"cargo_output":artifacts.report.summary(),
        "timings_ms":{"dependency_resolution":resolution_ms,"native_cargo":native_ms,
            "coordinator_integrity":integrity_ms,"worker_roundtrip":worker_roundtrip_ms,
            "worker":result["timings_ms"],
            "scenario":execution_started.elapsed().as_secs_f64()*1000.,"total":started.elapsed().as_secs_f64()*1000.}});
    if batch {
        response["cases"] = result["cases"].clone();
        response["case_count"] = json!(worker.cases.len());
    } else {
        response["scenario"] = result["cases"][0]["result"].clone();
    }
    Ok(response)
}

fn verify_executable(path: &std::path::Path, expected: &str) -> Result<(), CliError> {
    if digest(&fs::read(path).map_err(|cause| CliError::io(path, cause))?) != expected {
        return Err(CliError::new(
            "feedback_build_changed",
            "Native feedback executable changed during the check",
            json!({}),
        ));
    }
    Ok(())
}

pub(crate) fn worker(
    factory: Option<engine_runtime::ApplicationFactory>,
) -> Result<Value, CliError> {
    // Supervision must precede registration: a faulty factory can block too.
    let bytes = crate::debug::worker::read_parent_watched_input()?;
    let request: WorkerRequest =
        serde_json::from_slice(&bytes).map_err(crate::serialization_error)?;
    let registration_started = Instant::now();
    if let Some(factory) = factory {
        engine_runtime::install_application(factory).map_err(crate::runtime_error)?;
    }
    if !crate::entry::supports_background_workers() {
        return Err(CliError::new(
            "feedback_entrypoint",
            "Use engine_cli::main_entry_with_application(game::application) for supervised native feedback",
            json!({}),
        ));
    }
    let registration_ms = registration_started.elapsed().as_secs_f64() * 1000.;
    let admission_started = Instant::now();
    let project = Project::open(&request.project)?;
    let (_, manifest) = manifest(project.root())?;
    let native = std::env::current_exe().map_err(|cause| CliError::io(project.root(), cause))?;
    let verify = || {
        require_unchanged_inputs(
            project.root(),
            &manifest,
            BuildProfile::Dev,
            &request.inputs.source_hash,
        )?;
        verify_executable(&native, &request.executable_hash)?;
        super::application_identity::validate(
            &super::application_identity::inspect()?,
            &request.inputs.identities,
        )
    };
    let (prepared, preparation_ms, admission_recheck_ms) = {
        let _guard = project.observation_guard()?;
        verify()?;
        let preparation_started = Instant::now();
        let prepared = PreparedScenario::observe_batch(
            &project,
            request.cases.iter().map(|case| case.scenario.clone()),
        )?;
        let preparation_ms = preparation_started.elapsed().as_secs_f64() * 1000.;
        verify()?;
        let recheck_started = Instant::now();
        verify_sources(&project, &prepared)?;
        let recheck_ms = recheck_started.elapsed().as_secs_f64() * 1000.;
        (prepared, preparation_ms, recheck_ms)
    };
    let admission_ms = admission_started.elapsed().as_secs_f64() * 1000.;
    // A fresh Simulation/WorldSession is created per case by PreparedScenario.
    // The worker is shared, not a sandbox for trusted Rust process-global state.
    // Do not re-observe or redispatch between cases: every case consumes the
    // original admission and the complete read set is checked before returning.
    let execution_started = Instant::now();
    let cases = execute_cases(&request.cases, &prepared, request.batch)?;
    let execution_ms = execution_started.elapsed().as_secs_f64() * 1000.;
    let recheck_started = Instant::now();
    {
        let _guard = project.observation_guard()?;
        verify()?;
        verify_sources(&project, &prepared)?;
    }
    Ok(
        json!({"passed":cases.iter().all(|case| case["result"]["passed"] == true),
        "cases":cases,"timings_ms":{"registration":registration_ms,"admission":admission_ms,
            "preparation":preparation_ms,"admission_source_recheck":admission_recheck_ms,
            "execution":execution_ms,"source_recheck":recheck_started.elapsed().as_secs_f64()*1000.}}),
    )
}

fn verify_sources(project: &Project, prepared: &[PreparedScenario]) -> Result<(), CliError> {
    super::test_suite::verify_sources(project, prepared).map_err(|cause| {
        CliError::new(
            "feedback_source_changed",
            "Scenario sources changed during feedback; rerun against current content",
            json!({"cause":cause}),
        )
    })
}

fn execute_cases(
    cases: &[FeedbackCase],
    prepared: &[PreparedScenario],
    batch: bool,
) -> Result<Vec<Value>, CliError> {
    let mut reports = Vec::with_capacity(cases.len());
    let mut evidence_bytes = super::test_suite::EvidenceBytes::default();
    for (case, scenario) in cases.iter().zip(prepared) {
        let started = Instant::now();
        let result = scenario.execute_selected();
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.;
        let report = match result {
            Ok(result) => {
                json!({"id":case.id,"outcome":if result["passed"] == true {"passed"} else {"failed"},
                "elapsed_ms":elapsed_ms,"result":result})
            }
            Err(error) if batch => {
                json!({"id":case.id,"outcome":"error","elapsed_ms":elapsed_ms,"error":error})
            }
            Err(error) => return Err(error),
        };
        if serde_json::to_writer(&mut evidence_bytes, &report).is_err() {
            return Err(CliError::new(
                "feedback_evidence_limit",
                "Batch evidence exceeds 96 MiB; select compact scenario responses",
                json!({"maximum_bytes":96*1024*1024,"completed_cases":reports.len()}),
            ));
        }
        reports.push(report);
    }
    Ok(reports)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_deadlines_are_rejected_without_building_or_changing_selection() {
        let temporary = tempfile::tempdir().unwrap();
        let project = Project::open(temporary.path()).unwrap();
        fs::create_dir_all(temporary.path().join(".engine")).unwrap();
        let selection = temporary.path().join(".engine/build-status.json");
        fs::write(&selection, b"retained selected publication").unwrap();
        for timeout_ms in [0, 99, 120_001] {
            let scenario =
                serde_json::from_value(json!({"path":"main.scene.json","ticks":1,"assertions":[{"path":"/tick","op":"eq","value":1}]}))
                    .unwrap();
            let error = run(
                &project,
                FeedbackRequest {
                    scenario,
                    timeout_ms,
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
    fn request(ticks: u32, expected: u32) -> ScenarioRequest {
        serde_json::from_value(json!({"path":"main.scene.json","ticks":ticks,
            "checkpoint_at":ticks / 2,
            "assertions":[{"path":"/tick","op":"eq","value":expected}],
            "response":{"mode":"compact","paths":["/tick","/fault"]}}))
        .unwrap()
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
            vec![valid.clone(); 51],
            vec![valid.clone(), duplicate],
            vec![FeedbackCase {
                id: " ".into(),
                ..valid.clone()
            }],
            vec![FeedbackCase {
                id: "x".repeat(129),
                ..valid.clone()
            }],
            vec![
                FeedbackCase {
                    id: "a".into(),
                    scenario: request(60_000, 60_000),
                },
                FeedbackCase {
                    id: "b".into(),
                    scenario: request(60_000, 60_000),
                },
            ],
        ] {
            assert!(
                run_batch(
                    &project,
                    FeedbackBatchRequest {
                        cases,
                        timeout_ms: 1000
                    }
                )
                .is_err()
            );
            assert!(!temporary.path().join(".engine").exists());
        }
        let mut unknown = serde_json::to_value(FeedbackBatchRequest {
            cases: vec![valid],
            timeout_ms: 1000,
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
}
