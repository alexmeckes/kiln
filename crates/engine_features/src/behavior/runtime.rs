use super::*;
use engine_core::{EngineWorld, MAX_TICK, TickContext};
use std::collections::BTreeSet;

pub(super) fn registry(world: &EngineWorld) -> Result<BehaviorRegistry, String> {
    world
        .extension::<BehaviorRegistry>()
        .cloned()
        .ok_or("Behavior registry missing".into())
}
pub fn behavior_input_actions(source: &Behavior) -> BTreeSet<String> {
    source
        .states
        .iter()
        .flat_map(|node| &node.transitions)
        .filter_map(|transition| match &transition.trigger {
            BehaviorTrigger::Input { action, .. } => Some(action.clone()),
            _ => None,
        })
        .collect()
}
fn input_action_refs(source: &Behavior) -> impl Iterator<Item = &str> {
    source
        .states
        .iter()
        .flat_map(|node| &node.transitions)
        .filter_map(|transition| match &transition.trigger {
            BehaviorTrigger::Input { action, .. } => Some(action.as_str()),
            _ => None,
        })
}
fn input_actions_match(source: &Behavior, previous_input: &BTreeMap<String, f32>) -> bool {
    if previous_input.is_empty() {
        return input_action_refs(source).next().is_none();
    }
    let mut expected = BTreeSet::new();
    for action in input_action_refs(source) {
        if !previous_input.contains_key(action) {
            return false;
        }
        expected.insert(action);
    }
    expected.len() == previous_input.len()
}
pub(super) fn initial(source: &Behavior, tick: u64) -> Result<BehaviorState, String> {
    let leaf = hierarchy::leaf(source, &source.initial)?.name.clone();
    Ok(BehaviorState {
        hierarchy: hierarchy::frames(source, &leaf, tick)?,
        last_transition_owner: None,
        source_hash: behavior_source_hash(source)?,
        state: leaf.clone(),
        previous: None,
        entered_tick: tick,
        elapsed_ticks: 0,
        paused: false,
        entry_pending: true,
        transitions: 0,
        parameters: source.parameters.clone(),
        previous_input: behavior_input_actions(source)
            .into_iter()
            .map(|action| (action, 0.))
            .collect(),
        decisions: Vec::new(),
        evaluated_state: leaf,
        last_transition: None,
        reason: "initial entry pending".into(),
    })
}
pub(super) fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    let mut shared_scene = None;
    tree::initialize_with_scene(world, &mut shared_scene)?;
    regions::initialize_with_scene(world, &mut shared_scene)?;
    if !world.has_component_type::<Behavior>() {
        return Ok(());
    }
    let ids = world.query::<Behavior>();
    if ids.is_empty() {
        return Ok(());
    }
    if ids.len() > MAX_BEHAVIORS {
        return Err("Behavior owner capacity exceeded".into());
    }
    let scene = match shared_scene.take() {
        Some(scene) => scene,
        None => world.scene()?,
    };
    let registry = registry(world)?;
    for id in ids {
        let source = world.get::<Behavior>(&id).unwrap().clone();
        registry.validate_source(&scene, &id, &source, &source.parameters)?;
        for action in behavior_input_actions(&source) {
            if !world.has_action(&action) {
                return Err(format!("Unknown behavior input action {action}"));
            }
        }
        if let Some(state) = world.get::<BehaviorState>(&id) {
            validation::validate_pair(&source, state)?;
        } else {
            world.insert(&id, initial(&source, world.tick())?)?;
        }
    }
    Ok(())
}
/// Signals are authoritative next-tick deliveries, regardless of producer
/// schedule or owner UUID order. Capacity failures are explicit, never lossy.
pub fn emit_behavior_signal(
    world: &mut EngineWorld,
    source: &str,
    target: Option<&str>,
    name: &str,
) -> Result<u64, String> {
    emit_signal(world, source, target, None, name)
}
pub(super) fn emit_signal(
    world: &mut EngineWorld,
    source: &str,
    target: Option<&str>,
    region: Option<&str>,
    name: &str,
) -> Result<u64, String> {
    if !validation::name(name)
        || !world.contains(source)
        || target.is_some_and(|id| {
            world.get::<Behavior>(id).is_none()
                && world.get::<BehaviorTree>(id).is_none()
                && world.get::<BehaviorRegions>(id).is_none()
        })
    {
        return Err(
            "Behavior signal requires a bounded name, live source and optional behavior target"
                .into(),
        );
    }
    let tick = world.tick();
    if tick >= MAX_TICK {
        return Err("Behavior signal exceeds supported tick range".into());
    }
    let queue = world
        .resource_mut::<BehaviorSignals>()
        .ok_or("Behavior signal resource missing")?;
    if queue.pending.len() >= MAX_BEHAVIOR_SIGNALS || queue.next_sequence >= MAX_TICK {
        return Err("Behavior signal capacity/counter exceeded".into());
    }
    let sequence = queue.next_sequence;
    queue.pending.push(BehaviorSignal {
        sequence,
        delivery_tick: tick + 1,
        name: name.into(),
        source: source.into(),
        target: target.map(str::to_owned),
        region: region.map(str::to_owned),
    });
    queue.next_sequence += 1;
    Ok(sequence)
}
pub fn inspect_behavior(world: &EngineWorld, id: &str) -> Result<BehaviorState, String> {
    let source = world.get::<Behavior>(id).ok_or("Entity has no behavior")?;
    let state = world
        .get::<BehaviorState>(id)
        .ok_or("Behavior state missing")?;
    validation::validate_pair(source, state)?;
    Ok(state.clone())
}
pub fn pause_behavior(world: &mut EngineWorld, id: &str, paused: bool) -> Result<(), String> {
    let source = world.get::<Behavior>(id).ok_or("Entity has no behavior")?;
    let state = world
        .get::<BehaviorState>(id)
        .ok_or("Behavior state missing")?;
    validation::validate_pair(source, state)?;
    world.get_mut::<BehaviorState>(id).unwrap().paused = paused;
    Ok(())
}
/// Scalar parameters retain their declared types and are revalidated against
/// every capability before publication. A rejected update leaves state intact.
pub fn set_behavior_parameter(
    world: &mut EngineWorld,
    id: &str,
    name: &str,
    value: BehaviorValue,
) -> Result<(), String> {
    value.validate()?;
    let source = world
        .get::<Behavior>(id)
        .ok_or("Entity has no behavior")?
        .clone();
    let mut state = inspect_behavior(world, id)?;
    if state
        .parameters
        .get(name)
        .is_none_or(|current| current.value_type() != value.value_type())
    {
        return Err("Behavior parameter must exist and retain its type".into());
    }
    state.parameters.insert(name.into(), value);
    registry(world)?.validate_source(&world.scene()?, id, &source, &state.parameters)?;
    validation::validate_behavior_state(&state)?;
    *world.get_mut::<BehaviorState>(id).unwrap() = state;
    Ok(())
}
pub(super) fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    // Snapshot deliveries once for every owner. Broadcasts are not drained by
    // the first UUID, and commands can only append deliveries for the next tick.
    let queue = world
        .resource_mut::<BehaviorSignals>()
        .ok_or("Behavior signal resource missing")?;
    let (delivered, ordinary) = if queue.pending.is_empty() {
        (Vec::new(), Vec::new())
    } else {
        let delivered: Vec<_> = queue
            .pending
            .iter()
            .filter(|signal| signal.delivery_tick == context.tick)
            .cloned()
            .collect();
        queue
            .pending
            .retain(|signal| signal.delivery_tick > context.tick);
        let ordinary: Vec<_> = delivered
            .iter()
            .filter(|s| s.region.is_none())
            .cloned()
            .collect();
        (delivered, ordinary)
    };
    if world.has_component_type::<Behavior>() {
        let handles: Vec<engine_core::EntityHandle> =
            world.iter_handles::<Behavior>().map(|(h, _)| h).collect();
        if !handles.is_empty() {
            let registry = registry(world)?;
            for handle in handles {
                let id = world.entity_id(handle).unwrap().to_owned();
                let source = world.get_by_handle::<Behavior>(handle).unwrap().clone();
                let state = {
                    let s = world
                        .get_by_handle::<BehaviorState>(handle)
                        .ok_or("Behavior state missing")?;
                    validation::validate_pair(&source, s)?;
                    s.clone()
                };
                let state = step_one(
                    world,
                    state,
                    &StepOneContext {
                        id: &id,
                        source: &source,
                        registry: &registry,
                        delivered: &ordinary,
                        context,
                        region: None,
                        paused: false,
                    },
                )?;
                validation::validate_behavior_state(&state)?;
                if let Some(current) = world.get_mut_by_handle::<BehaviorState>(handle) {
                    *current = state;
                } else {
                    world.insert(&id, state)?;
                }
            }
        }
    }
    regions::update(world, context, &delivered)?;
    tree::update(world, context, &ordinary)
}
pub(super) struct StepOneContext<'a> {
    pub(super) id: &'a str,
    pub(super) source: &'a Behavior,
    pub(super) registry: &'a BehaviorRegistry,
    pub(super) delivered: &'a [BehaviorSignal],
    pub(super) context: &'a TickContext,
    pub(super) region: Option<&'a str>,
    pub(super) paused: bool,
}

