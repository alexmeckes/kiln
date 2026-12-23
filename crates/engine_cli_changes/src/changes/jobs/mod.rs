//! Durable background evaluation. The coordinator lock protects short journal
//! writes; a per-job lease fences runners without blocking status or controls.
pub mod runner;
pub mod storage;
use super::{
    Candidate, ChangeRequest, Evaluation, Records, candidate_cases, error, load_candidate,
};
use crate::{CliError, store::digest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

pub use runner::run_job_worker;
pub const MAX_JOBS: usize = 16;
const MAX_ACTIVE_JOBS: usize = 2;
const MAX_GENERATIONS: u64 = 32;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Queued,
    Running,
    Cancelling,
    Cancelled,
    Completed,
    Failed,
}

#[derive(Deserialize, Serialize)]
pub struct ControlReceipt {
    request_id: String,
    request_digest: String,
    result: Value,
}

#[derive(Deserialize, Serialize)]
pub struct Case {
    pub name: String,
    pub ticks: u32,
}

#[derive(Deserialize, Serialize)]
pub struct ActiveRun {
    pub index: usize,
    pub started_ms: u64,
    pub process_id: Option<u32>,
    pub worker_elapsed_ms: u64,
}

#[derive(Deserialize, Serialize)]
pub struct CompletedRun {
    pub artifact_id: String,
    pub passed: bool,
    pub advanced_ticks: usize,
    pub interrupted: bool,
}

#[derive(Deserialize, Serialize)]
pub struct Job {
    pub version: u32,
    pub job_id: String,
    pub project_id: String,
    pub candidate_id: String,
    pub generation: u64,
    pub state: State,
    pub cases: Vec<Case>,
    pub runs: Vec<Option<CompletedRun>>,
    pub active: Option<ActiveRun>,
    pub retained_bytes: u64,
    pub evaluation_id: Option<String>,
    pub result: Option<Value>,
    pub failure: Option<Value>,
    pub controls: Vec<ControlReceipt>,
}

pub fn is_job_request(request: &ChangeRequest) -> bool {
    matches!(
        request,
        ChangeRequest::JobStart { .. }
            | ChangeRequest::JobStatus { .. }
            | ChangeRequest::JobCancel { .. }
            | ChangeRequest::JobResume { .. }
    )
}

/// Called by the shared receipt lookup, while holding Records. Embedding these
/// receipts closes the crash gap between a job mutation and a separate receipt.
pub fn receipt(
    records: &Records,
    request_id: &str,
    digest: &str,
) -> Result<Option<Value>, CliError> {
    for id in storage::ids(records)? {
        let job = storage::load(records, &id)?;
        if let Some(receipt) = job
            .controls
            .iter()
            .find(|item| item.request_id == request_id)
        {
            if receipt.request_digest != digest {
                return Err(error(
                    "request_id_conflict",
                    "Change request ID already names a different payload",
                ));
            }
            return Ok(Some(receipt.result.clone()));
        }
    }
    Ok(None)
}

