//! Prepare, test and publish immutable scene changes through public operations.
//! Source locks pin admission only; isolated workers execute after they are gone.
mod diff;
mod evaluation;
mod record;
mod types;

use crate::{
    CliError,
    project::Project,
    store::digest,
    transaction::{PreparedChangeOverlay, TransactionRequest},
};
pub use evaluation::EvaluationCase;
use evaluation::EvaluationEvidence;
use record::Records;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf};
pub use types::{ChangeRequest, request_schema};

pub const MAX_REQUEST_BYTES: usize = 8 * 1024 * 1024;
// A publication embeds the transaction's independently bounded 128 KiB receipt.
// Leave room for its candidate/evaluation identities and recording diagnostics.
pub const MAX_REPORT_BYTES: usize = 256 * 1024;
pub const MAX_ARTIFACT_BYTES: u64 = 128 * 1024 * 1024;
pub const MAX_CASES: usize = 8;

pub fn limits() -> Value {
    json!({"request_bytes":MAX_REQUEST_BYTES,"report_bytes":MAX_REPORT_BYTES,
        "artifact_bytes":MAX_ARTIFACT_BYTES,"evidence_bytes":evaluation::MAX_EVIDENCE_BYTES,
        "store_bytes":1024*1024*1024,"store_files":512,
        "cases":MAX_CASES,"ticks_per_case":10000,"ticks_per_side":20000,
        "timeout_ms_per_worker":[100,evaluation::MAX_TIMEOUT_MS],
        "scope":"scene creates/replacements/deletes with complete authored inventory guards; no Rust, recipe, prefab source or asset blob writes",
        "verification":"fixed native scenario tapes and endpoint assertions, optional post-tick invariants; GPU capture is separate evidence",
        "transaction":crate::transaction::limits()})
}

fn error(code: &str, message: impl Into<String>) -> CliError {
    CliError::new(code, message, json!({}))
}

#[derive(Debug, Deserialize, Serialize)]
struct BuildPin {
    build_id: String,
    executable: PathBuf,
    executable_hash: String,
    web_root: Option<PathBuf>,
}

#[derive(Debug, Deserialize, Serialize)]
struct Candidate {
    version: u32,
    project_id: String,
    build: BuildPin,
    request: ChangeRequest,
    overlay: PreparedChangeOverlay,
}

#[derive(Debug, Deserialize, Serialize)]
struct Evaluation {
    version: u32,
    candidate_id: String,
    evidence: EvaluationEvidence,
}