pub(super) fn step_one(
    world: &mut EngineWorld,
    mut state: BehaviorState,
    ctx: &StepOneContext<'_>,
) -> Result<BehaviorState, String> {
    let StepOneContext {
        id,
        source,
        registry,
        delivered,
        context,
        region,
        paused,
    } = *ctx;
    let has_inputs = input_action_refs(source).next().is_some();
    let previous_input = if has_inputs {
        let prev = state.previous_input.clone();
        for action in input_action_refs(source) {
            let value = context.input.action(action);
            if let Some(slot) = state.previous_input.get_mut(action) {
                *slot = value;
            } else {
                state.previous_input.insert(action.to_owned(), value);
            }
        }
        prev
    } else {
        BTreeMap::new()
    };
    if paused || state.paused || !world.is_entity_active(id) {
        return Ok(state);
    }
    let node = source
        .states
        .iter()
        .find(|node| node.name == state.state)
        .ok_or("Behavior state missing")?;
    let exec_ctx = ExecuteCallsContext {
        registry,
        owner: id,
        source,
        context,
        region,
    };
    if state.entry_pending {
        for entry in hierarchy::path(source, &node.name)? {
            execute_calls(world, &exec_ctx, &mut state, &entry.enter)?;
        }
        state.entry_pending = false;
        state.reason = "initial entry".into();
    }
    let order = hierarchy::candidates(source, &node.name)?;
    state.decisions.clear();
    state.evaluated_state = node.name.clone();
    let mut selected = None;
    for (owner, index, transition) in order {
        let elapsed_ticks = state
            .hierarchy
            .iter()
            .find(|f| f.state == owner.name)
            .map_or(state.elapsed_ticks, |f| f.elapsed_ticks);
        let (mut eligible, mut reason) = trigger(
            world,
            &TriggerContext {
                owner: id,
                source,
                state: &state,
                elapsed_ticks,
                previous_input: &previous_input,
                signals: delivered,
                context,
            },
            &transition.trigger,
        )?;
        if eligible {
            for (condition_index, call) in transition.conditions.iter().enumerate() {
                if !registry.evaluate(world, id, source, &state, call, context)? {
                    eligible = false;
                    reason = format!(
                        "condition {condition_index} ({}) returned false",
                        call.capability
                    );
                    break;
                }
            }
        }
        state.decisions.push(BehaviorDecision {
            state: hierarchy::enabled(source).then(|| owner.name.clone()),
            transition: index as u32,
            eligible,
            reason,
        });
        if eligible {
            selected = Some((owner, index, transition));
            break;
        }
    }
    if let Some((owner, index, transition)) = selected {
        let old_path = hierarchy::path(source, &state.state)?;
        let destination = hierarchy::leaf(source, &transition.to)?;
        let new_path = hierarchy::path(source, &destination.name)?;
        let common = old_path
            .iter()
            .zip(&new_path)
            .take_while(|(a, b)| a.name == b.name)
            .count();
        let source_depth = old_path
            .iter()
            .position(|n| n.name == owner.name)
            .ok_or("Transition owner not active")?;
        let retained = common.min(source_depth);
        for exit in old_path[retained..].iter().rev() {
            execute_calls(world, &exec_ctx, &mut state, &exit.exit)?;
        }
        let old = state.state.clone();
        state.state = destination.name.clone();
        state.previous = Some(old.clone());
        state.entered_tick = context.tick;
        state.elapsed_ticks = 0;
        state.last_transition_owner = hierarchy::enabled(source).then(|| owner.name.clone());
        if hierarchy::enabled(source) {
            state.hierarchy.truncate(retained);
            hierarchy::increment(&mut state.hierarchy)?;
            state
                .hierarchy
                .extend(new_path[retained..].iter().map(|n| BehaviorFrame {
                    state: n.name.clone(),
                    entered_tick: context.tick,
                    elapsed_ticks: 0,
                }));
        }
        state.transitions = state
            .transitions
            .checked_add(1)
            .filter(|value| *value <= MAX_TICK)
            .ok_or("Behavior transition counter overflow")?;
        state.last_transition = Some(index as u32);
        state.reason = format!(
            "{old} -> {}: {}",
            state.state,
            state.decisions.last().unwrap().reason
        );
        for entry in &new_path[retained..] {
            execute_calls(world, &exec_ctx, &mut state, &entry.enter)?;
        }
        if let Some(region) = region {
            world.emit(
                "behavior.region_transition",
                id,
                None,
                &format!("{region}: {}", state.reason),
            );
        } else {
            world.emit("behavior.transition", id, None, &state.reason);
        }
    } else {
        hierarchy::increment(&mut state.hierarchy)?;
        state.elapsed_ticks = state
            .elapsed_ticks
            .checked_add(1)
            .filter(|value| *value <= MAX_TICK)
            .ok_or("Behavior timer overflow")?;
    }
    Ok(state)
}
struct ExecuteCallsContext<'a> {
    registry: &'a BehaviorRegistry,
    owner: &'a str,
    source: &'a Behavior,
    context: &'a TickContext,
    region: Option<&'a str>,
}