pub fn operate(
    project: &dyn crate::ChangesHost,
    request: &ChangeRequest,
) -> Result<Value, CliError> {
    let records = Records::open(project.root())?;
    let request_digest = engine_core::canonical_hash(request).map_err(crate::runtime_error)?;
    if let Some(id) = request.request_id()
        && let Some(result) = records.receipt(id, &request_digest)?
    {
        return Ok(result);
    }
    match request {
        ChangeRequest::JobStart {
            candidate_id,
            request_id,
        } => {
            let candidate = load_candidate(project, &records, candidate_id)?;
            if candidate.version < 3 {
                return Err(error(
                    "change_job_unsupported",
                    "Candidate has no attested parent-watched host. Use engine_cli::main_entry_with_application(game::application) in the native entrypoint, rebuild and prepare again; synchronous evaluate remains available",
                ));
            }
            let cases = candidate_cases(&candidate)?;
            let ids = storage::ids(&records)?;
            if ids.len() >= MAX_JOBS {
                return Err(error(
                    "change_job_limit",
                    "Retain at most 16 jobs per project; archive inactive experiment records explicitly",
                ));
            }
            require_capacity(&records, None)?;
            let job_id =
                digest(format!("{}:{request_digest}", super::project_id(project)).as_bytes());
            let mut job = Job {
                version: 1,
                job_id,
                project_id: super::project_id(project),
                candidate_id: candidate_id.clone(),
                generation: 1,
                state: State::Queued,
                runs: (0..cases.len() * 2).map(|_| None).collect(),
                cases: cases
                    .iter()
                    .map(|case| Case {
                        name: case.name.clone(),
                        ticks: case.scenario.ticks,
                    })
                    .collect(),
                active: None,
                retained_bytes: 0,
                evaluation_id: None,
                result: None,
                failure: None,
                controls: vec![],
            };
            let result = accept(&mut job, request_id, &request_digest);
            storage::create_lease(&records, &job.job_id)?;
            storage::save(&records, &job, true)?;
            launch_or_record_failure(project, &records, &mut job, &candidate);
            Ok(result)
        }
        ChangeRequest::JobStatus { job_id } => {
            let job = load(project, &records, job_id)?;
            let running = storage::try_lease(&records, job_id)?.is_none();
            let result = summary(&job, running);
            super::require_report_bound(&result)?;
            Ok(result)
        }
        ChangeRequest::JobCancel {
            job_id,
            generation,
            request_id,
        }
        | ChangeRequest::JobResume {
            job_id,
            generation,
            request_id,
        } => {
            let mut job = load(project, &records, job_id)?;
            if job.generation != *generation {
                return Err(CliError::new(
                    "change_job_conflict",
                    "Job control generation changed; inspect status before reconsidering this control",
                    json!({"expected_generation":generation,"actual_generation":job.generation}),
                ));
            }
            if job.generation >= MAX_GENERATIONS {
                return Err(error(
                    "change_job_limit",
                    "A job permits at most 32 control generations",
                ));
            }
            let lease = storage::try_lease(&records, job_id)?;
            let running = lease.is_none();
            if matches!(job.state, State::Completed | State::Failed) {
                return Err(error(
                    "change_job_conflict",
                    "Completed and failed jobs cannot be controlled; start a new job for a new attempt",
                ));
            }
            let resuming = matches!(request, ChangeRequest::JobResume { .. });
            if resuming && running {
                return Err(error(
                    "change_job_conflict",
                    "Runner still owns this job; wait for cancellation or completion before resuming",
                ));
            }
            if resuming {
                require_capacity(&records, Some(job_id))?;
            }
            // Holding the available lease fences an old delayed child until the
            // new epoch is durable. A live runner sees cancel at its next poll.
            job.generation += 1;
            job.state = if resuming {
                State::Queued
            } else if running {
                State::Cancelling
            } else {
                State::Cancelled
            };
            job.failure = None;
            let result = accept(&mut job, request_id, &request_digest);
            storage::save(&records, &job, false)?;
            drop(lease);
            if resuming {
                match load_candidate(project, &records, &job.candidate_id) {
                    Ok(candidate) => {
                        launch_or_record_failure(project, &records, &mut job, &candidate)
                    }
                    Err(cause) => record_failure(&records, &mut job, &cause),
                }
            }
            Ok(result)
        }
        _ => unreachable!("Job operation routing"),
    }
}

fn load(project: &dyn crate::ChangesHost, records: &Records, id: &str) -> Result<Job, CliError> {
    let job = storage::load(records, id)?;
    if job.project_id != super::project_id(project) {
        return Err(storage::corrupt());
    }
    Ok(job)
}

pub fn accept(job: &mut Job, request_id: &str, request_digest: &str) -> Value {
    let result = json!({"job_id":job.job_id,"candidate_id":job.candidate_id,
        "generation":job.generation,"status":job.state,
        "status_operation":"job_status","accepted":true});
    job.controls.push(ControlReceipt {
        request_id: request_id.into(),
        request_digest: request_digest.into(),
        result: result.clone(),
    });
    result
}

