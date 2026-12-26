use super::*;
use engine_core::{EngineWorld, EntityHandle, MAX_TICK, TickContext};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fmt::Write as _;

const MAX_PAIR_CACHE_ENTRIES: usize = 256;
const MAX_SAFE_CHANGE_TICK_DELTA: u32 = 1_000_000;

#[derive(Clone, Copy)]
struct BehaviorPairCacheEntry {
    world_instance_id: u64,
    world_swap_epoch: u64,
    topology_epoch: u64,
    handle: EntityHandle,
    source_changed: u32,
    state_changed: u32,
}

thread_local! {
    static BEHAVIOR_PAIR_CACHE: RefCell<Vec<BehaviorPairCacheEntry>> =
        const { RefCell::new(Vec::new()) };
}

pub(super) fn is_behavior_pair_cached_parts(
    world_instance_id: u64,
    world_swap_epoch: u64,
    topology_epoch: u64,
    now: u32,
    handle: EntityHandle,
    source_changed: u32,
    state_changed: u32,
) -> bool {
    if now.wrapping_sub(source_changed) >= MAX_SAFE_CHANGE_TICK_DELTA
        || now.wrapping_sub(state_changed) >= MAX_SAFE_CHANGE_TICK_DELTA
    {
        return false;
    }
    BEHAVIOR_PAIR_CACHE.with(|cell| {
        let entries = cell.borrow();
        entries.iter().any(|e| {
            e.world_instance_id == world_instance_id
                && e.world_swap_epoch == world_swap_epoch
                && e.topology_epoch == topology_epoch
                && e.handle == handle
                && e.source_changed == source_changed
                && e.state_changed == state_changed
        })
    })
}

pub(super) fn record_behavior_pair_validated_parts(
    world_instance_id: u64,
    world_swap_epoch: u64,
    topology_epoch: u64,
    handle: EntityHandle,
    source_changed: u32,
    state_changed: u32,
) {
    let entry = BehaviorPairCacheEntry {
        world_instance_id,
        world_swap_epoch,
        topology_epoch,
        handle,
        source_changed,
        state_changed,
    };
    BEHAVIOR_PAIR_CACHE.with(|cell| {
        let mut entries = cell.borrow_mut();
        if let Some(slot) = entries
            .iter_mut()
            .find(|e| e.world_instance_id == entry.world_instance_id && e.handle == entry.handle)
        {
            *slot = entry;
            return;
        }
        if entries.len() >= MAX_PAIR_CACHE_ENTRIES {
            entries.remove(0);
        }
        entries.push(entry);
    });
}

fn is_behavior_pair_cached(world: &EngineWorld, handle: EntityHandle) -> bool {
    let Some(source_changed) = world.component_last_changed_by_handle::<Behavior>(handle) else {
        return false;
    };
    let Some(state_changed) = world.component_last_changed_by_handle::<BehaviorState>(handle)
    else {
        return false;
    };
    is_behavior_pair_cached_parts(
        world.world_instance_id(),
        world.world_swap_epoch(),
        world.topology_epoch(),
        world.ecs_change_tick(),
        handle,
        source_changed,
        state_changed,
    )
}

fn record_behavior_pair_validated(world: &EngineWorld, handle: EntityHandle) {
    let Some(source_changed) = world.component_last_changed_by_handle::<Behavior>(handle) else {
        return;
    };
    let Some(state_changed) = world.component_last_changed_by_handle::<BehaviorState>(handle)
    else {
        return;
    };
    record_behavior_pair_validated_parts(
        world.world_instance_id(),
        world.world_swap_epoch(),
        world.topology_epoch(),
        handle,
        source_changed,
        state_changed,
    );
}

fn empty_behavior_state() -> BehaviorState {
    BehaviorState {
        hierarchy: Vec::new(),
        last_transition_owner: None,
        source_hash: String::new(),
        state: String::new(),
        previous: None,
        entered_tick: 0,
        elapsed_ticks: 0,
        paused: false,
        entry_pending: false,
        transitions: 0,
        parameters: BTreeMap::new(),
        previous_input: BTreeMap::new(),
        decisions: Vec::new(),
        evaluated_state: String::new(),
        last_transition: None,
        reason: String::new(),
    }
}

