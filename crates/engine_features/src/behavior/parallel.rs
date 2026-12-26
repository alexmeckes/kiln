//! Parallel-write execution for `features.behavior` when all registered
//! capabilities are builtin (no custom raw-`&mut EngineWorld` capabilities).
//!
//! Reads world state strictly through `ReadWorld` (enforcing declared access
//! boundaries) and stages all mutations and events into `ParallelWriteBuffer`,
//! producing 100% bit-identical state hashes and checkpoints vs `runtime::update`.

use super::*;
use crate::{
    ANIMATION_OBSERVATIONS, ANIMATION_PARAMETERS, AUDIO_MIXER, AnimationBlendGraph,
    AnimationBlendState, AnimationController, AnimationObservationFrame,
    AnimationObservationStream, AnimationObservations, AnimationOccurrence,
    AnimationOccurrenceKind, AnimationParameter, AnimationParameters, AnimationProducer,
    AudioMixer, AudioMixerState, AudioPlayOptions, LevelMap, MAX_PARTICLE_BURSTS,
    MAX_WORLD_PARTICLES, ParticleBurst, ParticleEmitter, ParticleState, Rig, RigBlend, RigState,
    SEQUENCE, SEQUENCE_CUES, Sequence, SequenceCueFrame, SequenceState, SequenceTrack,
    SequenceValue, SpriteAnimation, SpriteAnimationClip, SpriteAnimationState, TileAnimationState,
    TrailEmitter, TrailState, UiLocale, UiLocaleState, UiLocalized,
    sequence_targets::{SequenceTargetRegistry, StagedTargetWrites},
    validate_level_map,
};
use engine_core::{
    EngineWorld, GpuParticleEmitter, GpuParticleState, MAX_TICK, ParallelWriteBuffer, ReadWorld,
    TickContext, Transform,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

/// Fast-path dormancy predicate for `features.behavior`.
/// Skips worker-pool dispatch completely when no behavior entities exist and no
/// pending signals need draining.
pub(super) fn is_active(world: &EngineWorld, _context: &TickContext) -> bool {
    world.has_component_type::<Behavior>()
        || world.has_component_type::<BehaviorTree>()
        || world.has_component_type::<BehaviorRegions>()
        || world
            .resource::<BehaviorSignals>()
            .is_some_and(|queue| !queue.pending.is_empty())
}

#[derive(Default)]
struct ParallelBehaviorStage {
    behavior_states: BTreeMap<String, BehaviorState>,
    regions_states: BTreeMap<String, BehaviorRegionsState>,
    tree_states: BTreeMap<String, BehaviorTreeState>,
    signals: Option<BehaviorSignals>,
    sequence_states: BTreeMap<String, SequenceState>,
    sequence_targets: StagedTargetWrites,
    particle_states: BTreeMap<String, ParticleState>,
    gpu_particle_states: BTreeMap<String, GpuParticleState>,
    trail_states: BTreeMap<String, TrailState>,
    audio_states: BTreeMap<String, AudioMixerState>,
    animation_params: BTreeMap<String, AnimationParameters>,
    ui_locale_states: BTreeMap<String, UiLocaleState>,
    sprite_anim_states: BTreeMap<String, SpriteAnimationState>,
    tile_anim_states: BTreeMap<String, TileAnimationState>,
    rig_states: BTreeMap<String, RigState>,
    animation_observations: BTreeMap<String, AnimationObservations>,
}

impl ParallelBehaviorStage {
    fn behavior_state<'a>(
        &'a self,
        world: &'a ReadWorld<'_>,
        id: &str,
    ) -> Result<Option<&'a BehaviorState>, String> {
        if let Some(staged) = self.behavior_states.get(id) {
            return Ok(Some(staged));
        }
        world.get::<BehaviorState>(id)
    }

    fn regions_state<'a>(
        &'a self,
        world: &'a ReadWorld<'_>,
        id: &str,
    ) -> Result<Option<&'a BehaviorRegionsState>, String> {
        if let Some(staged) = self.regions_states.get(id) {
            return Ok(Some(staged));
        }
        world.get::<BehaviorRegionsState>(id)
    }

    fn tree_state<'a>(
        &'a self,
        world: &'a ReadWorld<'_>,
        id: &str,
    ) -> Result<Option<&'a BehaviorTreeState>, String> {
        if let Some(staged) = self.tree_states.get(id) {
            return Ok(Some(staged));
        }
        world.get::<BehaviorTreeState>(id)
    }

    fn ensure_signals(&mut self, world: &ReadWorld<'_>) -> Result<&mut BehaviorSignals, String> {
        if self.signals.is_none() {
            let current = world
                .resource::<BehaviorSignals>()?
                .ok_or("Behavior signal resource missing")?
                .clone();
            self.signals = Some(current);
        }
        Ok(self.signals.as_mut().unwrap())
    }

    fn commit(self, out: &mut ParallelWriteBuffer<'_>) -> Result<(), String> {
        if let Some(signals) = self.signals {
            out.set_resource(signals)?;
        }
        if !self.behavior_states.is_empty() {
            out.set_components(self.behavior_states.into_iter().collect())?;
        }
        if !self.regions_states.is_empty() {
            out.set_components(self.regions_states.into_iter().collect())?;
        }
        if !self.tree_states.is_empty() {
            out.set_components(self.tree_states.into_iter().collect())?;
        }
        self.sequence_targets.commit(out)?;
        if !self.sequence_states.is_empty() {
            out.set_components(self.sequence_states.into_iter().collect())?;
        }
        if !self.particle_states.is_empty() {
            out.set_components(self.particle_states.into_iter().collect())?;
        }
        if !self.gpu_particle_states.is_empty() {
            out.set_components(self.gpu_particle_states.into_iter().collect())?;
        }
        if !self.trail_states.is_empty() {
            out.set_components(self.trail_states.into_iter().collect())?;
        }
        if !self.audio_states.is_empty() {
            out.set_components(self.audio_states.into_iter().collect())?;
        }
        if !self.animation_params.is_empty() {
            out.set_components(self.animation_params.into_iter().collect())?;
        }
        if !self.ui_locale_states.is_empty() {
            out.set_components(self.ui_locale_states.into_iter().collect())?;
        }
        if !self.sprite_anim_states.is_empty() {
            out.set_components(self.sprite_anim_states.into_iter().collect())?;
        }
        if !self.tile_anim_states.is_empty() {
            out.set_components(self.tile_anim_states.into_iter().collect())?;
        }
        if !self.rig_states.is_empty() {
            out.set_components(self.rig_states.into_iter().collect())?;
        }
        if !self.animation_observations.is_empty() {
            out.set_components(self.animation_observations.into_iter().collect())?;
        }
        Ok(())
    }
}

pub(super) fn update_parallel(
    world: &ReadWorld<'_>,
    context: &TickContext,
    out: &mut ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    let mut stage = ParallelBehaviorStage::default();

    let queue = world
        .resource::<BehaviorSignals>()?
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
        let any_drained = queue
            .pending
            .iter()
            .any(|signal| signal.delivery_tick <= context.tick);
        if any_drained {
            let mut next_queue = queue.clone();
            next_queue
                .pending
                .retain(|signal| signal.delivery_tick > context.tick);
            stage.signals = Some(next_queue);
        }
        let ordinary: Vec<_> = delivered
            .iter()
            .filter(|s| s.region.is_none())
            .cloned()
            .collect();
        (delivered, ordinary)
    };

    if world.has_component_type::<Behavior>() {
        let handles: Vec<engine_core::EntityHandle> =
            world.iter_handles::<Behavior>()?.map(|(h, _)| h).collect();
        if !handles.is_empty() {
            let registry = world
                .extension::<BehaviorRegistry>()
                .cloned()
                .ok_or("Behavior registry missing")?;
            for handle in handles {
                let id = world
                    .entity_id(handle)?
                    .ok_or("Behavior entity missing")?
                    .to_owned();
                let source = world.get_by_handle::<Behavior>(handle)?.unwrap();
                let staged_present = stage.behavior_states.contains_key(&id);
                let current_state = stage
                    .behavior_state(world, &id)?
                    .ok_or("Behavior state missing")?;
                let pair_cached = if !staged_present
                    && let (Some(src_tick), Some(st_tick)) = (
                        world.component_last_changed_by_handle::<Behavior>(handle)?,
                        world.component_last_changed_by_handle::<BehaviorState>(handle)?,
                    ) {
                    runtime::is_behavior_pair_cached_parts(
                        world.world_instance_id(),
                        world.world_swap_epoch(),
                        world.topology_epoch(),
                        world.ecs_change_tick(),
                        handle,
                        src_tick,
                        st_tick,
                    )
                } else {
                    false
                };
                if !pair_cached {
                    validation::validate_pair(source, current_state)?;
                }
                let mut state = current_state.clone();
                let next_state = step_one_parallel(
                    world,
                    &mut stage,
                    out,
                    &mut state,
                    &StepOneParallelCtx {
                        id: &id,
                        source,
                        registry: &registry,
                        delivered: &ordinary,
                        context,
                        region: None,
                        paused: false,
                    },
                )?;
                if next_state {
                    validation::validate_behavior_state(&state)?;
                    stage.behavior_states.insert(id, state);
                    if let Some(src_tick) =
                        world.component_last_changed_by_handle::<Behavior>(handle)?
                    {
                        runtime::record_behavior_pair_validated_parts(
                            world.world_instance_id(),
                            world.world_swap_epoch(),
                            world.topology_epoch(),
                            handle,
                            src_tick,
                            world.ecs_change_tick(),
                        );
                    }
                } else if !pair_cached
                    && let (Some(src_tick), Some(st_tick)) = (
                        world.component_last_changed_by_handle::<Behavior>(handle)?,
                        world.component_last_changed_by_handle::<BehaviorState>(handle)?,
                    )
                {
                    runtime::record_behavior_pair_validated_parts(
                        world.world_instance_id(),
                        world.world_swap_epoch(),
                        world.topology_epoch(),
                        handle,
                        src_tick,
                        st_tick,
                    );
                }
            }
        }
    }

    update_regions_parallel(world, &mut stage, out, context, &delivered)?;
    update_trees_parallel(world, &mut stage, out, context, &ordinary)?;
    stage.commit(out)
}

