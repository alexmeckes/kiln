//! Native development feedback never publishes or selects a native/Wasm bundle.
//! Cargo still owns dependency reuse. Each invocation observes fresh sources and
//! executes the reported artifact under the ordinary scenario/save contract.
pub(crate) mod capture;
mod case_progress;
#[cfg(all(feature = "full-cli", target_os = "macos"))]
mod launch;
mod request;
pub(crate) mod session;
#[cfg(all(test, feature = "full-cli"))]
mod tests;
mod worker;

pub use capture::FeedbackCapture;
#[cfg(feature = "full-cli")]
pub(crate) use request::MAX_TIMEOUT_MS;
use request::WorkerRequest;
pub use request::{
    DEFAULT_TIMEOUT_BASE_MS, DEFAULT_TIMEOUT_MS_PER_TICK, FeedbackBatchRequest, FeedbackCase,
    FeedbackRequest, MAX_BATCH_CASES, MAX_BATCH_TICKS, MIN_DEFAULT_TIMEOUT_MS,
    default_timeout_for_ticks,
};
#[cfg(feature = "full-cli")]
pub use request::{batch_schema, request_schema};
#[cfg(feature = "full-cli")]
use request::{validate_timeout, validate_validation};
#[cfg(feature = "full-cli")]
pub(crate) use worker::batch_worker_count;
pub(crate) use worker::worker;
#[cfg(all(test, feature = "full-cli"))]
use worker::{
    WorkerProgressWriter, execute_cases, execute_cases_observed_with_workers,
    execute_cases_with_options, prepare_cases, verify_sources,
};
#[cfg(feature = "full-cli")]
use worker::{attach_timeout_progress, verify_executable, verify_executables};
use worker::{execute_request, register_worker, validate_worker_request};

#[cfg(feature = "full-cli")]
use super::native_build::verify_build_boundary;
#[cfg(feature = "full-cli")]
use crate::{CliError, project::Project};
#[cfg(feature = "full-cli")]
use engine_core::ValidationPolicy;
#[cfg(feature = "full-cli")]
use serde_json::{Value, json};
#[cfg(all(feature = "full-cli", not(target_os = "macos")))]
use std::path::PathBuf;
#[cfg(feature = "full-cli")]
use std::time::Instant;

#[cfg(feature = "full-cli")]
fn applied_echo(worker_result: &Value) -> Value {
    worker_result
        .get("validation")
        .cloned()
        .unwrap_or_else(|| json!(ValidationPolicy::Full))
}

#[cfg(feature = "full-cli")]
pub fn run(project: &Project, request: FeedbackRequest) -> Result<Value, CliError> {
    validate_validation(request.validation, [&request.scenario])?;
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
        false,
        request.captures,
        request.validation,
    )
}

#[cfg(feature = "full-cli")]
pub fn run_batch(project: &Project, request: FeedbackBatchRequest) -> Result<Value, CliError> {
    request.validate()?;
    run_cases(
        project,
        request.cases,
        request.timeout_ms,
        true,
        request.compact_passing,
        vec![],
        request.validation,
    )
}

#[cfg(feature = "full-cli")]
pub(super) fn require_manifest(project: &Project) -> Result<(), CliError> {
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
                "guide":"docs/guides/scene-capture.md",
                "build_started":false
            }),
        ));
    }
    Ok(())
}

