//! Runs both sides of a prepared change in deadline-supervised game workers.
//!
//! The coordinator supplies immutable authored bytes and a pinned executable.
//! This module never observes the project filesystem or advances the live game.
//! Full requests/results remain evidence; summaries explicitly bound their view.
use crate::CliError;
use crate::changes_diff::{self as diff, DiffLimits, DiffReport};
use engine_cli_sim::{
    debug::{
        process,
        types::{DebugMode, WorkerRequest, WorkerResult},
    },
    scenario::{Assertion, ScenarioMode, ScenarioRequest, evaluate_assertions},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::Path,
    time::Instant,
};

pub type Documents = BTreeMap<String, Option<Vec<u8>>>;
pub type PinDocumentsFn<'a> = &'a (
        dyn Fn(
    &Documents,
    &EvaluationCase,
) -> Result<
    (
        Option<engine_runtime::session::WorldBundle>,
        engine_model::Scene,
    ),
    CliError,
> + Sync
    );
pub const MAX_EVIDENCE_BYTES: usize = 96 * 1024 * 1024;
pub const MAX_TIMEOUT_MS: u64 = 300_000;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EvaluationCase {
    pub name: String,
    pub scenario: ScenarioRequest,
    #[serde(default)]
    pub invariants: Vec<Assertion>,
    #[serde(default = "engine_cli_sim::debug::types::timeout_default")]
    pub timeout_ms: u64,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct EvaluationEvidence {
    pub passed: bool,
    pub cases: Vec<CaseEvidence>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct CaseEvidence {
    pub name: String,
    pub scenario: ScenarioRequest,
    pub invariants: Vec<Assertion>,
    pub baseline: RunEvidence,
    pub candidate: RunEvidence,
    pub comparison: Comparison,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct RunEvidence {
    pub passed: bool,
    pub wall_time_ms: u64,
    pub request: Option<WorkerRequest>,
    pub result: Option<WorkerResult>,
    pub failure: Option<Value>,
    pub endpoint_assertions: Vec<Value>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Comparison {
    pub state: Option<DiffReport>,
    pub retained_trace: Option<DiffReport>,
    pub retained_events: Option<DiffReport>,
    pub coverage: Value,
}

pub fn validate_cases(cases: &[EvaluationCase]) -> Result<(), CliError> {
    if cases.is_empty() || cases.len() > 8 {
        return Err(error(
            "change_case_limit",
            "A change requires 1–8 evaluation cases",
        ));
    }
    let mut names = BTreeSet::new();
    let mut total_ticks = 0usize;
    for case in cases {
        // Declared scenario files enter here without passing through the outer
        // ChangeRequest parser. Apply the same numeric transport contract to
        // every source of cases before retaining or executing them.
        engine_core::canonical_hash(case).map_err(|cause| error("invalid_change", &cause))?;
        if case.name.is_empty()
            || case.name.len() > 128
            || case.name.chars().any(char::is_control)
            || !names.insert(&case.name)
        {
            return Err(error(
                "change_case_name",
                "Case names must be unique, printable strings of 1–128 bytes",
            ));
        }
        crate::scenario::validate_request(&case.scenario)?;
        // The debug worker copies only actions, device_inputs, ticks and seed, so a
        // platform section would be dropped silently with its mock. Fail closed.
        if case.scenario.platform.is_some() {
            return Err(CliError::new(
                "change_platform",
                "Change plans run ordinary scenarios; evaluate the platform scenario's `resolved_request`",
                json!({"case":case.name}),
            ));
        }
        if case.scenario.ticks as usize > engine_cli_sim::debug::types::MAX_TICKS {
            return Err(error(
                "change_tick_limit",
                "Each case permits at most 10000 ticks",
            ));
        }
        total_ticks += case.scenario.ticks as usize;
        if total_ticks > 20_000 {
            return Err(error(
                "change_tick_limit",
                "Cases permit at most 20000 ticks per side",
            ));
        }
        if case.scenario.seed > u32::MAX as u64 {
            return Err(error(
                "invalid_seed",
                "Evaluation seeds must fit in unsigned 32 bits",
            ));
        }
        if !(100..=MAX_TIMEOUT_MS).contains(&case.timeout_ms) {
            return Err(error(
                "invalid_timeout",
                "Each worker deadline must be 100–300000 milliseconds",
            ));
        }
        if !case.invariants.is_empty() {
            crate::scenario::validate_assertions(&case.invariants)?;
        }
    }
    Ok(())
}

pub fn evaluate_with(
    executable: &Path,
    executable_hash: &str,
    cases: &[EvaluationCase],
    baseline: &Documents,
    candidate: &Documents,
    pin_documents: PinDocumentsFn<'_>,
) -> Result<EvaluationEvidence, CliError> {
    validate_cases(cases)?;
    let total_sides = cases.len() * 2;
    let workers = engine_cli_core::batch_worker_count(total_sides);
    if workers <= 1 {
        let runs = cases.iter().map(|case| {
            // Baseline faults are observations, not a veto on testing a repair.
            (
                execute_case(executable, executable_hash, case, baseline, pin_documents),
                execute_case(executable, executable_hash, case, candidate, pin_documents),
            )
        });
        return assemble_runs(cases, runs);
    }
    use std::sync::atomic::{AtomicUsize, Ordering};
    type SideOutcome = (usize, bool, RunEvidence);
    let next = AtomicUsize::new(0);
    let chunks: Result<Vec<Vec<SideOutcome>>, CliError> = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            let next_ref = &next;
            let handle = std::thread::Builder::new()
                .name("change-eval-side".into())
                .spawn_scoped(scope, move || {
                    let mut local = Vec::new();
                    loop {
                        let slot = next_ref.fetch_add(1, Ordering::Relaxed);
                        if slot >= total_sides {
                            break;
                        }
                        let case_idx = slot / 2;
                        let is_candidate = (slot % 2) == 1;
                        let docs = if is_candidate { candidate } else { baseline };
                        let run = execute_case(
                            executable,
                            executable_hash,
                            &cases[case_idx],
                            docs,
                            pin_documents,
                        );
                        local.push((case_idx, is_candidate, run));
                    }
                    local
                })
                .map_err(|e| {
                    error(
                        "change_worker_spawn",
                        &format!("Could not spawn change evaluation worker thread: {e}"),
                    )
                })?;
            handles.push(handle);
        }
        let mut collected = Vec::with_capacity(handles.len());
        for handle in handles {
            let local = handle
                .join()
                .map_err(|_| error("change_worker_panic", "Change evaluation worker panicked"))?;
            collected.push(local);
        }
        Ok(collected)
    });
    let mut pairs: Vec<(Option<RunEvidence>, Option<RunEvidence>)> =
        (0..cases.len()).map(|_| (None, None)).collect();
    for local in chunks? {
        for (case_idx, is_candidate, run) in local {
            if is_candidate {
                pairs[case_idx].1 = Some(run);
            } else {
                pairs[case_idx].0 = Some(run);
            }
        }
    }
    let runs = pairs.into_iter().map(|(b, c)| {
        (
            b.expect("baseline side evaluated"),
            c.expect("candidate side evaluated"),
        )
    });
    assemble_runs(cases, runs)
}

/// Combine completed, durably retained sides without invoking any game code.
/// The coordinator authenticates each side artifact against its immutable
/// candidate, case index and side before supplying it here.
pub fn assemble(
    cases: &[EvaluationCase],
    runs: Vec<(RunEvidence, RunEvidence)>,
) -> Result<EvaluationEvidence, CliError> {
    validate_cases(cases)?;
    if runs.len() != cases.len() {
        return Err(error(
            "change_incomplete_evidence",
            "Every fixed case requires both baseline and candidate evidence",
        ));
    }
    assemble_runs(cases, runs)
}

fn assemble_runs(
    cases: &[EvaluationCase],
    runs: impl IntoIterator<Item = (RunEvidence, RunEvidence)>,
) -> Result<EvaluationEvidence, CliError> {
    let mut evidence = Vec::new();
    let mut budget = EvidenceBudget { bytes: 0 };
    for (case, (baseline, candidate)) in cases.iter().zip(runs) {
        let comparison = compare_runs(&baseline, &candidate)?;
        let retained = CaseEvidence {
            name: case.name.clone(),
            scenario: case.scenario.clone(),
            invariants: case.invariants.clone(),
            baseline,
            candidate,
            comparison,
        };
        // Account without allocating another serialized copy. Stop before an
        // arbitrary number of large checkpoints can accumulate in memory; a
        // partial comparison must never become a publication-eligible record.
        serde_json::to_writer(&mut budget, &retained).map_err(|_| {
            error(
                "change_evidence_limit",
                "Evaluation evidence exceeds 96 MiB; prepare fewer cases or smaller worlds",
            )
        })?;
        evidence.push(retained);
    }
    Ok(EvaluationEvidence {
        passed: evidence.iter().all(|case| case.candidate.passed),
        cases: evidence,
    })
}

/// Execute one admitted side with cancellation and a parent-lifetime fence.
/// Control errors and cancellation are interruptions, not completed game
/// observations. The coordinator must durably resolve that admitted side and
/// must not automatically rerun it after an uncertain outcome.
pub fn execute_case_controlled_with(
    executable: &Path,
    executable_hash: &str,
    case: &EvaluationCase,
    documents: &Documents,
    pin_documents: PinDocumentsFn<'_>,
    control: &mut impl FnMut(process::WorkerProgress) -> Result<process::WorkerControl, CliError>,
) -> Result<RunEvidence, CliError> {
    validate_cases(std::slice::from_ref(case))?;
    let started = Instant::now();
    let request = match worker_request(documents, case, pin_documents) {
        Ok(request) => request,
        Err(error) => return Ok(failed_run(None, error, started)),
    };
    let mut interrupted = false;
    let result = process::invoke_controlled(
        executable,
        executable_hash,
        &request,
        case.timeout_ms,
        MAX_TIMEOUT_MS,
        &mut |progress| {
            let decision = control(progress);
            interrupted = !matches!(decision, Ok(process::WorkerControl::Continue));
            decision
        },
    );
    match result {
        Ok(output) => Ok(finish_run(request, output, case, started)),
        Err(error) if interrupted => Err(error),
        Err(error) => Ok(failed_run(Some(request), error, started)),
    }
}

/// An admitted side with no durable completion is never positive evidence.
/// Recovery can retain this observation and continue only untouched sides.
pub fn interrupted_run(reason: &str) -> RunEvidence {
    RunEvidence {
        passed: false,
        wall_time_ms: 0,
        request: None,
        result: None,
        failure: Some(json!({"kind":"change_interrupted",
            "message":reason.chars().take(512).collect::<String>(),
            "execution_outcome":"unknown","wall_time_observed":false})),
        endpoint_assertions: vec![],
    }
}

struct EvidenceBudget {
    bytes: usize,
}

impl Write for EvidenceBudget {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.bytes = self.bytes.saturating_add(bytes.len());
        if self.bytes > MAX_EVIDENCE_BYTES {
            return Err(std::io::Error::other("change evidence byte limit"));
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn execute_case(
    executable: &Path,
    executable_hash: &str,
    case: &EvaluationCase,
    documents: &Documents,
    pin_documents: PinDocumentsFn<'_>,
) -> RunEvidence {
    let started = Instant::now();
    let request = match worker_request(documents, case, pin_documents) {
        Ok(request) => request,
        Err(error) => return failed_run(None, error, started),
    };
    let result = process::invoke_with_timeout_limit(
        executable,
        executable_hash,
        &request,
        case.timeout_ms,
        MAX_TIMEOUT_MS,
    );
    match result {
        Ok(output) => finish_run(request, output, case, started),
        Err(error) => failed_run(Some(request), error, started),
    }
}

fn worker_request(
    documents: &Documents,
    case: &EvaluationCase,
    pin_documents: PinDocumentsFn<'_>,
) -> Result<WorkerRequest, CliError> {
    let (world, scene) = pin_documents(documents, case)?;
    Ok(WorkerRequest {
        pin_world: None,
        mode: match case.scenario.mode {
            ScenarioMode::Scene => DebugMode::Scene,
            ScenarioMode::Session => DebugMode::Session,
        },
        world,
        session_save: None,
        scene: crate::wire_value(&scene)?,
        seed: case.scenario.seed,
        checkpoint: None,
        actions: case.scenario.actions.clone(),
        device_inputs: case.scenario.device_inputs.clone(),
        ticks: case.scenario.ticks,
        assertions: case.invariants.clone(),
        watch: vec![],
        system_watch: None,
        replay_hashes: None,
        baseline_hash: None,
        explain: None,
    })
}

fn finish_run(
    request: WorkerRequest,
    output: WorkerResult,
    case: &EvaluationCase,
    started: Instant,
) -> RunEvidence {
    let complete = output.advanced == case.scenario.ticks as usize;
    let mut failure = output.failure.clone();
    // A zero-tick case still evaluates its invariant contract against startup.
    // Positive cases check each successfully committed tick inside the worker.
    if failure.is_none() && case.scenario.ticks == 0 {
        let assertions = evaluate_assertions(&output.snapshot, &case.invariants, false);
        if assertions
            .iter()
            .any(|assertion| assertion["passed"] != true)
        {
            failure = Some(
                json!({"kind":"assertion_failed","first_failing_tick":0,"assertions":assertions}),
            );
        }
    }
    if failure.is_none() && !complete {
        failure = Some(
            json!({"kind":"incomplete_run","requested_ticks":case.scenario.ticks,"advanced":output.advanced}),
        );
    }
    let endpoint_assertions = evaluate_assertions(
        &output.snapshot,
        &case.scenario.assertions,
        failure.is_some(),
    );
    let passed = failure.is_none()
        && endpoint_assertions
            .iter()
            .all(|assertion| assertion["passed"] == true);
    if failure.is_none() && !passed {
        failure =
            Some(json!({"kind":"endpoint_assertion_failed","assertions":endpoint_assertions}));
    }
    RunEvidence {
        passed,
        wall_time_ms: elapsed_ms(started),
        request: Some(request),
        result: Some(output),
        failure,
        endpoint_assertions,
    }
}

fn failed_run(request: Option<WorkerRequest>, error: CliError, started: Instant) -> RunEvidence {
    RunEvidence {
        passed: false,
        wall_time_ms: elapsed_ms(started),
        request,
        result: None,
        failure: Some(json!({"kind":error.code,"message":error.message,"details":error.details})),
        endpoint_assertions: vec![],
    }
}

fn elapsed_ms(started: Instant) -> u64 {
    started.elapsed().as_millis().min(u64::MAX as u128) as u64
}

fn error(code: &str, message: &str) -> CliError {
    CliError::new(code, message, json!({}))
}

fn compare_runs(baseline: &RunEvidence, candidate: &RunEvidence) -> Result<Comparison, CliError> {
    let coverage = json!({
        "baseline":trace_coverage(baseline.result.as_ref()),
        "candidate":trace_coverage(candidate.result.as_ref()),
        "state":"Complete final authoritative snapshots are retained when the worker returns; bounded diffs do not infer causal responsibility.",
        "trace":"Only the worker's final 128 committed tick traces are retained. Scheduled system/event attribution is observed; declared access is advisory. Earlier tick state is available only as state hashes, not snapshots.",
        "events":"Compares emitted events from retained system traces only; event drops and omitted tick traces are reported independently.",
        "invariants":"After every committed tick, stopping at the first failure. Zero-tick cases inspect initial startup. Positive cases do not assert the pre-tick startup state.",
        "timing":"One local wall-clock observation per side, including worker startup and evidence transport; not a performance guarantee."
    });
    let (Some(left), Some(right)) = (&baseline.result, &candidate.result) else {
        return Ok(Comparison {
            state: None,
            retained_trace: None,
            retained_events: None,
            coverage,
        });
    };
    let limits = DiffLimits {
        entries: 16,
        value_bytes: 128,
        path_bytes: 256,
        ..DiffLimits::default()
    };
    let state = diff::compare_with_limits(Some(&left.snapshot), Some(&right.snapshot), limits)?;
    // Index by committed global tick: runs that stop at different ticks must not
    // accidentally compare unrelated entries by retained-vector position.
    let left_trace = trace_by_tick(left, false);
    let right_trace = trace_by_tick(right, false);
    let left_events = trace_by_tick(left, true);
    let right_events = trace_by_tick(right, true);
    Ok(Comparison {
        state: Some(state),
        retained_trace: Some(diff::compare_with_limits(
            Some(&left_trace),
            Some(&right_trace),
            limits,
        )?),
        retained_events: Some(diff::compare_with_limits(
            Some(&left_events),
            Some(&right_events),
            limits,
        )?),
        coverage,
    })
}

fn trace_by_tick(result: &WorkerResult, events_only: bool) -> Value {
    let mut ticks = serde_json::Map::new();
    for trace in &result.trace {
        let Some(tick) = trace["tick"].as_u64() else {
            continue;
        };
        let value = if events_only {
            let systems: Vec<_> = trace["systems"].as_array().into_iter().flatten().map(|system| json!({
                "system":system["system"],"events":system["events"],"events_dropped":system["events_dropped"]
            })).collect();
            json!(systems)
        } else {
            trace.clone()
        };
        ticks.insert(tick.to_string(), value);
    }
    Value::Object(ticks)
}

fn trace_coverage(result: Option<&WorkerResult>) -> Value {
    let Some(result) = result else {
        return json!({"available":false});
    };
    let dropped_events: u64 = result
        .trace
        .iter()
        .flat_map(|trace| trace["systems"].as_array().into_iter().flatten())
        .map(|system| system["events_dropped"].as_u64().unwrap_or(0))
        .sum();
    json!({
        "available":true,
        "advanced_ticks":result.advanced,
        "retained_tick_hashes":result.hashes.len(),
        "retained_trace_ticks":result.trace.len(),
        "omitted_trace_ticks":result.advanced.saturating_sub(result.trace.len()),
        "first_retained_tick":result.trace.first().map(|trace|&trace["tick"]),
        "last_retained_tick":result.trace.last().map(|trace|&trace["tick"]),
        "events_dropped_within_retained_ticks":dropped_events,
        "dropped_events_in_omitted_ticks":"unknown"
    })
}

impl EvaluationEvidence {
    pub fn candidate_passed(&self) -> bool {
        self.passed
    }

    pub fn summary(&self) -> Value {
        let mut summary = json!({
            "passed":self.passed,
            "candidate_passed":self.passed,
            "cases":self.cases.iter().map(|case|json!({
                "name":case.name,
                "baseline":case.baseline.summary(),
                "candidate":case.candidate.summary(),
                "comparison": {
                    "state":case.comparison.state.as_ref().map(|report|diff_summary(report,2)),
                    "retained_trace":case.comparison.retained_trace.as_ref().map(|report|diff_summary(report,1)),
                    "retained_events":case.comparison.retained_events.as_ref().map(|report|diff_summary(report,1)),
                    "coverage":case.comparison.coverage
                }
            })).collect::<Vec<_>>()
        });
        if !self.passed {
            let mut failures = Vec::new();
            for case in &self.cases {
                if case.candidate.passed || failures.len() >= 16 {
                    continue;
                }
                let failed_assertions: Vec<_> = case
                    .candidate
                    .endpoint_assertions
                    .iter()
                    .filter(|assertion| assertion["passed"] != true)
                    .take(4)
                    .map(assertion_summary)
                    .collect();
                failures.push(json!({
                    "case": case.name,
                    "failure": case.candidate.failure.as_ref().map(compact_failure),
                    "failed_assertions": failed_assertions,
                }));
            }
            if !failures.is_empty() {
                summary["failure_summary"] = Value::Array(failures);
            }
        }
        summary
    }
}

impl RunEvidence {
    fn summary(&self) -> Value {
        let failed: Vec<_> = self
            .endpoint_assertions
            .iter()
            .filter(|assertion| assertion["passed"] != true)
            .take(4)
            .map(assertion_summary)
            .collect();
        json!({
            "passed":self.passed,
            "wall_time_ms":self.wall_time_ms,
            "advanced":self.result.as_ref().map(|result|result.advanced),
            "state_hash":self.result.as_ref().map(|result|&result.snapshot["state_hash"]),
            "failure":self.failure.as_ref().map(compact_failure),
            "endpoint_assertions":{
                "total":self.endpoint_assertions.len(),
                "failed":self.endpoint_assertions.iter().filter(|assertion|assertion["passed"]!=true).count(),
                "retained_failed":failed
            }
        })
    }
}

fn assertion_summary(assertion: &Value) -> Value {
    json!({
        "path":assertion["path"].as_str().map(|path|path.chars().take(128).collect::<String>()),
        "path_truncated":assertion["path"].as_str().is_some_and(|path|path.chars().count()>128),
        "op":assertion["op"],"passed":false,
        "actual_exists":assertion["actual_exists"],
        "values_in_artifact":true
    })
}

fn diff_summary(report: &DiffReport, maximum_changes: usize) -> Value {
    json!({
        "changes":report.changes.iter().take(maximum_changes).collect::<Vec<_>>(),
        "complete":report.complete && report.changes.len() <= maximum_changes,
        "artifact_diff_complete":report.complete,
        "artifact_retained_changes":report.retained_changes,
        "summary_truncated":report.changes.len() > maximum_changes,
        "visited_nodes":report.visited_nodes,
        "full_diff_in_artifact":true
    })
}

fn compact_failure(failure: &Value) -> Value {
    json!({
        "kind":failure["kind"],
        "message":failure["message"].as_str().map(|message|message.chars().take(512).collect::<String>()),
        "first_failing_tick":failure["first_failing_tick"],
        "attempted_tick":failure["attempted_tick"],
        "details_in_artifact":true
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case() -> EvaluationCase {
        serde_json::from_value(json!({
            "name":"ticks", "scenario":{"path":"main.scene.json","ticks":5,"assertions":[{"path":"/tick","op":"eq","value":5}]},
            "invariants":[{"path":"/tick","op":"lte","value":2}]
        })).unwrap()
    }

    #[test]
    fn a_platform_scenario_is_refused_rather_than_run_without_its_mock() {
        let mut case = case();
        case.scenario = serde_json::from_value(json!({"path":"main.scene.json","ticks":5,
            "assertions":[{"path":"/tick","op":"eq","value":5}],"platform":{"policy":{}}}))
        .unwrap();
        let refusal = validate_cases(&[case]).unwrap_err();
        assert_eq!(refusal.code, "change_platform");
        assert_eq!(refusal.details, json!({"case":"ticks"}));
    }

    fn pin_test_documents(
        documents: &Documents,
        case: &EvaluationCase,
    ) -> Result<
        (
            Option<engine_runtime::session::WorldBundle>,
            engine_model::Scene,
        ),
        CliError,
    > {
        let bytes = documents
            .get(&case.scenario.path)
            .and_then(Option::as_ref)
            .ok_or_else(|| {
                error(
                    "change_scene_absent",
                    "Evaluation scene is absent from the pinned source map",
                )
            })?;
        let scene: engine_model::Scene =
            serde_json::from_slice(bytes).map_err(crate::serialization_error)?;
        Ok((None, scene))
    }

    fn test_worker_request(
        documents: &Documents,
        case: &EvaluationCase,
    ) -> Result<WorkerRequest, CliError> {
        worker_request(documents, case, &pin_test_documents)
    }

    #[test]
    fn explicit_batch_deadlines_do_not_expand_interactive_debugger_deadlines() {
        let mut case = case();
        case.timeout_ms = MAX_TIMEOUT_MS;
        validate_cases(&[case.clone()]).unwrap();
        let request = test_worker_request(&documents(), &case).unwrap();
        let cause = process::invoke(Path::new("/unused"), "unused", &request, 10_001).unwrap_err();
        assert_eq!(cause.code, "invalid_timeout");
        case.timeout_ms += 1;
        assert_eq!(validate_cases(&[case]).unwrap_err().code, "invalid_timeout");
    }

    fn documents() -> Documents {
        BTreeMap::from([("main.scene.json".into(),Some(serde_json::to_vec(&json!({
            "schema_version":1,"id":"10000000-0000-4000-8000-000000000001","label":"Change fixture","entities":{}
        })).unwrap()))])
    }

    #[test]
    fn retains_first_invariant_failure_and_never_passes_an_incomplete_candidate() {
        let case = case();
        let request = test_worker_request(&documents(), &case).unwrap();
        let output =
            engine_cli_sim::debug::worker::run(test_worker_request(&documents(), &case).unwrap())
                .unwrap();
        let run = finish_run(request, output, &case, Instant::now());
        assert!(!run.passed);
        assert_eq!(run.result.as_ref().unwrap().advanced, 3);
        assert_eq!(run.failure.as_ref().unwrap()["first_failing_tick"], 3);
        assert!(
            run.endpoint_assertions
                .iter()
                .all(|assertion| assertion["passed"] == false)
        );
    }

    #[test]
    fn zero_tick_case_checks_startup_and_endpoint_failures_are_distinct() {
        let mut case = case();
        case.scenario.ticks = 0;
        case.invariants = vec![];
        let request = test_worker_request(&documents(), &case).unwrap();
        let output =
            engine_cli_sim::debug::worker::run(test_worker_request(&documents(), &case).unwrap())
                .unwrap();
        let run = finish_run(request, output, &case, Instant::now());
        assert!(!run.passed);
        assert_eq!(run.failure.unwrap()["kind"], "endpoint_assertion_failed");
        case.invariants =
            vec![serde_json::from_value(json!({"path":"/tick","op":"gt","value":0})).unwrap()];
        let request = test_worker_request(&documents(), &case).unwrap();
        let output =
            engine_cli_sim::debug::worker::run(test_worker_request(&documents(), &case).unwrap())
                .unwrap();
        let run = finish_run(request, output, &case, Instant::now());
        assert_eq!(run.failure.unwrap()["first_failing_tick"], 0);
    }

    #[test]
    fn missing_baseline_does_not_stop_candidate_evaluation_and_missing_binary_fails_closed() {
        let case = case();
        let evidence = evaluate_with(
            Path::new("/definitely-missing-change-worker"),
            "unused",
            &[case],
            &BTreeMap::new(),
            &documents(),
            &pin_test_documents,
        )
        .unwrap();
        assert!(!evidence.passed);
        assert!(evidence.cases[0].baseline.request.is_none());
        assert!(evidence.cases[0].candidate.request.is_some());
        assert_eq!(
            evidence.cases[0].candidate.failure.as_ref().unwrap()["kind"],
            "io_error"
        );
    }

    fn completed_run(case: &EvaluationCase) -> RunEvidence {
        let request = test_worker_request(&documents(), case).unwrap();
        let output =
            engine_cli_sim::debug::worker::run(test_worker_request(&documents(), case).unwrap())
                .unwrap();
        finish_run(request, output, case, Instant::now())
    }

    #[test]
    fn assembly_reuses_complete_serialized_side_evidence_without_execution() {
        let mut case = case();
        case.invariants.clear();
        let baseline = completed_run(&case);
        let candidate = completed_run(&case);
        let baseline_bytes = serde_json::to_vec(&baseline).unwrap();
        let candidate_bytes = serde_json::to_vec(&candidate).unwrap();
        let evidence = assemble(
            &[case],
            vec![(
                serde_json::from_slice(&baseline_bytes).unwrap(),
                serde_json::from_slice(&candidate_bytes).unwrap(),
            )],
        )
        .unwrap();
        assert!(evidence.candidate_passed());
        assert_eq!(
            serde_json::to_vec(&evidence.cases[0].baseline).unwrap(),
            baseline_bytes
        );
        assert_eq!(
            serde_json::to_vec(&evidence.cases[0].candidate).unwrap(),
            candidate_bytes
        );
        assert!(
            evidence.cases[0]
                .comparison
                .state
                .as_ref()
                .unwrap()
                .changes
                .is_empty()
        );
    }

    #[test]
    fn assembly_requires_every_side_and_interrupted_candidates_cannot_pass() {
        let mut case = case();
        case.invariants.clear();
        assert_eq!(
            assemble(std::slice::from_ref(&case), vec![])
                .unwrap_err()
                .code,
            "change_incomplete_evidence"
        );
        let repaired = assemble(
            std::slice::from_ref(&case),
            vec![(
                interrupted_run("Baseline admission had no durable completion"),
                completed_run(&case),
            )],
        )
        .unwrap();
        assert!(repaired.candidate_passed());
        let interrupted = assemble(
            std::slice::from_ref(&case),
            vec![(
                completed_run(&case),
                interrupted_run("Candidate admission had no durable completion"),
            )],
        )
        .unwrap();
        assert!(!interrupted.candidate_passed());
        assert!(interrupted.cases[0].candidate.result.is_none());
        assert_eq!(
            interrupted.cases[0].candidate.failure.as_ref().unwrap()["execution_outcome"],
            "unknown"
        );
    }

    #[test]
    fn controlled_side_distinguishes_cancellation_and_coordinator_failure_from_game_failure() {
        let executable = Path::new("/definitely-missing-change-worker");
        let case = case();
        let cancelled = execute_case_controlled_with(
            executable,
            "unused",
            &case,
            &documents(),
            &pin_test_documents,
            &mut |_| Ok(process::WorkerControl::Cancel),
        )
        .unwrap_err();
        assert_eq!(cancelled.code, "debug_cancelled");
        let coordinator = execute_case_controlled_with(
            executable,
            "unused",
            &case,
            &documents(),
            &pin_test_documents,
            &mut |_| {
                Err(error(
                    "fixture_storage_failure",
                    "Progress could not be retained",
                ))
            },
        )
        .unwrap_err();
        assert_eq!(coordinator.code, "fixture_storage_failure");
        let worker = execute_case_controlled_with(
            executable,
            "unused",
            &case,
            &documents(),
            &pin_test_documents,
            &mut |_| Ok(process::WorkerControl::Continue),
        )
        .unwrap();
        assert!(!worker.passed);
        assert_eq!(worker.failure.unwrap()["kind"], "io_error");
    }

    #[test]
    fn trace_comparison_uses_ticks_and_reports_omitted_coverage() {
        let mut case = case();
        case.scenario.ticks = 130;
        case.scenario.assertions[0].value = Some(json!(130));
        case.invariants.clear();
        let request = test_worker_request(&documents(), &case).unwrap();
        let output =
            engine_cli_sim::debug::worker::run(test_worker_request(&documents(), &case).unwrap())
                .unwrap();
        let run = finish_run(request, output, &case, Instant::now());
        assert!(run.passed);
        let coverage = trace_coverage(run.result.as_ref());
        assert_eq!(coverage["omitted_trace_ticks"], 2);
        assert_eq!(coverage["first_retained_tick"], 3);
        let comparison = compare_runs(&run, &run).unwrap();
        assert!(comparison.state.unwrap().changes.is_empty());
        assert!(comparison.retained_trace.unwrap().changes.is_empty());
    }
}