struct StepOneParallelCtx<'a> {
    id: &'a str,
    source: &'a Behavior,
    registry: &'a BehaviorRegistry,
    delivered: &'a [BehaviorSignal],
    context: &'a TickContext,
    region: Option<&'a str>,
    paused: bool,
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

#[inline]
fn write_string_in_place(dst: &mut String, src: &str) {
    if dst.as_str() != src {
        dst.clear();
        dst.push_str(src);
    }
}

#[allow(clippy::too_many_arguments)]
fn trigger_into_read(
    world: &ReadWorld<'_>,
    owner: &str,
    source: &Behavior,
    parameters: &BTreeMap<String, BehaviorValue>,
    elapsed_ticks: u64,
    previous_input: &BTreeMap<String, f32>,
    signals: &[BehaviorSignal],
    context: &TickContext,
    trigger: &BehaviorTrigger,
    out_reason: &mut String,
) -> Result<bool, String> {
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
                    && expected.as_ref().is_none_or(|src| src == &signal.source)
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
            let matched = if world.is_resource_registered::<SequenceCueFrame>() {
                world.resource::<SequenceCueFrame>()?.is_some_and(|frame| {
                    context.tick.checked_sub(1) == Some(frame.tick)
                        && frame.deliveries.iter().any(|delivery| {
                            delivery.owner == target
                                && matches!(
                                    &delivery.action,
                                    crate::SequenceCueKind::Marker { name: marker } if marker == name
                                )
                        })
                })
            } else {
                false
            };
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

#[allow(clippy::too_many_arguments)]
fn trigger_matched_read(
    world: &ReadWorld<'_>,
    owner: &str,
    source: &Behavior,
    parameters: &BTreeMap<String, BehaviorValue>,
    elapsed_ticks: u64,
    previous_input: &BTreeMap<String, f32>,
    signals: &[BehaviorSignal],
    context: &TickContext,
    trigger: &BehaviorTrigger,
) -> Result<bool, String> {
    let mut dummy = String::new();
    trigger_into_read(
        world,
        owner,
        source,
        parameters,
        elapsed_ticks,
        previous_input,
        signals,
        context,
        trigger,
        &mut dummy,
    )
}

/// Returns `true` when `state` was mutated and must be published into `stage`.
fn step_one_parallel(
    world: &ReadWorld<'_>,
    stage: &mut ParallelBehaviorStage,
    out: &mut ParallelWriteBuffer<'_>,
    state: &mut BehaviorState,
    ctx: &StepOneParallelCtx<'_>,
) -> Result<bool, String> {
    let StepOneParallelCtx {
        id,
        source,
        registry,
        delivered,
        context,
        region,
        paused,
    } = *ctx;
    let has_inputs = input_action_refs(source).next().is_some();
    let mut dirty = false;
    let previous_input = if has_inputs {
        let prev = state.previous_input.clone();
        for action in input_action_refs(source) {
            let value = context.input.action(action);
            if let Some(slot) = state.previous_input.get_mut(action) {
                if slot.to_bits() != value.to_bits() {
                    *slot = value;
                    dirty = true;
                }
            } else {
                state.previous_input.insert(action.to_owned(), value);
                dirty = true;
            }
        }
        prev
    } else {
        BTreeMap::new()
    };
    if paused || state.paused || !world.is_entity_active(id)? {
        return Ok(dirty);
    }
    let node = source
        .states
        .iter()
        .find(|node| node.name == state.state)
        .ok_or("Behavior state missing")?;
    if state.entry_pending {
        for entry in hierarchy::path(source, &node.name)? {
            execute_calls_parallel(
                world,
                stage,
                out,
                registry,
                id,
                source,
                context,
                region,
                state,
                &entry.enter,
            )?;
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
        let mut eligible = trigger_into_read(
            world,
            id,
            source,
            &state.parameters,
            elapsed_ticks,
            &previous_input,
            delivered,
            context,
            &transition.trigger,
            &mut reason_buf,
        )?;
        if eligible {
            for (condition_index, call) in transition.conditions.iter().enumerate() {
                if !evaluate_condition_parallel(
                    world,
                    stage,
                    registry,
                    id,
                    source,
                    &state.parameters,
                    call,
                    context,
                )? {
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
            execute_calls_parallel(
                world, stage, out, registry, id, source, context, region, state, &exit.exit,
            )?;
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
            execute_calls_parallel(
                world,
                stage,
                out,
                registry,
                id,
                source,
                context,
                region,
                state,
                &entry.enter,
            )?;
        }
        if let Some(region) = region {
            out.emit(
                "behavior.region_transition",
                id,
                None,
                format!("{region}: {}", state.reason),
            );
        } else {
            out.emit("behavior.transition", id, None, state.reason.clone());
        }
    } else {
        hierarchy::increment(&mut state.hierarchy)?;
        state.elapsed_ticks = state
            .elapsed_ticks
            .checked_add(1)
            .filter(|value| *value <= MAX_TICK)
            .ok_or("Behavior timer overflow")?;
    }
    Ok(true)
}

#[allow(clippy::too_many_arguments)]
fn execute_calls_parallel(
    world: &ReadWorld<'_>,
    stage: &mut ParallelBehaviorStage,
    out: &mut ParallelWriteBuffer<'_>,
    registry: &BehaviorRegistry,
    owner: &str,
    source: &Behavior,
    context: &TickContext,
    region: Option<&str>,
    state: &mut BehaviorState,
    calls: &[BehaviorCall],
) -> Result<(), String> {
    for (index, call) in calls.iter().enumerate() {
        let (target, args) = registry
            .resolve_command_args(owner, source, &state.parameters, call)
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
            let active_state_name = state.state.clone();
            stage
                .behavior_states
                .insert(owner.to_owned(), state.clone());
            execute_builtin_command_parallel(
                world,
                stage,
                out,
                registry,
                &call.capability,
                &target,
                &args,
                context,
            )
            .map_err(|error| {
                format!(
                    "Behavior {owner} state {active_state_name} command {index} ({}): {error}",
                    call.capability
                )
            })?;
            *state = stage
                .behavior_states
                .get(owner)
                .cloned()
                .ok_or("Behavior state missing")?;
        } else {
            publish_region_state_staged(world, stage, owner, region, state.clone())?;
            execute_builtin_command_parallel(
                world,
                stage,
                out,
                registry,
                &call.capability,
                &target,
                &args,
                context,
            )
            .map_err(|error| {
                let lane = region
                    .map(|name| format!(" region {name}"))
                    .unwrap_or_default();
                format!(
                    "Behavior {owner}{lane} state {} command {index} ({}): {error}",
                    state.state, call.capability
                )
            })?;
            *state = read_region_state_staged(world, stage, owner, region)?;
        }
    }
    Ok(())
}

fn publish_region_state_staged(
    world: &ReadWorld<'_>,
    stage: &mut ParallelBehaviorStage,
    id: &str,
    region: Option<&str>,
    state: BehaviorState,
) -> Result<(), String> {
    validation::validate_behavior_state(&state)?;
    if let Some(name) = region {
        let source = world
            .get::<BehaviorRegions>(id)?
            .ok_or("Entity has no behavior regions")?;
        let mut group = stage
            .regions_state(world, id)?
            .ok_or("Behavior regions state missing")?
            .clone();
        regions::validate_pair_regions(source, &group)?;
        group
            .regions
            .iter_mut()
            .find(|r| r.name == name)
            .ok_or("Unknown behavior region")?
            .state = state;
        regions::validate_regions_state(&group)?;
        stage.regions_states.insert(id.to_owned(), group);
        Ok(())
    } else {
        stage.behavior_states.insert(id.to_owned(), state);
        Ok(())
    }
}

fn read_region_state_staged(
    world: &ReadWorld<'_>,
    stage: &ParallelBehaviorStage,
    id: &str,
    region: Option<&str>,
) -> Result<BehaviorState, String> {
    match region {
        None => {
            let source = world.get::<Behavior>(id)?.ok_or("Entity has no behavior")?;
            let state = stage
                .behavior_state(world, id)?
                .ok_or("Behavior state missing")?;
            validation::validate_pair(source, state)?;
            Ok(state.clone())
        }
        Some(name) => {
            let source = world
                .get::<BehaviorRegions>(id)?
                .ok_or("Entity has no behavior regions")?;
            let group = stage
                .regions_state(world, id)?
                .ok_or("Behavior regions state missing")?;
            regions::validate_pair_regions(source, group)?;
            group
                .regions
                .iter()
                .find(|r| r.name == name)
                .map(|r| r.state.clone())
                .ok_or("Unknown behavior region".into())
        }
    }
}

fn update_regions_parallel(
    world: &ReadWorld<'_>,
    stage: &mut ParallelBehaviorStage,
    out: &mut ParallelWriteBuffer<'_>,
    ctx: &TickContext,
    delivered: &[BehaviorSignal],
) -> Result<(), String> {
    if !world.has_component_type::<BehaviorRegions>() {
        return Ok(());
    }
    let ids = world.query::<BehaviorRegions>()?;
    if ids.is_empty() {
        return Ok(());
    }
    let registry = world
        .extension::<BehaviorRegistry>()
        .cloned()
        .ok_or("Behavior registry missing")?;
    for id in ids {
        let source = world.get::<BehaviorRegions>(&id)?.unwrap();
        for region in &source.regions {
            let group = stage
                .regions_state(world, &id)?
                .ok_or("Behavior regions state missing")?;
            regions::validate_pair_regions(source, group)?;
            let paused = group.paused;
            let mut state = group
                .regions
                .iter()
                .find(|r| r.name == region.name)
                .unwrap()
                .state
                .clone();
            let signals: Vec<_> = delivered
                .iter()
                .filter(|s| {
                    s.target.as_deref().is_none_or(|t| t == id)
                        && s.region.as_deref().is_none_or(|r| r == region.name)
                })
                .cloned()
                .collect();
            let dirty = step_one_parallel(
                world,
                stage,
                out,
                &mut state,
                &StepOneParallelCtx {
                    id: &id,
                    source: &region.behavior,
                    registry: &registry,
                    delivered: &signals,
                    context: ctx,
                    region: Some(&region.name),
                    paused,
                },
            )?;
            if dirty {
                publish_region_state_staged(world, stage, &id, Some(&region.name), state)?;
            }
        }
    }
    Ok(())
}

struct TreeParallelEval<'a, 'w, 'b> {
    world: &'a ReadWorld<'w>,
    stage: &'a mut ParallelBehaviorStage,
    out: &'a mut ParallelWriteBuffer<'b>,
    registry: &'a BehaviorRegistry,
    owner: &'a str,
    source: &'a BehaviorTree,
    adapter: Behavior,
    context: &'a TickContext,
    signals: &'a [BehaviorSignal],
    previous: BTreeMap<String, f32>,
}

impl TreeParallelEval<'_, '_, '_> {
    fn commands(
        &mut self,
        s: &mut BehaviorTreeState,
        calls: &[BehaviorCall],
    ) -> Result<(), String> {
        for call in calls {
            let (target, args) = self.registry.resolve_command_args(
                self.owner,
                &self.adapter,
                &s.parameters,
                call,
            )?;
            self.stage
                .tree_states
                .insert(self.owner.to_owned(), s.clone());
            execute_builtin_command_parallel(
                self.world,
                self.stage,
                self.out,
                self.registry,
                &call.capability,
                &target,
                &args,
                self.context,
            )?;
            let next_ref = self
                .stage
                .tree_state(self.world, self.owner)?
                .ok_or("Missing tree state")?;
            if next_ref.source_hash != s.source_hash
                || next_ref.admitted_tick != s.admitted_tick
                || next_ref.sampled_tick != s.sampled_tick
                || next_ref.cancelled != s.cancelled
                || next_ref.executing != s.executing
                || next_ref.previous_input != s.previous_input
                || next_ref.memory != s.memory
                || next_ref.visited != s.visited
            {
                return Err("Tree callback may change parameters/pause only; structural controls cannot reenter evaluation".into());
            }
            if next_ref.parameters != s.parameters {
                tree::tree_state_valid(next_ref)?;
                if next_ref.parameters.len() != self.source.parameters.len()
                    || self.source.parameters.iter().any(|(n, v)| {
                        next_ref
                            .parameters
                            .get(n)
                            .is_none_or(|p| p.value_type() != v.value_type())
                    })
                {
                    return Err("Tree source/parameters/memory do not match".into());
                }
                s.parameters = next_ref.parameters.clone();
            }
            s.paused = next_ref.paused;
        }
        Ok(())
    }

    fn condition(&self, s: &BehaviorTreeState, call: &BehaviorCall) -> Result<bool, String> {
        evaluate_condition_parallel(
            self.world,
            self.stage,
            self.registry,
            self.owner,
            &self.adapter,
            &s.parameters,
            call,
            self.context,
        )
    }

    fn reset(&self, s: &mut BehaviorTreeState, id: &str) {
        s.memory.insert(id.into(), BehaviorTreeMemory::default());
        for c in tree::tree_children(&self.source.nodes[id]) {
            self.reset(s, c);
        }
    }

    fn cancel_subtree(&mut self, s: &mut BehaviorTreeState, id: &str) -> Result<(), String> {
        if s.memory[id].status == BehaviorTreeStatus::Running
            && let BehaviorTreeNode::Task { cancel, .. } = &self.source.nodes[id]
        {
            self.commands(s, cancel)?;
        }
        for child in tree::tree_children(&self.source.nodes[id]) {
            self.cancel_subtree(s, child)?;
        }
        s.memory.insert(id.into(), BehaviorTreeMemory::default());
        Ok(())
    }

    fn visit(&mut self, s: &mut BehaviorTreeState, id: &str) -> Result<BehaviorTreeStatus, String> {
        use BehaviorTreeNode as Node;
        use BehaviorTreeStatus as Status;
        if s.visited.len() >= 32 || s.visited.iter().any(|n| n == id) {
            return Err("Tree visit budget exceeded".into());
        }
        s.visited.push(id.into());
        let old = s.memory[id].clone();
        if matches!(old.status, Status::Success | Status::Failure) {
            return Ok(old.status);
        }
        s.memory.get_mut(id).unwrap().status = Status::Running;
        let result = match &self.source.nodes[id] {
            Node::Sequence { children } | Node::Selector { children } => {
                let sequence = matches!(&self.source.nodes[id], Node::Sequence { .. });
                let exhausted = if sequence {
                    Status::Success
                } else {
                    Status::Failure
                };
                let mut result = exhausted;
                for (index, child) in children.iter().enumerate().skip(old.cursor as usize) {
                    s.memory.get_mut(id).unwrap().cursor = index as u32;
                    let child_status = self.visit(s, child)?;
                    if child_status == Status::Running || child_status != exhausted {
                        result = child_status;
                        break;
                    }
                    s.memory.get_mut(id).unwrap().cursor = index as u32 + 1;
                }
                result
            }
            Node::ReactiveSelector { branches } => {
                let mut selected = branches.len();
                for (index, branch) in branches.iter().enumerate() {
                    let mut eligible = true;
                    for condition in &branch.conditions {
                        if !self.condition(s, condition)? {
                            eligible = false;
                            break;
                        }
                    }
                    if eligible {
                        selected = index;
                        break;
                    }
                }
                if old.status == Status::Running && old.cursor as usize != selected {
                    self.cancel_subtree(s, &branches[old.cursor as usize].child)?;
                }
                s.memory.get_mut(id).unwrap().cursor = selected as u32;
                if selected == branches.len() {
                    Status::Failure
                } else {
                    self.visit(s, &branches[selected].child)?
                }
            }
            Node::ReactiveSequence { conditions, child } => {
                let mut eligible = true;
                for condition in conditions {
                    if !self.condition(s, condition)? {
                        eligible = false;
                        break;
                    }
                }
                if eligible {
                    self.visit(s, child)?
                } else {
                    if s.memory[child].status == Status::Running {
                        self.cancel_subtree(s, child)?;
                    }
                    Status::Failure
                }
            }
            Node::Parallel { children, success } => {
                let all = *success == BehaviorTreeParallelSuccess::All;
                let decisive = if all {
                    Status::Failure
                } else {
                    Status::Success
                };
                let exhausted = if all {
                    Status::Success
                } else {
                    Status::Failure
                };
                let mut result = exhausted;
                for child in children {
                    let status = self.visit(s, child)?;
                    if status == decisive {
                        result = decisive;
                        break;
                    }
                    if status == Status::Running {
                        result = Status::Running;
                    }
                }
                if result != Status::Running {
                    for child in children {
                        if s.memory[child].status == Status::Running {
                            self.cancel_subtree(s, child)?;
                        }
                    }
                }
                result
            }
            Node::Invert { child } => match self.visit(s, child)? {
                Status::Success => Status::Failure,
                Status::Failure => Status::Success,
                other => other,
            },
            Node::Repeat { child, count } => match self.visit(s, child)? {
                Status::Success => {
                    let m = s.memory.get_mut(id).unwrap();
                    m.cursor += 1;
                    if m.cursor == *count {
                        Status::Success
                    } else {
                        self.reset(s, child);
                        Status::Running
                    }
                }
                other => other,
            },
            Node::Condition { call } => {
                if self.condition(s, call)? {
                    Status::Success
                } else {
                    Status::Failure
                }
            }
            Node::Wait { trigger } => {
                let eligible = trigger_matched_read(
                    self.world,
                    self.owner,
                    &self.adapter,
                    &s.parameters,
                    old.elapsed_ticks,
                    &self.previous,
                    self.signals,
                    self.context,
                    trigger,
                )?;
                if eligible {
                    Status::Success
                } else {
                    Status::Running
                }
            }
            Node::Task {
                start,
                tick,
                cancel,
                success,
                failure,
                timeout_ticks,
            } => {
                if old.status == Status::Idle {
                    self.commands(s, start)?;
                }
                if old.elapsed_ticks >= u64::from(*timeout_ticks) {
                    self.commands(s, cancel)?;
                    Status::Failure
                } else {
                    self.commands(s, tick)?;
                    if failure
                        .as_ref()
                        .map(|c| self.condition(s, c))
                        .transpose()?
                        .unwrap_or(false)
                    {
                        Status::Failure
                    } else if success
                        .as_ref()
                        .map(|c| self.condition(s, c))
                        .transpose()?
                        .unwrap_or(true)
                    {
                        Status::Success
                    } else {
                        Status::Running
                    }
                }
            }
        };
        let m = s.memory.get_mut(id).unwrap();
        m.status = result;
        if result == Status::Running {
            m.elapsed_ticks = m
                .elapsed_ticks
                .checked_add(1)
                .filter(|v| *v <= MAX_TICK)
                .ok_or("Tree timer overflow")?;
        }
        Ok(result)
    }
}

fn update_trees_parallel(
    world: &ReadWorld<'_>,
    stage: &mut ParallelBehaviorStage,
    out: &mut ParallelWriteBuffer<'_>,
    context: &TickContext,
    signals: &[BehaviorSignal],
) -> Result<(), String> {
    if !world.has_component_type::<BehaviorTree>() {
        return Ok(());
    }
    let handles: Vec<engine_core::EntityHandle> = world
        .iter_handles::<BehaviorTree>()?
        .map(|(h, _)| h)
        .collect();
    if handles.is_empty() {
        return Ok(());
    }
    if handles.len() > 128 {
        return Err("At most128 behavior trees".into());
    }
    let registry = world
        .extension::<BehaviorRegistry>()
        .cloned()
        .ok_or("Missing behavior registry")?;
    for handle in handles {
        let id = world
            .entity_id(handle)?
            .ok_or("Missing tree entity")?
            .to_owned();
        let source = world.get_by_handle::<BehaviorTree>(handle)?.unwrap();
        let existing = stage.tree_state(world, &id)?.ok_or("Missing tree state")?;
        tree::tree_validate_pair(source, existing)?;
        let id_active = world.is_entity_active_by_handle(handle)?;
        let should_eval = !existing.paused
            && id_active
            && !existing.cancelled
            && !matches!(
                existing.memory[&source.root].status,
                BehaviorTreeStatus::Success | BehaviorTreeStatus::Failure
            );
        if !should_eval {
            if !existing.previous_input.is_empty() {
                let mut next = existing.clone();
                let mut changed = false;
                for (action, slot) in &mut next.previous_input {
                    let val = context.input.action(action);
                    if slot.to_bits() != val.to_bits() {
                        *slot = val;
                        changed = true;
                    }
                }
                if changed {
                    stage.tree_states.insert(id, next);
                }
            }
            continue;
        }
        let mut s = existing.clone();
        let previous = if !s.previous_input.is_empty() {
            let prev = s.previous_input.clone();
            for (action, slot) in &mut s.previous_input {
                *slot = context.input.action(action);
            }
            prev
        } else {
            BTreeMap::new()
        };
        s.visited.clear();
        s.executing = true;
        let eval_res = TreeParallelEval {
            world,
            stage,
            out,
            registry: &registry,
            owner: &id,
            source,
            adapter: tree::adapter(source),
            context,
            signals,
            previous,
        }
        .visit(&mut s, &source.root);
        s.executing = false;
        s.sampled_tick = context.tick;
        stage.tree_states.insert(id, s);
        eval_res?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn evaluate_condition_parallel(
    world: &ReadWorld<'_>,
    stage: &ParallelBehaviorStage,
    registry: &BehaviorRegistry,
    owner: &str,
    source: &Behavior,
    parameters: &BTreeMap<String, BehaviorValue>,
    call: &BehaviorCall,
    context: &TickContext,
) -> Result<bool, String> {
    let (descriptor, target, args) =
        registry.resolve_condition_args(owner, source, parameters, call)?;
    match call.capability.as_str() {
        "bool.true" => Ok(args["value"].as_bool().ok_or("Missing bool value")?),
        "number.greater" => {
            let left = args["left"].as_f64().ok_or("Missing left number")?;
            let right = args["right"].as_f64().ok_or("Missing right number")?;
            Ok(left > right)
        }
        "integer.greater" => {
            let left = args["left"].as_i64().ok_or("Missing left integer")?;
            let right = args["right"].as_i64().ok_or("Missing right integer")?;
            Ok(left > right)
        }
        "text.equals" => {
            let left = args["left"].as_str().ok_or("Missing left text")?;
            let right = args["right"].as_str().ok_or("Missing right text")?;
            Ok(left == right)
        }
        "sequence.playing" => {
            let expected = args["value"].as_bool().ok_or("Missing bool value")?;
            let state = stage
                .sequence_states
                .get(&target)
                .or(world.get::<SequenceState>(&target)?)
                .ok_or("Sequence state missing")?;
            Ok(state.playing == expected)
        }
        "gpu_particles.finished" => {
            if let Some(staged) = stage.gpu_particle_states.get(&target) {
                let emitter = &world
                    .get::<GpuParticleEmitter>(&target)?
                    .ok_or("No GPU particle emitter")?
                    .0;
                gpu_particles_finished_on_state(emitter, &staged.0)
            } else {
                world.query_with_read(engine_model::gpu_particles::GPU_PARTICLE_STATE, |raw| {
                    registry.evaluate_params(raw, owner, source, parameters, call, context)
                })
            }
        }
        "sprite.playing" => {
            let state = stage
                .sprite_anim_states
                .get(&target)
                .or(world.get::<SpriteAnimationState>(&target)?);
            Ok(state.is_some_and(|s| s.playing))
        }
        "sprite.clip" | "sprite.finished" => {
            let clip = args["clip"].as_str().ok_or("Missing clip")?;
            let finished = call.capability == "sprite.finished";
            let Some(state) = stage
                .sprite_anim_states
                .get(&target)
                .or(world.get::<SpriteAnimationState>(&target)?)
            else {
                return Ok(false);
            };
            let Some(clip_def) = world
                .get::<SpriteAnimation>(&target)?
                .and_then(|s| s.clips.get(clip))
            else {
                return Ok(false);
            };
            Ok(state.clip == clip
                && (!finished
                    || (!clip_def.looped && state.position_ticks == clip_def.duration_ticks())))
        }
        "sprite.marker" | "sprite.looped" | "sprite.finished_event" => {
            let clip = args["clip"].as_str().ok_or("Missing clip")?;
            let (kind, marker) = match call.capability.as_str() {
                "sprite.marker" => (
                    AnimationOccurrenceKind::Marker,
                    Some(args["marker"].as_str().ok_or("Missing marker")?),
                ),
                "sprite.looped" => (AnimationOccurrenceKind::Looped, None),
                _ => (AnimationOccurrenceKind::Finished, None),
            };
            let obs = stage
                .animation_observations
                .get(&target)
                .or(world.get::<AnimationObservations>(&target)?);
            Ok(animation_occurred_on_obs(
                obs,
                AnimationProducer::Sprite,
                clip,
                kind,
                marker,
                context.tick,
            ))
        }
        "rig.playing" => {
            if let Some(blend) = world.get::<AnimationBlendState>(&target)? {
                Ok(blend.playing)
            } else {
                let state = stage
                    .rig_states
                    .get(&target)
                    .or(world.get::<RigState>(&target)?);
                Ok(state.is_some_and(|s| s.playing))
            }
        }
        "rig.clip" | "rig.finished" if stage.rig_states.contains_key(&target) => {
            let clip = args["clip"].as_str().ok_or("Missing clip")?;
            let finished = call.capability == "rig.finished";
            let Some(clip_def) = world.get::<Rig>(&target)?.and_then(|r| r.clips.get(clip)) else {
                return Ok(false);
            };
            if world.get::<AnimationController>(&target)?.is_some()
                || world.get::<AnimationBlendGraph>(&target)?.is_some()
            {
                return world.query_with_read(crate::RIG, |raw| {
                    registry.evaluate_params(raw, owner, source, parameters, call, context)
                });
            }
            Ok(stage.rig_states.get(&target).is_some_and(|state| {
                state.clip.as_deref() == Some(clip)
                    && (!finished
                        || (!clip_def.looped
                            && state.position_ticks == clip_def.duration_ticks
                            && state.blend.is_none()))
            }))
        }
        _ => {
            // Read-only builtin condition whose inputs cannot be mutated by staged commands
            // (e.g. `ui.*`, `perception.*`, `animation.controller_state`, unstaged `rig.*`).
            let required_read = descriptor
                .reads
                .first()
                .map(String::as_str)
                .unwrap_or(BEHAVIOR);
            for read in &descriptor.reads {
                world.query_with_read(read, |_| Ok(()))?;
            }
            world.query_with_read(required_read, |raw| {
                registry.evaluate_params(raw, owner, source, parameters, call, context)
            })
        }
    }
}

fn gpu_particles_finished_on_state(
    emitter: &engine_model::gpu_particles::GpuParticleEmitter,
    state: &engine_model::gpu_particles::GpuParticleState,
) -> Result<bool, String> {
    emitter.validate()?;
    state.validate_for(emitter)?;
    Ok(match (&emitter.emission, &state.stream) {
        (Some(e), Some(s)) => {
            s.batches.is_empty() && s.pending.is_empty() && (!s.emitting || e.rate_per_second == 0)
        }
        _ => false,
    })
}

fn animation_occurred_on_obs(
    obs: Option<&AnimationObservations>,
    producer: AnimationProducer,
    clip: &str,
    kind: AnimationOccurrenceKind,
    marker: Option<&str>,
    tick: u64,
) -> bool {
    let Some(expected_tick) = tick.checked_sub(1) else {
        return false;
    };
    let Some(stream) = obs.and_then(|o| o.streams.get(&producer)) else {
        return false;
    };
    stream
        .frames
        .iter()
        .find(|frame| frame.tick == expected_tick)
        .is_some_and(|frame| {
            frame
                .occurrences
                .binary_search_by(|occ| {
                    occ.clip
                        .as_str()
                        .cmp(clip)
                        .then_with(|| occ.kind.cmp(&kind))
                        .then_with(|| occ.marker.as_deref().cmp(&marker))
                })
                .is_ok()
        })
}

fn emit_signal_staged(
    world: &ReadWorld<'_>,
    stage: &mut ParallelBehaviorStage,
    source: &str,
    target: Option<&str>,
    region: Option<&str>,
    name: &str,
) -> Result<u64, String> {
    if !validation::name(name)
        || !world.contains(source)?
        || target.is_some_and(|id| {
            world.get::<Behavior>(id).ok().flatten().is_none()
                && world.get::<BehaviorTree>(id).ok().flatten().is_none()
                && world.get::<BehaviorRegions>(id).ok().flatten().is_none()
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
    let queue = stage.ensure_signals(world)?;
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

#[allow(clippy::too_many_arguments)]
fn execute_builtin_command_parallel(
    world: &ReadWorld<'_>,
    stage: &mut ParallelBehaviorStage,
    out: &mut ParallelWriteBuffer<'_>,
    registry: &BehaviorRegistry,
    capability: &str,
    target: &str,
    args: &Value,
    _context: &TickContext,
) -> Result<(), String> {
    match capability {
        "signal.broadcast" => {
            let name = args["name"].as_str().ok_or("Missing signal name")?;
            emit_signal_staged(world, stage, target, None, None, name)?;
            Ok(())
        }
        "behavior.region_signal" => {
            let region_name = args["region"].as_str().ok_or("Missing region")?;
            let name = args["name"].as_str().ok_or("Missing signal name")?;
            if !world
                .get::<BehaviorRegions>(target)?
                .is_some_and(|s| s.regions.iter().any(|r| r.name == region_name))
            {
                return Err("Target behavior region does not exist".into());
            }
            emit_signal_staged(world, stage, target, Some(target), Some(region_name), name)?;
            Ok(())
        }
        "behavior.region_pause" => {
            let region_name = args["region"].as_str().ok_or("Missing region")?;
            let paused = args["paused"].as_bool().ok_or("Missing paused")?;
            let mut state = read_region_state_staged(world, stage, target, Some(region_name))?;
            state.paused = paused;
            publish_region_state_staged(world, stage, target, Some(region_name), state)
        }
        "behavior.region_set_bool"
        | "behavior.region_set_integer"
        | "behavior.region_set_number"
        | "behavior.region_set_text" => {
            let region_name = args["region"].as_str().ok_or("Missing region")?;
            let name = args["name"].as_str().ok_or("Missing parameter name")?;
            let value = decode_behavior_value(capability, &args["value"])?;
            value.validate()?;
            let source = world
                .get::<BehaviorRegions>(target)?
                .ok_or("Entity has no regions")?;
            let graph = &source
                .regions
                .iter()
                .find(|r| r.name == region_name)
                .ok_or("Unknown behavior region")?
                .behavior;
            let mut state = read_region_state_staged(world, stage, target, Some(region_name))?;
            if state
                .parameters
                .get(name)
                .is_none_or(|v| v.value_type() != value.value_type())
            {
                return Err("Region parameter must exist with its original type".into());
            }
            state.parameters.insert(name.into(), value);
            world.query_with_read(BEHAVIOR_REGIONS, |raw| {
                registry.validate_source(&raw.scene()?, target, graph, &state.parameters)
            })?;
            publish_region_state_staged(world, stage, target, Some(region_name), state)
        }
        "behavior.set_bool"
        | "behavior.set_integer"
        | "behavior.set_number"
        | "behavior.set_text" => {
            let name = args["name"].as_str().ok_or("Missing parameter name")?;
            let value = decode_behavior_value(capability, &args["value"])?;
            value.validate()?;
            let source = world
                .get::<Behavior>(target)?
                .ok_or("Entity has no behavior")?;
            let mut state = read_region_state_staged(world, stage, target, None)?;
            if state
                .parameters
                .get(name)
                .is_none_or(|current| current.value_type() != value.value_type())
            {
                return Err("Behavior parameter must exist and retain its type".into());
            }
            state.parameters.insert(name.into(), value);
            world.query_with_read(BEHAVIOR, |raw| {
                registry.validate_source(&raw.scene()?, target, source, &state.parameters)
            })?;
            validation::validate_behavior_state(&state)?;
            stage.behavior_states.insert(target.to_owned(), state);
            Ok(())
        }
        "animation.number" | "animation.bool" | "animation.text" => {
            let name = args["name"].as_str().ok_or("Missing parameter name")?;
            let value = match capability {
                "animation.number" => AnimationParameter::Number(
                    args["value"].as_f64().ok_or("Missing number value")?,
                ),
                "animation.bool" => {
                    AnimationParameter::Bool(args["value"].as_bool().ok_or("Missing bool value")?)
                }
                _ => AnimationParameter::Text(
                    args["value"]
                        .as_str()
                        .ok_or("Missing text value")?
                        .to_owned(),
                ),
            };
            let mut candidate = stage
                .animation_params
                .get(target)
                .or(world.get::<AnimationParameters>(target)?)
                .ok_or("Animation parameters missing")?
                .clone();
            match (candidate.values.get(name), &value) {
                (Some(AnimationParameter::Bool(_)), AnimationParameter::Bool(_))
                | (Some(AnimationParameter::Number(_)), AnimationParameter::Number(_))
                | (Some(AnimationParameter::Text(_)), AnimationParameter::Text(_)) => {}
                _ => return Err("Animation parameter must exist and retain its type".into()),
            }
            candidate.values.insert(name.into(), value);
            crate::animation_machine::validate_parameters(&candidate)?;
            stage.animation_params.insert(target.to_owned(), candidate);
            Ok(())
        }
        "audio.play" => {
            let cue = args["cue"].as_str().ok_or("Missing audio cue")?;
            let gain = args["gain"].as_f64().ok_or("Missing audio gain")? as f32;
            let source = world
                .get::<AudioMixer>(target)?
                .ok_or("Entity has no audio mixer")?;
            let existing = stage
                .audio_states
                .get(target)
                .or(world.get::<AudioMixerState>(target)?);
            let (next_state, decision) = engine_audio::__audio_internal::mixer_play_cue_on_state(
                source,
                existing,
                cue,
                AudioPlayOptions {
                    gain,
                    position: None,
                },
            )?;
            stage.audio_states.insert(target.to_owned(), next_state);
            out.emit(
                "audio.cue",
                target,
                None,
                serde_json::to_string(&decision).map_err(|e| e.to_string())?,
            );
            Ok(())
        }
        "particles.burst" => {
            let count = args["count"].as_u64().ok_or("Missing particle count")? as u32;
            let source = world
                .get::<ParticleEmitter>(target)?
                .ok_or("Entity has no particle emitter")?;
            let matrix = stage.sequence_targets.world_matrix(world, target)?;
            let existing = stage
                .particle_states
                .get(target)
                .or(world.get::<ParticleState>(target)?);
            let next_state = engine_particles::__particles_internal::particles_emit_on_state(
                matrix, source, existing, count, None,
            )?;
            stage.particle_states.insert(target.to_owned(), next_state);
            Ok(())
        }
        "particles.play" | "particles.pause" => {
            let play = capability == "particles.play";
            let source = world
                .get::<ParticleEmitter>(target)?
                .ok_or("Entity has no particle emitter")?;
            let mut next_state = if let Some(existing) = stage
                .particle_states
                .get(target)
                .or(world.get::<ParticleState>(target)?)
            {
                existing.clone()
            } else {
                let matrix = stage.sequence_targets.world_matrix(world, target)?;
                let mut init = ParticleState {
                    source_hash: crate::particles::particle_source_hash(source)?,
                    playing: source.autoplay,
                    emitting: source.autoplay,
                    generation: 0,
                    elapsed_ticks: 0,
                    emission_ticks: 0,
                    rate_remainder: 0,
                    next_serial: 0,
                    emitted: 0,
                    dropped: 0,
                    expired: 0,
                    sub_emitted: 0,
                    sub_dropped: 0,
                    particles: Default::default(),
                    pending: Vec::new(),
                    trails: None,
                };
                if source.autoplay && source.burst > 0 {
                    if source.burst > MAX_WORLD_PARTICLES || MAX_PARTICLE_BURSTS == 0 {
                        return Err("Particle burst count out of bounds".into());
                    }
                    init.pending.push(ParticleBurst {
                        count: source.burst,
                        birth_frame: matrix.to_cols_array_2d(),
                    });
                }
                init
            };
            next_state.playing = play;
            if play {
                next_state.emitting = true;
            }
            stage.particle_states.insert(target.to_owned(), next_state);
            Ok(())
        }
        "gpu_particles.burst"
        | "gpu_particles.drain"
        | "gpu_particles.stop"
        | "gpu_particles.restart" => {
            use crate::gpu_particles::GpuParticleControl;
            let control = match capability {
                "gpu_particles.burst" => GpuParticleControl::Burst {
                    count: args["count"].as_u64().ok_or("Missing gpu burst count")? as u32,
                },
                "gpu_particles.drain" => GpuParticleControl::Drain,
                "gpu_particles.stop" => GpuParticleControl::Stop,
                _ => GpuParticleControl::Restart,
            };
            let source = &world
                .get::<GpuParticleEmitter>(target)?
                .ok_or("No GPU particle emitter")?
                .0;
            let mut candidate = if let Some(staged) = stage.gpu_particle_states.get(target) {
                staged.0.clone()
            } else if let Some(existing) = world.get::<GpuParticleState>(target)? {
                existing.0.clone()
            } else {
                engine_particles::__particles_internal::gpu_particles_initial_state(source)?
            };
            engine_particles::__particles_internal::gpu_particles_apply_control(
                source,
                &mut candidate,
                control,
            )?;
            stage
                .gpu_particle_states
                .insert(target.to_owned(), GpuParticleState(candidate));
            Ok(())
        }
        "trails.play" | "trails.pause" | "trails.stop" | "trails.restart" | "trails.break" => {
            let action = capability
                .strip_prefix("trails.")
                .expect("trails.* capability");
            let source = world
                .get::<TrailEmitter>(target)?
                .ok_or("Entity has no trail emitter")?;
            if world.get::<Transform>(target)?.is_none() {
                return Err("Trail owner and sample target require Transform".into());
            }
            let owner_matrix = stage.sequence_targets.world_matrix(world, target)?;
            let target_matrix = if let Some(target_id) = source.sample_target.as_deref() {
                if world.get::<Transform>(target_id)?.is_none() {
                    return Err("Trail owner and sample target require Transform".into());
                }
                stage.sequence_targets.world_matrix(world, target_id)?
            } else {
                owner_matrix
            };
            let existing = stage
                .trail_states
                .get(target)
                .or(world.get::<TrailState>(target)?);
            let next_state =
                engine_particles::__particles_internal::trails_apply_sequence_control_on_state(
                    owner_matrix,
                    target_matrix,
                    world.tick(),
                    source,
                    existing,
                    action,
                )?;
            stage.trail_states.insert(target.to_owned(), next_state);
            Ok(())
        }
        "ui.set_locale" => {
            let selected = args["name"].as_str().ok_or("Missing locale name")?;
            let catalog = world
                .get::<UiLocale>(target)?
                .ok_or("Localization catalog is absent")?;
            engine_ui::validate_ui_locale(catalog)?;
            let current = stage
                .ui_locale_states
                .get(target)
                .or(world.get::<UiLocaleState>(target)?)
                .ok_or("Locale state missing")?;
            if current.revision >= MAX_TICK {
                return Err("Locale revision counter exhausted".into());
            }
            if !catalog.dictionaries.contains_key(selected) {
                return Err("Unknown locale".into());
            }
            if world.has_component_type::<UiLocalized>() {
                for (_, localized) in world.iter::<UiLocalized>()? {
                    if localized.catalog == target {
                        engine_ui::resolve_localized_text(catalog, selected, localized)?;
                    }
                }
            }
            stage.ui_locale_states.insert(
                target.to_owned(),
                UiLocaleState {
                    selected: selected.to_owned(),
                    revision: current.revision + 1,
                },
            );
            out.emit("ui.locale_changed", target, None, "Locale committed");
            Ok(())
        }
        "sequence.play" | "sequence.pause" | "sequence.section" => {
            execute_sequence_command_parallel(world, stage, capability, target, args)
        }
        "tiles.play" | "tiles.pause" | "tiles.restart" | "tiles.seek" => {
            execute_tile_command_parallel(world, stage, capability, target, args)
        }
        "sprite.set_clip" | "sprite.play" | "sprite.pause" | "sprite.restart" => {
            execute_sprite_command_parallel(world, stage, out, capability, target, args)
        }
        "rig.set_clip" | "rig.play" | "rig.pause" | "rig.restart" => {
            execute_rig_command_parallel(world, stage, capability, target, args)
        }
        other => Err(format!(
            "Unsupported builtin behavior command in parallel mode: {other}"
        )),
    }
}

fn decode_behavior_value(capability: &str, raw: &Value) -> Result<BehaviorValue, String> {
    if capability.ends_with("_bool") {
        Ok(BehaviorValue::Bool(
            raw.as_bool().ok_or("Expected bool behavior value")?,
        ))
    } else if capability.ends_with("_integer") {
        Ok(BehaviorValue::Integer(
            raw.as_i64().ok_or("Expected integer behavior value")?,
        ))
    } else if capability.ends_with("_number") {
        Ok(BehaviorValue::Number(
            raw.as_f64().ok_or("Expected number behavior value")?,
        ))
    } else {
        Ok(BehaviorValue::Text(
            raw.as_str()
                .ok_or("Expected text behavior value")?
                .to_owned(),
        ))
    }
}

fn sequence_bounds(source: &Sequence, state: &SequenceState) -> Result<(u32, u32), String> {
    match &state.section {
        None => Ok((0, source.duration_ticks)),
        Some(name) => {
            let section = source
                .sections
                .get(name)
                .ok_or("Sequence section is missing")?;
            Ok((section.start_tick, section.end_tick))
        }
    }
}

fn sample_sequence_track(track: &SequenceTrack, tick: u32) -> Result<SequenceValue, String> {
    let end = track.keys.partition_point(|key| key.tick <= tick);
    if end == track.keys.len() {
        return Ok(track
            .keys
            .last()
            .ok_or("Sequence track lacks keys")?
            .value
            .clone());
    }
    if end == 0 {
        return Ok(track.keys[0].value.clone());
    }
    let (left, right) = (&track.keys[end - 1], &track.keys[end]);
    let factor = (tick - left.tick) as f32 / (right.tick - left.tick) as f32;
    left.value
        .interpolate_eased(&right.value, left.easing.sample(factor))
}

fn execute_sequence_command_parallel(
    world: &ReadWorld<'_>,
    stage: &mut ParallelBehaviorStage,
    capability: &str,
    target: &str,
    args: &Value,
) -> Result<(), String> {
    let source = world
        .get::<Sequence>(target)?
        .ok_or("Entity has no sequence")?;
    let targets_reg = world
        .extension::<SequenceTargetRegistry>()
        .ok_or("Sequence target registry missing")?;
    let mut state = if let Some(existing) = stage
        .sequence_states
        .get(target)
        .or(world.get::<SequenceState>(target)?)
    {
        existing.clone()
    } else {
        crate::validate_sequence(source)?;
        let bases = source
            .tracks
            .iter()
            .map(|track| targets_reg.read_staged(world, &stage.sequence_targets, &track.target))
            .collect::<Result<Vec<_>, _>>()?;
        SequenceState {
            source_hash: crate::sequence_source_hash(source)?,
            playing: source.autoplay,
            position_ticks: 0,
            cycles: 0,
            section: None,
            weight: 1.,
            bases,
            entry_pending: true,
            delivered_cues: 0,
        }
    };
    let sample_needed = match capability {
        "sequence.pause" => {
            state.playing = false;
            false
        }
        "sequence.play" => {
            let (start, end) = sequence_bounds(source, &state)?;
            if state.position_ticks == end {
                state.position_ticks = start;
                state.entry_pending = true;
            }
            state.playing = true;
            true
        }
        "sequence.section" => {
            let section_name = args["name"].as_str().ok_or("Missing sequence section")?;
            if !source.sections.contains_key(section_name) {
                return Err("Unknown sequence section".into());
            }
            state.section = Some(section_name.to_owned());
            state.position_ticks = sequence_bounds(source, &state)?.0;
            state.playing = true;
            state.entry_pending = true;
            true
        }
        _ => return Err(format!("Unknown sequence command {capability}")),
    };
    if sample_needed {
        let values = source
            .tracks
            .iter()
            .zip(&state.bases)
            .map(|(track, base)| {
                let sampled = targets_reg.clamp_eased(
                    &track.target,
                    sample_sequence_track(track, state.position_ticks)?,
                )?;
                base.interpolate(&sampled, track.weight * state.weight)
            })
            .collect::<Result<Vec<_>, String>>()?;
        for (track, value) in source.tracks.iter().zip(values) {
            targets_reg.write_staged(world, &mut stage.sequence_targets, &track.target, &value)?;
        }
    }
    stage.sequence_states.insert(target.to_owned(), state);
    Ok(())
}

fn tile_terminal(map: &LevelMap, position_ticks: u64) -> bool {
    !map.tileset.frame_animations.is_empty()
        && map
            .tileset
            .frame_animations
            .iter()
            .all(|a| !a.clip.looped && position_ticks >= u64::from(a.clip.duration_ticks()))
}

fn tile_initial(map: &LevelMap) -> Result<TileAnimationState, String> {
    validate_level_map(map).map_err(|e| e.to_string())?;
    let source_hash = crate::tile_animation::tile_animation_source_hash(map)?;
    Ok(TileAnimationState {
        source_hash,
        playing: true,
        position_ticks: 0,
    })
}

fn execute_tile_command_parallel(
    world: &ReadWorld<'_>,
    stage: &mut ParallelBehaviorStage,
    capability: &str,
    target: &str,
    args: &Value,
) -> Result<(), String> {
    let source = world
        .get::<LevelMap>(target)?
        .ok_or("Entity has no level map")?;
    if capability == "tiles.restart" {
        let mut state = tile_initial(source)?;
        state.playing = true;
        stage.tile_anim_states.insert(target.to_owned(), state);
        return Ok(());
    }
    let mut state = match stage
        .tile_anim_states
        .get(target)
        .or(world.get::<TileAnimationState>(target)?)
    {
        Some(existing) => existing.clone(),
        None => tile_initial(source)?,
    };
    let expected_hash = crate::tile_animation::tile_animation_source_hash(source)?;
    if state.source_hash != expected_hash {
        return Err("Tile animation source changed without restart".into());
    }
    match capability {
        "tiles.play" => {
            state.playing = !tile_terminal(source, state.position_ticks);
        }
        "tiles.pause" => {
            state.playing = false;
        }
        "tiles.seek" => {
            let position_ticks = args["position_ticks"]
                .as_u64()
                .ok_or("Missing tile seek position_ticks")?;
            crate::tile_animation::validate_seek_position(source, position_ticks)?;
            state.position_ticks = position_ticks;
            if tile_terminal(source, position_ticks) {
                state.playing = false;
            }
        }
        _ => return Err(format!("Unknown tile command {capability}")),
    }
    stage.tile_anim_states.insert(target.to_owned(), state);
    Ok(())
}

#[derive(Serialize)]
struct SpriteFramePayload<'a> {
    clip: &'a str,
    cycle: u64,
    frame: &'a str,
    step: usize,
}

#[derive(Serialize)]
struct SpriteMarkerPayload<'a> {
    clip: &'a str,
    cycle: u64,
    frame: &'a str,
    marker: &'a str,
    step: usize,
}

fn sprite_step_at(clip: &SpriteAnimationClip, position_ticks: u32) -> usize {
    let mut elapsed = 0u32;
    for (index, step) in clip.frames.iter().enumerate() {
        elapsed = elapsed.saturating_add(step.duration_ticks);
        if position_ticks < elapsed {
            return index;
        }
    }
    clip.frames.len().saturating_sub(1)
}

fn record_sprite_observation_staged(
    world: &ReadWorld<'_>,
    stage: &mut ParallelBehaviorStage,
    target: &str,
    source_hash: &str,
    occurrence: AnimationOccurrence,
) -> Result<(), String> {
    let tick = world.tick();
    let obs = stage
        .animation_observations
        .entry(target.to_owned())
        .or_insert_with(|| {
            world
                .get::<AnimationObservations>(target)
                .ok()
                .flatten()
                .cloned()
                .unwrap_or_default()
        });
    let stream = obs
        .streams
        .entry(AnimationProducer::Sprite)
        .or_insert_with(|| AnimationObservationStream {
            source_hash: source_hash.to_owned(),
            frames: Vec::new(),
        });
    if stream.frames.last().is_none_or(|frame| frame.tick != tick) {
        if stream
            .frames
            .last()
            .is_some_and(|frame| tick.saturating_sub(frame.tick) > 1)
        {
            stream.frames.clear();
        } else if stream.frames.len() == 2 {
            stream.frames.remove(0);
        }
        stream.frames.push(AnimationObservationFrame {
            tick,
            occurrences: Vec::new(),
        });
    }
    let frame = stream.frames.last_mut().unwrap();
    if let Err(pos) = frame.occurrences.binary_search(&occurrence) {
        frame.occurrences.insert(pos, occurrence);
    }
    Ok(())
}

fn emit_sprite_frame_events_staged(
    world: &ReadWorld<'_>,
    stage: &mut ParallelBehaviorStage,
    out: &mut ParallelWriteBuffer<'_>,
    target: &str,
    source: &SpriteAnimation,
    state: &SpriteAnimationState,
) -> Result<(), String> {
    let clip = &source.clips[&state.clip];
    let index = sprite_step_at(clip, state.position_ticks);
    let step = &clip.frames[index];
    out.emit(
        "sprite.frame",
        target,
        None,
        serde_json::to_string(&SpriteFramePayload {
            clip: &state.clip,
            cycle: state.cycles,
            frame: &step.frame,
            step: index,
        })
        .expect("serializable sprite.frame payload"),
    );
    if let Some(marker) = &step.marker {
        record_sprite_observation_staged(
            world,
            stage,
            target,
            &state.source_hash,
            AnimationOccurrence {
                clip: state.clip.clone(),
                kind: AnimationOccurrenceKind::Marker,
                marker: Some(marker.clone()),
            },
        )?;
        out.emit(
            "sprite.marker",
            target,
            None,
            serde_json::to_string(&SpriteMarkerPayload {
                clip: &state.clip,
                cycle: state.cycles,
                frame: &step.frame,
                marker,
                step: index,
            })
            .expect("serializable sprite.marker payload"),
        );
    }
    Ok(())
}

fn execute_sprite_command_parallel(
    world: &ReadWorld<'_>,
    stage: &mut ParallelBehaviorStage,
    out: &mut ParallelWriteBuffer<'_>,
    capability: &str,
    target: &str,
    args: &Value,
) -> Result<(), String> {
    let source = world
        .get::<SpriteAnimation>(target)?
        .ok_or("Entity has no sprite animation")?;
    crate::validate_sprite_animation(source)?;
    let source_hash = crate::sprite_animation_source_hash(source)?;
    if capability == "sprite.restart" {
        let mut state = SpriteAnimationState {
            source_hash: source_hash.clone(),
            clip: source.initial_clip.clone(),
            position_ticks: 0,
            cycles: 0,
            playing: true,
            flip_x: false,
            flip_y: false,
        };
        if let Some(previous) = stage
            .sprite_anim_states
            .get(target)
            .or(world.get::<SpriteAnimationState>(target)?)
        {
            if source.clips.contains_key(&previous.clip) {
                state.clip = previous.clip.clone();
            }
            state.flip_x = previous.flip_x;
            state.flip_y = previous.flip_y;
        }
        // Adopt updated sprite source hash in observations if present.
        if let Some(obs) = stage.animation_observations.get_mut(target)
            && let Some(stream) = obs.streams.get_mut(&AnimationProducer::Sprite)
        {
            stream.source_hash = source_hash.clone();
        } else if let Some(existing_obs) = world.get::<AnimationObservations>(target)?
            && existing_obs
                .streams
                .get(&AnimationProducer::Sprite)
                .is_some_and(|s| s.source_hash != source_hash)
        {
            let mut next_obs = existing_obs.clone();
            if let Some(stream) = next_obs.streams.get_mut(&AnimationProducer::Sprite) {
                stream.source_hash = source_hash.clone();
            }
            stage
                .animation_observations
                .insert(target.to_owned(), next_obs);
        }
        emit_sprite_frame_events_staged(world, stage, out, target, source, &state)?;
        stage.sprite_anim_states.insert(target.to_owned(), state);
        return Ok(());
    }
    let mut state = match stage
        .sprite_anim_states
        .get(target)
        .or(world.get::<SpriteAnimationState>(target)?)
    {
        Some(existing) => existing.clone(),
        None => SpriteAnimationState {
            source_hash: source_hash.clone(),
            clip: source.initial_clip.clone(),
            position_ticks: 0,
            cycles: 0,
            playing: source.autoplay,
            flip_x: false,
            flip_y: false,
        },
    };
    if state.source_hash != source_hash {
        return Err("Sprite animation source changed without restart".into());
    }
    match capability {
        "sprite.set_clip" => {
            let clip = args["clip"].as_str().ok_or("Missing sprite clip")?;
            let restart = args["restart"].as_bool().ok_or("Missing restart flag")?;
            if !source.clips.contains_key(clip) {
                return Err(format!("Unknown sprite clip {clip}"));
            }
            if state.clip == clip && !restart {
                return Ok(());
            }
            state.clip.clear();
            state.clip.push_str(clip);
            state.position_ticks = 0;
            state.cycles = 0;
            state.playing = true;
            emit_sprite_frame_events_staged(world, stage, out, target, source, &state)?;
        }
        "sprite.play" => {
            let clip = &source.clips[&state.clip];
            state.playing = clip.looped || state.position_ticks < clip.duration_ticks();
        }
        "sprite.pause" => {
            state.playing = false;
        }
        _ => return Err(format!("Unknown sprite command {capability}")),
    }
    stage.sprite_anim_states.insert(target.to_owned(), state);
    Ok(())
}

fn execute_rig_command_parallel(
    world: &ReadWorld<'_>,
    stage: &mut ParallelBehaviorStage,
    capability: &str,
    target: &str,
    args: &Value,
) -> Result<(), String> {
    if world.get::<AnimationController>(target)?.is_some()
        || world.get::<AnimationBlendGraph>(target)?.is_some()
    {
        return Err("Rig playback is owned by its animation blend graph".into());
    }
    let rig = world.get::<Rig>(target)?.ok_or("Entity has no rig")?;
    let mut state = stage
        .rig_states
        .get(target)
        .or(world.get::<RigState>(target)?)
        .cloned()
        .unwrap_or_else(|| RigState {
            clip: rig.autoplay.clone(),
            playing: rig.autoplay.is_some(),
            position_ticks: 0,
            cycles: 0,
            blend: None,
        });
    match capability {
        "rig.pause" => {
            state.playing = false;
        }
        "rig.play" => {
            let completed_one_shot = state
                .clip
                .as_ref()
                .and_then(|c| rig.clips.get(c))
                .is_some_and(|clip| {
                    !clip.looped
                        && state.position_ticks == clip.duration_ticks
                        && state.blend.is_none()
                });
            if !completed_one_shot {
                if state.clip.is_none() {
                    return Err("Rig resume requires a selected clip".into());
                }
                state.playing = true;
            }
        }
        "rig.set_clip" | "rig.restart" => {
            let (clip, restart, fade_ticks) = if capability == "rig.restart" {
                let clip = state
                    .clip
                    .clone()
                    .or_else(|| rig.autoplay.clone())
                    .ok_or("Rig restart requires a selected clip")?;
                (clip, true, 0u32)
            } else {
                let clip = args["clip"].as_str().ok_or("Missing rig clip")?.to_owned();
                let restart = args["restart"].as_bool().ok_or("Missing restart flag")?;
                let fade_ticks = args["fade_ticks"].as_u64().ok_or("Missing fade_ticks")? as u32;
                (clip, restart, fade_ticks)
            };
            if fade_ticks > 3600 {
                return Err("Crossfade exceeds 3600 ticks".into());
            }
            if !rig.clips.contains_key(&clip) {
                return Err("Unknown rig clip".into());
            }
            if !restart && state.clip.as_deref() == Some(clip.as_str()) {
                return Ok(());
            }
            let blend = if fade_ticks == 0 {
                None
            } else {
                let mut from_pose = BTreeMap::new();
                if world.has_component_type::<crate::SkeletonPose>()
                    && let Some(skel) = world.get::<crate::SkeletonPose>(target)?
                {
                    for i in 0..skel.joint_count() {
                        from_pose.insert(skel.joint_names[i].clone(), skel.local_transform(i));
                    }
                } else if world.has_component_type::<crate::Joint>() {
                    for (jid, joint) in world.iter::<crate::Joint>()? {
                        if joint.rig == target {
                            let pose = world
                                .get::<Transform>(jid)?
                                .cloned()
                                .ok_or("Missing joint transform")?;
                            from_pose.insert(joint.name.clone(), pose);
                        }
                    }
                }
                Some(RigBlend {
                    duration_ticks: fade_ticks,
                    elapsed_ticks: 0,
                    from_pose,
                })
            };
            state = RigState {
                clip: Some(clip),
                playing: true,
                position_ticks: 0,
                cycles: 0,
                blend,
            };
        }
        _ => return Err(format!("Unknown rig command {capability}")),
    }
    stage.rig_states.insert(target.to_owned(), state);
    Ok(())
}

pub(super) fn optional_parallel_reads(registry: &BehaviorRegistry) -> BTreeSet<String> {
    let mut reads = BTreeSet::new();
    reads.insert("engine.transform3d@1".into());
    reads.insert(SEQUENCE_CUES.into());
    reads.insert(crate::UI_LOCALIZED.into());
    reads.insert(crate::JOINT.into());
    reads.insert(crate::SKELETON_POSE.into());
    reads.insert(crate::TWO_BONE_IK.into());
    reads.insert(crate::FULL_BODY_IK.into());
    reads.insert(crate::FOOT_PLANT.into());
    reads.insert(crate::FOOT_PLANT_SURFACE.into());
    reads.insert(crate::JOINT_CONSTRAINT.into());
    reads.insert(crate::ANIMATION_BLEND_GRAPH.into());
    reads.insert(crate::ANIMATION_BLEND_STATE.into());
    reads.insert(crate::ANIMATION_CONTROLLER.into());
    reads.insert(crate::ANIMATION_CONTROLLER_STATE.into());
    reads.insert(crate::PERCEPTION.into());
    reads.insert(AUDIO_MIXER.into());
    reads.insert(SEQUENCE.into());
    reads.insert(ANIMATION_PARAMETERS.into());
    reads.insert(ANIMATION_OBSERVATIONS.into());
    for descriptor in registry
        .command_descriptors()
        .into_iter()
        .chain(registry.condition_descriptors())
    {
        for name in descriptor.reads {
            reads.insert(name);
        }
        if let Some(req) = descriptor.required_component {
            reads.insert(req);
        }
    }
    reads
}

pub(super) fn optional_parallel_writes(registry: &BehaviorRegistry) -> BTreeSet<String> {
    let mut writes = BTreeSet::new();
    for descriptor in registry
        .command_descriptors()
        .into_iter()
        .chain(registry.condition_descriptors())
    {
        for name in descriptor.writes {
            writes.insert(name);
        }
    }
    writes
}
