//! Executes trusted game code in a disposable child. The parent enforces deadlines.
use super::types::*;
use crate::{
    CliError,
    scenario::{evaluate_assertions, validate_assertions},
    wire_value,
};
use engine_runtime::Simulation;
use serde_json::{Value, json};
use std::io::Read;

pub fn run_stdio() -> Result<Value, CliError> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .take(MAX_SESSION_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| CliError::new("debug_input", e.to_string(), json!({})))?;
    if bytes.len() as u64 > MAX_SESSION_BYTES {
        return Err(super::error("debug_limit", "Worker input exceeds 32 MiB"));
    }
    let request: WorkerRequest =
        serde_json::from_slice(&bytes).map_err(crate::serialization_error)?;
    wire_value(&run(request)?)
}

pub fn run(request: WorkerRequest) -> Result<WorkerResult, CliError> {
    if request.ticks as usize > MAX_TICKS || request.actions.len() > request.ticks as usize {
        return Err(super::error(
            "debug_limit",
            "A debug run permits 10000 ticks and no excess actions",
        ));
    }
    if !request.assertions.is_empty() {
        validate_assertions(&request.assertions)?;
    }
    super::query::validate_paths(&request.watch)?;
    for action in &request.actions {
        action.validate().map_err(crate::runtime_error)?;
    }
    let mut simulation = Simulation::from_json(&request.scene.to_string(), request.seed, false)
        .map_err(crate::runtime_error)?;
    if let Some(checkpoint) = request.checkpoint {
        simulation
            .restore(checkpoint)
            .map_err(crate::runtime_error)?;
    }
    let mut checkpoint = simulation.try_checkpoint().map_err(crate::runtime_error)?;
    let mut snapshot = wire_value(
        &simulation
            .engine()
            .snapshot()
            .map_err(crate::runtime_error)?,
    )?;
    let mut trace = Vec::new();
    let mut hashes = Vec::new();
    let mut failure = None;
    let mut replay = request
        .replay_hashes
        .as_ref()
        .map(|_| json!({"matched":true,"compared_ticks":0,"first_divergence":null}));
    let mut advanced = 0;
    if let Some(expected) = &request.baseline_hash
        && snapshot["state_hash"].as_str() != Some(expected.as_str())
    {
        replay = Some(
            json!({"matched":false,"compared_ticks":0,"first_divergence":{
            "tick":checkpoint.tick,"expected":expected,"actual":snapshot["state_hash"],"phase":"initial_state"}}),
        );
        return Ok(WorkerResult {
            checkpoint,
            snapshot,
            trace,
            hashes,
            advanced,
            failure,
            replay,
        });
    }
    for index in 0..request.ticks as usize {
        let input = request.actions.get(index).cloned().unwrap_or_default();
        let tick = simulation.engine().tick();
        let before = super::query::select_paths(&snapshot, &request.watch);
        let (result, systems) = simulation.engine_mut().step_traced(input.clone());
        if let Err(message) = result {
            let observation = simulation
                .engine()
                .snapshot()
                .ok()
                .and_then(|v| wire_value(&v).ok());
            failure = Some(
                json!({"kind":"runtime_fault","attempted_tick":tick,"message":message,
                "last_good_tick":checkpoint.tick,"systems":systems,
                "observed_fields":observation.as_ref().map(|v|super::query::select_paths(v,&request.watch))}),
            );
            break;
        }
        snapshot = wire_value(
            &simulation
                .engine()
                .snapshot()
                .map_err(crate::runtime_error)?,
        )?;
        checkpoint = simulation.try_checkpoint().map_err(crate::runtime_error)?;
        let hash = snapshot["state_hash"].as_str().unwrap().to_string();
        hashes.push(hash.clone());
        advanced += 1;
        let assertions = evaluate_assertions(&snapshot, &request.assertions, false);
        let after = super::query::select_paths(&snapshot, &request.watch);
        let changed: Vec<_> = before
            .iter()
            .zip(after.iter())
            .filter(|(a, b)| !crate::scenario::semantic_equal(a, b))
            .map(|(a, b)| json!({"before":a,"after":b}))
            .collect();
        let observation = json!({"tick":checkpoint.tick,"input":input,"state_hash":hash,
            "systems":systems,"changes":changed,"assertions":assertions});
        if serde_json::to_vec(&observation)
            .map_err(crate::serialization_error)?
            .len()
            > MAX_REPLY_BYTES
        {
            return Err(super::error(
                "debug_trace_limit",
                "One tick exceeds the 64 KiB trace budget; reduce instrumented events or watched fields",
            ));
        }
        trace.push(observation);
        if trace.len() > MAX_TRACE_TICKS {
            trace.remove(0);
        }
        if let Some(expected) = &request.replay_hashes {
            let matched = expected.get(index) == Some(&hash);
            if !matched {
                let divergence = json!({"tick":checkpoint.tick,"expected":expected.get(index),"actual":hash,"fields":after});
                replay = Some(
                    json!({"matched":false,"compared_ticks":advanced,"first_divergence":divergence}),
                );
                break;
            }
            replay =
                Some(json!({"matched":true,"compared_ticks":advanced,"first_divergence":null}));
        }
        if assertions.iter().any(|a| a["passed"] != true) {
            failure = Some(
                json!({"kind":"assertion_failed","first_failing_tick":checkpoint.tick,"assertions":assertions}),
            );
            break;
        }
    }
    failure = failure.map(bounded_failure);
    Ok(WorkerResult {
        checkpoint,
        snapshot,
        trace,
        hashes,
        advanced,
        failure,
        replay,
    })
}
