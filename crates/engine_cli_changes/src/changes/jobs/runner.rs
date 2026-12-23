//! The detached coordinator never holds source or record locks during callbacks.
//! Every side has a durable admission and, separately, an immutable result.
use super::*;
use crate::changes::evaluation::{self, RunEvidence};
use crate::debug::process::WorkerControl;

#[derive(Deserialize, Serialize)]
struct SideArtifact {
    candidate_id: String,
    index: usize,
    run: RunEvidence,
}

/// Internal CLI entrypoint. A stale or duplicate process exits before callbacks;
/// only the OS lease owner for the admitted control generation may run work.
pub fn run_job_worker(
    project: &dyn crate::ChangesHost,
    job_id: &str,
    generation: u64,
) -> Result<Value, CliError> {
    let (lease, candidate) = {
        let records = Records::open(project.root())?;
        let mut job = load(project, &records, job_id)?;
        let Some(lease) = storage::try_lease(&records, job_id)? else {
            return Ok(json!({"status":"superseded"}));
        };
        if job.generation != generation || job.state != State::Queued {
            return Ok(json!({"status":"superseded"}));
        }
        let candidate = load_candidate(project, &records, &job.candidate_id)?;
        job.state = State::Running;
        storage::save(&records, &job, false)?;
        (lease, candidate)
    };
    let outcome = execute(project, job_id, generation, &candidate);
    if let Err(cause) = &outcome
        && let Ok(records) = Records::open(project.root())
        && let Ok(mut job) = load(project, &records, job_id)
    {
        if job.generation != generation || job.state == State::Cancelling {
            job.state = State::Cancelled;
            let _ = storage::save(&records, &job, false);
        } else {
            record_failure(&records, &mut job, cause);
        }
    }
    drop(lease);
    outcome
}

fn execute(
    project: &dyn crate::ChangesHost,
    job_id: &str,
    generation: u64,
    candidate: &Candidate,
) -> Result<Value, CliError> {
    let cases = candidate_cases(candidate)?;
    // A prior runner may have died after invoking a trusted callback. Its
    // unknown result is a failure, never an invitation to repeat side effects.
    {
        let records = Records::open(project.root())?;
        let mut job = load(project, &records, job_id)?;
        if job.cases.len() != cases.len()
            || job.cases.iter().zip(&cases).any(|(stored, case)| {
                stored.name != case.name || stored.ticks != case.scenario.ticks
            })
        {
            return Err(storage::corrupt());
        }
        if cancelled(&mut job, generation) {
            storage::save(&records, &job, false)?;
            return Ok(summary(&job, true));
        }
        if let Some(active) = &job.active {
            let index = active.index;
            commit_run(
                &records,
                &mut job,
                index,
                evaluation::interrupted_run(
                    "Admitted worker has no durable result. Its callbacks were not repeated; start a new job to make a new attempt.",
                ),
                true,
            )?;
        }
    }
    for index in 0..cases.len() * 2 {
        {
            let records = Records::open(project.root())?;
            let mut job = load(project, &records, job_id)?;
            if cancelled(&mut job, generation) {
                storage::save(&records, &job, false)?;
                return Ok(summary(&job, true));
            }
            if job.runs[index].is_some() {
                continue;
            }
            job.active = Some(ActiveRun {
                index,
                started_ms: now_ms(),
                process_id: None,
                worker_elapsed_ms: 0,
            });
            storage::save(&records, &job, false)?;
        }
        // A short journal read is the cancellation channel; it does not depend
        // on game cooperation. Progress exposes elapsed time, not invented ticks.
        let mut control = |progress: crate::debug::process::WorkerProgress| {
            let Some(records) = Records::try_open(project.root())? else {
                // A separate authoring operation can hold this lock while
                // validating trusted code. Keep the external worker deadline
                // enforceable even when progress/cancel observation must wait.
                return Ok(WorkerControl::Continue);
            };
            let mut job = load(project, &records, job_id)?;
            if job.generation != generation || job.state != State::Running {
                return Ok(WorkerControl::Cancel);
            }
            let active = job.active.as_mut().ok_or_else(storage::corrupt)?;
            if active.process_id != progress.process_id
                || progress.elapsed_ms.saturating_sub(active.worker_elapsed_ms) >= 1000
            {
                // This PID is diagnostic only. Lifetime ownership is the OS
                // lease plus parent pipe; controls never signal a stored PID.
                active.process_id = progress.process_id;
                active.worker_elapsed_ms = progress.elapsed_ms;
                storage::save(&records, &job, false)?;
            }
            Ok(WorkerControl::Continue)
        };
        let documents = if index % 2 == 0 {
            &candidate.overlay.before
        } else {
            &candidate.overlay.after
        };
        let outcome = evaluation::execute_case_controlled(
            &candidate.build.executable,
            &candidate.build.executable_hash,
            &cases[index / 2],
            documents,
            &mut control,
        );
        let records = Records::open(project.root())?;
        let mut job = load(project, &records, job_id)?;
        // Cancellation linearizes at its journal write. A late result from the
        // old epoch cannot become committed evidence after that control won.
        if cancelled(&mut job, generation) {
            storage::save(&records, &job, false)?;
            return Ok(summary(&job, true));
        }
        match outcome {
            Ok(run) => commit_run(&records, &mut job, index, run, false)?,
            Err(cause) => {
                if cancelled(&mut job, generation) {
                    storage::save(&records, &job, false)?;
                    return Ok(summary(&job, true));
                }
                return Err(cause);
            }
        }
        if cancelled(&mut job, generation) {
            storage::save(&records, &job, false)?;
            return Ok(summary(&job, true));
        }
    }
    finalize(project, job_id, generation, &cases)
}

