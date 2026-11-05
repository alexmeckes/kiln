//! Native development feedback never publishes or selects a native/Wasm bundle.
//! Cargo still owns dependency reuse. Each invocation observes fresh sources and
//! executes the reported artifact under the ordinary scenario/save contract.
mod capture;
#[cfg(target_os = "macos")]
mod launch;
pub(crate) mod session;
pub use capture::FeedbackCapture;

use super::{
    identity::{BuildInputs, NativeObservation},
    manifest,
};
use crate::{
    CliError,
    project::Project,
    scenario::{PreparedScenario, ScenarioRequest},
    store::file_digest,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::PathBuf, time::Instant};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FeedbackRequest {
    pub scenario: ScenarioRequest,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub captures: Vec<FeedbackCapture>,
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

pub fn request_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["scenario"],"properties":{
        "scenario":crate::scenario::request_schema(),
        "captures":capture::schema(),
        "timeout_ms":{"type":"integer","minimum":100,"maximum":120000,"default":10000}}})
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
    /// Cargo's authoritative output when a macOS worker launches through a verified link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cargo_executable: Option<PathBuf>,
    cases: Vec<FeedbackCase>,
    batch: bool,
    captures: Vec<FeedbackCapture>,
}

pub fn run(project: &Project, request: FeedbackRequest) -> Result<Value, CliError> {
    crate::scenario::validate_request(&request.scenario)?;
    validate_timeout(request.timeout_ms)?;
    capture::validate(&request.captures, request.scenario.ticks)?;
    run_cases(
        project,
        vec![FeedbackCase {
            id: "scenario".into(),
            scenario: request.scenario,
        }],
        request.timeout_ms,
        false,
        request.captures,
    )
}

pub fn run_batch(project: &Project, request: FeedbackBatchRequest) -> Result<Value, CliError> {
    request.validate()?;
    run_cases(project, request.cases, request.timeout_ms, true, vec![])
}

fn run_cases(
    project: &Project,
    cases: Vec<FeedbackCase>,
    timeout_ms: u64,
    batch: bool,
    captures: Vec<FeedbackCapture>,
) -> Result<Value, CliError> {
    if !super::has_manifest(project.root()) {
        return Err(CliError::new(
            "feedback_requires_manifest",
            "Native feedback requires an engine.toml game project. Use scenario for scene-only CPU checks, or the guarded capture-scene helper for engine-only browser previews.",
            json!({
                "path":project.root().join("engine.toml"),
                "required":"engine.toml",
                "alternatives":{
                    "cpu":"engine scenario --project ROOT --request SCENARIO.json",
                    "engine_only_browser":"node SDK/scripts/capture-scene.mjs --project ROOT --request GUARDED_PREVIEW.json --output NEW_DIRECTORY"
                },
                "guide":"docs/scene-capture.md",
                "build_started":false
            }),
        ));
    }
    let started = Instant::now();
    let purpose = if captures.is_empty() {
        super::native_build::NativeUse::Feedback
    } else {
        super::native_build::NativeUse::Capture
    };
    let build = super::native_build::prepare_with_guard(
        project,
        None,
        super::guard_build_selection(project.root())?,
        purpose,
    )?;
    execute_build(
        &build.artifact,
        cases,
        batch,
        captures,
        timeout_ms,
        started,
        None,
    )
}