impl Project {
    pub fn change(&self, request: ChangeRequest) -> Result<Value, CliError> {
        request.validate()?;
        let request_digest = engine_core::canonical_hash(&request).map_err(crate::runtime_error)?;
        // Exact immutable receipts are available even after edits make the build
        // stale. Drop the artifact lock before application dispatch into a child.
        if let Some(id) = request.request_id() {
            let receipt =
                Records::open(self.root()).and_then(|records| records.receipt(id, &request_digest));
            match receipt {
                Ok(Some(result)) => return Ok(result),
                Ok(None) => {}
                // A damaged auxiliary receipt cannot conceal a durable source
                // decision. The transaction context below still authenticates
                // this exact publish request before returning its historical result.
                Err(_) if matches!(&request, ChangeRequest::Publish { .. }) => {}
                Err(cause) => return Err(cause),
            }
        }
        if let ChangeRequest::Publish {
            candidate_id,
            evaluation_id,
            request_id,
        } = &request
        {
            // A durable transaction may precede a coordinator crash. Its neutral
            // status path recovers the exact decision without newer validators.
            match self.transaction(TransactionRequest::Status {
                request_id: request_id.clone(),
            }) {
                Ok(receipt) => {
                    if receipt["request_context_digest"] != request_digest {
                        return Err(error(
                            "request_id_conflict",
                            "Request ID already names a different transaction",
                        ));
                    }
                    let result = publication(candidate_id, evaluation_id, receipt);
                    return Ok(match Records::open(self.root()) {
                        Ok(records) => {
                            record_publication(&records, request_id, &request_digest, result)
                        }
                        Err(cause) => publication_recording_failure(result, &cause),
                    });
                }
                Err(cause) if cause.code == "transaction_not_found" => {}
                Err(cause) => return Err(cause),
            }
        }
        if matches!(
            &request,
            ChangeRequest::Prepare { .. } | ChangeRequest::Publish { .. }
        ) && let Some(result) = crate::toolchain::dispatch_read_only(
            self.root(),
            "change",
            crate::wire_value(&request)?,
        ) {
            return result;
        }
        let records = Records::open(self.root())?;
        if let Some(id) = request.request_id()
            && let Some(result) = records.receipt(id, &request_digest)?
        {
            return Ok(result);
        }
        let result = match &request {
            ChangeRequest::Prepare {
                observation,
                validation_catalog,
                read_set,
                writes,
                world_roots,
                ..
            } => {
                let build = pin_build(self, &records)?;
                let overlay = self.prepare_change_overlay(
                    validation_catalog,
                    read_set,
                    writes,
                    world_roots,
                    observation,
                )?;
                verify_build(self, &build)?;
                let candidate = Candidate {
                    version: 1,
                    project_id: project_id(self),
                    build,
                    request: ChangeRequest::from_json(
                        &serde_json::to_vec(&request).map_err(crate::serialization_error)?,
                    )?,
                    overlay,
                };
                let id = records.save("plans", &candidate)?;
                candidate_summary(&id, &candidate)?
            }
            ChangeRequest::Status { candidate_id } => {
                candidate_summary(candidate_id, &load_candidate(self, &records, candidate_id)?)?
            }
            ChangeRequest::Evaluate {
                candidate_id,
                request_id,
            } => {
                let candidate = load_candidate(self, &records, candidate_id)?;
                let ChangeRequest::Prepare { cases, .. } = &candidate.request else {
                    return Err(corrupt());
                };
                // Game plugins are trusted Rust and may have external effects.
                // Fsync admission before running any callback; an interrupted
                // coordinator must not replay those effects on an exact retry.
                let admission = evaluation_admission(candidate_id, request_id);
                records.save_receipt(request_id, &request_digest, &admission)?;
                // No project/content/scene guard survives into these workers.
                let outcome = (|| {
                    let evidence = evaluation::evaluate(
                        &candidate.build.executable,
                        &candidate.build.executable_hash,
                        cases,
                        &candidate.overlay.before,
                        &candidate.overlay.after,
                    )?;
                    let evaluation = Evaluation {
                        version: 1,
                        candidate_id: candidate_id.clone(),
                        evidence,
                    };
                    let evaluation_id = records.save("evaluations", &evaluation)?;
                    let mut result = evaluation.evidence.summary();
                    result["candidate_id"] = json!(candidate_id);
                    result["evaluation_id"] = json!(evaluation_id);
                    result["artifact"] = json!(records.path("evaluations", &evaluation_id));
                    result["status"] = json!("evaluated");
                    result["interrupted"] = json!(false);
                    result["publication_guards"] = json!(
                        "Original inventory, read revisions, catalogs and selected build must still match at publication"
                    );
                    require_report_bound(&result)?;
                    Ok::<_, CliError>(result)
                })();
                let result = outcome.unwrap_or_else(|cause| {
                    json!({
                    "candidate_id":candidate_id,"status":"failed","passed":false,
                    "interrupted":false,"failure":bounded_cause(&cause)})
                });
                match records.finish_evaluation(request_id, &request_digest, &admission, &result) {
                    Ok(()) => result,
                    Err(cause) => {
                        let mut result = admission;
                        result["receipt_recording"] = json!({"status":"failed","cause":bounded_cause(&cause),
                            "message":"Evaluation completion could not be recorded; retry this exact request to inspect its durable outcome. A new request ID is required to rerun workers."});
                        result
                    }
                }
            }
            ChangeRequest::Bundle {
                candidate_id,
                evaluation_id,
            } => {
                let candidate = load_candidate(self, &records, candidate_id)?;
                let evaluation = load_evaluation(&records, candidate_id, evaluation_id)?;
                write_bundle(
                    self,
                    &records,
                    candidate_id,
                    evaluation_id,
                    &candidate,
                    &evaluation,
                )?
            }
            ChangeRequest::Publish {
                candidate_id,
                evaluation_id,
                request_id,
            } => {
                let candidate = load_candidate(self, &records, candidate_id)?;
                let evaluation = load_evaluation(&records, candidate_id, evaluation_id)?;
                if !evaluation.evidence.candidate_passed() {
                    return Err(error(
                        "change_tests_failed",
                        "Every fixed candidate case must pass before publication",
                    ));
                }
                let ChangeRequest::Prepare {
                    observation,
                    validation_catalog,
                    read_set,
                    writes,
                    world_roots,
                    ..
                } = candidate.request
                else {
                    return Err(corrupt());
                };
                // Build selection and authored publication use separate locks.
                // Freeze selection first so a concurrent successful build cannot
                // replace the application during the transaction's validators.
                let _build_guard = crate::toolchain::guard_build_selection(self.root())?;
                verify_build(self, &candidate.build)?;
                // Re-admit with the original guards and encoder. Comparing exact
                // bytes protects against changes in preparation/publication rules.
                let _guard = self.observation_guard()?;
                let admitted = self.prepare_change_overlay(
                    &validation_catalog,
                    &read_set,
                    &writes,
                    &world_roots,
                    &observation,
                )?;
                if admitted.before != candidate.overlay.before
                    || admitted.after != candidate.overlay.after
                {
                    return Err(error(
                        "change_candidate_mismatch",
                        "Publication no longer encodes the tested scene bytes",
                    ));
                }
                verify_build(self, &candidate.build)?;
                let values = writes
                    .iter()
                    .map(|(path, scene)| {
                        Ok((
                            path.clone(),
                            scene.as_ref().map(crate::wire_value).transpose()?,
                        ))
                    })
                    .collect::<Result<BTreeMap<_, _>, CliError>>()?;
                let receipt =
                    self.transaction_current_application(TransactionRequest::ApplyContent {
                        request_id: request_id.clone(),
                        validation_catalog,
                        read_set,
                        writes: values,
                        world_roots,
                        request_context_digest: Some(request_digest.clone()),
                        query_observation: Some(observation),
                    })?;
                publication(candidate_id, evaluation_id, receipt)
            }
        };
        require_report_bound(&result)?;
        if let ChangeRequest::Publish { request_id, .. } = &request {
            return Ok(record_publication(
                &records,
                request_id,
                &request_digest,
                result,
            ));
        }
        if matches!(&request, ChangeRequest::Evaluate { .. }) {
            return Ok(result);
        }
        if let Some(id) = request.request_id() {
            records.save_receipt(id, &request_digest, &result)?;
        }
        Ok(result)
    }
}