fn cancelled(job: &mut Job, generation: u64) -> bool {
    if job.generation != generation || job.state == State::Cancelling {
        job.state = State::Cancelled;
        true
    } else {
        false
    }
}

fn commit_run(
    records: &Records,
    job: &mut Job,
    index: usize,
    run: RunEvidence,
    interrupted: bool,
) -> Result<(), CliError> {
    if job.active.as_ref().map(|active| active.index) != Some(index) || job.runs[index].is_some() {
        return Err(storage::corrupt());
    }
    let completed = CompletedRun {
        artifact_id: String::new(),
        passed: run.passed,
        advanced_ticks: run.result.as_ref().map_or(0, |result| result.advanced),
        interrupted,
    };
    let artifact = SideArtifact {
        candidate_id: job.candidate_id.clone(),
        index,
        run,
    };
    let bytes = serde_json::to_vec(&artifact)
        .map_err(crate::serialization_error)?
        .len() as u64;
    if job.retained_bytes.saturating_add(bytes) > evaluation::MAX_EVIDENCE_BYTES as u64 {
        return Err(error(
            "change_evidence_limit",
            "Evaluation side evidence exceeds 96 MiB",
        ));
    }
    let id = records.save("runs", &artifact)?;
    job.runs[index] = Some(CompletedRun {
        artifact_id: id,
        ..completed
    });
    job.retained_bytes += bytes;
    job.active = None;
    storage::save(records, job, false)
}

fn finalize(
    project: &dyn crate::ChangesHost,
    job_id: &str,
    generation: u64,
    cases: &[evaluation::EvaluationCase],
) -> Result<Value, CliError> {
    let mut sides = Vec::new();
    let candidate_id;
    {
        let records = Records::open(project.root())?;
        let job = load(project, &records, job_id)?;
        candidate_id = job.candidate_id.clone();
        // Validate the aggregate before deserializing large retained requests
        // and checkpoints. The mutable journal is not a byte-budget authority.
        let mut total_bytes = 0u64;
        for retained in job.runs.iter() {
            let retained = retained.as_ref().ok_or_else(storage::corrupt)?;
            let path = records.path("runs", &retained.artifact_id);
            if !crate::store::history_file_exists(&path)? {
                return Err(storage::corrupt());
            }
            total_bytes = total_bytes.saturating_add(
                std::fs::metadata(&path)
                    .map_err(|e| CliError::io(&path, e))?
                    .len(),
            );
            if total_bytes > evaluation::MAX_EVIDENCE_BYTES as u64 {
                return Err(error(
                    "change_evidence_limit",
                    "Retained side evidence exceeds 96 MiB",
                ));
            }
        }
        if total_bytes != job.retained_bytes {
            return Err(storage::corrupt());
        }
        for (index, retained) in job.runs.iter().enumerate() {
            let retained = retained.as_ref().ok_or_else(storage::corrupt)?;
            let artifact: SideArtifact = records.load("runs", &retained.artifact_id)?;
            if artifact.candidate_id != candidate_id
                || artifact.index != index
                || artifact.run.passed != retained.passed
                || artifact
                    .run
                    .result
                    .as_ref()
                    .map_or(0, |result| result.advanced)
                    != retained.advanced_ticks
            {
                return Err(storage::corrupt());
            }
            sides.push(artifact.run);
        }
    }
    let mut runs = sides.into_iter();
    let paired = (0..cases.len())
        .map(|_| (runs.next().unwrap(), runs.next().unwrap()))
        .collect();
    let evidence = evaluation::assemble(cases, paired)?;
    let evaluation = Evaluation {
        version: 1,
        candidate_id,
        evidence,
    };
    let records = Records::open(project.root())?;
    let mut job = load(project, &records, job_id)?;
    if cancelled(&mut job, generation) {
        storage::save(&records, &job, false)?;
        return Ok(summary(&job, true));
    }
    let id = records.save("evaluations", &evaluation)?;
    let mut result = evaluation.evidence.summary();
    result["candidate_id"] = json!(job.candidate_id);
    result["evaluation_id"] = json!(id);
    result["artifact"] = json!(records.path("evaluations", &id));
    result["status"] = json!("evaluated");
    result["interrupted"] = json!(job.runs.iter().flatten().any(|run| run.interrupted));
    super::super::require_report_bound(&result)?;
    job.evaluation_id = Some(id);
    job.result = Some(result);
    job.state = State::Completed;
    job.failure = None;
    storage::save(&records, &job, false)?;
    Ok(summary(&job, true))
}
