//! Native development feedback never publishes or selects a native/Wasm bundle.
//! Cargo still owns dependency reuse. Each invocation observes fresh sources and
//! executes the reported artifact under the ordinary scenario/save contract.
mod capture;
mod case_progress;
#[cfg(all(feature = "full-cli", target_os = "macos"))]
mod launch;
pub(crate) mod session;
pub use capture::FeedbackCapture;

use super::{
    identity::{BuildInputs, NativeObservation},
    manifest,
    native_build::verify_build_boundary,
};
use crate::{
    CliError,
    project::Project,
    scenario::{PreparedScenario, ScenarioMode, ScenarioRequest},
    store::file_digest,
};
use engine_core::ValidationPolicy;
use engine_core::validation_policy::MAX_VALIDATION_EVERY;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::{path::PathBuf, time::Instant};

/// Minimum default native feedback worker deadline (30 seconds).
pub const MIN_DEFAULT_TIMEOUT_MS: u64 = 30_000;
/// Base overhead added to per-tick default deadline scaling.
pub const DEFAULT_TIMEOUT_BASE_MS: u64 = 10_000;
/// Per-tick allowance for default dev-build worker deadlines.
pub const DEFAULT_TIMEOUT_MS_PER_TICK: u64 = 50;
/// Native feedback worker deadline ceiling: 30 min of wall clock over the whole worker.
pub(crate) const MAX_TIMEOUT_MS: u64 = 1_800_000;
/// Maximum scenarios in one local `feedback --batch` request.
pub const MAX_BATCH_CASES: usize = 500;
/// Maximum combined input ticks across one local `feedback --batch` request.
pub const MAX_BATCH_TICKS: u64 = 1_000_000;

/// Scale the default feedback deadline with requested ticks (`max(30_000, 10_000 + ticks * 50)`),
/// clamped to `MAX_TIMEOUT_MS`. Explicit `timeout_ms` / `--timeout-ms` overrides still apply.
pub fn default_timeout_for_ticks(ticks: u64) -> u64 {
    DEFAULT_TIMEOUT_BASE_MS
        .saturating_add(ticks.saturating_mul(DEFAULT_TIMEOUT_MS_PER_TICK))
        .clamp(MIN_DEFAULT_TIMEOUT_MS, MAX_TIMEOUT_MS)
}

#[derive(Debug, Clone, Serialize)]
pub struct FeedbackRequest {
    pub scenario: ScenarioRequest,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub captures: Vec<FeedbackCapture>,
    pub timeout_ms: u64,
    /// Validation policy of every scene run (`docs/architecture/validation-policy.md`): `"full"`
    /// (default; omitted when serialized) or `{"periodic": N}`, N in 1..=600. A
    /// non-Full scene run ends with one complete-world check before its result is read.
    #[serde(default, skip_serializing_if = "is_full")]
    pub validation: ValidationPolicy,
}

impl<'de> Deserialize<'de> for FeedbackRequest {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            scenario: ScenarioRequest,
            #[serde(default)]
            captures: Vec<FeedbackCapture>,
            #[serde(default)]
            timeout_ms: Option<u64>,
            #[serde(default)]
            validation: ValidationPolicy,
        }
        let raw = Raw::deserialize(deserializer)?;
        let timeout_ms = raw
            .timeout_ms
            .unwrap_or_else(|| default_timeout_for_ticks(u64::from(raw.scenario.ticks)));
        Ok(Self {
            scenario: raw.scenario,
            captures: raw.captures,
            timeout_ms,
            validation: raw.validation,
        })
    }
}

fn is_full(policy: &ValidationPolicy) -> bool {
    *policy == ValidationPolicy::Full
}

/// One explicit scenario in a batch; IDs are caller-owned result correlation keys.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FeedbackCase {
    pub id: String,
    pub scenario: ScenarioRequest,
}

#[derive(Debug, Clone, Serialize)]
pub struct FeedbackBatchRequest {
    pub cases: Vec<FeedbackCase>,
    /// One deadline for registration, admission, all cases and final validation.
    pub timeout_ms: u64,
    /// Validation policy of every case; see [`FeedbackRequest::validation`].
    #[serde(default, skip_serializing_if = "is_full")]
    pub validation: ValidationPolicy,
    /// Collapse passing cases to `{id, outcome, elapsed_ms, tick, passed}` while retaining full evidence for failing cases.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub compact_passing: bool,
}