fn project_id(project: &Project) -> String {
    digest(project.root().as_os_str().as_encoded_bytes())
}
fn corrupt() -> CliError {
    error("change_corrupt", "Invalid immutable change record")
}

fn pin_build(project: &Project, records: &Records) -> Result<BuildPin, CliError> {
    if crate::toolchain::has_manifest(project.root()) {
        let build = crate::toolchain::observe_current_build(project.root())?;
        let executable = PathBuf::from(build["native"].as_str().ok_or_else(corrupt)?);
        require_current_application(&executable)?;
        let executable_hash = digest(&crate::store::read_bounded(&executable, 512 * 1024 * 1024)?);
        Ok(BuildPin {
            build_id: build["build_id"].as_str().ok_or_else(corrupt)?.into(),
            executable,
            executable_hash,
            web_root: Some(PathBuf::from(build["web"].as_str().ok_or_else(corrupt)?)),
        })
    } else {
        let executable =
            std::env::current_exe().map_err(|e| error("change_executable", e.to_string()))?;
        let (executable, executable_hash) = records.pin_executable(&executable)?;
        Ok(BuildPin {
            build_id: executable_hash.clone(),
            executable,
            executable_hash,
            web_root: None,
        })
    }
}

fn verify_build(project: &Project, pin: &BuildPin) -> Result<(), CliError> {
    if crate::toolchain::has_manifest(project.root()) {
        let build = crate::toolchain::observe_current_build(project.root())?;
        if build["build_id"] != pin.build_id
            || build["native"].as_str().map(PathBuf::from).as_ref() != Some(&pin.executable)
        {
            return Err(error(
                "change_build_conflict",
                "Selected build changed; prepare and evaluate a new candidate",
            ));
        }
        require_current_application(&pin.executable)?;
    } else if pin.web_root.is_some() {
        return Err(error(
            "change_build_conflict",
            "Project manifest was removed after preparation",
        ));
    }
    if digest(&crate::store::read_bounded(
        &pin.executable,
        512 * 1024 * 1024,
    )?) != pin.executable_hash
    {
        return Err(error("change_corrupt", "Pinned native executable changed"));
    }
    Ok(())
}

/// Dispatch can finish just before another build becomes selected. Authoring
/// admission must use the same compiled registry as the executable being pinned,
/// rather than merely observing a fresh selection from an older worker process.
fn require_current_application(executable: &std::path::Path) -> Result<(), CliError> {
    let actual = std::env::current_exe().and_then(std::fs::canonicalize);
    let expected = std::fs::canonicalize(executable);
    if !matches!((actual, expected), (Ok(actual), Ok(expected)) if actual == expected) {
        return Err(error(
            "change_build_conflict",
            "Selected application differs from this authoring worker; retry through the current selected application",
        ));
    }
    Ok(())
}

fn load_candidate(project: &Project, records: &Records, id: &str) -> Result<Candidate, CliError> {
    let candidate: Candidate = records.load("plans", id)?;
    if candidate.version != 1
        || candidate.project_id != project_id(project)
        || !matches!(&candidate.request, ChangeRequest::Prepare { .. })
    {
        return Err(corrupt());
    }
    Ok(candidate)
}