fn execute_calls(
    world: &mut EngineWorld,
    ctx: &ExecuteCallsContext<'_>,
    state: &mut BehaviorState,
    calls: &[BehaviorCall],
) -> Result<(), String> {
    let ExecuteCallsContext {
        registry,
        owner,
        source,
        context,
        region,
    } = *ctx;
    for (index, call) in calls.iter().enumerate() {
        // Commands may use validated behavior controls, including changing this
        // owner's parameters. Publish the current transition before the callback
        // and reload its state so later calls see those changes. Returned errors
        // quarantine the engine; this boundary does not claim callback rollback.
        regions::publish_state(world, owner, region, state.clone())?;
        registry
            .execute(world, owner, source, state, call, context)
            .map_err(|error| {
                let lane = region
                    .map(|name| format!(" region {name}"))
                    .unwrap_or_default();
                format!(
                    "Behavior {owner}{lane} state {} command {index} ({}): {error}",
                    state.state, call.capability
                )
            })?;
        *state = regions::read_state(world, owner, region)?;
    }
    Ok(())
}
pub(super) struct TriggerContext<'a> {
    pub(super) owner: &'a str,
    pub(super) source: &'a Behavior,
    pub(super) state: &'a BehaviorState,
    pub(super) elapsed_ticks: u64,
    pub(super) previous_input: &'a BTreeMap<String, f32>,
    pub(super) signals: &'a [BehaviorSignal],
    pub(super) context: &'a TickContext,
}