impl<'de> Deserialize<'de> for FeedbackBatchRequest {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            cases: Vec<FeedbackCase>,
            #[serde(default)]
            timeout_ms: Option<u64>,
            #[serde(default)]
            validation: ValidationPolicy,
            #[serde(default)]
            compact_passing: bool,
        }
        let raw = Raw::deserialize(deserializer)?;
        let total_ticks: u64 = raw
            .cases
            .iter()
            .map(|case| u64::from(case.scenario.ticks))
            .sum();
        let timeout_ms = raw
            .timeout_ms
            .unwrap_or_else(|| default_timeout_for_ticks(total_ticks));
        Ok(Self {
            cases: raw.cases,
            timeout_ms,
            validation: raw.validation,
            compact_passing: raw.compact_passing,
        })
    }
}

impl FeedbackBatchRequest {
    pub fn validate(&self) -> Result<(), CliError> {
        validate_timeout(self.timeout_ms)?;
        validate_validation(
            self.validation,
            self.cases.iter().map(|case| &case.scenario),
        )?;
        if self.cases.is_empty() || self.cases.len() > MAX_BATCH_CASES {
            return Err(CliError::new(
                "invalid_feedback_batch",
                format!("Provide 1–{MAX_BATCH_CASES} cases"),
                json!({"maximum": MAX_BATCH_CASES, "actual": self.cases.len()}),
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
        if self.total_ticks() > MAX_BATCH_TICKS {
            return Err(CliError::new(
                "invalid_ticks",
                format!("A feedback batch is limited to {MAX_BATCH_TICKS} total input ticks"),
                json!({"maximum": MAX_BATCH_TICKS, "actual": self.total_ticks()}),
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
    if !(100..=MAX_TIMEOUT_MS).contains(&timeout_ms) {
        return Err(CliError::new(
            "invalid_timeout",
            format!("Native feedback timeout must be 100–{MAX_TIMEOUT_MS} milliseconds"),
            json!({}),
        ));
    }
    Ok(())
}

#[cfg(feature = "full-cli")]
fn applied_echo(worker_result: &Value) -> Value {
    worker_result
        .get("validation")
        .cloned()
        .unwrap_or_else(|| json!(ValidationPolicy::Full))
}

/// Periodic validation needs a bound `every`, scene scenarios and no platform pass.
fn validate_validation<'a>(
    policy: ValidationPolicy,
    scenarios: impl IntoIterator<Item = &'a ScenarioRequest>,
) -> Result<(), CliError> {
    policy.check().map_err(|message| {
        CliError::new(
            "feedback_validation",
            message,
            json!({"maximum":MAX_VALIDATION_EVERY}),
        )
    })?;
    if policy == ValidationPolicy::Full {
        return Ok(());
    }
    for scenario in scenarios {
        let reason = if scenario.mode == ScenarioMode::Session {
            "World sessions run full validation only; periodic validation applies to scene scenarios"
        } else if scenario.platform.is_some() {
            "Platform scenarios run full validation only"
        } else {
            continue;
        };
        return Err(CliError::new(
            "feedback_validation",
            reason,
            json!({"path":scenario.path}),
        ));
    }
    Ok(())
}

#[cfg(feature = "full-cli")]
fn validation_schema() -> Value {
    json!({
        "description": "Validation policy of every scene run: full (default) or periodic with a complete-world check before each result. Periodic requires scene scenarios without platform.",
        "default": "full",
        "oneOf": [
            {"const": "full"},
            {"type":"object","additionalProperties":false,"required":["periodic"],
             "properties":{"periodic":{"type":"integer","minimum":1,"maximum":MAX_VALIDATION_EVERY}}},
        ],
    })
}

#[cfg(feature = "full-cli")]
pub fn request_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["scenario"],"properties":{
        "scenario":crate::scenario::request_schema(),
        "captures":capture::schema(),
        "timeout_ms":{"type":"integer","minimum":100,"maximum":MAX_TIMEOUT_MS,"description":"Worker deadline in ms; defaults to max(30000, 10000 + ticks * 50) capped at 1800000"},
        "validation":validation_schema()}})
}

#[cfg(feature = "full-cli")]
pub fn batch_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["cases"],"properties":{
        "cases":{"type":"array","minItems":1,"maxItems":MAX_BATCH_CASES,"items":{
            "type":"object","additionalProperties":false,"required":["id","scenario"],"properties":{
                "id":{"type":"string","minLength":1,"maxLength":128},
                "scenario":crate::scenario::request_schema()}}},
        "timeout_ms":{"type":"integer","minimum":100,"maximum":MAX_TIMEOUT_MS,"description":"Worker deadline in ms; defaults to max(30000, 10000 + total_ticks * 50) capped at 1800000"},
        "validation":validation_schema(),
        "compact_passing":{"type":"boolean","default":false,"description":"Collapse passing batch cases to compact summaries while preserving full evidence for failing cases"}}})
}

