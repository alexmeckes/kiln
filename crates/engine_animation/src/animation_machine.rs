//! Declarative clip selection over explicit, checkpointed game parameters.
//! The machine owns playback selection; Rig owns time, poses and crossfades.
use crate::{Rig, RigState, play_rig, restart_rig};
use engine_core::{Component, EngineBuilder, EngineWorld, MAX_TICK, TickContext};
use engine_model::{Diagnostic, ValidationContext};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

pub const ANIMATION_PARAMETERS: &str = "engine.animation_parameters@1";
pub const ANIMATION_MACHINE: &str = "engine.animation_machine@1";
pub const ANIMATION_MACHINE_STATE: &str = "engine.animation_machine_state@1";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AnimationParameter {
    Bool(bool),
    Number(f64),
    Text(String),
}
#[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationParameters {
    pub values: BTreeMap<String, AnimationParameter>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationMachineNode {
    pub clip: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnimationComparison {
    Eq,
    Ne,
    Lt,
    Lte,
    Gt,
    Gte,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationCondition {
    pub parameter: String,
    pub op: AnimationComparison,
    pub value: AnimationParameter,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationTransition {
    /// A state name, or "*" to consider this transition from any state.
    pub from: String,
    pub to: String,
    pub priority: i32,
    pub conditions: Vec<AnimationCondition>,
}
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationMachine {
    pub initial: String,
    pub states: BTreeMap<String, AnimationMachineNode>,
    pub transitions: Vec<AnimationTransition>,
    pub blend_ticks: u32,
}
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationMachineState {
    pub state: String,
    pub previous: Option<String>,
    pub changed_tick: u64,
    pub transition: Option<u32>,
    pub reason: String,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 96 && !name.chars().any(char::is_control)
}
#[doc(hidden)]
pub fn valid_parameter(value: &AnimationParameter) -> bool {
    match value {
        AnimationParameter::Bool(_) => true,
        AnimationParameter::Number(n) => n.is_finite() && n.abs() <= 1e12,
        AnimationParameter::Text(s) => s.len() <= 128 && !s.chars().any(char::is_control),
    }
}
#[doc(hidden)]
pub fn validate_parameters(parameters: &AnimationParameters) -> Result<(), String> {
    if parameters.values.len() > 64
        || parameters
            .values
            .iter()
            .any(|(name, value)| !valid_name(name) || !valid_parameter(value))
    {
        return Err(
            "Animation parameters require at most 64 named finite number/bool/bounded-string values"
                .into(),
        );
    }
    Ok(())
}
fn validate_machine(machine: &AnimationMachine) -> Result<(), String> {
    if machine.states.is_empty()
        || machine.states.len() > 64
        || machine.transitions.len() > 256
        || machine.blend_ticks > 3600
        || !machine.states.contains_key(&machine.initial)
        || machine
            .states
            .iter()
            .any(|(name, node)| !valid_name(name) || name == "*" || !valid_name(&node.clip))
    {
        return Err("Animation machine requires 1..64 named clip states, a valid initial state, at most 256 transitions and blend_ticks<=3600".into());
    }
    for transition in &machine.transitions {
        if (transition.from != "*" && !machine.states.contains_key(&transition.from))
            || !machine.states.contains_key(&transition.to)
            || transition.conditions.len() > 16
            || transition.conditions.iter().any(|condition| {
                !valid_name(&condition.parameter) || !valid_parameter(&condition.value)
            })
        {
            return Err("Animation transition has an unknown state, invalid parameter/constant or more than 16 conditions".into());
        }
    }
    Ok(())
}
fn validate_state(state: &AnimationMachineState) -> Result<(), String> {
    if !valid_name(&state.state)
        || state.previous.as_ref().is_some_and(|s| !valid_name(s))
        || state.changed_tick > MAX_TICK
        || state.transition.is_some_and(|n| n >= 256)
        || state.reason.len() > 256
    {
        return Err("Invalid animation machine observation state".into());
    }
    Ok(())
}
pub(crate) fn compare(
    condition: &AnimationCondition,
    parameters: &AnimationParameters,
) -> Result<bool, String> {
    let value = parameters.values.get(&condition.parameter).ok_or_else(|| {
        format!(
            "Animation condition references missing parameter {}",
            condition.parameter
        )
    })?;
    let comparable = matches!(
        (value, &condition.value),
        (AnimationParameter::Bool(_), AnimationParameter::Bool(_))
            | (AnimationParameter::Text(_), AnimationParameter::Text(_))
            | (AnimationParameter::Number(_), AnimationParameter::Number(_))
    );
    if !comparable {
        return Err(format!(
            "Animation parameter {} has a different type from its condition",
            condition.parameter
        ));
    }
    Ok(match condition.op {
        AnimationComparison::Eq => value == &condition.value,
        AnimationComparison::Ne => value != &condition.value,
        op => {
            let (AnimationParameter::Number(left), AnimationParameter::Number(right)) =
                (value, &condition.value)
            else {
                return Err(format!(
                    "Ordered comparison for {} requires numeric parameters",
                    condition.parameter
                ));
            };
            match op {
                AnimationComparison::Lt => left < right,
                AnimationComparison::Lte => left <= right,
                AnimationComparison::Gt => left > right,
                AnimationComparison::Gte => left >= right,
                _ => unreachable!(),
            }
        }
    })
}
fn validate_mapping(
    machine: &AnimationMachine,
    parameters: &AnimationParameters,
    rig: &Rig,
    skip_unhydrated_clips: bool,
) -> Result<(), String> {
    if !skip_unhydrated_clips {
        for (state, node) in &machine.states {
            if !rig.clips.contains_key(&node.clip) {
                return Err(format!(
                    "Animation state {state} maps to unknown rig clip {}",
                    node.clip
                ));
            }
        }
    }
    for transition in &machine.transitions {
        for condition in &transition.conditions {
            compare(condition, parameters)?;
        }
    }
    Ok(())
}
const SAFE_WIRE_F64: f64 = 9_007_199_254_740_991.0;

pub(crate) fn parameters_runtime_eligible(params: &AnimationParameters) -> bool {
    params.values.values().all(|value| match value {
        AnimationParameter::Bool(_) | AnimationParameter::Text(_) => true,
        AnimationParameter::Number(n) => n.is_finite() && n.abs() <= SAFE_WIRE_F64,
    })
}

pub(crate) enum ValidationParameters<'a> {
    Live(&'a AnimationParameters),
    Decoded(std::rc::Rc<AnimationParameters>),
}

impl std::ops::Deref for ValidationParameters<'_> {
    type Target = AnimationParameters;

    fn deref(&self) -> &AnimationParameters {
        match self {
            Self::Live(params) => params,
            Self::Decoded(params) => params,
        }
    }
}

pub(crate) fn validation_parameters<'a>(
    context: &'a ValidationContext<'_>,
    id: &str,
) -> Result<Option<ValidationParameters<'a>>, String> {
    if let Some(params) = context.runtime_component::<AnimationParameters>(id, ANIMATION_PARAMETERS)
    {
        return Ok(Some(ValidationParameters::Live(params)));
    }
    Ok(context
        .decode::<AnimationParameters>(id, ANIMATION_PARAMETERS)?
        .map(ValidationParameters::Decoded))
}

