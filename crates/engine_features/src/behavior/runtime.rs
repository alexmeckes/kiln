use super::*;
use engine_core::{EngineWorld, MAX_TICK, TickContext};
use std::collections::BTreeSet;

fn registry(world: &EngineWorld) -> Result<BehaviorRegistry, String> {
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
fn initial(source: &Behavior, tick: u64) -> Result<BehaviorState, String> {
    Ok(BehaviorState {
        source_hash: behavior_source_hash(source)?,
        state: source.initial.clone(),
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
        evaluated_state: source.initial.clone(),
        last_transition: None,
        reason: "initial entry pending".into(),
    })
}
pub(super) fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    let ids = world.query::<Behavior>();
    if ids.is_empty() {
        return Ok(());
    }
    if ids.len() > MAX_BEHAVIORS {
        return Err("Behavior owner capacity exceeded".into());
    }
    let scene = world.scene()?;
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
    if !validation::name(name)
        || !world.ids().iter().any(|id| id == source)
        || target.is_some_and(|id| world.get::<Behavior>(id).is_none())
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
    let mut state = inspect_behavior(world, id)?;
    state.paused = paused;
    world.insert(id, state)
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
    world.insert(id, state)
}
pub(super) fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    // Snapshot deliveries once for every owner. Broadcasts are not drained by
    // the first UUID, and commands can only append deliveries for the next tick.
    let queue = world
        .resource_mut::<BehaviorSignals>()
        .ok_or("Behavior signal resource missing")?;
    let delivered: Vec<_> = queue
        .pending
        .iter()
        .filter(|signal| signal.delivery_tick == context.tick)
        .cloned()
        .collect();
    queue
        .pending
        .retain(|signal| signal.delivery_tick > context.tick);
    let ids = world.query::<Behavior>();
    if ids.is_empty() {
        return Ok(());
    }
    let registry = registry(world)?;
    for id in ids {
        let source = world.get::<Behavior>(&id).unwrap().clone();
        let mut state = inspect_behavior(world, &id)?;
        let previous_input = state.previous_input.clone();
        for action in behavior_input_actions(&source) {
            state
                .previous_input
                .insert(action.clone(), context.input.action(&action));
        }
        if state.paused {
            world.insert(&id, state)?;
            continue;
        }
        let node = source
            .states
            .iter()
            .find(|node| node.name == state.state)
            .ok_or("Behavior state missing")?;
        if state.entry_pending {
            execute_calls(
                world,
                &registry,
                &id,
                &source,
                &mut state,
                &node.enter,
                context,
            )?;
            state.entry_pending = false;
            state.reason = "initial entry".into();
        }
        let order = ordered_transitions(node);
        state.decisions.clear();
        state.evaluated_state = node.name.clone();
        let mut selected = None;
        for (index, transition) in order {
            let (mut eligible, mut reason) = trigger(
                world,
                &id,
                &source,
                &state,
                &previous_input,
                &transition.trigger,
                &delivered,
                context,
            )?;
            if eligible {
                for (condition_index, call) in transition.conditions.iter().enumerate() {
                    if !registry.evaluate(world, &id, &source, &state, call, context)? {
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
                transition: index as u32,
                eligible,
                reason,
            });
            if eligible {
                selected = Some((index, transition));
                break;
            }
        }
        if let Some((index, transition)) = selected {
            execute_calls(
                world, &registry, &id, &source, &mut state, &node.exit, context,
            )?;
            let old = state.state.clone();
            state.state = transition.to.clone();
            state.previous = Some(old.clone());
            state.entered_tick = context.tick;
            state.elapsed_ticks = 0;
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
            let destination = source
                .states
                .iter()
                .find(|node| node.name == state.state)
                .ok_or("Behavior destination missing")?;
            execute_calls(
                world,
                &registry,
                &id,
                &source,
                &mut state,
                &destination.enter,
                context,
            )?;
            world.emit("behavior.transition", &id, None, &state.reason);
        } else {
            state.elapsed_ticks = state
                .elapsed_ticks
                .checked_add(1)
                .filter(|value| *value <= MAX_TICK)
                .ok_or("Behavior timer overflow")?;
        }
        world.insert(&id, state)?;
    }
    Ok(())
}
#[allow(clippy::too_many_arguments)]
fn execute_calls(
    world: &mut EngineWorld,
    registry: &BehaviorRegistry,
    owner: &str,
    source: &Behavior,
    state: &mut BehaviorState,
    calls: &[BehaviorCall],
    context: &TickContext,
) -> Result<(), String> {
    for (index, call) in calls.iter().enumerate() {
        // Commands may use validated behavior controls, including changing this
        // owner's parameters. Publish the current transition before the callback
        // and reload its state so later calls see those changes. Returned errors
        // quarantine the engine; this boundary does not claim callback rollback.
        world.insert(owner, state.clone())?;
        registry
            .execute(world, owner, source, state, call, context)
            .map_err(|error| {
                format!(
                    "Behavior {owner} state {} command {index} ({}): {error}",
                    state.state, call.capability
                )
            })?;
        *state = inspect_behavior(world, owner)?;
    }
    Ok(())
}
#[allow(clippy::too_many_arguments)]
fn trigger(
    world: &EngineWorld,
    owner: &str,
    source: &Behavior,
    state: &BehaviorState,
    previous_input: &BTreeMap<String, f32>,
    trigger: &BehaviorTrigger,
    signals: &[BehaviorSignal],
    context: &TickContext,
) -> Result<(bool, String), String> {
    let (matched, reason) = match trigger {
        BehaviorTrigger::Always => (true, "always".into()),
        BehaviorTrigger::After { ticks } => {
            let BehaviorValue::Integer(ticks) = ticks.resolve(&state.parameters)? else {
                return Err("Behavior timer type changed".into());
            };
            (
                state.elapsed_ticks >= ticks as u64,
                format!("timer {}/{} ticks", state.elapsed_ticks, ticks),
            )
        }
        BehaviorTrigger::Signal {
            name,
            source: binding,
        } => {
            let expected = binding
                .as_deref()
                .map(|binding| registry::resolve_target(owner, source, Some(binding)))
                .transpose()?;
            (
                signals.iter().any(|signal| {
                    signal.name == *name
                        && signal
                            .target
                            .as_deref()
                            .is_none_or(|target| target == owner)
                        && expected
                            .as_ref()
                            .is_none_or(|source| source == &signal.source)
                }),
                format!("signal {name}"),
            )
        }
        BehaviorTrigger::Input {
            action,
            edge,
            threshold,
        } => {
            let current = context.input.action(action) > *threshold;
            let previous = previous_input.get(action).copied().unwrap_or(0.) > *threshold;
            (
                match edge {
                    BehaviorInputEdge::Held => current,
                    BehaviorInputEdge::Pressed => current && !previous,
                    BehaviorInputEdge::Released => !current && previous,
                },
                format!("input {action} {edge:?}"),
            )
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
            (matched, format!("sequence {binding} marker {name}"))
        }
    };
    Ok((
        matched,
        if matched {
            reason
        } else {
            format!("waiting: {reason}")
        },
    ))
}
pub(super) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    let registry = registry(world)?;
    let scene = world.scene()?;
    let ids = world.query::<Behavior>();
    if ids.len() > MAX_BEHAVIORS {
        return Err("Behavior owner capacity exceeded".into());
    }
    for id in ids {
        let source = world.get::<Behavior>(&id).unwrap();
        let state = world
            .get::<BehaviorState>(&id)
            .ok_or("Behavior state missing")?;
        validation::validate_pair(source, state)?;
        if state.entered_tick > world.tick()
            || state.elapsed_ticks > world.tick().saturating_sub(state.entered_tick)
            || state
                .previous_input
                .keys()
                .cloned()
                .collect::<BTreeSet<_>>()
                != behavior_input_actions(source)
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
                || state.state != source.initial
                || state.previous.is_some())
        {
            return Err("Pending initial behavior entry has advanced state".into());
        }
        if (state.transitions == 0
            && (state.previous.is_some()
                || state.last_transition.is_some()
                || state.state != source.initial))
            || (state.transitions > 0
                && (state.previous.is_none()
                    || state.last_transition.is_none()
                    || state.entry_pending))
        {
            return Err("Behavior transition history is inconsistent".into());
        }
        let decision_node = if state.last_transition.is_some() {
            state.previous.as_deref().unwrap_or(&state.state)
        } else {
            &state.state
        };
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
        let expected_order = ordered_transitions(evaluated);
        for (position, decision) in state.decisions.iter().enumerate() {
            if expected_order
                .get(position)
                .is_none_or(|(index, _)| *index != decision.transition as usize)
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
            && previous.transitions[index as usize].to != state.state
        {
            return Err("Behavior last transition destination differs from active state".into());
        }
        for action in behavior_input_actions(source) {
            if !world.has_action(&action) {
                return Err("Unknown behavior input action".into());
            }
        }
        registry.validate_source(&scene, &id, source, &state.parameters)?;
    }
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

/// Stepping and restore validation share one priority order. Authored indices
/// break ties and remain the stable indices recorded in transition decisions.
fn ordered_transitions(node: &BehaviorNode) -> Vec<(usize, &BehaviorTransition)> {
    let mut transitions: Vec<_> = node.transitions.iter().enumerate().collect();
    transitions.sort_by_key(|(index, transition)| (std::cmp::Reverse(transition.priority), *index));
    transitions
}