#[derive(Deserialize, Serialize)]
struct WorkerRequest {
    project: PathBuf,
    inputs: BuildInputs,
    executable_hash: String,
    /// Cargo's authoritative output when a macOS worker launches through a verified link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cargo_executable: Option<PathBuf>,
    /// A retained worker can overlap independent reads at each guard boundary.
    #[serde(default)]
    published: bool,
    cases: Vec<FeedbackCase>,
    batch: bool,
    #[serde(default)]
    compact_passing: bool,
    captures: Vec<FeedbackCapture>,
    /// Absent from a coordinator without this field; the worker then runs Full.
    #[serde(default)]
    validation: ValidationPolicy,
    /// Advisory progress file updated by the worker so `debug_timeout` reports
    /// completed ticks and stage to distinguish slow dev runs from hangs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    progress_file: Option<PathBuf>,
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
            cases,
            timeout_ms,
            batch,
            compact_passing,
            captures,
            validation,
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

struct WorkerProgressWriter {
    path: Option<PathBuf>,
    case_count: usize,
    last_tick_write: Instant,
}

impl WorkerProgressWriter {
    fn new(path: Option<&std::path::Path>, case_count: usize) -> Self {
        Self {
            path: path.map(std::path::Path::to_path_buf),
            case_count,
            last_tick_write: Instant::now()
                .checked_sub(std::time::Duration::from_secs(1))
                .unwrap_or_else(Instant::now),
        }
    }

    fn write_payload<T: Serialize>(&self, payload: &T) {
        let Some(path) = &self.path else {
            return;
        };
        if let Ok(file) = std::fs::File::create(path) {
            let mut writer = std::io::BufWriter::new(file);
            let _ = serde_json::to_writer(&mut writer, payload);
        }
    }

    fn stage(&self, stage: &str, completed_cases: usize) {
        #[derive(Serialize)]
        struct StagePayload<'a> {
            stage: &'a str,
            case_count: usize,
            completed_cases: usize,
        }
        if self.path.is_none() {
            return;
        }
        self.write_payload(&StagePayload {
            stage,
            case_count: self.case_count,
            completed_cases,
        });
    }

    fn tick(
        &mut self,
        case_index: usize,
        case_id: &str,
        completed_cases: usize,
        completed_ticks: u32,
        requested_ticks: u32,
        force: bool,
    ) {
        #[derive(Serialize)]
        struct TickPayload<'a> {
            stage: &'static str,
            case_index: usize,
            case_id: &'a str,
            case_count: usize,
            completed_cases: usize,
            completed_ticks: u32,
            requested_ticks: u32,
        }
        if self.path.is_none() {
            return;
        }
        if !force
            && completed_ticks < requested_ticks
            && self.last_tick_write.elapsed() < std::time::Duration::from_millis(50)
        {
            return;
        }
        self.last_tick_write = Instant::now();
        self.write_payload(&TickPayload {
            stage: "executing",
            case_index,
            case_id,
            case_count: self.case_count,
            completed_cases,
            completed_ticks,
            requested_ticks,
        });
    }
}

