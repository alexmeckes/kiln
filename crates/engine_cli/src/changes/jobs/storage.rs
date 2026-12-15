//! Small atomic job journals and immutable per-side evidence share the change
//! store budget. A control receipt and its state change are one durable write.
use super::*;
use crate::store::{atomic_write, atomic_write_new, history_file_exists, read_history_file};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};

const MAX_JOB_BYTES: u64 = 256 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    payload: Job,
    sha256: String,
}

pub(super) fn ids(records: &Records) -> Result<Vec<String>, CliError> {
    let directory = records.path("jobs", "").parent().unwrap().to_owned();
    let mut ids = Vec::new();
    for entry in fs::read_dir(&directory).map_err(|e| CliError::io(&directory, e))? {
        let path = entry.map_err(|e| CliError::io(&directory, e))?.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            let id = path
                .file_stem()
                .and_then(|name| name.to_str())
                .ok_or_else(corrupt)?
                .to_owned();
            super::super::types::valid_id(&id).map_err(|_| corrupt())?;
            ids.push(id);
        }
        if ids.len() > MAX_JOBS {
            return Err(corrupt());
        }
    }
    Ok(ids)
}

pub(super) fn load(records: &Records, id: &str) -> Result<Job, CliError> {
    super::super::types::valid_id(id)?;
    let path = records.path("jobs", id);
    if !history_file_exists(&path)? {
        return Err(error(
            "change_job_not_found",
            "Evaluation job was not found",
        ));
    }
    let envelope: Envelope =
        serde_json::from_slice(&read_history_file(&path, MAX_JOB_BYTES)?).map_err(|_| corrupt())?;
    let payload_sha256 = crate::store::json_digest(&envelope.payload)?;
    let job = envelope.payload;
    if payload_sha256 != envelope.sha256
        || job.version != 1
        || job.job_id != id
        || !(1..=MAX_GENERATIONS).contains(&job.generation)
        || job.controls.is_empty()
        || job.controls.len() > MAX_GENERATIONS as usize
        || job.cases.is_empty()
        || job.cases.len() > super::super::MAX_CASES
        || job.runs.len() != job.cases.len() * 2
        || job.active.as_ref().is_some_and(|active| {
            active.index >= job.runs.len() || job.runs[active.index].is_some()
        })
        || job.retained_bytes > super::super::evaluation::MAX_EVIDENCE_BYTES as u64
    {
        return Err(corrupt());
    }
    for id in [&job.candidate_id, &job.project_id]
        .into_iter()
        .chain(job.runs.iter().flatten().map(|run| &run.artifact_id))
    {
        super::super::types::valid_id(id).map_err(|_| corrupt())?;
    }
    let mut request_ids = std::collections::BTreeSet::new();
    for (index, control) in job.controls.iter().enumerate() {
        if crate::store::check_request_id(&control.request_id).is_err()
            || !request_ids.insert(&control.request_id)
            || super::super::types::valid_id(&control.request_digest).is_err()
            || control.result["job_id"] != job.job_id
            || control.result["candidate_id"] != job.candidate_id
            || control.result["generation"] != (index + 1) as u64
            || control.result["accepted"] != true
        {
            return Err(corrupt());
        }
    }
    if job.controls.len() as u64 != job.generation {
        return Err(corrupt());
    }
    for (index, run) in job.runs.iter().enumerate() {
        if let Some(run) = run
            && (run.advanced_ticks > job.cases[index / 2].ticks as usize
                || (run.interrupted && run.passed))
        {
            return Err(corrupt());
        }
    }
    if job.state == State::Completed {
        let evaluation_id = job.evaluation_id.as_deref().ok_or_else(corrupt)?;
        super::super::types::valid_id(evaluation_id).map_err(|_| corrupt())?;
        let result = job.result.as_ref().ok_or_else(corrupt)?;
        let passed = job
            .runs
            .iter()
            .skip(1)
            .step_by(2)
            .all(|run| run.as_ref().is_some_and(|run| run.passed));
        if job.active.is_some()
            || job.runs.iter().any(Option::is_none)
            || result["evaluation_id"] != evaluation_id
            || result["candidate_id"] != job.candidate_id
            || result["passed"] != passed
            || result["status"] != "evaluated"
        {
            return Err(corrupt());
        }
    } else if job.evaluation_id.is_some() || job.result.is_some() {
        return Err(corrupt());
    }
    Ok(job)
}

pub(super) fn save(records: &Records, job: &Job, new: bool) -> Result<(), CliError> {
    let sha256 = crate::store::json_digest(job)?;
    let bytes = serde_json::to_vec(&json!({"payload":job,"sha256":sha256}))
        .map_err(crate::serialization_error)?;
    if bytes.len() as u64 > MAX_JOB_BYTES {
        return Err(error(
            "change_job_limit",
            "Compact job journal exceeds 256 KiB",
        ));
    }
    records.reserve(bytes.len() as u64)?;
    let path = records.path("jobs", &job.job_id);
    if new {
        atomic_write_new(&path, &bytes)
    } else {
        atomic_write(&path, &bytes)
    }
}

/// Always nonblocking: callers may hold the short coordinator lock. Runners
/// keep this separate OS-owned lease across callbacks; process death releases it.
pub(super) fn try_lease(records: &Records, id: &str) -> Result<Option<File>, CliError> {
    let path = records.path("job-locks", id);
    history_file_exists(&path)?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|e| CliError::io(&path, e))?;
    match fs2::FileExt::try_lock_exclusive(&file) {
        Ok(()) => Ok(Some(file)),
        Err(e)
            if e.kind() == std::io::ErrorKind::WouldBlock
                || e.raw_os_error() == fs2::lock_contended_error().raw_os_error() =>
        {
            Ok(None)
        }
        Err(e) => Err(CliError::io(&path, e)),
    }
}

pub(super) fn create_lease(records: &Records, id: &str) -> Result<(), CliError> {
    let path = records.path("job-locks", id);
    if !history_file_exists(&path)? {
        records.reserve(0)?;
        atomic_write_new(&path, b"")?;
    }
    Ok(())
}

pub(super) fn corrupt() -> CliError {
    error("change_job_corrupt", "Evaluation job journal is corrupt")
}