pub(super) fn trigger(
    world: &EngineWorld,
    ctx: &TriggerContext<'_>,
    trigger: &BehaviorTrigger,
) -> Result<(bool, String), String> {
    let TriggerContext {
        owner,
        source,
        state,
        elapsed_ticks,
        previous_input,
        signals,
        context,
    } = *ctx;
    let (matched, reason) = match trigger {
        BehaviorTrigger::Always => (true, "always".into()),
        BehaviorTrigger::After { ticks } => {
            let BehaviorValue::Integer(ticks) = ticks.resolve(&state.parameters)? else {
                return Err("Behavior timer type changed".into());
            };
            let matched = elapsed_ticks >= ticks as u64;
            let reason = if matched {
                format!("timer {elapsed_ticks}/{ticks} ticks")
            } else {
                format!("waiting: timer {elapsed_ticks}/{ticks} ticks")
            };
            (matched, reason)
        }
        BehaviorTrigger::Signal {
            name,
            source: binding,
        } => {
            let expected = binding
                .as_deref()
                .map(|binding| registry::resolve_target(owner, source, Some(binding)))
                .transpose()?;
            let matched = signals.iter().any(|signal| {
                signal.name == *name
                    && signal
                        .target
                        .as_deref()
                        .is_none_or(|target| target == owner)
                    && expected
                        .as_ref()
                        .is_none_or(|source| source == &signal.source)
            });
            let reason = if matched {
                format!("signal {name}")
            } else {
                format!("waiting: signal {name}")
            };
            (matched, reason)
        }
        BehaviorTrigger::Input {
            action,
            edge,
            threshold,
        } => {
            let current = context.input.action(action) > *threshold;
            let previous = previous_input.get(action).copied().unwrap_or(0.) > *threshold;
            let matched = match edge {
                BehaviorInputEdge::Held => current,
                BehaviorInputEdge::Pressed => current && !previous,
                BehaviorInputEdge::Released => !current && previous,
            };
            let reason = if matched {
                format!("input {action} {edge:?}")
            } else {
                format!("waiting: input {action} {edge:?}")
            };
            (matched, reason)
        }
        BehaviorTrigger::SequenceMarker {
            source: binding,
            name,
        } => {
            let target = registry::resolve_target(owner, source, Some(binding))?;
            let matched = crate::last_sequence_cues(world).is_some_and(|frame| {
                context.tick.checked_sub(1) == Some(frame.tick)
                    && frame.deliveries.iter().any(|delivery| {
                        delivery.owner == target
                            && matches!(
                                &delivery.action,
                                crate::SequenceCueKind::Marker { name: marker } if marker == name
                            )
                    })
            });
            let reason = if matched {
                format!("sequence {binding} marker {name}")
            } else {
                format!("waiting: sequence {binding} marker {name}")
            };
            (matched, reason)
        }
    };
    Ok((matched, reason))
}
pub(super) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    let mut shared_scene = None;
    tree::validate_world_with_scene(world, &mut shared_scene)?;
    if world.has_component_type::<Behavior>() {
        let registry = registry(world)?;
        let count = world.iter::<Behavior>().count();
        if count > MAX_BEHAVIORS {
            return Err("Behavior owner capacity exceeded".into());
        }
        if count > 0 {
            let scene = match &shared_scene {
                Some(scene) => scene,
                None => shared_scene.insert(world.scene()?),
            };
            for (id, source) in world.iter::<Behavior>() {
                let state = world
                    .get::<BehaviorState>(id)
                    .ok_or("Behavior state missing")?;
                validate_instance(world, &registry, scene, id, source, state)?;
            }
        }
    }
    regions::validate_world_with_scene(world, &mut shared_scene)?;
    let queue = world
        .resource::<BehaviorSignals>()
        .ok_or("Behavior signals missing")?;
    validation::validate_signals(queue)?;
    if queue.pending.iter().any(|signal| {
        signal.delivery_tick < world.tick() || signal.delivery_tick > world.tick().saturating_add(1)
    }) {
        return Err("Behavior signal delivery is outside the next-tick window".into());
    }
    Ok(())
}

