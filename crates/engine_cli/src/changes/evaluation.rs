//! Backwards-compatible facade over [`engine_cli_inspect::changes_evaluation`].
pub(crate) use engine_cli_inspect::changes_evaluation::{
    Documents, EvaluationEvidence, RunEvidence, assemble, interrupted_run, validate_cases,
};
pub use engine_cli_inspect::changes_evaluation::{
    EvaluationCase, MAX_EVIDENCE_BYTES, MAX_TIMEOUT_MS,
};

use crate::{CliError, debug::process, scenario::ScenarioMode};
use std::path::Path;

fn pin_documents(
    documents: &Documents,
    case: &EvaluationCase,
) -> Result<
    (
        Option<engine_runtime::session::WorldBundle>,
        engine_model::Scene,
    ),
    CliError,
> {
    let world = match case.scenario.mode {
        ScenarioMode::Scene => None,
        ScenarioMode::Session => Some(crate::transaction::pinned_world(
            documents,
            &case.scenario.path,
        )?),
    };
    let scene = crate::transaction::pinned_scene(documents, &case.scenario.path)?;
    Ok((world, scene))
}

pub(crate) fn evaluate(
    executable: &Path,
    executable_hash: &str,
    cases: &[EvaluationCase],
    baseline: &Documents,
    candidate: &Documents,
) -> Result<EvaluationEvidence, CliError> {
    engine_cli_inspect::changes_evaluation::evaluate_with(
        executable,
        executable_hash,
        cases,
        baseline,
        candidate,
        &pin_documents,
    )
}

pub(crate) fn execute_case_controlled(
    executable: &Path,
    executable_hash: &str,
    case: &EvaluationCase,
    documents: &Documents,
    control: &mut impl FnMut(process::WorkerProgress) -> Result<process::WorkerControl, CliError>,
) -> Result<RunEvidence, CliError> {
    engine_cli_inspect::changes_evaluation::execute_case_controlled_with(
        executable,
        executable_hash,
        case,
        documents,
        &pin_documents,
        control,
    )
}