fn machine_runtime_eligible(machine: &AnimationMachine) -> bool {
    machine.transitions.iter().all(|t| {
        t.conditions.iter().all(|c| match &c.value {
            AnimationParameter::Bool(_) | AnimationParameter::Text(_) => true,
            AnimationParameter::Number(n) => crate::wire_f64(*n),
        })
    })
}

fn machine_state_runtime_eligible(state: &AnimationMachineState) -> bool {
    crate::wire_u64(state.changed_tick)
}

enum ValidationMachine<'a> {
    Live(&'a AnimationMachine),
    Decoded(std::rc::Rc<AnimationMachine>),
}

impl std::ops::Deref for ValidationMachine<'_> {
    type Target = AnimationMachine;

    fn deref(&self) -> &AnimationMachine {
        match self {
            Self::Live(machine) => machine,
            Self::Decoded(machine) => machine,
        }
    }
}

fn validation_machine<'a>(
    context: &'a ValidationContext<'_>,
    id: &str,
) -> Result<Option<ValidationMachine<'a>>, String> {
    if let Some(machine) = context.runtime_component::<AnimationMachine>(id, ANIMATION_MACHINE) {
        return Ok(Some(ValidationMachine::Live(machine)));
    }
    Ok(context
        .decode::<AnimationMachine>(id, ANIMATION_MACHINE)?
        .map(ValidationMachine::Decoded))
}

