//! Executes trusted game code in a disposable child. The parent enforces deadlines.
use super::types::*;
use crate::{
    CliError,
    scenario::{evaluate_assertions, validate_assertions},
    wire_value,
};
use engine_runtime::{Simulation, session::WorldSession};
use serde_json::{Value, json};
use std::io::Read;

pub fn run_stdio() -> Result<Value, CliError> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .take(MAX_SESSION_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| CliError::new("debug_input", e.to_string(), json!({})))?;
    if bytes.len() as u64 > MAX_SESSION_BYTES {
        return Err(super::error("debug_limit", "Worker input exceeds 128 MiB"));
    }
    let request: WorkerRequest =
        serde_json::from_slice(&bytes).map_err(crate::serialization_error)?;
    wire_value(&run(request)?)
}

/// Both variants expose complete authoritative snapshots. Session stepping uses
/// the normal prepared-scene ownership path before a tick becomes durable.
enum Runtime {
    Scene(Box<Simulation>),
    Session(Box<WorldSession>),
}
impl Runtime {
    fn open(request: &WorkerRequest) -> Result<Self, CliError> {
        match request.mode {
            DebugMode::Scene => {
                if request.world.is_some() || request.session_save.is_some() {
                    return Err(super::error(
                        "debug_mode",
                        "Scene mode cannot contain campaign state",
                    ));
                }
                let scene =
                    Simulation::parse_scene(&request.scene.to_string()).map_err(|diagnostics| {
                        super::error("runtime_error", format!("{diagnostics:?}"))
                    })?;
                let simulation = match &request.checkpoint {
                    Some(checkpoint) => Simulation::from_checkpoint(scene, checkpoint.clone()),
                    None => Simulation::new(scene, request.seed),
                }
                .map_err(crate::runtime_error)?;
                Ok(Self::Scene(Box::new(simulation)))
            }
            DebugMode::Session => {
                let bundle = request.world.clone().ok_or_else(|| {
                    super::error("debug_mode", "Session mode requires its pinned WorldBundle")
                })?;
                let world = match &request.session_save {
                    Some(save) => WorldSession::from_save(bundle, save.clone()),
                    None if request.checkpoint.is_none() => WorldSession::new(bundle, request.seed),
                    None => {
                        return Err(super::error(
                            "debug_mode",
                            "Session restore requires a complete SessionSave",
                        ));
                    }
                }
                .map_err(|error| super::error("runtime_error", error.to_string()))?;
                Ok(Self::Session(Box::new(world)))
            }
        }
    }
    fn application_identity(&self) -> Option<String> {
        match self {
            Self::Scene(simulation) => simulation
                .engine()
                .application_identity()
                .map(str::to_owned),
            Self::Session(world) => world
                .active()
                .engine()
                .application_identity()
                .map(str::to_owned),
        }
    }
    fn capture(
        &self,
    ) -> Result<
        (
            engine_core::Checkpoint,
            Option<engine_runtime::session::SessionSave>,
            Value,
        ),
        CliError,
    > {
        match self {
            Self::Scene(simulation) => Ok((
                simulation.try_checkpoint().map_err(crate::runtime_error)?,
                None,
                wire_value(
                    &simulation
                        .engine()
                        .snapshot()
                        .map_err(crate::runtime_error)?,
                )?,
            )),
            Self::Session(world) => {
                let save = world
                    .save_game("debugger")
                    .map_err(|error| super::error("runtime_error", error.to_string()))?;
                Ok((
                    save.checkpoint.clone(),
                    Some(save),
                    wire_value(&world.snapshot().map_err(crate::runtime_error)?)?,
                ))
            }
        }
    }
    fn position(&self) -> Value {
        match self {
            Self::Scene(simulation) => json!({
                "tick":simulation.engine().tick(), "local_tick":simulation.engine().tick(),
                "active_scene":simulation.engine().world().scene_id(), "transition_sequence":null,
            }),
            Self::Session(world) => json!({
                "tick":world.session_tick(), "local_tick":world.active().engine().tick(),
                "active_scene":world.active_scene(), "transition_sequence":world.transition_sequence(),
            }),
        }
    }
    fn step(
        &mut self,
        input: engine_core::InputState,
    ) -> (Result<(), String>, Vec<engine_core::SystemTrace>, Value) {
        match self {
            Self::Scene(simulation) => {
                let (result, trace) = simulation.engine_mut().step_traced(input);
                (result, trace, Value::Null)
            }
            Self::Session(world) => {
                let (result, trace) = world.step_traced(input);
                let prepared = world.status();
                let result = result.and_then(|()| world.activate_pending());
                let transition = if prepared.pending.is_some() || result.is_err() {
                    json!({"prepared":prepared, "after":world.status()})
                } else {
                    Value::Null
                };
                (result.map_err(|error| error.to_string()), trace, transition)
            }
        }
    }
    fn observed(&self) -> Option<Value> {
        match self {
            Self::Scene(simulation) => simulation
                .engine()
                .snapshot()
                .ok()
                .and_then(|v| wire_value(&v).ok()),
            Self::Session(world) => world.snapshot().ok().and_then(|v| wire_value(&v).ok()),
        }
    }
}

