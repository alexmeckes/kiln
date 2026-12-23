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

pub type PinWorldFn<'a> = &'a dyn Fn(&WorldSource) -> Result<PinnedWorld, CliError>;

fn default_pin_world(_source: &WorldSource) -> Result<PinnedWorld, CliError> {
    Err(super::error(
        "debug_mode",
        "Source pinning requires a project host",
    ))
}

pub fn run_stdio() -> Result<Value, CliError> {
    run_stdio_with_pin_world(&default_pin_world)
}

pub fn run_stdio_with_pin_world(pin_world: PinWorldFn<'_>) -> Result<Value, CliError> {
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
    wire_value(&run_with_pin_world(request, pin_world)?)
}

/// Job workers receive one length-prefixed request while stdin stays open as a
/// supervisor lifetime channel. EOF terminates this isolated process even when
/// trusted game code is stuck in startup, validation or a tick callback.
pub fn run_stdio_with_parent_watch() -> Result<Value, CliError> {
    run_stdio_with_parent_watch_and_application(None)
}

pub fn run_stdio_with_parent_watch_and_application(
    factory: Option<engine_runtime::ApplicationFactory>,
) -> Result<Value, CliError> {
    run_stdio_with_parent_watch_and_pin_world(factory, &default_pin_world)
}

pub fn run_stdio_with_parent_watch_and_pin_world(
    factory: Option<engine_runtime::ApplicationFactory>,
    pin_world: PinWorldFn<'_>,
) -> Result<Value, CliError> {
    let bytes = read_parent_watched_input()?;
    let request: WorkerRequest =
        serde_json::from_slice(&bytes).map_err(crate::serialization_error)?;
    if let Some(factory) = factory {
        engine_runtime::install_application(factory).map_err(crate::runtime_error)?;
    }
    wire_value(&run_with_pin_world(request, pin_world)?)
}

/// Read one framed request and arm process-lifetime supervision before callbacks.
pub fn read_parent_watched_input() -> Result<Vec<u8>, CliError> {
    let mut input = std::io::stdin();
    let bytes = read_parent_watched_frame(&mut input)?;
    std::thread::Builder::new()
        .name("debug-parent-watch".into())
        .spawn(move || {
            // No further bytes are part of this protocol. EOF, a pipe error or
            // unexpected input all revoke the worker's lifetime authority.
            let _ = input.read_exact(&mut [0u8; 1]);
            std::process::exit(74);
        })
        .map_err(|cause| super::error("debug_input", cause.to_string()))?;
    Ok(bytes)
}