pub(super) fn validate_instance(
    world: &EngineWorld,
    registry: &BehaviorRegistry,
    scene: &engine_model::Scene,
    id: &str,
    source: &Behavior,
    state: &BehaviorState,
) -> Result<(), String> {
    validation::validate_pair(source, state)?;
    if state.entered_tick > world.tick()
        || state.elapsed_ticks > world.tick().saturating_sub(state.entered_tick)
        || !input_actions_match(source, &state.previous_input)
        || state
            .previous_input
            .values()
            .any(|value| !value.is_finite() || value.abs() > 1.)
    {
        return Err("Behavior clock/input state does not match its source or world".into());
    }
    if state.entry_pending
        && (state.transitions != 0
            || state.elapsed_ticks != 0
            || state.state != hierarchy::leaf(source, &source.initial)?.name
            || state.previous.is_some())
    {
        return Err("Pending initial behavior entry has advanced state".into());
    }
    if (state.transitions == 0
        && (state.previous.is_some()
            || state.last_transition.is_some()
            || state.state != hierarchy::leaf(source, &source.initial)?.name))
        || (state.transitions > 0
            && (state.previous.is_none() || state.last_transition.is_none() || state.entry_pending))
    {
        return Err("Behavior transition history is inconsistent".into());
    }
    if state.hierarchy.iter().any(|f| {
        f.entered_tick > world.tick()
            || f.elapsed_ticks > world.tick().saturating_sub(f.entered_tick)
    }) {
        return Err("Behavior parent clock exceeds world clock".into());
    }
    let decision_node = state.last_transition_owner.as_deref().unwrap_or_else(|| {
        if state.last_transition.is_some() {
            state.previous.as_deref().unwrap_or(&state.state)
        } else {
            &state.state
        }
    });
    let previous = source
        .states
        .iter()
        .find(|node| node.name == decision_node)
        .ok_or("Behavior previous state missing")?;
    let evaluated = source
        .states
        .iter()
        .find(|node| node.name == state.evaluated_state)
        .ok_or("Behavior evaluated state is unknown")?;
    let expected_order = hierarchy::candidates(source, &evaluated.name)?;
    for (position, decision) in state.decisions.iter().enumerate() {
        if expected_order
            .get(position)
            .is_none_or(|(owner, index, _)| {
                *index != decision.transition as usize
                    || (hierarchy::enabled(source)
                        && decision.state.as_deref() != Some(owner.name.as_str()))
            })
            || (decision.eligible && position + 1 != state.decisions.len())
        {
            return Err("Behavior decisions do not follow source priority/order".into());
        }
    }
    if state
        .last_transition
        .is_some_and(|index| index as usize >= previous.transitions.len())
    {
        return Err("Behavior last transition is outside source".into());
    }
    if let Some(index) = state.last_transition
        && (hierarchy::leaf(source, &previous.transitions[index as usize].to)?.name != state.state
            || !hierarchy::path(source, state.previous.as_deref().unwrap_or(&state.state))?
                .iter()
                .any(|n| n.name == previous.name))
    {
        return Err("Behavior last transition destination differs from active state".into());
    }
    for action in behavior_input_actions(source) {
        if !world.has_action(&action) {
            return Err("Unknown behavior input action".into());
        }
    }
    registry.validate_source(scene, id, source, &state.parameters)?;
    Ok(())
}