fn summary(job: &Job, running: bool) -> Value {
    let status = if !running && matches!(job.state, State::Running | State::Cancelling) {
        json!("interrupted")
    } else {
        json!(job.state)
    };
    let active = job.active.as_ref().map(|active|json!({"case_index":active.index/2,
        "case_name":job.cases[active.index/2].name,"side":if active.index%2==0 {"baseline"} else {"candidate"},
        "elapsed_ms":now_ms().saturating_sub(active.started_ms),
        "worker_elapsed_ms":active.worker_elapsed_ms,
        "worker_process_id":active.process_id,
        "tick_progress":"Available only after this worker returns"}));
    json!({"job_id":job.job_id,"candidate_id":job.candidate_id,"generation":job.generation,
        "status":status,"runner_active":running,
        "progress":{"total_runs":job.runs.len(),"completed_runs":job.runs.iter().flatten().count(),
            "completed_ticks":job.runs.iter().flatten().map(|run|run.advanced_ticks).sum::<usize>(),
            "interrupted_runs":job.runs.iter().flatten().filter(|run|run.interrupted).count(),
            "failed_runs":job.runs.iter().flatten().filter(|run|!run.passed).count(),"active":active},
        "evaluation_id":job.evaluation_id,"result":job.result,"failure":job.failure,
        "unclaimed":job.state == State::Queued && !running,
        "recovery":"Resume reuses committed results and runs untouched sides. An admitted run without durable output becomes interrupted failure; only a new job retries uncertain callbacks."})
}

pub fn require_capacity(records: &Records, excluding: Option<&str>) -> Result<(), CliError> {
    let mut active = 0;
    for id in storage::ids(records)? {
        if excluding == Some(id.as_str()) {
            continue;
        }
        let job = storage::load(records, &id)?;
        if job.state == State::Queued || storage::try_lease(records, &id)?.is_none() {
            active += 1;
        }
    }
    if active >= MAX_ACTIVE_JOBS {
        return Err(error(
            "change_job_limit",
            "At most two queued or active jobs may run per project",
        ));
    }
    Ok(())
}

fn launch_or_record_failure(
    project: &dyn crate::ChangesHost,
    records: &Records,
    job: &mut Job,
    candidate: &Candidate,
) {
    let launch = (|| {
        let (hash, _) =
            crate::store::bounded_file_digest(&candidate.build.executable, 512 * 1024 * 1024)?;
        if hash != candidate.build.executable_hash {
            return Err(error("change_corrupt", "Pinned job executable changed"));
        }
        let mut child = Command::new(&candidate.build.executable)
            .arg("change-job-worker")
            .arg("--project")
            .arg(project.root())
            .arg("--job-id")
            .arg(&job.job_id)
            .arg("--generation")
            .arg(job.generation.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| CliError::io(&candidate.build.executable, e))?;
        // CLI exit must not wait for this runner; a long-lived HTTP/MCP process
        // still reaps its child. The job journal is the durable result channel.
        let root = project.root().to_owned();
        let job_id = job.job_id.clone();
        let generation = job.generation;
        std::thread::spawn(move || {
            let outcome = child.wait();
            // Best effort bootstrap diagnostics for persistent clients. If the
            // calling CLI exits first, status still exposes an unclaimed job
            // and explicit resume safely fences any delayed bootstrap process.
            if let Ok(records) = Records::open(&root)
                && let Ok(mut job) = storage::load(&records, &job_id)
                && job.generation == generation
                && job.state == State::Queued
            {
                let cause = error(
                    "change_job_start_failed",
                    format!("Runner exited before claiming its journal: {outcome:?}"),
                );
                record_failure(&records, &mut job, &cause);
            }
        });
        Ok::<_, CliError>(())
    })();
    if let Err(cause) = launch {
        record_failure(records, job, &cause);
    }
}

fn record_failure(records: &Records, job: &mut Job, cause: &CliError) {
    job.state = State::Failed;
    job.failure = Some(super::bounded_cause(cause));
    // On full/damaged storage the durable admission remains recoverable; never
    // pretend the previously accepted control was rejected before commitment.
    let _ = storage::save(records, job, false);
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}