#[cfg(feature = "full-cli")]
fn attach_timeout_progress(
    mut error: CliError,
    progress_file: Option<&std::path::Path>,
) -> CliError {
    if error.code != "debug_timeout" {
        return error;
    }
    let progress = progress_file
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .filter(Value::is_object);
    if let Some(progress) = progress {
        let stage = progress["stage"].as_str().unwrap_or("unknown");
        let suffix = match (
            progress["completed_ticks"].as_u64(),
            progress["requested_ticks"].as_u64(),
        ) {
            (Some(done), Some(total)) => format!(
                " (last progress: stage={stage}, completed {done}/{total} ticks; pass a higher --timeout-ms if the dev build is making steady progress)"
            ),
            _ => format!(" (last progress: stage={stage})"),
        };
        error.message.push_str(&suffix);
        if let Some(details) = error.details.as_object_mut() {
            details.insert("progress".into(), progress);
        }
    }
    error
}

fn execute_request(
    request: &WorkerRequest,
    observation: &mut Option<NativeObservation>,
    registration_ms: f64,
) -> Result<Value, CliError> {
    let mut progress_writer =
        WorkerProgressWriter::new(request.progress_file.as_deref(), request.cases.len());
    progress_writer.stage("admission", 0);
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
    // Direct launches have one executable to hash, including on the first
    // request after a gameplay edit. Its digest is independent of the sources.
    let overlap_build_checks =
        observation.is_some() || cargo_executable.is_none() || request.published;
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
    let sources = {
        let _guard = project.observation_guard()?;
        let sources = verify_build_boundary(
            overlap_build_checks,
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
        sources
    };
    // Identity inspection runs the game factory. Let authors edit while it
    // runs, then admit or recheck the original observations under one guard.
    verify_identity()?;
    progress_writer.stage("preparation", 0);
    let preparation_started = Instant::now();
    let (prepared, applied_validation) = prepare_cases(
        &project,
        request.cases.iter().map(|case| case.scenario.clone()),
        request.validation,
    )?;
    let preparation_ms = preparation_started.elapsed().as_secs_f64() * 1000.;
    let identity = verify_identity();
    let admission_recheck_ms = {
        let _guard = project.observation_guard()?;
        verify_build_boundary(overlap_build_checks, || sources.verify(), binaries)?;
        identity?;
        let recheck_started = Instant::now();
        verify_sources(&project, &prepared)?;
        recheck_started.elapsed().as_secs_f64() * 1000.
    };
    let admission_ms = admission_started.elapsed().as_secs_f64() * 1000.;
    // A fresh Simulation/WorldSession is created per case by PreparedScenario.
    // The worker is shared, not a sandbox for trusted Rust process-global state.
    // Do not re-observe or redispatch between cases: every case consumes the
    // original admission and the complete read set is checked before returning.
    let execution_started = Instant::now();
    let mut captures = capture::Observer::new(&project, &request.captures)?;
    let cases = execute_cases_observed(
        &request.cases,
        &prepared,
        request.batch,
        request.compact_passing,
        &mut captures,
        &mut progress_writer,
    )?;
    let capture_receipts = captures.finish()?;
    let execution_ms = execution_started.elapsed().as_secs_f64() * 1000.;
    progress_writer.stage("source_recheck", cases.len());
    let recheck_started = Instant::now();
    // A transaction may have been interrupted during gameplay. Refuse pending
    // recovery before calling the factory, and check again before reporting.
    drop(project.observation_guard()?);
    let identity = verify_identity();
    {
        let _guard = project.observation_guard()?;
        verify_build_boundary(overlap_build_checks, || sources.verify(), binaries)?;
        identity?;
        verify_sources(&project, &prepared)?;
        captures.verify_sources()?;
    }
    Ok(
        json!({"passed":cases.iter().all(|case| case["result"]["passed"] == true),
        "validation":applied_validation,"verified_cargo_sha256":request.executable_hash,"cases":cases,"captures":capture_receipts,"renderer_capabilities":captures.capabilities()?,"timings_ms":{"registration":registration_ms,"admission":admission_ms,
            "preparation":preparation_ms,"admission_source_recheck":admission_recheck_ms,"application_identity":identity_ms,
            "execution":execution_ms,"source_recheck":recheck_started.elapsed().as_secs_f64()*1000.}}),
    )
}

/// Observe the batch and set the policy on every prepared scenario before any case runs.
/// Returns the policy applied: the worker reports it and the coordinator echoes it.
fn prepare_cases(
    project: &Project,
    scenarios: impl IntoIterator<Item = ScenarioRequest>,
    policy: ValidationPolicy,
) -> Result<(Vec<PreparedScenario>, ValidationPolicy), CliError> {
    let mut prepared = PreparedScenario::observe_batch(project, scenarios)?;
    for scenario in &mut prepared {
        scenario.set_validation(policy);
    }
    Ok((prepared, policy))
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

pub(crate) fn batch_worker_count(case_count: usize) -> usize {
    if case_count <= 1
        || std::env::var_os("ENGINE_CLI_SERIAL_BATCH").is_some_and(|v| !v.is_empty() && v != "0")
    {
        return 1;
    }
    std::thread::available_parallelism()
        .map_or(1, |n| n.get().min(8))
        .min(case_count)
}

fn execute_single_batch_case(
    scenario: &PreparedScenario,
    compact_passing: bool,
) -> Result<Value, CliError> {
    if compact_passing {
        scenario.execute_compact_if_passing()
    } else {
        scenario.execute_selected()
    }
}

#[cfg(all(test, feature = "full-cli"))]
fn execute_cases(
    cases: &[FeedbackCase],
    prepared: &[PreparedScenario],
    batch: bool,
) -> Result<Vec<Value>, CliError> {
    execute_cases_with_options(cases, prepared, batch, false)
}

#[cfg(all(test, feature = "full-cli"))]
fn execute_cases_with_options(
    cases: &[FeedbackCase],
    prepared: &[PreparedScenario],
    batch: bool,
    compact_passing: bool,
) -> Result<Vec<Value>, CliError> {
    let mut observer = capture::Observer::new_disabled();
    let mut progress_writer = WorkerProgressWriter::new(None, cases.len());
    execute_cases_observed(
        cases,
        prepared,
        batch,
        compact_passing,
        &mut observer,
        &mut progress_writer,
    )
}

fn execute_cases_observed(
    cases: &[FeedbackCase],
    prepared: &[PreparedScenario],
    batch: bool,
    compact_passing: bool,
    observer: &mut capture::Observer,
    progress_writer: &mut WorkerProgressWriter,
) -> Result<Vec<Value>, CliError> {
    let workers = if batch && observer.is_disabled() {
        batch_worker_count(cases.len())
    } else {
        1
    };
    execute_cases_observed_with_workers(
        cases,
        prepared,
        batch,
        compact_passing,
        workers,
        observer,
        progress_writer,
    )
}

fn execute_cases_observed_with_workers(
    cases: &[FeedbackCase],
    prepared: &[PreparedScenario],
    batch: bool,
    compact_passing: bool,
    workers: usize,
    observer: &mut capture::Observer,
    progress_writer: &mut WorkerProgressWriter,
) -> Result<Vec<Value>, CliError> {
    // The verifier owns this private, per-batch directory. Progress is advisory:
    // source rechecks and the final batch envelope still decide the result.
    let mut progress = if batch {
        std::env::var_os("ENGINE_VERIFY_CASE_PROGRESS_DIR").map(PathBuf::from)
    } else {
        None
    };
    let mut reports = Vec::with_capacity(cases.len());
    let mut evidence_bytes = super::test_suite::EvidenceBytes::default();
    if workers > 1 {
        use std::sync::{
            Mutex,
            atomic::{AtomicUsize, Ordering},
        };
        let next = AtomicUsize::new(0);
        let completed = AtomicUsize::new(0);
        let has_progress = progress_writer.path.is_some();
        let progress_guard = has_progress.then(|| Mutex::new(&*progress_writer));
        let mut ordered: Vec<Option<(Result<Value, CliError>, f64)>> =
            (0..cases.len()).map(|_| None).collect();
        type CaseOutcome = (usize, Result<Value, CliError>, f64);
        let app_factory = engine_runtime::installed_application();
        let chunks: Result<Vec<Vec<CaseOutcome>>, CliError> = std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(workers);
            for _ in 0..workers {
                let next_ref = &next;
                let completed_ref = &completed;
                let progress_ref = &progress_guard;
                let handle = std::thread::Builder::new()
                    .name("feedback-batch-case".into())
                    .spawn_scoped(scope, move || -> Result<Vec<CaseOutcome>, CliError> {
                        if let Some(factory) = app_factory {
                            engine_runtime::install_application(factory).map_err(|error| {
                                CliError::new("application_install", error, json!({}))
                            })?;
                        }
                        let mut local = Vec::new();
                        loop {
                            let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                            if idx >= cases.len() {
                                break;
                            }
                            let started = Instant::now();
                            let res = execute_single_batch_case(&prepared[idx], compact_passing);
                            let elapsed_ms = started.elapsed().as_secs_f64() * 1000.;
                            let done = completed_ref.fetch_add(1, Ordering::Relaxed) + 1;
                            if let Some(guard) = progress_ref
                                && let Ok(writer) = guard.lock()
                            {
                                writer.stage("executing", done);
                            }
                            local.push((idx, res, elapsed_ms));
                        }
                        Ok(local)
                    })
                    .map_err(|e| {
                        CliError::new(
                            "feedback_worker_spawn",
                            format!("Could not spawn feedback batch worker thread: {e}"),
                            json!({}),
                        )
                    })?;
                handles.push(handle);
            }
            let mut collected = Vec::with_capacity(handles.len());
            for handle in handles {
                let local = handle.join().map_err(|_| {
                    CliError::new(
                        "feedback_worker_panic",
                        "Feedback batch worker thread panicked",
                        json!({}),
                    )
                })??;
                collected.push(local);
            }
            Ok(collected)
        });
        for local in chunks? {
            for (idx, res, elapsed_ms) in local {
                ordered[idx] = Some((res, elapsed_ms));
            }
        }
        for (case, slot) in cases.iter().zip(ordered) {
            let (result, elapsed_ms) = slot.expect("every batch case completed");
            let report = match result {
                Ok(result) => {
                    json!({"id":case.id,"outcome":if result["passed"] == true {"passed"} else {"failed"},
                    "elapsed_ms":elapsed_ms,"result":result})
                }
                Err(error) => {
                    json!({"id":case.id,"outcome":"error","elapsed_ms":elapsed_ms,"error":error})
                }
            };
            if serde_json::to_writer(&mut evidence_bytes, &report).is_err() {
                return Err(CliError::new(
                    "feedback_evidence_limit",
                    "Batch evidence exceeds 96 MiB; select compact scenario responses",
                    json!({"maximum_bytes":96*1024*1024,"completed_cases":reports.len()}),
                ));
            }
            if let Some(directory) = &progress
                && let Err(error) = case_progress::publish(directory, reports.len(), &report)
            {
                eprintln!("Could not publish live scenario progress: {error}");
                progress = None;
            }
            reports.push(report);
        }
        return Ok(reports);
    }
    for (case_index, (case, scenario)) in cases.iter().zip(prepared).enumerate() {
        let completed_cases = reports.len();
        let requested_ticks = case.scenario.ticks;
        progress_writer.tick(
            case_index,
            &case.id,
            completed_cases,
            0,
            requested_ticks,
            true,
        );
        let started = Instant::now();
        // When `compact_passing` is set on a batch without captures, run the
        // zero-DOM compact fast path first so passing cases skip full-snapshot
        // and save DOM materialization. Any failing case falls back to full
        // authored evidence so diagnostics are never truncated.
        let use_compact_fast_path = batch && compact_passing && observer.is_disabled();
        let result = if use_compact_fast_path {
            if progress_writer.path.is_none() {
                scenario.execute_compact_if_passing()
            } else {
                scenario.execute_compact_if_passing_observed(&mut |boundary, _runtime| {
                    progress_writer.tick(
                        case_index,
                        &case.id,
                        completed_cases,
                        boundary,
                        requested_ticks,
                        false,
                    );
                    Ok(())
                })
            }
        } else if observer.is_disabled() && progress_writer.path.is_none() {
            scenario.execute_selected()
        } else {
            scenario.execute_selected_observed(&mut |boundary, runtime| {
                progress_writer.tick(
                    case_index,
                    &case.id,
                    completed_cases,
                    boundary,
                    requested_ticks,
                    false,
                );
                if !observer.is_disabled() {
                    observer.observe(boundary, runtime)?;
                }
                Ok(())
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
        if let Some(directory) = &progress
            && let Err(error) = case_progress::publish(directory, reports.len(), &report)
        {
            eprintln!("Could not publish live scenario progress: {error}");
            progress = None;
        }
        reports.push(report);
    }
    Ok(reports)
}

#[cfg(all(test, feature = "full-cli"))]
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
        let (prepared, applied) =
            prepare_cases(&project, scenarios(), ValidationPolicy::Full).unwrap();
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
}