fn load_evaluation(
    records: &Records,
    candidate_id: &str,
    evaluation_id: &str,
) -> Result<Evaluation, CliError> {
    let evaluation: Evaluation = records.load("evaluations", evaluation_id)?;
    if evaluation.version != 1 || evaluation.candidate_id != candidate_id {
        return Err(error(
            "change_evaluation_mismatch",
            "Evaluation belongs to a different candidate",
        ));
    }
    Ok(evaluation)
}

fn candidate_summary(id: &str, candidate: &Candidate) -> Result<Value, CliError> {
    let ChangeRequest::Prepare {
        writes,
        cases,
        observation,
        ..
    } = &candidate.request
    else {
        return Err(corrupt());
    };
    let documents: Vec<_> = writes
        .keys()
        .map(|path| {
            json!({"path":path,
        "before_revision":candidate.overlay.before[path].as_ref().map(|bytes|digest(bytes)),
        "after_revision":candidate.overlay.after[path].as_ref().map(|bytes|digest(bytes))})
        })
        .collect();
    Ok(
        json!({"candidate_id":id,"status":"prepared","build_id":candidate.build.build_id,
        "observation":observation,"documents":documents,"validated_worlds":candidate.overlay.validated_worlds,
        "cases":cases.iter().map(|case|json!({"name":case.name,"path":case.scenario.path,"mode":case.scenario.mode,
            "ticks":case.scenario.ticks,"seed":case.scenario.seed,"endpoint_assertions":case.scenario.assertions.len(),"invariants":case.invariants.len()})).collect::<Vec<_>>(),
        "source_published":false,"capture_status":"not_captured",
        "coverage":"Only the fixed case paths, action tapes, ticks and assertions are tested; inactive world members are admitted but may not be exercised"}),
    )
}

fn publication(candidate_id: &str, evaluation_id: &str, receipt: Value) -> Value {
    json!({"candidate_id":candidate_id,"evaluation_id":evaluation_id,"status":"published","transaction":receipt})
}

fn require_report_bound(result: &Value) -> Result<(), CliError> {
    if serde_json::to_vec(result)
        .map_err(crate::serialization_error)?
        .len()
        > MAX_REPORT_BYTES
    {
        return Err(error(
            "change_limit",
            "Change report exceeds 256 KiB; reduce the number of cases or documents",
        ));
    }
    Ok(())
}

fn bounded_cause(cause: &CliError) -> Value {
    json!({"code":cause.code.chars().take(128).collect::<String>(),
        "message":cause.message.chars().take(1024).collect::<String>()})
}

fn evaluation_admission(candidate_id: &str, request_id: &str) -> Value {
    json!({"candidate_id":candidate_id,"request_id":request_id,"status":"interrupted",
        "passed":false,"interrupted":true,"evaluation_id":null,
        "message":"Evaluation was admitted but has no recorded completion. Exact retries do not rerun game callbacks; use a new request ID for another evaluation."})
}

/// A committed transaction is authoritative even when auxiliary experiment
/// storage is full or corrupt. Never turn that outcome into precommit rejection.
fn record_publication(
    records: &Records,
    request_id: &str,
    request_digest: &str,
    mut result: Value,
) -> Value {
    if let Err(cause) = records.save_receipt(request_id, request_digest, &result) {
        result = publication_recording_failure(result, &cause);
    }
    result
}

fn publication_recording_failure(mut result: Value, cause: &CliError) -> Value {
    result["receipt_recording"] = json!({"status":"failed","cause":bounded_cause(cause),
        "message":"Source publication committed. Its transaction receipt is retained; retry the exact publish request to recover this outcome."});
    result
}

fn write_bundle(
    project: &Project,
    records: &Records,
    candidate_id: &str,
    evaluation_id: &str,
    candidate: &Candidate,
    evaluation: &Evaluation,
) -> Result<Value, CliError> {
    let bundle = json!({"format":"engine-change-bundle","version":1,"candidate_id":candidate_id,
        "evaluation_id":evaluation_id,"project_root":project.root(),"candidate":candidate,"evaluation":evaluation,
        "capture_status":"not_captured"});
    let id = records.save("bundles", &bundle)?;
    Ok(
        json!({"candidate_id":candidate_id,"evaluation_id":evaluation_id,"artifact":records.path("bundles", &id),
        "sha256":id,"capture_status":"not_captured","passed":evaluation.evidence.candidate_passed()}),
    )
}

#[cfg(test)]
#[path = "coordinator_tests.rs"]
mod tests;