pub fn run(mut request: WorkerRequest) -> Result<WorkerResult, CliError> {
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
    let pinned_world = if let Some(source) = request.pin_world.take() {
        if request.mode != DebugMode::Session
            || request.world.is_some()
            || request.checkpoint.is_some()
            || request.session_save.is_some()
            || request.ticks != 0
        {
            return Err(super::error(
                "debug_mode",
                "Source pinning is only valid for a new campaign experiment",
            ));
        }
        let project = crate::project::Project::open(&source.project)?;
        // This read may execute application validators. It stays inside the
        // same worker deadline as startup, never under a coordinator-held lock.
        let resolved = project.observe_world(&source.path)?;
        request.scene = wire_value(&resolved.root.model)?;
        request.world = Some(resolved.bundle.clone());
        Some(PinnedWorld {
            world: resolved.bundle,
            document_revision: resolved.root.document_revision,
            scene_revisions: wire_value(&resolved.observations)?,
        })
    } else {
        None
    };
    let mut runtime = Runtime::open(&request)?;
    let (mut checkpoint, mut session_save, mut snapshot) = runtime.capture()?;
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
            "tick":runtime.position()["tick"],"expected":expected,"actual":snapshot["state_hash"],"phase":"initial_state"}}),
        );
        return Ok(WorkerResult {
            pinned_world,
            application_identity: runtime.application_identity(),
            checkpoint,
            session_save,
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
        let before_position = runtime.position();
        let tick = before_position["tick"].as_u64().expect("runtime tick");
        let before = super::query::select_paths(&snapshot, &request.watch);
        let (result, systems, transition) = runtime.step(input.clone());
        if let Err(message) = result {
            let observation = runtime.observed();
            failure = Some(json!({
                "kind":"runtime_fault", "attempted_tick":tick, "message":message,
                "last_good_tick":snapshot.get("session_tick").unwrap_or(&snapshot["tick"]),
                "before":before_position, "attempted_after":runtime.position(),
                "transition":transition, "systems":systems,
                "observed_fields":observation.as_ref().map(|v|super::query::select_paths(v,&request.watch))
            }));
            break;
        }
        (checkpoint, session_save, snapshot) = runtime.capture()?;
        let position = runtime.position();
        let committed_tick = position["tick"].as_u64().expect("runtime tick");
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
        let observation = json!({"tick":committed_tick,"input":input,"state_hash":hash,
            "before":before_position,"after":position,"transition":transition,"systems":systems,"changes":changed,"assertions":assertions});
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
                let divergence = json!({"tick":committed_tick,"expected":expected.get(index),"actual":hash,"fields":after});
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
                json!({"kind":"assertion_failed","first_failing_tick":committed_tick,"assertions":assertions}),
            );
            break;
        }
    }
    failure = failure.map(bounded_failure);
    Ok(WorkerResult {
        pinned_world,
        application_identity: runtime.application_identity(),
        checkpoint,
        session_save,
        snapshot,
        trace,
        hashes,
        advanced,
        failure,
        replay,
    })
}