fn execute_build(
    build: &super::native_build::NativeArtifact,
    cases: Vec<FeedbackCase>,
    batch: bool,
    captures: Vec<FeedbackCapture>,
    timeout_ms: u64,
    started: Instant,
    resident: Option<&mut session::Resident>,
) -> Result<Value, CliError> {
    let root = &build.root;
    let inputs = &build.sources.inputs;
    let native = &build.native;
    let executable_hash = &build.executable_hash;
    let mut integrity_ms = build.integrity_ms;
    let launch_started = Instant::now();
    #[cfg(target_os = "macos")]
    let slot = launch::slot(native, !captures.is_empty());
    #[cfg(target_os = "macos")]
    let link = match resident.as_ref().and_then(|r| r.path()) {
        _ if build.publication_id.is_some() => None,
        Some(path) if path == slot && !launch::executable_file(path) => {
            return Err(CliError::new(
                "feedback_build_changed",
                "Pinned worker link was replaced",
                json!({"path":path}),
            ));
        }
        Some(path) => (path == slot).then_some(&slot),
        None => launch::matches(&slot, executable_hash).then_some(&slot),
    };
    #[cfg(not(target_os = "macos"))]
    let link: Option<&PathBuf> = None;
    let executable = link.unwrap_or(native);
    // Keep the original pre-launch Cargo-output check when the supervisor checks a link.
    if resident.is_some() {
        verify_executables(native, link, executable_hash)?;
    } else if link.is_some() {
        verify_executable(native, executable_hash)?;
    }
    integrity_ms += launch_started.elapsed().as_secs_f64() * 1000.;
    let worker = WorkerRequest {
        project: root.clone(),
        inputs: inputs.clone(),
        executable_hash: executable_hash.clone(),
        cargo_executable: link.map(|_| native.clone()),
        cases,
        batch,
        captures,
    };
    let execution_started = Instant::now();
    let result = if let Some(resident) = resident {
        resident.invoke(executable, &worker, timeout_ms)?
    } else {
        crate::debug::process::invoke_json(
            executable,
            executable_hash,
            "feedback-worker",
            &worker,
            timeout_ms,
            120_000,
            Some(&mut |_| Ok(crate::debug::process::WorkerControl::Continue)),
        )?
    };
    let worker_roundtrip_ms = execution_started.elapsed().as_secs_f64() * 1000.;
    let integrity_started = Instant::now();
    verify_build_boundary(
        build.cargo_output.is_null() || build.publication_id.is_some(),
        || build.sources.verify(),
        || {
            if build.publication_id.is_some() {
                // The full publication check includes the exact pinned native payload.
                build.verify_publication()
            } else {
                verify_executables(native, link, executable_hash)
            }
        },
    )?;
    #[cfg(target_os = "macos")]
    {
        let attested = result["verified_cargo_sha256"].as_str() == Some(executable_hash);
        if link.is_some() && !attested {
            return Err(CliError::new(
                "feedback_build_changed",
                "Worker did not verify Cargo output",
                json!({}),
            ));
        }
        if build.publication_id.is_none()
            && link.is_none()
            && attested
            && build.cargo_output.is_object()
        {
            launch::remember(native, &slot, executable_hash);
        }
    }
    integrity_ms += integrity_started.elapsed().as_secs_f64() * 1000.;
    let mut response = json!({"passed":result["passed"],
        "scope":if batch {"native_feedback_batch"} else {"native_feedback"},"acceptance":false,
        "profile":"dev","source_hash":inputs.source_hash,"identities":inputs.identities,
        "native_sha256":executable_hash,"cargo_output":build.cargo_output,"build_cache_seed":build.build_cache_seed,
        "build_route":if build.publication_id.is_some() {"publication"} else {"cargo"},
        "worker_launch":if build.publication_id.is_some() {"publication"} else if link.is_some() {"verified_link"} else {"cargo_artifact"},
        "timings_ms":{"dependency_resolution":build.resolution_ms,"native_cargo":build.native_ms,
            "coordinator_integrity":integrity_ms,"worker_roundtrip":worker_roundtrip_ms,
            "worker":result["timings_ms"],
            "scenario":execution_started.elapsed().as_secs_f64()*1000.,"total":started.elapsed().as_secs_f64()*1000.}});
    if let Some(id) = &build.publication_id {
        response["build_id"] = json!(id);
    }
    if batch {
        response["cases"] = result["cases"].clone();
        response["case_count"] = json!(worker.cases.len());
    } else {
        response["scenario"] = result["cases"][0]["result"].clone();
        if !worker.captures.is_empty() {
            response["captures"] = result["captures"].clone();
            response["renderer_capabilities"] = result["renderer_capabilities"].clone();
        }
    }
    Ok(response)
}

// Both observations must finish before invoking game code or exposing a result.
fn verify_build_boundary<T>(
    warm: bool,
    sources: impl FnOnce() -> Result<T, CliError>,
    executables: impl FnOnce() -> Result<(), CliError> + Send,
) -> Result<T, CliError> {
    if warm {
        return super::native_build::independent_reads(sources, executables)
            .map(|(value, ())| value);
    }
    let value = sources()?;
    executables()?;
    Ok(value)
}

fn verify_executables(
    path: &std::path::Path,
    sibling: Option<&PathBuf>,
    expected: &str,
) -> Result<(), CliError> {
    if let Some(sibling) = sibling {
        super::native_build::independent_reads(
            || verify_executable(path, expected),
            || verify_executable(sibling, expected),
        )?;
        Ok(())
    } else {
        verify_executable(path, expected)
    }
}