#[inline]
fn write_string_in_place(dst: &mut String, src: &str) {
    if dst.as_str() != src {
        dst.clear();
        dst.push_str(src);
    }
}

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
                if !is_behavior_pair_cached(world, handle) {
                    let source = world.get_by_handle::<Behavior>(handle).unwrap();
                    let s = world
                        .get_by_handle::<BehaviorState>(handle)
                        .ok_or("Behavior state missing")?;
                    validation::validate_pair(source, s)?;
                    record_behavior_pair_validated(world, handle);
                }

                let entry_pending = world
                    .get_by_handle::<BehaviorState>(handle)
                    .ok_or("Behavior state missing")?
                    .entry_pending;

                if entry_pending {
                    let id = world.entity_id(handle).unwrap().to_owned();
                    let source = world.get_by_handle::<Behavior>(handle).unwrap().clone();
                    let state = std::mem::replace(
                        world.get_mut_by_handle::<BehaviorState>(handle).unwrap(),
                        empty_behavior_state(),
                    );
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
                    record_behavior_pair_validated(world, handle);
                    continue;
                }

                // Single-pass zero-clone steady-state evaluation: borrows `&Behavior` directly
                // from `world` and moves `BehaviorState` out with `mem::replace`. Only clones
                // `Behavior` if a transition is actually selected on this tick.
                step_one_steady_state(world, handle, &registry, &ordinary, context)?;
                record_behavior_pair_validated(world, handle);
            }
        }
    }
    regions::update(world, context, &delivered)?;
    tree::update(world, context, &ordinary)
}