pub fn read_parent_watched_frame(input: &mut impl Read) -> Result<Vec<u8>, CliError> {
    let mut header = [0u8; 8];
    input
        .read_exact(&mut header)
        .map_err(|cause| super::error("debug_input", cause.to_string()))?;
    let length = u64::from_le_bytes(header);
    if length > MAX_SESSION_BYTES {
        return Err(super::error("debug_limit", "Worker input exceeds 128 MiB"));
    }
    let mut bytes = Vec::new();
    input
        .take(length)
        .read_to_end(&mut bytes)
        .map_err(|cause| super::error("debug_input", cause.to_string()))?;
    if bytes.len() as u64 != length {
        return Err(super::error(
            "debug_input",
            "Worker request frame was truncated",
        ));
    }
    Ok(bytes)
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
    fn system_watch_catalog(&self) -> SystemWatchCatalog {
        let registrations = match self {
            Self::Scene(simulation) => simulation.engine().system_watch_registrations(),
            Self::Session(world) => world.active().engine().system_watch_registrations(),
        };
        SystemWatchCatalog {
            components: registrations.components,
            resources: registrations.resources,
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
        system_watch: Option<&engine_core::SystemWatchConfig>,
    ) -> (Result<(), String>, Vec<engine_core::SystemTrace>, Value) {
        match self {
            Self::Scene(simulation) => {
                let (result, trace) = match system_watch {
                    Some(config) => simulation.engine_mut().step_watched(input, config),
                    None => simulation.engine_mut().step_traced(input),
                };
                (result, trace, Value::Null)
            }
            Self::Session(world) => {
                let (result, trace) = match system_watch {
                    Some(config) => world.step_watched(input, config),
                    None => world.step_traced(input),
                };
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
    fn state_hash(&self) -> Result<String, CliError> {
        match self {
            Self::Scene(simulation) => simulation
                .engine()
                .state_hash()
                .map_err(crate::runtime_error),
            Self::Session(world) => world.state_hash().map_err(crate::runtime_error),
        }
    }
    fn read_pointer(
        &self,
        session_hash: &mut Option<String>,
        active_hash: &mut Option<String>,
        path: &str,
    ) -> Result<Option<Option<Value>>, String> {
        match self {
            Self::Scene(simulation) => {
                crate::scenario::read_engine_pointer(simulation.engine(), active_hash, path)
            }
            Self::Session(world) => {
                crate::scenario::read_session_pointer(world, session_hash, active_hash, path)
            }
        }
    }
    fn select_targeted_paths(
        &self,
        state_hash: &str,
        paths: &[String],
    ) -> Result<Option<Vec<Value>>, CliError> {
        if paths.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let mut session_hash = match self {
            Self::Scene(_) => None,
            Self::Session(_) => Some(state_hash.to_owned()),
        };
        let mut active_hash = match self {
            Self::Scene(_) => Some(state_hash.to_owned()),
            Self::Session(_) => None,
        };
        let mut rows = Vec::with_capacity(paths.len());
        for path in paths {
            let Some(val) = self
                .read_pointer(&mut session_hash, &mut active_hash, path)
                .map_err(crate::runtime_error)?
            else {
                return Ok(None);
            };
            rows.push(json!({"path": path, "exists": val.is_some(), "value": val}));
        }
        Ok(Some(rows))
    }
    fn evaluate_targeted_assertions(
        &self,
        state_hash: &str,
        assertions: &[crate::scenario::Assertion],
    ) -> Result<Option<Vec<Value>>, CliError> {
        if assertions.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let mut session_hash = match self {
            Self::Scene(_) => None,
            Self::Session(_) => Some(state_hash.to_owned()),
        };
        let mut active_hash = match self {
            Self::Scene(_) => Some(state_hash.to_owned()),
            Self::Session(_) => None,
        };
        crate::scenario::evaluate_live_assertions(assertions, false, |path| {
            self.read_pointer(&mut session_hash, &mut active_hash, path)
        })
        .map_err(crate::runtime_error)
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

fn fit_system_watch_tick(observation: &mut Value) -> Result<(), CliError> {
    // The public tick envelope shares its 64 KiB budget with legacy
    // events, assertions and tick watches. Omit complete trailing system
    // observations explicitly instead of discarding a valid simulation tick.
    while crate::scenario::response::encoded_bytes(observation)? > MAX_REPLY_BYTES {
        let systems = observation["systems"]
            .as_array_mut()
            .expect("system trace array");
        let Some(removed) = systems.pop() else {
            break;
        };
        let dropped = observation["system_watch"]["systems_dropped"]
            .as_u64()
            .unwrap_or(0);
        let nested_dropped = removed["watched"]["systems_dropped"].as_u64().unwrap_or(0);
        observation["system_watch"]["systems_dropped"] = json!(dropped + 1 + nested_dropped);
        let observations = observation["system_watch"]["observations_dropped"]
            .as_u64()
            .unwrap_or(0);
        let removed_changes = removed["watched"]["changes"].as_array().map_or(0, Vec::len) as u64;
        let nested_observations = removed["watched"]["observations_dropped"]
            .as_u64()
            .unwrap_or(0);
        observation["system_watch"]["observations_dropped"] =
            json!(observations + removed_changes + nested_observations);
        observation["system_watch"]["truncated"] = json!(true);
    }
    Ok(())
}

pub fn run(request: WorkerRequest) -> Result<WorkerResult, CliError> {
    run_with_pin_world(request, &default_pin_world)
}

pub fn run_with_pin_world(
    mut request: WorkerRequest,
    pin_world: PinWorldFn<'_>,
) -> Result<WorkerResult, CliError> {
    if let Some(explain_req) = request.explain.clone() {
        let report = crate::why::explain_worker(&request, &explain_req)?;
        let runtime = Runtime::open(&request)?;
        let (checkpoint, session_save, snapshot) = runtime.capture()?;
        return Ok(WorkerResult {
            pinned_world: None,
            system_watch_catalog: Some(runtime.system_watch_catalog()),
            application_identity: runtime.application_identity(),
            checkpoint,
            session_save,
            snapshot,
            trace: Vec::new(),
            hashes: Vec::new(),
            advanced: 0,
            failure: None,
            replay: None,
            explain: Some(report),
        });
    }
    if request.ticks as usize > MAX_TICKS || request.actions.len() > request.ticks as usize {
        return Err(super::error(
            "debug_limit",
            "A debug run permits 10000 ticks and no excess actions",
        ));
    }
    crate::scenario::device::validate_tape(
        request.device_inputs.as_deref(),
        &request.actions,
        request.ticks,
    )?;
    if !request.assertions.is_empty() {
        validate_assertions(&request.assertions)?;
    }
    super::query::validate_paths(&request.watch)?;
    if let Some(config) = &request.system_watch {
        config
            .validate()
            .map_err(|message| super::error("invalid_system_watch", message))?;
    }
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
        let pinned = pin_world(&source)?;
        request.scene = wire_value(&pinned.world.scenes[&pinned.world.root_scene])?;
        request.world = Some(pinned.world.clone());
        Some(pinned)
    } else {
        None
    };
    let mut runtime = Runtime::open(&request)?;
    if let Some(config) = &request.system_watch {
        let valid = match &runtime {
            Runtime::Scene(simulation) => simulation.engine().validate_system_watch(config),
            Runtime::Session(world) => world.validate_system_watch(config),
        };
        valid.map_err(|message| super::error("invalid_system_watch", message))?;
    }
    let is_session = matches!(runtime, Runtime::Session(_));
    let use_fast_path = request.ticks > 0
        && request
            .watch
            .iter()
            .all(|path| crate::scenario::is_targeted_pointer(is_session, path))
        && request.assertions.iter().all(|assertion| {
            crate::scenario::is_targeted_pointer(is_session, &assertion.path)
                && assertion
                    .other
                    .as_deref()
                    .is_none_or(|other| crate::scenario::is_targeted_pointer(is_session, other))
        });

    let mut trace = Vec::new();
    let mut hashes = Vec::new();
    let mut failure = None;
    let mut replay = request
        .replay_hashes
        .as_ref()
        .map(|_| json!({"matched":true,"compared_ticks":0,"first_divergence":null}));
    let mut advanced = 0;

    if use_fast_path {
        let initial_hash = runtime.state_hash()?;
        if let Some(expected) = &request.baseline_hash
            && initial_hash != *expected
        {
            let (checkpoint, session_save, snapshot) = runtime.capture()?;
            replay = Some(
                json!({"matched":false,"compared_ticks":0,"first_divergence":{
                "tick":runtime.position()["tick"],"expected":expected,"actual":snapshot["state_hash"],"phase":"initial_state"}}),
            );
            return Ok(WorkerResult {
                pinned_world,
                system_watch_catalog: Some(runtime.system_watch_catalog()),
                application_identity: runtime.application_identity(),
                checkpoint,
                session_save,
                snapshot,
                trace,
                hashes,
                advanced,
                failure,
                replay,
                explain: None,
            });
        }
        let mut prev_watch = runtime
            .select_targeted_paths(&initial_hash, &request.watch)?
            .expect("validated targeted watch paths");
        let mut last_good_tick = runtime.position()["tick"].clone();
        let mut runtime_faulted = false;
        for index in 0..request.ticks as usize {
            let world = match &runtime {
                Runtime::Scene(simulation) => simulation.engine().world(),
                Runtime::Session(session) => session.active().engine().world(),
            };
            let input = crate::scenario::device::input_at(
                world,
                request.device_inputs.as_deref(),
                &request.actions,
                index,
            )?;
            let before_position = runtime.position();
            let tick = before_position["tick"].as_u64().expect("runtime tick");
            let (result, systems, transition) =
                runtime.step(input.clone(), request.system_watch.as_ref());
            if let Err(message) = result {
                let observation = runtime.observed();
                failure = Some(json!({
                    "kind":"runtime_fault", "attempted_tick":tick, "message":message,
                    "last_good_tick":last_good_tick,
                    "before":before_position, "attempted_after":runtime.position(),
                    "transition":transition, "systems":systems,
                    "observed_fields":observation.as_ref().map(|v|super::query::select_paths(v,&request.watch))
                }));
                runtime_faulted = true;
                break;
            }
            let position = runtime.position();
            let committed_tick = position["tick"].as_u64().expect("runtime tick");
            last_good_tick = position["tick"].clone();
            let hash = runtime.state_hash()?;
            hashes.push(hash.clone());
            advanced += 1;
            let assertions = runtime
                .evaluate_targeted_assertions(&hash, &request.assertions)?
                .expect("validated targeted assertion paths");
            let after = runtime
                .select_targeted_paths(&hash, &request.watch)?
                .expect("validated targeted watch paths");
            let changed: Vec<_> = prev_watch
                .iter()
                .zip(after.iter())
                .filter(|(a, b)| !crate::scenario::semantic_equal(a, b))
                .map(|(a, b)| json!({"before":a,"after":b}))
                .collect();
            let mut observation = json!({"tick":committed_tick,"input":input,"state_hash":hash,
                "before":before_position,"after":position,"transition":transition,"systems":systems,"changes":changed,"assertions":assertions});
            if let Some(config) = &request.system_watch {
                observation["system_watch"] = json!({"config":config,"systems_dropped":0,"observations_dropped":0,"truncated":false});
                fit_system_watch_tick(&mut observation)?;
            }
            if crate::scenario::response::encoded_bytes(&observation)? > MAX_REPLY_BYTES {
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
            prev_watch = after;
            if assertions.iter().any(|a| a["passed"] != true) {
                failure = Some(
                    json!({"kind":"assertion_failed","first_failing_tick":committed_tick,"assertions":assertions}),
                );
                break;
            }
        }
        let (checkpoint, session_save, snapshot) = if runtime_faulted {
            // Deterministically reconstruct the exact last-good state prior to the faulting tick.
            let mut last_good = Runtime::open(&request)?;
            for replay_idx in 0..advanced {
                let world = match &last_good {
                    Runtime::Scene(simulation) => simulation.engine().world(),
                    Runtime::Session(session) => session.active().engine().world(),
                };
                let input = crate::scenario::device::input_at(
                    world,
                    request.device_inputs.as_deref(),
                    &request.actions,
                    replay_idx,
                )?;
                let (step_res, _, _) = last_good.step(input, None);
                step_res.map_err(crate::runtime_error)?;
            }
            last_good.capture()?
        } else {
            runtime.capture()?
        };
        failure = failure.map(bounded_failure);
        return Ok(WorkerResult {
            pinned_world,
            system_watch_catalog: Some(runtime.system_watch_catalog()),
            application_identity: runtime.application_identity(),
            checkpoint,
            session_save,
            snapshot,
            trace,
            hashes,
            advanced,
            failure,
            replay,
            explain: None,
        });
    }

    let (mut checkpoint, mut session_save, mut snapshot) = runtime.capture()?;
    if let Some(expected) = &request.baseline_hash
        && snapshot["state_hash"].as_str() != Some(expected.as_str())
    {
        replay = Some(
            json!({"matched":false,"compared_ticks":0,"first_divergence":{
            "tick":runtime.position()["tick"],"expected":expected,"actual":snapshot["state_hash"],"phase":"initial_state"}}),
        );
        return Ok(WorkerResult {
            pinned_world,
            system_watch_catalog: Some(runtime.system_watch_catalog()),
            application_identity: runtime.application_identity(),
            checkpoint,
            session_save,
            snapshot,
            trace,
            hashes,
            advanced,
            failure,
            replay,
            explain: None,
        });
    }
    for index in 0..request.ticks as usize {
        let world = match &runtime {
            Runtime::Scene(simulation) => simulation.engine().world(),
            Runtime::Session(session) => session.active().engine().world(),
        };
        let input = crate::scenario::device::input_at(
            world,
            request.device_inputs.as_deref(),
            &request.actions,
            index,
        )?;
        let before_position = runtime.position();
        let tick = before_position["tick"].as_u64().expect("runtime tick");
        let before = super::query::select_paths(&snapshot, &request.watch);
        let (result, systems, transition) =
            runtime.step(input.clone(), request.system_watch.as_ref());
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
        let mut observation = json!({"tick":committed_tick,"input":input,"state_hash":hash,
            "before":before_position,"after":position,"transition":transition,"systems":systems,"changes":changed,"assertions":assertions});
        if let Some(config) = &request.system_watch {
            observation["system_watch"] = json!({"config":config,"systems_dropped":0,"observations_dropped":0,"truncated":false});
            fit_system_watch_tick(&mut observation)?;
        }
        if crate::scenario::response::encoded_bytes(&observation)? > MAX_REPLY_BYTES {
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
        system_watch_catalog: Some(runtime.system_watch_catalog()),
        application_identity: runtime.application_identity(),
        checkpoint,
        session_save,
        snapshot,
        trace,
        hashes,
        advanced,
        failure,
        replay,
        explain: None,
    })
}

#[cfg(test)]
mod parent_watch_tests {
    use super::*;
    use std::{
        io::{Cursor, Write},
        process::{Child, Command, Stdio},
        thread,
        time::{Duration, Instant},
    };

    #[test]
    fn framed_input_is_bounded_exact_and_does_not_wait_for_eof() {
        let payload = b"{\"seed\":1}";
        let mut bytes = (payload.len() as u64).to_le_bytes().to_vec();
        bytes.extend(payload);
        bytes.push(99);
        let mut input = Cursor::new(bytes);
        assert_eq!(read_parent_watched_frame(&mut input).unwrap(), payload);
        assert_eq!(input.position(), 8 + payload.len() as u64);
        assert_eq!(
            read_parent_watched_frame(&mut Cursor::new((MAX_SESSION_BYTES + 1).to_le_bytes()))
                .unwrap_err()
                .code,
            "debug_limit"
        );
        for truncated in [vec![0; 7], 1u64.to_le_bytes().to_vec()] {
            assert_eq!(
                read_parent_watched_frame(&mut Cursor::new(truncated))
                    .unwrap_err()
                    .code,
                "debug_input"
            );
        }
    }

    struct TestChild(Child);

    impl Drop for TestChild {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn parent_pipe_closure_terminates_a_worker_inside_factory_or_startup() {
        for phase in ["factory", "startup"] {
            assert_parent_pipe_closure(phase);
        }
    }

    fn request_bytes() -> Vec<u8> {
        serde_json::to_vec(&json!({
            "scene":{"schema_version":1,"id":"10000000-0000-4000-8000-000000000001","label":"Parent fence","entities":{}},
            "seed":1,"checkpoint":null,"actions":[],"ticks":0,"assertions":[],"watch":[],
            "replay_hashes":null,"baseline_hash":null
        })).unwrap()
    }

    fn assert_parent_pipe_closure(phase: &str) {
        let root = tempfile::tempdir().unwrap();
        let marker = root.path().join("callback-entered");
        let mut child = TestChild(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "debug::worker::parent_watch_tests::hanging_worker_fixture",
                    "--ignored",
                    "--nocapture",
                ])
                .env("ENGINE_PARENT_WATCH_TEST_MARKER", &marker)
                .env("ENGINE_PARENT_WATCH_TEST_PHASE", phase)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::inherit())
                .spawn()
                .unwrap(),
        );
        let request = request_bytes();
        let mut input = child.0.stdin.take().unwrap();
        input
            .write_all(&(request.len() as u64).to_le_bytes())
            .unwrap();
        input.write_all(&request).unwrap();
        let started = Instant::now();
        while !marker.exists() {
            assert!(
                child.0.try_wait().unwrap().is_none(),
                "Worker exited before entering {phase}"
            );
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "Worker never entered {phase}"
            );
            thread::sleep(Duration::from_millis(5));
        }
        // Closing the only writer has the same pipe semantics as supervisor
        // process death. No PID is sent to a different process for termination.
        drop(input);
        let closed = Instant::now();
        loop {
            if let Some(status) = child.0.try_wait().unwrap() {
                assert_eq!(status.code(), Some(74));
                break;
            }
            assert!(
                closed.elapsed() < Duration::from_secs(2),
                "Orphan worker survived stdin closure"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[cfg(unix)]
    #[test]
    fn supervisor_deadline_terminates_a_worker_stuck_in_factory_registration() {
        use std::os::unix::fs::PermissionsExt;
        fn shell_quote(path: &std::path::Path) -> String {
            format!("'{}'", path.to_str().unwrap().replace('\'', "'\\''"))
        }
        let root = tempfile::tempdir().unwrap();
        let marker = root.path().join("factory-entered");
        let executable = root.path().join("factory-worker");
        let script = format!(
            "#!/bin/sh\nexport ENGINE_PARENT_WATCH_TEST_MARKER={}\nexport ENGINE_PARENT_WATCH_TEST_PHASE=factory\nexec {} --exact debug::worker::parent_watch_tests::hanging_worker_fixture --ignored --nocapture\n",
            shell_quote(&marker),
            shell_quote(&std::env::current_exe().unwrap())
        );
        std::fs::write(&executable, &script).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let started = Instant::now();
        let cause = super::super::process::invoke_controlled(
            &executable,
            &crate::store::digest(script.as_bytes()),
            &serde_json::from_slice(&request_bytes()).unwrap(),
            2000,
            2000,
            &mut |_| Ok(super::super::process::WorkerControl::Continue),
        )
        .unwrap_err();
        assert_eq!(cause.code, "debug_timeout");
        assert!(
            marker.exists(),
            "The deadline must cover actual factory execution"
        );
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[test]
    #[ignore = "Subprocess fixture; the parent-watch test supplies its lifetime pipe"]
    fn hanging_worker_fixture() {
        if std::env::var_os("ENGINE_PARENT_WATCH_TEST_MARKER").is_none() {
            return;
        }
        fn application() -> Result<engine_core::EngineBuilder, String> {
            if std::env::var("ENGINE_PARENT_WATCH_TEST_PHASE").as_deref() == Ok("factory") {
                mark_and_hang()?;
            }
            let mut builder = engine_core::EngineBuilder::new();
            builder.add_startup_system(
                engine_core::SystemDescriptor::new("fixture.parent_watch"),
                |_, _| mark_and_hang(),
            )?;
            Ok(builder)
        }
        fn mark_and_hang() -> Result<(), String> {
            std::fs::write(
                std::env::var_os("ENGINE_PARENT_WATCH_TEST_MARKER").unwrap(),
                b"entered",
            )
            .map_err(|cause| cause.to_string())?;
            loop {
                thread::park();
            }
        }
        super::run_stdio_with_parent_watch_and_application(Some(application)).unwrap();
    }
}

#[cfg(test)]
mod watch_budget_tests {
    use super::*;
    #[test]
    fn public_envelope_keeps_drop_counts_from_removed_core_markers() {
        let mut tick = json!({
            "systems":[
                {"events":["x".repeat(MAX_REPLY_BYTES)],"watched":{"changes":[{},{}],"observations_dropped":0,"systems_dropped":0}},
                {"watched":{"changes":[],"observations_dropped":7,"systems_dropped":5,"truncated":true}}
            ],
            "system_watch":{"systems_dropped":0,"observations_dropped":0,"truncated":false}
        });
        fit_system_watch_tick(&mut tick).unwrap();
        assert!(tick["systems"].as_array().unwrap().is_empty());
        assert_eq!(tick["system_watch"]["systems_dropped"], 7);
        assert_eq!(tick["system_watch"]["observations_dropped"], 9);
        assert_eq!(tick["system_watch"]["truncated"], true);
        assert!(serde_json::to_vec(&tick).unwrap().len() <= MAX_REPLY_BYTES);
    }

    #[test]
    fn fast_path_step_matches_single_capture_and_evaluates_watches_and_assertions() {
        let entity_id = uuid::Uuid::new_v4().to_string();
        let scene = json!({
            "schema_version": 1,
            "id": uuid::Uuid::new_v4().to_string(),
            "label": "Debug Fast Path",
            "entities": {
                &entity_id: {
                    "label": "Marker",
                    "parent": null,
                    "components": {}
                }
            }
        });
        let request = WorkerRequest {
            pin_world: None,
            mode: DebugMode::Scene,
            world: None,
            session_save: None,
            scene: scene.clone(),
            seed: 5,
            checkpoint: None,
            actions: vec![],
            device_inputs: None,
            ticks: 6,
            assertions: serde_json::from_value(json!([
                {"path": "/tick", "op": "gte", "value": 1}
            ]))
            .unwrap(),
            watch: vec![
                "/tick".to_string(),
                format!("/scene/entities/{entity_id}/label"),
            ],
            system_watch: None,
            replay_hashes: None,
            baseline_hash: None,
            explain: None,
        };
        let result = run(request).unwrap();
        assert_eq!(result.advanced, 6);
        assert_eq!(result.hashes.len(), 6);
        assert_eq!(result.trace.len(), 6);
        assert!(result.failure.is_none());
        assert_eq!(result.snapshot["tick"], 6);
        assert_eq!(
            result.snapshot["state_hash"].as_str(),
            result.hashes.last().map(String::as_str)
        );
        // Every tick changed /tick but not the static label.
        for record in &result.trace {
            let changes = record["changes"].as_array().unwrap();
            assert_eq!(changes.len(), 1);
            assert_eq!(changes[0]["after"]["path"], "/tick");
        }
        // Replay with recorded hashes succeeds via the same fast path.
        let replay_req = WorkerRequest {
            pin_world: None,
            mode: DebugMode::Scene,
            world: None,
            session_save: None,
            scene,
            seed: 5,
            checkpoint: None,
            actions: vec![],
            device_inputs: None,
            ticks: 6,
            assertions: vec![],
            watch: vec![],
            system_watch: None,
            replay_hashes: Some(result.hashes.clone()),
            baseline_hash: None,
            explain: None,
        };
        let replay = run(replay_req).unwrap();
        assert_eq!(replay.replay.as_ref().unwrap()["matched"], true);
        assert_eq!(replay.replay.as_ref().unwrap()["compared_ticks"], 6);
        assert_eq!(replay.snapshot, result.snapshot);
    }
}