fn verify_executable(path: &std::path::Path, expected: &str) -> Result<(), CliError> {
    if file_digest(path)? != expected {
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
    validate_worker_request(&request)?;
    let registration_started = Instant::now();
    register_worker(factory)?;
    let registration_ms = registration_started.elapsed().as_secs_f64() * 1000.;
    execute_request(&request, &mut None, registration_ms)
}

fn validate_worker_request(request: &WorkerRequest) -> Result<(), CliError> {
    if !request.captures.is_empty() {
        if request.batch || request.cases.len() != 1 {
            return Err(CliError::new(
                "invalid_feedback_capture",
                "Frame captures require a single feedback scenario",
                json!({}),
            ));
        }
        capture::validate(&request.captures, request.cases[0].scenario.ticks)?;
    }
    Ok(())
}

fn register_worker(factory: Option<engine_runtime::ApplicationFactory>) -> Result<(), CliError> {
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
    Ok(())
}

fn execute_request(
    request: &WorkerRequest,
    observation: &mut Option<NativeObservation>,
    registration_ms: f64,
) -> Result<Value, CliError> {
    let admission_started = Instant::now();
    let project = Project::open(&request.project)?;
    let (_, manifest) = manifest(project.root())?;
    let native = std::env::current_exe().map_err(|cause| CliError::io(project.root(), cause))?;
    let cargo_executable = request.cargo_executable.as_ref();
    if let Some(path) = cargo_executable
        && (path.parent() != native.parent()
            || super::artifact_path(project.root(), Some(path.clone()), "native")? != *path)
    {
        return Err(CliError::new(
            "feedback_build_changed",
            "Cargo output must be the original project-private sibling of the worker link",
            json!({}),
        ));
    }
    let mut identity_ms = 0.;
    let warm = observation.is_some();
    let binaries = || verify_executables(&native, cargo_executable, &request.executable_hash);
    let mut verify_identity = || {
        let started = Instant::now();
        let result = super::application_identity::validate(
            &super::application_identity::inspect()?,
            &request.inputs.identities,
        );
        identity_ms += started.elapsed().as_secs_f64() * 1000.;
        result
    };
    let (prepared, preparation_ms, admission_recheck_ms) = {
        let _guard = project.observation_guard()?;
        let sources = verify_build_boundary(
            warm,
            || match observation {
                Some(sources) => {
                    if !sources.same_sdk(&manifest) {
                        return Err(CliError::new(
                            "build_inputs_changed",
                            "SDK changed before session worker admission",
                            json!({}),
                        ));
                    }
                    sources.verify()?;
                    Ok(sources)
                }
                None => {
                    Ok(observation.insert(NativeObservation::resolve(project.root(), &manifest)?))
                }
            },
            binaries,
        )?;
        if sources.inputs.source_hash != request.inputs.source_hash {
            return Err(CliError::new(
                "build_inputs_changed",
                "Source changed before worker admission",
                json!({"before":request.inputs.source_hash,"after":sources.inputs.source_hash}),
            ));
        }
        verify_identity()?;
        let preparation_started = Instant::now();
        let prepared = PreparedScenario::observe_batch(
            &project,
            request.cases.iter().map(|case| case.scenario.clone()),
        )?;
        let preparation_ms = preparation_started.elapsed().as_secs_f64() * 1000.;
        verify_build_boundary(warm, || sources.verify(), binaries)?;
        verify_identity()?;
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
    let mut captures = capture::Observer::new(&project, &request.captures)?;
    let cases = execute_cases_observed(&request.cases, &prepared, request.batch, &mut captures)?;
    let capture_receipts = captures.finish()?;
    let execution_ms = execution_started.elapsed().as_secs_f64() * 1000.;
    let recheck_started = Instant::now();
    {
        let _guard = project.observation_guard()?;
        verify_build_boundary(
            warm,
            || observation.as_ref().expect("admitted sources").verify(),
            binaries,
        )?;
        verify_identity()?;
        verify_sources(&project, &prepared)?;
        captures.verify_sources()?;
    }
    Ok(
        json!({"passed":cases.iter().all(|case| case["result"]["passed"] == true),
        "verified_cargo_sha256":request.executable_hash,"cases":cases,"captures":capture_receipts,"renderer_capabilities":captures.capabilities()?,"timings_ms":{"registration":registration_ms,"admission":admission_ms,
            "preparation":preparation_ms,"admission_source_recheck":admission_recheck_ms,"application_identity":identity_ms,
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

#[cfg(test)]
fn execute_cases(
    cases: &[FeedbackCase],
    prepared: &[PreparedScenario],
    batch: bool,
) -> Result<Vec<Value>, CliError> {
    let mut observer = capture::Observer::new_disabled();
    execute_cases_observed(cases, prepared, batch, &mut observer)
}

fn execute_cases_observed(
    cases: &[FeedbackCase],
    prepared: &[PreparedScenario],
    batch: bool,
    observer: &mut capture::Observer,
) -> Result<Vec<Value>, CliError> {
    let mut reports = Vec::with_capacity(cases.len());
    let mut evidence_bytes = super::test_suite::EvidenceBytes::default();
    for (case, scenario) in cases.iter().zip(prepared) {
        let started = Instant::now();
        let result = if observer.is_disabled() {
            scenario.execute_selected()
        } else {
            scenario.execute_selected_observed(&mut |boundary, runtime| {
                observer.observe(boundary, runtime)
            })
        };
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
    use std::fs;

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
        for timeout_ms in [0, 99, 120_001] {
            let scenario =
                serde_json::from_value(json!({"path":"main.scene.json","ticks":1,"assertions":[{"path":"/tick","op":"eq","value":1}]}))
                    .unwrap();
            let error = run(
                &project,
                FeedbackRequest {
                    scenario,
                    captures: vec![],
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
