use super::super::{
    application_identity, artifact_path,
    identity::NativeObservation,
    manifest,
    native_build::{self, verify_build_boundary},
    test_suite,
};
use super::{FeedbackCase, WorkerRequest, capture, case_progress};
use crate::{
    CliError,
    project::Project,
    scenario::{PreparedScenario, ScenarioRequest},
    store::file_digest,
};
use engine_core::ValidationPolicy;
use serde::Serialize;
use serde_json::{Value, json};
use std::{path::PathBuf, time::Instant};

pub(super) fn verify_executables(
    path: &std::path::Path,
    sibling: Option<&PathBuf>,
    expected: &str,
) -> Result<(), CliError> {
    if let Some(sibling) = sibling {
        native_build::independent_reads(
            || verify_executable(path, expected),
            || verify_executable(sibling, expected),
        )?;
        Ok(())
    } else {
        verify_executable(path, expected)
    }
}

pub(super) fn verify_executable(path: &std::path::Path, expected: &str) -> Result<(), CliError> {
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

pub(super) fn validate_worker_request(request: &WorkerRequest) -> Result<(), CliError> {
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

pub(super) fn register_worker(
    factory: Option<engine_runtime::ApplicationFactory>,
) -> Result<(), CliError> {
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

pub(super) struct WorkerProgressWriter {
    path: Option<PathBuf>,
    case_count: usize,
    last_tick_write: Instant,
}

impl WorkerProgressWriter {
    pub(super) fn new(path: Option<&std::path::Path>, case_count: usize) -> Self {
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

    pub(super) fn stage(&self, stage: &str, completed_cases: usize) {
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

    pub(super) fn tick(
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
pub(super) fn attach_timeout_progress(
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

pub(super) fn execute_request(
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
            || artifact_path(project.root(), Some(path.clone()), "native")? != *path)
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
        let result = application_identity::validate(
            &application_identity::inspect()?,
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
pub(super) fn prepare_cases(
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

pub(super) fn verify_sources(
    project: &Project,
    prepared: &[PreparedScenario],
) -> Result<(), CliError> {
    test_suite::verify_sources(project, prepared).map_err(|cause| {
        CliError::new(
            "feedback_source_changed",
            "Scenario sources changed during feedback; rerun against current content",
            json!({"cause":cause}),
        )
    })
}

pub(crate) use engine_cli_core::batch_worker_count;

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
pub(super) fn execute_cases(
    cases: &[FeedbackCase],
    prepared: &[PreparedScenario],
    batch: bool,
) -> Result<Vec<Value>, CliError> {
    execute_cases_with_options(cases, prepared, batch, false)
}

#[cfg(all(test, feature = "full-cli"))]
pub(super) fn execute_cases_with_options(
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

pub(super) fn execute_cases_observed_with_workers(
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
    let mut evidence_bytes = test_suite::EvidenceBytes::default();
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
                        if let Some(factory) = app_factory
                            && !engine_runtime::has_application()
                        {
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