fn validate_scene(context: &ValidationContext<'_>) -> Vec<Diagnostic> {
    let scene = context.scene();
    let mut diagnostics = Vec::new();
    for id in scene.entities.keys() {
        let Some(machine) = validation_machine(context, id).ok().flatten() else {
            continue;
        };
        let parameters = validation_parameters(context, id).ok().flatten();
        let rig = crate::rig::validation_rig(context, id).ok().flatten();
        if let (Some(parameters), Some(rig)) = (parameters, rig) {
            let skip_unhydrated = crate::rig::rig_has_unhydrated_clips(&rig)
                && !crate::rig::rig_raw_clips_explicitly_empty(context, id);
            if let Err(message) = validate_mapping(&machine, &parameters, &rig, skip_unhydrated) {
                diagnostics.push(Diagnostic::new(
                    "animation_machine_mapping",
                    format!("/entities/{id}/components/{ANIMATION_MACHINE}"),
                    message,
                ));
            }
        }
    }
    diagnostics
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<AnimationParameters>(ANIMATION_PARAMETERS, json!({
        "description":"Explicit checkpointed gameplay inputs to clip selection. Game systems write these before features.animation_machine.",
        "fields":{"values":{"type":"object","maximum_properties":64,"values":"bool, finite number magnitude<=1e12, or string<=128 bytes"}}
    }), validate_parameters)?;
    builder.enable_runtime_component_validation::<AnimationParameters>(
        ANIMATION_PARAMETERS,
        parameters_runtime_eligible,
    )?;
    builder.enable_runtime_component_hash::<AnimationParameters>(ANIMATION_PARAMETERS)?;
    builder.register_component::<AnimationMachine>(ANIMATION_MACHINE, json!({
        "requires":[crate::RIG, ANIMATION_PARAMETERS],
        "description":"Selects one matching transition per tick: greatest priority first, then authored index. from=* matches any state. Empty conditions are unconditional. Matching the current state preserves playback; entering another state restarts its clip and crossfades. The machine owns Rig playback selection.",
        "fields":{"initial":{"type":"string"},"states":{"type":"object","values":"{clip:string}","minimum_properties":1,"maximum_properties":64},"transitions":{"type":"array","maximum_length":256,"items":"{from:state or *,to:state,priority:i32,conditions:[{parameter,op:eq/ne/lt/lte/gt/gte,value:scalar}]}"},"blend_ticks":{"type":"integer","minimum":0,"maximum":3600}}
    }), validate_machine)?;
    builder.register_component::<AnimationMachineState>(ANIMATION_MACHINE_STATE, json!({
        "scope":"runtime","requires":[ANIMATION_MACHINE],
        "description":"Inspectable selected state and last transition. Restored alongside RigState, not a second animation clock.",
        "fields":{"state":{"type":"string"},"previous":{"type":"string_or_null"},"changed_tick":{"type":"integer"},"transition":{"type":"integer_or_null"},"reason":{"type":"string"}}
    }), validate_state)?;
    builder.enable_runtime_component_validation::<AnimationMachine>(
        ANIMATION_MACHINE,
        machine_runtime_eligible,
    )?;
    builder.enable_runtime_component_hash::<AnimationMachine>(ANIMATION_MACHINE)?;
    builder.enable_runtime_component_validation::<AnimationMachineState>(
        ANIMATION_MACHINE_STATE,
        machine_state_runtime_eligible,
    )?;
    builder.enable_runtime_component_hash::<AnimationMachineState>(ANIMATION_MACHINE_STATE)?;
    let registry = builder.model_registry_mut();
    registry.cache_component_decode::<AnimationMachine>(ANIMATION_MACHINE)?;
    registry.cache_component_decode::<AnimationParameters>(ANIMATION_PARAMETERS)?;
    registry
        .register_context_scene_validator("engine.animation_machine.scene@1", validate_scene)?;
    registry.declare_builtin_scene_validator_watch(
        "engine.animation_machine.scene@1",
        &[ANIMATION_MACHINE, crate::RIG, ANIMATION_PARAMETERS],
        &[],
        false,
        false,
    )?;
    builder.register_scene_validator_live_guard(
        "engine.animation_machine.scene@1",
        &[ANIMATION_PARAMETERS],
        |world, handle| {
            let Some(view) = world.entity_view_by_handle(handle) else {
                return false;
            };
            let Some(machine) = view.get::<AnimationMachine>() else {
                return true;
            };
            let Some(params) = view.get::<AnimationParameters>() else {
                return false;
            };
            machine
                .transitions
                .iter()
                .all(|t| t.conditions.iter().all(|c| compare(c, params).is_ok()))
        },
    )?;
    Ok(())
}
fn ensure_initialized(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    if world.get::<AnimationMachineState>(id).is_none() {
        let machine = world.get::<AnimationMachine>(id).unwrap().clone();
        play_rig(world, id, &machine.states[&machine.initial].clip, 0)?;
        world.insert(
            id,
            AnimationMachineState {
                state: machine.initial,
                previous: None,
                changed_tick: world.tick(),
                transition: None,
                reason: "initial state".into(),
            },
        )?;
    }
    Ok(())
}
pub(crate) fn initialize(world: &mut EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<AnimationMachine>() {
        return Ok(());
    }
    for id in world.query::<AnimationMachine>() {
        ensure_initialized(world, &id)?;
    }
    validate_world(world)
}
fn select_transition(
    machine: &AnimationMachine,
    parameters: &AnimationParameters,
    old: &str,
) -> Result<Option<(usize, String, String, u32)>, String> {
    let mut chosen: Option<(usize, &AnimationTransition)> = None;
    for (index, transition) in machine.transitions.iter().enumerate() {
        if transition.from != "*" && transition.from != old {
            continue;
        }
        let mut matched = true;
        for condition in &transition.conditions {
            matched &= compare(condition, parameters)?;
        }
        if matched && chosen.is_none_or(|(_, best)| transition.priority > best.priority) {
            chosen = Some((index, transition));
        }
    }
    Ok(chosen
        .filter(|(_, transition)| transition.to != old)
        .map(|(index, transition)| {
            (
                index,
                transition.to.clone(),
                machine.states[&transition.to].clip.clone(),
                machine.blend_ticks,
            )
        }))
}