#[cfg(feature = "full-cli")]
fn run_cases(
    project: &Project,
    cases: Vec<FeedbackCase>,
    timeout_ms: u64,
    batch: bool,
    compact_passing: bool,
    captures: Vec<FeedbackCapture>,
    validation: ValidationPolicy,
) -> Result<Value, CliError> {
    require_manifest(project)?;
    if crate::scripted_runtime::is_scripted_project(project.root()) {
        return crate::scripted_runtime::run_feedback(
            project,
            cases,
            batch,
            compact_passing,
            captures,
            validation,
        );
    }
    if let Some(session) = super::operation_session::active_session() {
        return session.run_feedback(
            project,
            session::FeedbackCasesRequest {
                cases,
                timeout_ms,
                batch,
                compact_passing,
                captures,
                validation,
            },
        );
    }
    let started = Instant::now();
    let purpose = if !captures.is_empty() {
        super::native_build::NativeUse::Capture
    } else if cases.iter().any(|case| case.scenario.platform.is_some()) {
        super::native_build::NativeUse::FeedbackPlatform
    } else {
        super::native_build::NativeUse::Feedback
    };
    let build = super::native_build::prepare_with_guard(
        project.root(),
        None,
        super::guard_build_selection(project.root())?,
        purpose,
    )?;
    let mut response = execute_build(
        &build.artifact,
        cases,
        ExecutionOptions {
            batch,
            compact_passing,
            captures,
            timeout_ms,
            validation,
        },
        started,
        None,
    )?;
    if batch && compact_passing {
        response["cases"] = compact_passing_cases(&response["cases"]);
    }
    Ok(response)
}

#[cfg(feature = "full-cli")]
struct ExecutionOptions {
    batch: bool,
    compact_passing: bool,
    captures: Vec<FeedbackCapture>,
    timeout_ms: u64,
    validation: ValidationPolicy,
}

#[cfg(feature = "full-cli")]
fn execute_build(
    build: &super::native_build::NativeArtifact,
    cases: Vec<FeedbackCase>,
    options: ExecutionOptions,
    started: Instant,
    resident: Option<&mut session::Resident>,
) -> Result<Value, CliError> {
    let ExecutionOptions {
        batch,
        compact_passing,
        captures,
        timeout_ms,
        validation,
    } = options;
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
    let executable = match link {
        Some(path) => path,
        None => native,
    };
    // Keep the original pre-launch Cargo-output check when the supervisor checks a link.
    if resident.is_some() {
        verify_executables(native, link, executable_hash)?;
    } else if link.is_some() {
        verify_executable(native, executable_hash)?;
    }
    integrity_ms += launch_started.elapsed().as_secs_f64() * 1000.;
    let progress_temp = tempfile::NamedTempFile::new().ok();
    let progress_file = progress_temp.as_ref().map(|file| file.path().to_path_buf());
    let worker = WorkerRequest {
        project: root.clone(),
        inputs: inputs.clone(),
        executable_hash: executable_hash.clone(),
        cargo_executable: link.map(|_| native.clone()),
        published: build.publication_id.is_some(),
        cases,
        batch,
        compact_passing,
        captures,
        validation,
        progress_file: progress_file.clone(),
    };
    let execution_started = Instant::now();
    let raw_result = if let Some(resident) = resident {
        resident.invoke(executable, &worker, timeout_ms)
    } else {
        // `native_build::prepare_with_guard` (and `verify_executable` on macOS
        // links) just hashed `executable` under the held BuildSelectionGuard;
        // worker admission/recheck and post-exit `verify_executables` still run.
        crate::debug::process::invoke_json_preverified(
            executable,
            executable_hash,
            "feedback-worker",
            &worker,
            timeout_ms,
            MAX_TIMEOUT_MS,
            Some(&mut |_| Ok(crate::debug::process::WorkerControl::Continue)),
        )
    };
    let mut result =
        raw_result.map_err(|error| attach_timeout_progress(error, progress_file.as_deref()))?;
    drop(progress_temp);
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
    let validation_echo = applied_echo(&result);
    let passed = result["passed"].take();
    let failure_summary = if passed != true {
        result["cases"]
            .as_array()
            .map(|cases_array| collect_failure_summary(cases_array))
            .filter(|summary| !summary.is_empty())
    } else {
        None
    };
    let worker_timings = result["timings_ms"].take();
    let mut response = json!({"passed":passed,
        "scope":if batch {"native_feedback_batch"} else {"native_feedback"},"acceptance":false,
        "profile":"dev","source_hash":inputs.source_hash,"identities":inputs.identities,
        "native_sha256":executable_hash,"cargo_output":build.cargo_output,"build_cache_seed":build.build_cache_seed,
        "build_route":if build.publication_id.is_some() {"publication"} else {"cargo"},
        "worker_launch":if build.publication_id.is_some() {"publication"} else if link.is_some() {"verified_link"} else {"cargo_artifact"},
        "timings_ms":{"dependency_resolution":build.resolution_ms,"native_cargo":build.native_ms,
            "coordinator_integrity":integrity_ms,"worker_roundtrip":worker_roundtrip_ms,
            "worker":worker_timings,
            "scenario":execution_started.elapsed().as_secs_f64()*1000.,"total":started.elapsed().as_secs_f64()*1000.}});
    // The policy the worker applied; a worker without EN-32 reports none and ran Full.
    response["validation"] = validation_echo;
    if let Some(id) = &build.publication_id {
        response["build_id"] = json!(id);
    }
    if let Some(summary) = failure_summary {
        response["failure_summary"] = Value::Array(summary);
    }
    if batch {
        response["cases"] = result["cases"].take();
        response["case_count"] = json!(worker.cases.len());
    } else {
        response["scenario"] = result["cases"][0]["result"].take();
        if !worker.captures.is_empty() {
            response["captures"] = result["captures"].take();
            response["renderer_capabilities"] = result["renderer_capabilities"].take();
        }
    }
    Ok(response)
}