/// Single-pass steady-state update when `!entry_pending`:
/// - Zero `Behavior` clone and zero `BehaviorState` clone on idle/paused ticks.
/// - Reuses `BehaviorState.decisions` `String` buffers in place.
/// - Only clones `Behavior` on ticks where a transition actually fires so
///   `execute_calls` can borrow `&mut EngineWorld`.
fn step_one_steady_state(
    world: &mut EngineWorld,
    handle: EntityHandle,
    registry: &BehaviorRegistry,
    delivered: &[BehaviorSignal],
    context: &TickContext,
) -> Result<(), String> {
    let id_is_active = world.is_entity_active(world.entity_id(handle).unwrap());
    let (paused, has_inputs) = {
        let source = world.get_by_handle::<Behavior>(handle).unwrap();
        let state = world.get_by_handle::<BehaviorState>(handle).unwrap();
        (state.paused, input_action_refs(source).next().is_some())
    };
    if paused || !id_is_active {
        if has_inputs {
            let updates: Vec<(String, f32)> = {
                let source = world.get_by_handle::<Behavior>(handle).unwrap();
                input_action_refs(source)
                    .map(|action| (action.to_owned(), context.input.action(action)))
                    .collect()
            };
            let state = world.get_mut_by_handle::<BehaviorState>(handle).unwrap();
            for (action, value) in updates {
                if let Some(slot) = state.previous_input.get_mut(&action) {
                    *slot = value;
                } else {
                    state.previous_input.insert(action, value);
                }
            }
        }
        return Ok(());
    }

    let mut state = std::mem::replace(
        world.get_mut_by_handle::<BehaviorState>(handle).unwrap(),
        empty_behavior_state(),
    );

    // Phase 1: Evaluate all triggers/conditions in a single pass borrowing `&Behavior` (zero clone).
    let eval_result: Result<Option<(String, usize)>, String> = (|| {
        let id = world.entity_id(handle).unwrap();
        let source = world.get_by_handle::<Behavior>(handle).unwrap();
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
        let node = source
            .states
            .iter()
            .find(|node| node.name == state.state)
            .ok_or("Behavior state missing")?;
        let order = hierarchy::candidates(source, &node.name)?;
        write_string_in_place(&mut state.evaluated_state, &node.name);
        let hier_enabled = hierarchy::enabled(source);
        let mut selected: Option<(String, usize)> = None;
        let mut decision_count = 0usize;
        for (owner, index, transition) in order {
            let elapsed_ticks = state
                .hierarchy
                .iter()
                .find(|f| f.state == owner.name)
                .map_or(state.elapsed_ticks, |f| f.elapsed_ticks);
            if decision_count >= state.decisions.len() {
                state.decisions.push(BehaviorDecision {
                    state: None,
                    transition: 0,
                    eligible: false,
                    reason: String::new(),
                });
            }
            let mut reason_buf = std::mem::take(&mut state.decisions[decision_count].reason);
            let mut eligible = trigger_into(
                world,
                &TriggerContext {
                    owner: id,
                    source,
                    parameters: &state.parameters,
                    elapsed_ticks,
                    previous_input: &previous_input,
                    signals: delivered,
                    context,
                },
                &transition.trigger,
                &mut reason_buf,
            )?;
            if eligible {
                for (condition_index, call) in transition.conditions.iter().enumerate() {
                    if !registry.evaluate(world, id, source, &state, call, context)? {
                        eligible = false;
                        reason_buf.clear();
                        let _ = write!(
                            reason_buf,
                            "condition {condition_index} ({}) returned false",
                            call.capability
                        );
                        break;
                    }
                }
            }
            let slot = &mut state.decisions[decision_count];
            if hier_enabled {
                match &mut slot.state {
                    Some(existing) => write_string_in_place(existing, &owner.name),
                    None => slot.state = Some(owner.name.clone()),
                }
            } else {
                slot.state = None;
            }
            slot.transition = index as u32;
            slot.eligible = eligible;
            slot.reason = reason_buf;
            decision_count += 1;
            if eligible {
                selected = Some((owner.name.clone(), index));
                break;
            }
        }
        state.decisions.truncate(decision_count);
        Ok(selected)
    })();

    let selected = match eval_result {
        Ok(selected) => selected,
        Err(err) => {
            *world.get_mut_by_handle::<BehaviorState>(handle).unwrap() = state;
            return Err(err);
        }
    };

    // Idle fast path: no transition fired, zero `Behavior` clone, zero `execute_calls`.
    let Some((owner_name, index)) = selected else {
        let res = (|| -> Result<(), String> {
            hierarchy::increment(&mut state.hierarchy)?;
            state.elapsed_ticks = state
                .elapsed_ticks
                .checked_add(1)
                .filter(|value| *value <= MAX_TICK)
                .ok_or("Behavior timer overflow")?;
            Ok(())
        })();
        *world.get_mut_by_handle::<BehaviorState>(handle).unwrap() = state;
        return res;
    };

    // Phase 2: Transition fired; clone `Behavior` so `execute_calls` can borrow `&mut EngineWorld`.
    let id = world.entity_id(handle).unwrap().to_owned();
    let source = world.get_by_handle::<Behavior>(handle).unwrap().clone();
    let owner = source
        .states
        .iter()
        .find(|n| n.name == owner_name)
        .ok_or("Transition owner not active")?;
    let transition = &owner.transitions[index];
    let exec_ctx = ExecuteCallsContext {
        registry,
        owner: &id,
        source: &source,
        context,
        region: None,
    };
    let old_path = hierarchy::path(&source, &state.state)?;
    let destination = hierarchy::leaf(&source, &transition.to)?;
    let new_path = hierarchy::path(&source, &destination.name)?;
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
    write_string_in_place(&mut state.state, &destination.name);
    state.previous = Some(old.clone());
    state.entered_tick = context.tick;
    state.elapsed_ticks = 0;
    state.last_transition_owner = hierarchy::enabled(&source).then(|| owner.name.clone());
    if hierarchy::enabled(&source) {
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
    world.emit("behavior.transition", &id, None, &state.reason);
    validation::validate_behavior_state(&state)?;
    if let Some(current) = world.get_mut_by_handle::<BehaviorState>(handle) {
        *current = state;
    } else {
        world.insert(&id, state)?;
    }
    Ok(())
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
        write_string_in_place(&mut state.reason, "initial entry");
    }
    let order = hierarchy::candidates(source, &node.name)?;
    write_string_in_place(&mut state.evaluated_state, &node.name);
    let hier_enabled = hierarchy::enabled(source);
    let mut selected = None;
    let mut decision_count = 0usize;
    for (owner, index, transition) in order {
        let elapsed_ticks = state
            .hierarchy
            .iter()
            .find(|f| f.state == owner.name)
            .map_or(state.elapsed_ticks, |f| f.elapsed_ticks);
        if decision_count >= state.decisions.len() {
            state.decisions.push(BehaviorDecision {
                state: None,
                transition: 0,
                eligible: false,
                reason: String::new(),
            });
        }
        let mut reason_buf = std::mem::take(&mut state.decisions[decision_count].reason);
        let mut eligible = trigger_into(
            world,
            &TriggerContext {
                owner: id,
                source,
                parameters: &state.parameters,
                elapsed_ticks,
                previous_input: &previous_input,
                signals: delivered,
                context,
            },
            &transition.trigger,
            &mut reason_buf,
        )?;
        if eligible {
            for (condition_index, call) in transition.conditions.iter().enumerate() {
                if !registry.evaluate(world, id, source, &state, call, context)? {
                    eligible = false;
                    reason_buf.clear();
                    let _ = write!(
                        reason_buf,
                        "condition {condition_index} ({}) returned false",
                        call.capability
                    );
                    break;
                }
            }
        }
        let slot = &mut state.decisions[decision_count];
        if hier_enabled {
            match &mut slot.state {
                Some(existing) => write_string_in_place(existing, &owner.name),
                None => slot.state = Some(owner.name.clone()),
            }
        } else {
            slot.state = None;
        }
        slot.transition = index as u32;
        slot.eligible = eligible;
        slot.reason = reason_buf;
        decision_count += 1;
        if eligible {
            selected = Some((owner, index, transition));
            break;
        }
    }
    state.decisions.truncate(decision_count);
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
        // owner's parameters. Resolve arguments first, move state into the world
        // without cloning for ordinary FSMs, execute, and move state back out.
        let (execute, target, args) = registry
            .prepare_command(owner, source, &state.parameters, call)
            .map_err(|error| {
                let lane = region
                    .map(|name| format!(" region {name}"))
                    .unwrap_or_default();
                format!(
                    "Behavior {owner}{lane} state {} command {index} ({}): {error}",
                    state.state, call.capability
                )
            })?;
        if region.is_none() {
            validation::validate_behavior_state(state)?;
            let mut moved = std::mem::replace(state, empty_behavior_state());
            let active_state_name = moved.state.clone();
            if let Some(slot) = world.get_mut::<BehaviorState>(owner) {
                std::mem::swap(slot, &mut moved);
            } else {
                world.insert(owner, moved)?;
            }
            execute(world, &target, &args, context).map_err(|error| {
                format!(
                    "Behavior {owner} state {active_state_name} command {index} ({}): {error}",
                    call.capability
                )
            })?;
            let next = world
                .get_mut::<BehaviorState>(owner)
                .ok_or("Behavior state missing")?;
            *state = std::mem::replace(next, empty_behavior_state());
        } else {
            regions::publish_state(world, owner, region, state.clone())?;
            execute(world, &target, &args, context).map_err(|error| {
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
    }
    Ok(())
}
pub(super) struct TriggerContext<'a> {
    pub(super) owner: &'a str,
    pub(super) source: &'a Behavior,
    pub(super) parameters: &'a BTreeMap<String, BehaviorValue>,
    pub(super) elapsed_ticks: u64,
    pub(super) previous_input: &'a BTreeMap<String, f32>,
    pub(super) signals: &'a [BehaviorSignal],
    pub(super) context: &'a TickContext,
}

/// Evaluate trigger eligibility with zero diagnostic string formatting (used by
/// `BehaviorTree` wait nodes and fast idle pre-checks).
pub(super) fn trigger_matched(
    world: &EngineWorld,
    ctx: &TriggerContext<'_>,
    trigger: &BehaviorTrigger,
) -> Result<bool, String> {
    let TriggerContext {
        owner,
        source,
        parameters,
        elapsed_ticks,
        previous_input,
        signals,
        context,
    } = *ctx;
    Ok(match trigger {
        BehaviorTrigger::Always => true,
        BehaviorTrigger::After { ticks } => {
            let BehaviorValue::Integer(ticks) = ticks.resolve(parameters)? else {
                return Err("Behavior timer type changed".into());
            };
            elapsed_ticks >= ticks as u64
        }
        BehaviorTrigger::Signal {
            name,
            source: binding,
        } => {
            let expected = binding
                .as_deref()
                .map(|binding| registry::resolve_target(owner, source, Some(binding)))
                .transpose()?;
            signals.iter().any(|signal| {
                signal.name == *name
                    && signal
                        .target
                        .as_deref()
                        .is_none_or(|target| target == owner)
                    && expected
                        .as_ref()
                        .is_none_or(|source| source == &signal.source)
            })
        }
        BehaviorTrigger::Input {
            action,
            edge,
            threshold,
        } => {
            let current = context.input.action(action) > *threshold;
            let previous = previous_input.get(action).copied().unwrap_or(0.) > *threshold;
            match edge {
                BehaviorInputEdge::Held => current,
                BehaviorInputEdge::Pressed => current && !previous,
                BehaviorInputEdge::Released => !current && previous,
            }
        }
        BehaviorTrigger::SequenceMarker {
            source: binding,
            name,
        } => {
            let target = registry::resolve_target(owner, source, Some(binding))?;
            crate::last_sequence_cues(world).is_some_and(|frame| {
                context.tick.checked_sub(1) == Some(frame.tick)
                    && frame.deliveries.iter().any(|delivery| {
                        delivery.owner == target
                            && matches!(
                                &delivery.action,
                                crate::SequenceCueKind::Marker { name: marker } if marker == name
                            )
                    })
            })
        }
    })
}

/// Evaluate trigger eligibility and write the diagnostic reason into an existing
/// `String` buffer in place (zero steady-state heap allocations).
pub(super) fn trigger_into(
    world: &EngineWorld,
    ctx: &TriggerContext<'_>,
    trigger: &BehaviorTrigger,
    out_reason: &mut String,
) -> Result<bool, String> {
    let TriggerContext {
        owner,
        source,
        parameters,
        elapsed_ticks,
        previous_input,
        signals,
        context,
    } = *ctx;
    out_reason.clear();
    let matched = match trigger {
        BehaviorTrigger::Always => {
            out_reason.push_str("always");
            true
        }
        BehaviorTrigger::After { ticks } => {
            let BehaviorValue::Integer(ticks) = ticks.resolve(parameters)? else {
                return Err("Behavior timer type changed".into());
            };
            let matched = elapsed_ticks >= ticks as u64;
            if matched {
                let _ = write!(out_reason, "timer {elapsed_ticks}/{ticks} ticks");
            } else {
                let _ = write!(out_reason, "waiting: timer {elapsed_ticks}/{ticks} ticks");
            }
            matched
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
            if matched {
                out_reason.push_str("signal ");
                out_reason.push_str(name);
            } else {
                out_reason.push_str("waiting: signal ");
                out_reason.push_str(name);
            }
            matched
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
            if matched {
                let _ = write!(out_reason, "input {action} {edge:?}");
            } else {
                let _ = write!(out_reason, "waiting: input {action} {edge:?}");
            }
            matched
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
            if matched {
                let _ = write!(out_reason, "sequence {binding} marker {name}");
            } else {
                let _ = write!(out_reason, "waiting: sequence {binding} marker {name}");
            }
            matched
        }
    };
    Ok(matched)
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

#[cfg(test)]
mod runtime_perf_tests {
    use super::*;
    use engine_core::{EngineBuilder, InputState};
    use engine_model::{EntityDef, Scene};
    use std::collections::BTreeMap;

    #[test]
    fn behavior_steady_state_caches_pair_validation_reuses_decision_strings_and_catches_edits() {
        const SCENE_ID: &str = "b9000000-0000-4000-8000-000000000000";
        const OWNER_ID: &str = "b9000000-0000-4000-8000-000000000001";
        let behavior: Behavior = serde_json::from_value(serde_json::json!({
            "initial": "idle",
            "states": [
                {
                    "name": "idle",
                    "transitions": [{
                        "to": "active",
                        "trigger": {"kind": "after", "ticks": {"kind": "literal", "value": {"type": "integer", "value": 10}}}
                    }]
                },
                {
                    "name": "active",
                    "transitions": [{
                        "to": "idle",
                        "trigger": {"kind": "after", "ticks": {"kind": "literal", "value": {"type": "integer", "value": 5}}}
                    }]
                }
            ]
        }))
        .unwrap();
        let scene = Scene {
            schema_version: 1,
            id: SCENE_ID.into(),
            label: "Behavior Steady State".into(),
            entities: BTreeMap::from([(
                OWNER_ID.into(),
                EntityDef {
                    label: "Owner".into(),
                    parent: None,
                    components: BTreeMap::from([(BEHAVIOR.into(), serde_json::json!(behavior))]),
                },
            )]),
        };
        let build_parallel = || {
            let mut builder = EngineBuilder::new();
            builder.add_plugin(crate::FeaturesPlugin).unwrap();
            builder.build(scene.clone(), 42).unwrap()
        };
        let build_serial_custom = || {
            let mut builder = EngineBuilder::new();
            let mut registry = BehaviorRegistry::builtin();
            registry
                .register_condition(
                    BehaviorCapabilityDescriptor {
                        name: "test.custom_noop".into(),
                        version: 1,
                        description: "No-op custom condition to exercise serial fallback.".into(),
                        arguments: BTreeMap::new(),
                        required_component: None,
                        reads: Vec::new(),
                        writes: Vec::new(),
                    },
                    |_: &serde_json::Value| Ok(()),
                    |_, _, _: &serde_json::Value| Ok(()),
                    |_, _, _: &serde_json::Value, _| Ok(true),
                )
                .unwrap();
            registry.install(&mut builder).unwrap();
            builder.add_plugin(crate::FeaturesPlugin).unwrap();
            builder.build(scene.clone(), 42).unwrap()
        };
        let mut engine = build_parallel();
        let mut control = build_serial_custom();
        engine.step(InputState::default()).unwrap();
        control.step(InputState::default()).unwrap();

        let handle = engine.world().entity_handle(OWNER_ID).unwrap();
        let control_handle = control.world().entity_handle(OWNER_ID).unwrap();
        assert!(
            is_behavior_pair_cached(engine.world(), handle),
            "Pair validation should be cached after tick 1 (parallel)"
        );
        assert!(
            is_behavior_pair_cached(control.world(), control_handle),
            "Pair validation should be cached after tick 1 (serial fallback)"
        );
        // Tick 2 warms the waiting reason buffer; subsequent idle ticks on the serial
        // in-place path must reuse its allocation in place, and parallel mode must stay
        // 100% bit-identical to the serial path.
        engine.step(InputState::default()).unwrap();
        control.step(InputState::default()).unwrap();
        let reason_ptr = control
            .world()
            .get::<BehaviorState>(OWNER_ID)
            .unwrap()
            .decisions[0]
            .reason
            .as_ptr();
        let reason_cap = control
            .world()
            .get::<BehaviorState>(OWNER_ID)
            .unwrap()
            .decisions[0]
            .reason
            .capacity();

        for tick in 2..18 {
            engine.step(InputState::default()).unwrap();
            control.step(InputState::default()).unwrap();
            assert_eq!(
                engine.state_hash().unwrap(),
                control.state_hash().unwrap(),
                "parallel vs serial fallback determinism mismatch at tick {tick}"
            );
            assert!(is_behavior_pair_cached(engine.world(), handle));
            assert!(is_behavior_pair_cached(control.world(), control_handle));
            if tick < 9 {
                let st = engine.world().get::<BehaviorState>(OWNER_ID).unwrap();
                assert_eq!(st.state, "idle");
                assert!(st.decisions[0].reason.starts_with("waiting: timer "));
                let serial_st = control.world().get::<BehaviorState>(OWNER_ID).unwrap();
                assert_eq!(serial_st.state, "idle");
                assert_eq!(serial_st.decisions[0].reason.as_ptr(), reason_ptr);
                assert_eq!(serial_st.decisions[0].reason.capacity(), reason_cap);
                assert!(serial_st.decisions[0].reason.starts_with("waiting: timer "));
            }
        }
        assert_eq!(
            engine.world().get::<BehaviorState>(OWNER_ID).unwrap().state,
            "idle"
        );
        assert!(
            engine
                .world()
                .get::<BehaviorState>(OWNER_ID)
                .unwrap()
                .transitions
                >= 2
        );

        // Mutating Behavior source invalidates the revision cache immediately.
        let bad = engine.edited_candidate(|world| {
            world.get_mut::<Behavior>(OWNER_ID).unwrap().initial = "active".into();
            Ok(())
        });
        assert!(
            bad.is_err() || !is_behavior_pair_cached(bad.as_ref().unwrap().world(), handle),
            "Edited Behavior must not reuse stale pair validation cache"
        );
    }
}