pub(crate) fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<AnimationMachine>() {
        return Ok(());
    }
    for id in world.query_active::<AnimationMachine>() {
        ensure_initialized(world, &id)?;
        let machine = world.get::<AnimationMachine>(&id).unwrap();
        let parameters = world
            .get::<AnimationParameters>(&id)
            .ok_or("Machine missing parameters")?;
        let old = world
            .get::<AnimationMachineState>(&id)
            .unwrap()
            .state
            .clone();
        if let Some((index, next, clip, blend_ticks)) =
            select_transition(machine, parameters, &old)?
        {
            restart_rig(world, &id, &clip, blend_ticks)?;
            let reason = format!("transition[{index}]: {old} -> {next}");
            world.insert(
                &id,
                AnimationMachineState {
                    state: next,
                    previous: Some(old),
                    changed_tick: context.tick,
                    transition: Some(index as u32),
                    reason: reason.clone(),
                },
            )?;
            world.emit("animation.transition", &id, None, &reason);
        }
    }
    Ok(())
}
pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    context: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    if !world.has_component_type::<AnimationMachine>() {
        return Ok(());
    }
    let mut machine_states = Vec::new();
    let mut rig_states = Vec::new();
    let mut pending_rig = crate::rig::PendingRigStart::default();

    for (id, machine) in world.iter::<AnimationMachine>()? {
        if !world.is_entity_active(id)? {
            continue;
        }
        pending_rig.rig_state = None;
        let mut pending_machine_state: Option<AnimationMachineState> = None;
        if world.get::<AnimationMachineState>(id)?.is_none() {
            crate::rig::start_parallel(
                world,
                id,
                &machine.states[&machine.initial].clip,
                0,
                false,
                &mut pending_rig,
            )?;
            pending_machine_state = Some(AnimationMachineState {
                state: machine.initial.clone(),
                previous: None,
                changed_tick: world.tick(),
                transition: None,
                reason: "initial state".into(),
            });
        }
        let parameters = world
            .get::<AnimationParameters>(id)?
            .ok_or("Machine missing parameters")?;
        let old = pending_machine_state
            .as_ref()
            .or(world.get::<AnimationMachineState>(id)?)
            .unwrap()
            .state
            .clone();
        if let Some((index, next, clip, blend_ticks)) =
            select_transition(machine, parameters, &old)?
        {
            crate::rig::start_parallel(world, id, &clip, blend_ticks, true, &mut pending_rig)?;
            let reason = format!("transition[{index}]: {old} -> {next}");
            pending_machine_state = Some(AnimationMachineState {
                state: next,
                previous: Some(old),
                changed_tick: context.tick,
                transition: Some(index as u32),
                reason: reason.clone(),
            });
            out.emit("animation.transition", id, None, reason);
        }
        if let Some(rig_state) = pending_rig.rig_state.take() {
            rig_states.push((id.to_owned(), rig_state));
        }
        if let Some(machine_state) = pending_machine_state {
            machine_states.push((id.to_owned(), machine_state));
        }
    }
    if !rig_states.is_empty() {
        out.set_components(rig_states)?;
    }
    for m in pending_rig.modifiers {
        m.commit_parallel(out)?;
    }
    if !pending_rig.transforms.is_empty() {
        out.set_components(pending_rig.transforms.into_iter().collect())?;
    }
    if !machine_states.is_empty() {
        out.set_components(machine_states)?;
    }
    Ok(())
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<AnimationMachine>() {
        return Ok(());
    }
    for id in world.query::<AnimationMachine>() {
        let machine = world.get::<AnimationMachine>(&id).unwrap();
        let parameters = world
            .get::<AnimationParameters>(&id)
            .ok_or("Machine missing parameters")?;
        let rig = world.get::<Rig>(&id).ok_or("Machine missing rig")?;
        validate_mapping(machine, parameters, rig, false)?;
        if let Some(state) = world.get::<AnimationMachineState>(&id) {
            let node = machine
                .states
                .get(&state.state)
                .ok_or("Saved animation machine state is unknown")?;
            if state.changed_tick > world.tick()
                || state
                    .previous
                    .as_ref()
                    .is_some_and(|name| !machine.states.contains_key(name))
            {
                return Err("Saved animation machine history is invalid".into());
            }
            if let Some(index) = state.transition {
                let transition = machine
                    .transitions
                    .get(index as usize)
                    .ok_or("Saved animation transition is unknown")?;
                if transition.to != state.state
                    || (transition.from != "*" && state.previous.as_ref() != Some(&transition.from))
                    || state
                        .previous
                        .as_ref()
                        .is_none_or(|previous| previous == &state.state)
                    || state.reason
                        != format!(
                            "transition[{index}]: {} -> {}",
                            state.previous.as_deref().unwrap_or(""),
                            state.state
                        )
                {
                    return Err("Saved animation transition disagrees with selected state".into());
                }
            } else if state.previous.is_some()
                || state.state != machine.initial
                || state.reason != "initial state"
            {
                return Err("Saved animation machine initial history is invalid".into());
            }
            if world
                .get::<RigState>(&id)
                .and_then(|rig| rig.clip.as_deref())
                != Some(node.clip.as_str())
            {
                return Err("Rig playback disagrees with its animation machine; set parameters instead of directly selecting a clip".into());
            }
        }
    }
    Ok(())
}