#[cfg(feature = "full-cli")]
const MAX_FAILURE_SUMMARY_ROWS: usize = 16;

#[cfg(feature = "full-cli")]
pub(crate) fn collect_failure_summary(cases: &[Value]) -> Vec<Value> {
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
        if let Some(first) = scenario["invariants"]["first_failure"].as_object()
            && rows.len() < MAX_FAILURE_SUMMARY_ROWS
        {
            rows.push(json!({"case_id":case_id,"kind":"invariant","failure":first}));
        }
        // A fault forces every final assertion to fail, even when the values
        // seen at the last good tick agree. Report the fault once.
        if scenario["fault"].is_null()
            && let Some(assertions) = scenario["assertions"].as_array()
        {
            for assertion in assertions {
                if rows.len() >= MAX_FAILURE_SUMMARY_ROWS {
                    break;
                }
                if assertion["passed"] != true {
                    // Compact evidence distinguishes absent, null and omitted-for-size.
                    let mut row = json!({"case_id":case_id, "kind":"assertion"});
                    for key in [
                        "index",
                        "path",
                        "op",
                        "expected",
                        "actual",
                        "actual_exists",
                        "omitted",
                    ] {
                        if let Some(value) = assertion.get(key) {
                            row[key] = value.clone();
                        }
                    }
                    rows.push(row);
                }
            }
        }
        if let Some(save) = scenario
            .get("continuation")
            .or_else(|| scenario.get("save_continuation"))
            && save["passed"] == false
            // The same failed assertion on an identical restored run is already
            // explained above. Keep faults, mismatches and older worker evidence.
            && (save["state_matches"] != true || !save["fault"].is_null()
                || save["ui_observations_match"] == false || save["invariant_states_match"] == false
                || scenario["assertions"]
                    .as_array().is_none_or(|rows| rows.iter().all(|a| a["passed"] == true)))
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

#[cfg(feature = "full-cli")]
pub(crate) fn compact_passing_cases(cases: &Value) -> Value {
    let Some(items) = cases.as_array() else {
        return cases.clone();
    };
    Value::Array(
        items
            .iter()
            .map(|case| {
                if case["outcome"] == "passed" {
                    json!({
                        "id": case["id"],
                        "outcome": "passed",
                        "passed": true,
                        "elapsed_ms": case["elapsed_ms"],
                        "tick": case["result"]["tick"],
                    })
                } else {
                    case.clone()
                }
            })
            .collect(),
    )
}
