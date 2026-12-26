//! Controller decisions, interruption capture and exact reconstruction. Visual
//! transitions never become root displacement or bake a previous IK correction.
use super::*;
use crate::behavior_animation::{self, AnimationOccurrence, AnimationProducer};
use crate::rig::SoaPoseBuffer;
use engine_core::{EntityHandle, TickContext};

const PARALLEL_CONTROLLER_THRESHOLD: usize = 4;

type Pose = BTreeMap<String, Transform>;

#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_graph_dense_soa(
    rig: &Rig,
    dense: crate::rig::DenseRigView<'_>,
    bindings_valid: bool,
    graph: &AnimationBlendGraph,
    blend: &AnimationBlendState,
    dst_poses: &mut SoaPoseBuffer,
    dst_weights: &mut crate::animation_blend::CompactBlendWeights,
    scratch: &mut crate::animation_blend::BlendEvalScratch,
) -> Result<(), String> {
    crate::animation_blend::validate_clocks(graph, rig, blend)?;
    let mut leaf_ticks = [("", 0u32); 32];
    let mut leaf_len = 0usize;
    for (k, c) in &blend.clips {
        leaf_ticks[leaf_len] = (k.as_str(), c.position_ticks);
        leaf_len += 1;
    }
    let mut sampled_params = [("", 0.0f64); 64];
    let mut param_len = 0usize;
    for (k, &v) in &blend.sampled_parameters {
        if param_len >= sampled_params.len() {
            return Err("Blend graph references more than 64 distinct numeric parameters".into());
        }
        sampled_params[param_len] = (k.as_str(), v);
        param_len += 1;
    }
    crate::animation_blend::evaluate_dense_soa_with_scratch(
        graph,
        rig,
        dense,
        crate::animation_blend::DenseEvalInput {
            bindings_valid,
            leaf_ticks: &leaf_ticks[..leaf_len],
            sampled_params: &sampled_params[..param_len],
        },
        crate::animation_blend::DenseEvalOutput {
            dst_poses,
            dst_weights,
            scratch,
        },
    )
}
fn progress(fade: Option<&AnimationControllerFade>) -> Option<AnimationFadeProgress> {
    fade.map(|f| AnimationFadeProgress {
        transition: f.transition,
        elapsed_ticks: f.elapsed_ticks,
    })
}
fn checked_progress(
    controller: &AnimationController,
    p: Option<&AnimationFadeProgress>,
) -> Result<(), String> {
    if let Some(p) = p {
        let t = controller
            .transitions
            .get(p.transition as usize)
            .ok_or("Unknown fade transition")?;
        if t.blend_ticks == 0 || p.elapsed_ticks >= t.blend_ticks {
            return Err("Fade progress exceeds transition duration".into());
        }
    }
    Ok(())
}
fn decide(
    controller: &AnimationController,
    from: &str,
    params: &AnimationParameters,
    prior: Option<AnimationFadeProgress>,
    tick: u64,
    kind: AnimationDecisionKind,
) -> Result<AnimationControllerDecision, String> {
    if !controller.states.contains_key(from) {
        return Err("Decision source state is unknown".into());
    }
    checked_progress(controller, prior.as_ref())?;
    if prior
        .as_ref()
        .is_some_and(|p| controller.transitions[p.transition as usize].to != from)
    {
        return Err("Prior fade target disagrees with decision source state".into());
    }
    let mut matched = Vec::new();
    let mut condition_results = BTreeMap::new();
    let mut selected: Option<u32> = None;
    if kind == AnimationDecisionKind::Tick {
        for (index, t) in controller.transitions.iter().enumerate() {
            if t.from != "*" && t.from != from {
                continue;
            }
            let results = t
                .conditions
                .iter()
                .map(|c| crate::animation_machine::compare(c, params))
                .collect::<Result<Vec<_>, _>>()?;
            let yes = results.iter().all(|r| *r);
            condition_results.insert(index as u32, results);
            if yes {
                matched.push(index as u32);
                if selected.is_none_or(|i| t.priority > controller.transitions[i as usize].priority)
                {
                    selected = Some(index as u32);
                }
            }
        }
    }
    let blocked = kind == AnimationDecisionKind::Tick
        && prior
            .as_ref()
            .is_some_and(|p| !controller.transitions[p.transition as usize].interruptible);
    let taken = selected.is_some_and(|i| controller.transitions[i as usize].to != from) && !blocked;
    let reason = match selected {
        Some(i) if blocked => format!("transition[{i}] blocked by noninterruptible fade"),
        Some(i) if taken => format!(
            "transition[{i}]: {from} -> {}",
            controller.transitions[i as usize].to
        ),
        Some(i) => {
            format!("transition[{i}] selects current state {from}; lower priorities suppressed")
        }
        None => match kind {
            AnimationDecisionKind::Initialize => "initial state",
            AnimationDecisionKind::Tick => "no matching transition",
            AnimationDecisionKind::Sample => "explicit sample; clocks unchanged",
            AnimationDecisionKind::Seek => "explicit seek; transition fade cleared",
        }
        .into(),
    };
    Ok(AnimationControllerDecision {
        tick,
        kind,
        from: from.into(),
        matched,
        condition_results,
        selected,
        taken,
        blocked_by_fade: blocked,
        fade_before: prior,
        reason,
    })
}
// Private to one controller operation. Between admission and commit only
// clocks, observations and sampled pose state can change. Never retain this
// across a system, another controller, or an external call.
pub(super) struct CheckedController<'id> {
    pub(super) id: &'id str,
    joints: crate::rig::RigJoints,
}

impl CheckedController<'_> {
    pub(super) fn evaluate<W: crate::world_read::AnimWorldRead>(
        &self,
        world: &W,
        graph: &AnimationBlendGraph,
        state: &AnimationBlendState,
    ) -> Result<(Pose, crate::animation_blend::GraphWeights), String> {
        let rig = world.get::<Rig>(self.id)?.ok_or("Graph requires Rig")?;
        crate::animation_blend::evaluate_controller_graph(rig, &self.joints, graph, state)
    }
}

fn definitions_with_joints<'id, W: crate::world_read::AnimWorldRead>(
    world: &W,
    id: &'id str,
    joints: crate::rig::RigJoints,
) -> Result<CheckedController<'id>, String> {
    let c = world
        .get::<AnimationController>(id)?
        .ok_or("Entity has no animation controller")?;
    if world.get::<AnimationBlendGraph>(id)?.is_some()
        || world.get::<AnimationMachine>(id)?.is_some()
        || world.get::<RigState>(id)?.is_some()
        || world.get::<AnimationMachineState>(id)?.is_some()
    {
        return Err("AnimationController has conflicting playback authority".into());
    }
    let rig = world.get::<Rig>(id)?.ok_or("Controller requires Rig")?;
    let params = world
        .get::<AnimationParameters>(id)?
        .ok_or("Controller requires parameters")?;
    for (_, rest) in joints.values() {
        crate::rig::validate_pose(rest)?;
    }
    validate_mapping(
        c,
        rig,
        params,
        &joints.keys().map(String::as_str).collect(),
        false,
    )?;
    Ok(CheckedController { id, joints })
}
fn initial_blend(graph: &AnimationBlendGraph, playing: bool, tick: u64) -> AnimationBlendState {
    AnimationBlendState {
        playing,
        clips: graph
            .nodes
            .iter()
            .filter_map(|(id, node)| {
                if let BlendNode::Clip { clip } = node {
                    Some((
                        id.clone(),
                        BlendClipState {
                            clip: clip.clone(),
                            position_ticks: 0,
                            cycles: 0,
                        },
                    ))
                } else {
                    None
                }
            })
            .collect(),
        sampled_parameters: BTreeMap::new(),
        weights: BTreeMap::new(),
        sampled_tick: tick,
    }
}
fn raw_pose<W: crate::world_read::AnimWorldRead>(
    world: &W,
    checked: &CheckedController<'_>,
    state: &AnimationControllerState,
    blend: &AnimationBlendState,
) -> Result<Pose, String> {
    let id = checked.id;
    let controller = world
        .get::<AnimationController>(id)?
        .ok_or("Missing controller")?;
    let graph = &controller.graphs[&controller.states[&state.state].graph];
    let (mut poses, _) = checked.evaluate(world, graph, blend)?;
    crate::root_motion::strip_pose(world, id, &mut poses)?;
    fade::apply(world, checked, controller, state, &mut poses)?;
    Ok(poses)
}
struct PreparedControllerCommit {
    state: AnimationControllerState,
    blend: AnimationBlendState,
    root: Option<crate::RootMotionState>,
    ik: crate::ik::PreparedModifiers,
    transforms: Vec<(String, Transform)>,
}

fn prepare_commit<W: crate::world_read::AnimWorldRead>(
    world: &W,
    checked: &CheckedController<'_>,
    mut state: AnimationControllerState,
    mut blend: AnimationBlendState,
) -> Result<PreparedControllerCommit, String> {
    let id = checked.id;
    let controller = world.get::<AnimationController>(id)?.unwrap();
    let node = controller
        .states
        .get(&state.state)
        .ok_or("Unknown controller state")?;
    let graph = &controller.graphs[&node.graph];
    let rig = world.get::<Rig>(id)?.unwrap();
    crate::animation_blend::validate_clocks(graph, rig, &blend)?;
    validate_sync_clocks(node, rig, &blend.clips)?;
    blend.sampled_parameters =
        crate::animation_blend::parameters(graph, &state.sampled_parameters)?;
    blend.sampled_tick = world.tick();
    let (mut poses, weights) = checked.evaluate(world, graph, &blend)?;
    blend.weights = weights;
    let root = crate::root_motion::prepare_sample_for_graph(
        world,
        id,
        graph,
        &blend,
        state.advanced.then_some(&state.previous_clips),
        &mut poses,
    )?;
    fade::prepare(
        world,
        checked,
        controller,
        &state.sampled_parameters,
        &mut state.fade,
    )?;
    fade::apply(world, checked, controller, &state, &mut poses)?;
    state.events = clock::events(
        node,
        rig,
        &state.previous_clips,
        &blend.clips,
        state.advanced,
        &state.sampled_parameters,
    )?;
    validate_state(&state)?;
    let ik = crate::ik::prepare_sample(world, id, &mut poses)?;
    let joints = &checked.joints;
    let mut transforms = Vec::with_capacity(poses.len());
    for (name, pose) in poses {
        let joint_id = &joints[&name].0;
        if world.get::<Transform>(joint_id)?.is_none() {
            return Err("Controller joint missing transform".into());
        }
        transforms.push((joint_id.clone(), pose));
    }
    Ok(PreparedControllerCommit {
        state,
        blend,
        root,
        ik,
        transforms,
    })
}

fn commit(
    world: &mut EngineWorld,
    checked: &CheckedController<'_>,
    state: AnimationControllerState,
    blend: AnimationBlendState,
) -> Result<(), String> {
    let id = checked.id;
    let prepared = prepare_commit(world, checked, state, blend)?;
    // All preparation is complete. Ordinary engine system-error quarantine still
    // applies if a trusted custom codec fails during the following writes.
    prepared.ik.commit(world)?;
    if let Some(output) = prepared.root {
        if let Some(slot) = world.get_mut::<crate::RootMotionState>(id) {
            *slot = output;
        } else {
            world.insert(id, output)?;
        }
    }
    if let Some(slot) = world.get_mut::<AnimationBlendState>(id) {
        *slot = prepared.blend;
    } else {
        world.insert(id, prepared.blend)?;
    }
    if let Some(slot) = world.get_mut::<AnimationControllerState>(id) {
        *slot = prepared.state;
    } else {
        world.insert(id, prepared.state)?;
    }
    for (joint_id, pose) in prepared.transforms {
        *world.get_mut::<Transform>(&joint_id).unwrap() = pose;
    }
    Ok(())
}

fn initial_controller_state<W: crate::world_read::AnimWorldRead>(
    world: &W,
    id: &str,
) -> Result<(AnimationControllerState, AnimationBlendState), String> {
    let c = world.get::<AnimationController>(id)?.unwrap();
    let values = world.get::<AnimationParameters>(id)?.unwrap().clone();
    let blend = initial_blend(
        &c.graphs[&c.states[&c.initial].graph],
        c.autoplay,
        world.tick(),
    );
    let state = AnimationControllerState {
        state: c.initial.clone(),
        sampled_parameters: values.clone(),
        decision: decide(
            c,
            &c.initial,
            &values,
            None,
            world.tick(),
            AnimationDecisionKind::Initialize,
        )?,
        fade: None,
        previous_clips: blend.clips.clone(),
        advanced: false,
        events: Vec::new(),
    };
    Ok((state, blend))
}

fn advance_controller_tick<W: crate::world_read::AnimWorldRead>(
    world: &W,
    checked: &CheckedController<'_>,
    state: &mut AnimationControllerState,
    blend: &mut AnimationBlendState,
    tick: u64,
) -> Result<(), String> {
    let id = checked.id;
    let c = world.get::<AnimationController>(id)?.unwrap();
    let rig = world.get::<Rig>(id)?.unwrap();
    let values = world.get::<AnimationParameters>(id)?.unwrap().clone();
    let decision = decide(
        c,
        &state.state,
        &values,
        progress(state.fade.as_ref()),
        tick,
        AnimationDecisionKind::Tick,
    )?;
    if decision.taken {
        let index = decision.selected.unwrap();
        let transition = &c.transitions[index as usize];
        let (from_pose, live) = match transition.fade_mode {
            AnimationFadeMode::Frozen => (raw_pose(world, checked, state, blend)?, None),
            AnimationFadeMode::Live => (
                BTreeMap::new(),
                Some(Box::new(AnimationControllerSource {
                    state: state.state.clone(),
                    blend: blend.clone(),
                    previous_clips: blend.clips.clone(),
                    fade: state.fade.clone(),
                })),
            ),
        };
        let old_clips = blend.clips.clone();
        state.state = transition.to.clone();
        let node = &c.states[&state.state];
        *blend = initial_blend(&c.graphs[&node.graph], true, tick);
        if let AnimationTransitionSync::Phase {
            source_leaf,
            target_leaf,
        } = &transition.sync
        {
            let old = &old_clips[source_leaf];
            let source_duration = rig.clips[&old.clip].duration_ticks;
            let target = blend
                .clips
                .get_mut(target_leaf)
                .ok_or("Phase target leaf missing")?;
            let clip = &rig.clips[&target.clip];
            target.position_ticks = ((old.position_ticks as u64 * clip.duration_ticks as u64)
                / source_duration as u64) as u32;
            if clip.looped && target.position_ticks == clip.duration_ticks {
                target.position_ticks = 0;
            }
        }
        clock::synchronize(node, rig, &mut blend.clips)?;
        state.fade = (transition.blend_ticks > 0).then_some(AnimationControllerFade {
            transition: index,
            from_pose,
            elapsed_ticks: 0,
            live,
        });
    }
    state.sampled_parameters = values;
    state.decision = decision;
    state.previous_clips = blend.clips.clone();
    state.advanced = true;
    blend.clips = advance_clocks(&c.states[&state.state], rig, &state.previous_clips)?;
    fade::advance(c, rig, &mut state.fade, true)
}
fn ensure_with_joints<'id>(
    world: &mut EngineWorld,
    id: &'id str,
    joints: crate::rig::RigJoints,
) -> Result<CheckedController<'id>, String> {
    match (
        world.get::<AnimationControllerState>(id),
        world.get::<AnimationBlendState>(id),
    ) {
        (None, None) => reset_with_joints(world, id, joints),
        (Some(_), Some(_)) => validate_owner_with_joints(world, id, joints),
        _ => {
            // Reset and restore validation check definitions on their own. Keep
            // the same first error for a partially initialized controller.
            definitions_with_joints(world, id, joints)?;
            Err("Controller and blend observation states must initialize together".into())
        }
    }
}
fn ensure<'id>(world: &mut EngineWorld, id: &'id str) -> Result<CheckedController<'id>, String> {
    ensure_with_joints(world, id, crate::rig::joints(world, id))
}
/// Reset to the declared initial state. Discontinuities emit no markers or motion.
pub fn reset_animation_controller(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    reset(world, id).map(|_| ())
}

fn reset_with_joints<'id>(
    world: &mut EngineWorld,
    id: &'id str,
    joints: crate::rig::RigJoints,
) -> Result<CheckedController<'id>, String> {
    let checked = definitions_with_joints(world, id, joints)?;
    let (state, blend) = initial_controller_state(world, id)?;
    commit(world, &checked, state, blend)?;
    Ok(checked)
}
fn reset<'id>(world: &mut EngineWorld, id: &'id str) -> Result<CheckedController<'id>, String> {
    reset_with_joints(world, id, crate::rig::joints(world, id))
}
pub fn sample_animation_controller(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let checked = ensure(world, id)?;
    let mut state = world.get::<AnimationControllerState>(id).unwrap().clone();
    let blend = world.get::<AnimationBlendState>(id).unwrap().clone();
    state.sampled_parameters = world.get::<AnimationParameters>(id).unwrap().clone();
    state.decision = decide(
        world.get::<AnimationController>(id).unwrap(),
        &state.state,
        &state.sampled_parameters,
        progress(state.fade.as_ref()),
        world.tick(),
        AnimationDecisionKind::Sample,
    )?;
    state.advanced = false;
    state.previous_clips = blend.clips.clone();
    fade::advance(
        world.get::<AnimationController>(id).unwrap(),
        world.get::<Rig>(id).unwrap(),
        &mut state.fade,
        false,
    )?;
    commit(world, &checked, state, blend)
}
pub fn pause_animation_controller(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    ensure(world, id)?;
    world.get_mut::<AnimationBlendState>(id).unwrap().playing = false;
    crate::root_motion::clear_output(world, id)
}
pub fn resume_animation_controller(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    ensure(world, id)?;
    world.get_mut::<AnimationBlendState>(id).unwrap().playing = true;
    Ok(())
}
/// Seek every independent leaf by elapsed ticks, then derive synchronized followers.
/// Preserve selected state and playing; clear the frozen fade and emit no events.
pub fn seek_animation_controller(
    world: &mut EngineWorld,
    id: &str,
    tick: u64,
) -> Result<(), String> {
    if tick > MAX_TICK {
        return Err("Controller seek exceeds maximum tick".into());
    }
    let checked = ensure(world, id)?;
    let c = world.get::<AnimationController>(id).unwrap();
    let rig = world.get::<Rig>(id).unwrap();
    let mut state = world.get::<AnimationControllerState>(id).unwrap().clone();
    let mut blend = world.get::<AnimationBlendState>(id).unwrap().clone();
    for clock in blend.clips.values_mut() {
        let clip = &rig.clips[&clock.clip];
        if clip.looped {
            clock.position_ticks = (tick % clip.duration_ticks as u64) as u32;
            clock.cycles = tick / clip.duration_ticks as u64;
        } else {
            clock.position_ticks = tick.min(clip.duration_ticks as u64) as u32;
            clock.cycles = 0;
        }
    }
    clock::synchronize(&c.states[&state.state], rig, &mut blend.clips)?;
    state.fade = None;
    state.previous_clips = blend.clips.clone();
    state.advanced = false;
    state.sampled_parameters = world.get::<AnimationParameters>(id).unwrap().clone();
    state.decision = decide(
        c,
        &state.state,
        &state.sampled_parameters,
        None,
        world.tick(),
        AnimationDecisionKind::Seek,
    )?;
    commit(world, &checked, state, blend)
}
pub(crate) fn initialize(world: &mut EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<AnimationController>() {
        return Ok(());
    }
    let ids = world.query::<AnimationController>();
    if ids.is_empty() {
        return Ok(());
    }
    let mut by_rig = crate::rig::joints_by_rig(world);
    for id in ids {
        let joints = by_rig.remove(&id).unwrap_or_default();
        ensure_with_joints(world, &id, joints)?;
        behavior_animation::ensure_stream(world, &id, AnimationProducer::Controller)?;
    }
    Ok(())
}
pub(crate) fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<AnimationController>() {
        return Ok(());
    }
    let ids = world.query::<AnimationController>();
    if ids.is_empty() {
        return Ok(());
    }
    let mut by_rig = crate::rig::joints_by_rig(world);
    for id in ids {
        let joints = by_rig.remove(&id).unwrap_or_default();
        let checked = ensure_with_joints(world, &id, joints)?;
        behavior_animation::begin_frame(world, &id, AnimationProducer::Controller)?;
        {
            let blend = world.get::<AnimationBlendState>(&id).unwrap();
            if !blend.playing || !world.is_entity_active(&id) {
                crate::root_motion::clear_output(world, &id)?;
                continue;
            }
        }
        let mut blend = world.get::<AnimationBlendState>(&id).unwrap().clone();
        let mut state = world.get::<AnimationControllerState>(&id).unwrap().clone();
        advance_controller_tick(world, &checked, &mut state, &mut blend, context.tick)?;
        commit(world, &checked, state, blend)?;
        let (transition_json, events) = {
            let state = world.get::<AnimationControllerState>(&id).unwrap();
            let transition_json = if state.decision.taken {
                Some(serde_json::to_string(&state.decision).map_err(|e| e.to_string())?)
            } else {
                None
            };
            let events = if state.events.is_empty() {
                Vec::new()
            } else {
                state.events.clone()
            };
            (transition_json, events)
        };
        if let Some(payload) = transition_json {
            world.emit("animation.controller.transition", &id, None, &payload);
        }
        for event in events {
            behavior_animation::record(
                world,
                &id,
                AnimationProducer::Controller,
                AnimationOccurrence {
                    clip: event.clip.clone(),
                    kind: event.kind.into(),
                    marker: event.marker.clone(),
                },
            )?;
            let kind = match event.kind {
                AnimationControllerEventKind::Marker => "animation.controller.marker",
                AnimationControllerEventKind::Looped => "animation.controller.looped",
                AnimationControllerEventKind::Finished => "animation.controller.finished",
            };
            world.emit(
                kind,
                &id,
                None,
                &serde_json::to_string(&event).map_err(|e| e.to_string())?,
            );
        }
    }
    Ok(())
}
pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    context: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    update_parallel_with_mode(world, context, out, true)
}

pub(crate) fn update_parallel_with_mode(
    world: &engine_core::ReadWorld<'_>,
    context: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
    parallel: bool,
) -> Result<(), String> {
    if !world.has_component_type::<AnimationController>() {
        return Ok(());
    }
    let mut handles = Vec::new();
    for (handle, _) in world.iter_handles::<AnimationController>()? {
        handles.push(handle);
    }
    if handles.is_empty() {
        return Ok(());
    }

    let has_any_root_motion = world.has_component_type::<RootMotion>();
    let has_any_ik = world.has_component_type::<crate::TwoBoneIk>()
        || world.has_component_type::<crate::FullBodyIk>()
        || world.has_component_type::<crate::FootPlant>()
        || world.has_component_type::<crate::JointConstraint>();
    let world_tick = world.tick();
    let step_tick = context.tick;

    struct ControllerParallelJob<'w, 'd> {
        handle: EntityHandle,
        id: &'w str,
        controller: &'w AnimationController,
        rig: &'w Rig,
        params: &'w AnimationParameters,
        dense: crate::rig::DenseRigView<'d>,
        existing_state: Option<&'w AnimationControllerState>,
        existing_blend: Option<&'w AnimationBlendState>,
        active: bool,
        root_motion: Option<(&'w RootMotion, Result<&'w Joint, String>)>,
        has_ik: bool,
        joint_transforms_range: std::ops::Range<usize>,
    }

    struct ControllerJobOutput {
        /// Saved poses needing deferred IK validation in Phase 3 (only populated when `has_ik && existing_state.is_some()`).
        saved_poses_for_ik: Option<SoaPoseBuffer>,
        /// Evaluated output poses to commit (in flat SoA layout; zero `BTreeMap` in steady state).
        commit_poses: Option<SoaPoseBuffer>,
        state: Option<AnimationControllerState>,
        blend: Option<AnimationBlendState>,
        root: Option<crate::RootMotionState>,
        transition_json: Option<String>,
        events: Vec<(AnimationControllerEvent, String)>,
        /// Present when inactive/paused entity initialized on this tick and needs `cleared_root`.
        inactive_initialized: bool,
    }

    let dense_table = crate::rig::take_dense_rig_table_read(world)?;
    let result = (|| -> Result<(), String> {
        // Phase 1: gather immutable per-controller references and joint Transform pointers in canonical order.
        let mut jobs = Vec::with_capacity(handles.len());
        let mut joint_transforms: Vec<Option<&Transform>> = Vec::new();

        for handle in handles {
            let id = world
                .entity_id(handle)?
                .ok_or("Unknown animation controller entity")?;
            let controller = world
                .get_by_handle::<AnimationController>(handle)?
                .ok_or("Entity has no animation controller")?;
            if world
                .get_by_handle::<AnimationBlendGraph>(handle)?
                .is_some()
                || world.get_by_handle::<AnimationMachine>(handle)?.is_some()
                || world.get_by_handle::<RigState>(handle)?.is_some()
                || world
                    .get_by_handle::<AnimationMachineState>(handle)?
                    .is_some()
            {
                return Err("AnimationController has conflicting playback authority".into());
            }
            let rig = world
                .get_by_handle::<Rig>(handle)?
                .ok_or("Controller requires Rig")?;
            let params = world
                .get_by_handle::<AnimationParameters>(handle)?
                .ok_or("Controller requires parameters")?;
            let dense = dense_table.rig_view_for_handle(handle);
            let existing_state = world.get_by_handle::<AnimationControllerState>(handle)?;
            let existing_blend = world.get_by_handle::<AnimationBlendState>(handle)?;
            let active = world.is_entity_active_by_handle(handle)?;
            let root_motion = if has_any_root_motion
                && let Some(def) = world.get_by_handle::<RootMotion>(handle)?
            {
                Some((def, crate::root_motion::resolve_source(world, id, def)))
            } else {
                None
            };
            let has_ik = has_any_ik && crate::ik::owns_rig_read(world, id)?;
            let jt_start = joint_transforms.len();
            joint_transforms.reserve(dense.joints.len());
            for joint in dense.joints {
                joint_transforms.push(world.get_by_handle::<Transform>(joint.handle)?);
            }
            let jt_end = joint_transforms.len();
            jobs.push(ControllerParallelJob {
                handle,
                id,
                controller,
                rig,
                params,
                dense,
                existing_state,
                existing_blend,
                active,
                root_motion,
                has_ik,
                joint_transforms_range: jt_start..jt_end,
            });
        }

        // Phase 2: evaluate controllers in parallel across disjoint flat SoA pose buffers.
        let mut outputs: Vec<ControllerJobOutput> = (0..jobs.len())
            .map(|_| ControllerJobOutput {
                saved_poses_for_ik: None,
                commit_poses: None,
                state: None,
                blend: None,
                root: None,
                transition_json: None,
                events: Vec::new(),
                inactive_initialized: false,
            })
            .collect();

        let eval_job = |job: &ControllerParallelJob<'_, '_>,
                        out_slot: &mut ControllerJobOutput,
                        scratch: &mut crate::animation_blend::BlendEvalScratch|
         -> Result<(), String> {
            // Definitions validation (O(1) rig/rest checks via DenseRigView).
            job.dense.rest_poses_valid.clone()?;
            validate_animation_controller(job.controller)?;
            crate::animation_machine::validate_parameters(job.params)?;
            let bindings_valid = crate::rig::validate_rig_with_dense(job.rig, job.dense)?;
            validate_bindings_dense(job.controller, job.rig, job.params, job.dense.joints)?;

            let rm_ref = job.root_motion.as_ref().map(|(def, res)| (*def, res));
            let fade_ctx = fade::DenseFadeContext {
                controller: job.controller,
                rig: job.rig,
                dense: job.dense,
                bindings_valid,
                root_motion: rm_ref,
                tick: world_tick,
            };
            let cur_transforms = &joint_transforms[job.joint_transforms_range.clone()];

            // Helper: prepare_commit into flat SoA poses without touching ReadWorld or BTreeMap<String, Transform>.
            let prepare_commit_soa = |mut state: AnimationControllerState,
                                      mut blend: AnimationBlendState,
                                      scratch: &mut crate::animation_blend::BlendEvalScratch|
             -> Result<
                (
                    AnimationControllerState,
                    AnimationBlendState,
                    Option<crate::RootMotionState>,
                    SoaPoseBuffer,
                ),
                String,
            > {
                let node = job
                    .controller
                    .states
                    .get(&state.state)
                    .ok_or("Unknown controller state")?;
                let graph = &job.controller.graphs[&node.graph];
                crate::animation_blend::validate_clocks(graph, job.rig, &blend)?;
                validate_sync_clocks(node, job.rig, &blend.clips)?;
                blend.sampled_parameters =
                    crate::animation_blend::parameters(graph, &state.sampled_parameters)?;
                blend.sampled_tick = world_tick;
                let mut poses = SoaPoseBuffer::default();
                let mut weights = crate::animation_blend::CompactBlendWeights::default();
                evaluate_graph_dense_soa(
                    job.rig,
                    job.dense,
                    bindings_valid,
                    graph,
                    &blend,
                    &mut poses,
                    &mut weights,
                    scratch,
                )?;
                weights.write_into(graph, &mut blend.weights);
                let root = if let Some((def, joint_res)) = rm_ref {
                    let joint = joint_res.as_ref().map_err(Clone::clone)?;
                    Some(crate::root_motion::prepare_sample_soa_pure(
                        job.rig,
                        graph,
                        def,
                        joint,
                        &blend,
                        state.advanced.then_some(&state.previous_clips),
                        world_tick,
                        true,
                        job.dense.joints,
                        &mut poses,
                    )?)
                } else {
                    None
                };
                fade::prepare_dense(
                    fade_ctx,
                    &state.sampled_parameters,
                    &mut state.fade,
                    scratch,
                )?;
                fade::apply_dense(fade_ctx, &state, &mut poses, scratch)?;
                state.events = clock::events(
                    node,
                    job.rig,
                    &state.previous_clips,
                    &blend.clips,
                    state.advanced,
                    &state.sampled_parameters,
                )?;
                validate_state(&state)?;
                if !job.has_ik {
                    for slot in cur_transforms {
                        if slot.is_none() {
                            return Err("Controller joint missing transform".into());
                        }
                    }
                }
                Ok((state, blend, root, poses))
            };

            let (mut state, mut blend, init_commit) = match (job.existing_state, job.existing_blend)
            {
                (None, None) => {
                    let init_blend = initial_blend(
                        &job.controller.graphs
                            [&job.controller.states[&job.controller.initial].graph],
                        job.controller.autoplay,
                        world_tick,
                    );
                    let init_state = AnimationControllerState {
                        state: job.controller.initial.clone(),
                        sampled_parameters: job.params.clone(),
                        decision: decide(
                            job.controller,
                            &job.controller.initial,
                            job.params,
                            None,
                            world_tick,
                            AnimationDecisionKind::Initialize,
                        )?,
                        fade: None,
                        previous_clips: init_blend.clips.clone(),
                        advanced: false,
                        events: Vec::new(),
                    };
                    let (st, bl, rm, poses) = prepare_commit_soa(init_state, init_blend, scratch)?;
                    (st, bl, Some((rm, poses)))
                }
                (Some(existing_state), Some(existing_blend)) => {
                    validate_state(existing_state)?;
                    let node = job
                        .controller
                        .states
                        .get(&existing_state.state)
                        .ok_or("Unknown selected controller state")?;
                    let graph = &job.controller.graphs[&node.graph];
                    validate_bindings_dense(
                        job.controller,
                        job.rig,
                        &existing_state.sampled_parameters,
                        job.dense.joints,
                    )?;
                    crate::animation_blend::validate_clocks(graph, job.rig, existing_blend)?;
                    validate_sync_clocks(node, job.rig, &existing_blend.clips)?;
                    if existing_blend.sampled_tick > world_tick
                        || existing_state.decision.tick != existing_blend.sampled_tick
                    {
                        return Err(
                            "Controller observation tick disagrees with sampled graph".into()
                        );
                    }
                    if existing_blend.sampled_parameters
                        != crate::animation_blend::parameters(
                            graph,
                            &existing_state.sampled_parameters,
                        )?
                    {
                        return Err("Controller sampled typed/numeric parameters disagree".into());
                    }
                    let decision = decide(
                        job.controller,
                        &existing_state.decision.from,
                        &existing_state.sampled_parameters,
                        existing_state.decision.fade_before.clone(),
                        existing_state.decision.tick,
                        existing_state.decision.kind,
                    )?;
                    if decision != existing_state.decision
                        || (decision.kind == AnimationDecisionKind::Initialize
                            && (existing_state.state != job.controller.initial
                                || decision.from != job.controller.initial))
                    {
                        return Err("Controller decision disagrees with sampled parameters".into());
                    }
                    let expected_state = if decision.taken {
                        job.controller.transitions[decision.selected.unwrap() as usize]
                            .to
                            .as_str()
                    } else {
                        decision.from.as_str()
                    };
                    if existing_state.state != expected_state
                        || existing_state.advanced != (decision.kind == AnimationDecisionKind::Tick)
                    {
                        return Err(
                            "Controller selected state/advancement disagrees with decision".into(),
                        );
                    }
                    crate::animation_blend::validate_clip_map(
                        graph,
                        job.rig,
                        &existing_state.previous_clips,
                    )?;
                    validate_sync_clocks(node, job.rig, &existing_state.previous_clips)?;
                    let clocks_match = if existing_state.advanced {
                        advance_clocks(node, job.rig, &existing_state.previous_clips)?
                            == existing_blend.clips
                    } else {
                        existing_state.previous_clips == existing_blend.clips
                    };
                    if !clocks_match
                        || clock::events(
                            node,
                            job.rig,
                            &existing_state.previous_clips,
                            &existing_blend.clips,
                            existing_state.advanced,
                            &existing_state.sampled_parameters,
                        )? != existing_state.events
                    {
                        return Err("Controller clock interval or emitted events disagree".into());
                    }
                    let expected_fade = match decision.kind {
                        AnimationDecisionKind::Initialize | AnimationDecisionKind::Seek => None,
                        AnimationDecisionKind::Sample => decision.fade_before.clone(),
                        AnimationDecisionKind::Tick => {
                            let mut p = if decision.taken {
                                Some(AnimationFadeProgress {
                                    transition: decision.selected.unwrap(),
                                    elapsed_ticks: 0,
                                })
                            } else {
                                decision.fade_before.clone()
                            };
                            if let Some(fade) = &mut p {
                                fade.elapsed_ticks += 1;
                                if fade.elapsed_ticks
                                    >= job.controller.transitions[fade.transition as usize]
                                        .blend_ticks
                                {
                                    p = None;
                                }
                            }
                            p
                        }
                    };
                    if progress(existing_state.fade.as_ref()) != expected_fade {
                        return Err("Controller fade progress disagrees with its decision".into());
                    }
                    let mut saved_poses = SoaPoseBuffer::default();
                    let mut saved_weights = crate::animation_blend::CompactBlendWeights::default();
                    evaluate_graph_dense_soa(
                        job.rig,
                        job.dense,
                        bindings_valid,
                        graph,
                        existing_blend,
                        &mut saved_poses,
                        &mut saved_weights,
                        scratch,
                    )?;
                    if !saved_weights.matches_map(graph, &existing_blend.weights) {
                        return Err(
                            "Controller graph weights disagree with sampled parameters".into()
                        );
                    }
                    if let Some((def, joint_res)) = rm_ref {
                        let joint = joint_res.as_ref().map_err(Clone::clone)?;
                        crate::root_motion::strip_pose_soa_for_joint(
                            def,
                            joint,
                            job.dense.joints,
                            &mut saved_poses,
                        )?;
                    }
                    fade::apply_dense(fade_ctx, existing_state, &mut saved_poses, scratch)?;
                    if job.has_ik {
                        out_slot.saved_poses_for_ik = Some(saved_poses);
                    } else {
                        for (i, slot) in cur_transforms.iter().enumerate() {
                            let expected = saved_poses.to_transform(i);
                            if *slot != Some(&expected) {
                                return Err(
                                    "Controller joint pose disagrees with clocks, fade and sampled modifiers"
                                        .into(),
                                );
                            }
                        }
                    }
                    (existing_state.clone(), existing_blend.clone(), None)
                }
                _ => {
                    return Err(
                        "Controller and blend observation states must initialize together".into(),
                    );
                }
            };

            if !blend.playing || !job.active {
                let graph = &job.controller.graphs[&job.controller.states[&state.state].graph];
                let cleared_root = if let Some((def, joint_res)) = rm_ref {
                    let joint = joint_res.as_ref().map_err(Clone::clone)?;
                    let mut dummy = SoaPoseBuffer::default();
                    dummy.copy_from_soa_slices(
                        job.dense.rest_translations,
                        job.dense.rest_rotations,
                        job.dense.rest_scales,
                    );
                    Some(crate::root_motion::prepare_sample_soa_pure(
                        job.rig,
                        graph,
                        def,
                        joint,
                        &blend,
                        None,
                        world_tick,
                        true,
                        job.dense.joints,
                        &mut dummy,
                    )?)
                } else {
                    None
                };
                if let Some((init_root, init_poses)) = init_commit {
                    out_slot.root = cleared_root.or(init_root);
                    out_slot.blend = Some(blend);
                    out_slot.state = Some(state);
                    out_slot.commit_poses = Some(init_poses);
                    out_slot.inactive_initialized = true;
                } else {
                    out_slot.root = cleared_root;
                }
                return Ok(());
            }

            // Advance controller tick directly with flat SoA raw_pose capture when a Frozen fade starts.
            let decision = decide(
                job.controller,
                &state.state,
                job.params,
                progress(state.fade.as_ref()),
                step_tick,
                AnimationDecisionKind::Tick,
            )?;
            if decision.taken {
                let index = decision.selected.unwrap();
                let transition = &job.controller.transitions[index as usize];
                let (from_pose, live) = match transition.fade_mode {
                    AnimationFadeMode::Frozen => {
                        let cur_graph =
                            &job.controller.graphs[&job.controller.states[&state.state].graph];
                        let mut raw_soa = SoaPoseBuffer::default();
                        let mut raw_weights =
                            crate::animation_blend::CompactBlendWeights::default();
                        evaluate_graph_dense_soa(
                            job.rig,
                            job.dense,
                            bindings_valid,
                            cur_graph,
                            &blend,
                            &mut raw_soa,
                            &mut raw_weights,
                            scratch,
                        )?;
                        if let Some((def, joint_res)) = rm_ref {
                            let joint = joint_res.as_ref().map_err(Clone::clone)?;
                            crate::root_motion::strip_pose_soa_for_joint(
                                def,
                                joint,
                                job.dense.joints,
                                &mut raw_soa,
                            )?;
                        }
                        fade::apply_dense(fade_ctx, &state, &mut raw_soa, scratch)?;
                        let map: BTreeMap<String, Transform> = job
                            .dense
                            .joints
                            .iter()
                            .enumerate()
                            .map(|(i, j)| (j.name.to_string(), raw_soa.to_transform(i)))
                            .collect();
                        (map, None)
                    }
                    AnimationFadeMode::Live => (
                        BTreeMap::new(),
                        Some(Box::new(AnimationControllerSource {
                            state: state.state.clone(),
                            blend: blend.clone(),
                            previous_clips: blend.clips.clone(),
                            fade: state.fade.clone(),
                        })),
                    ),
                };
                let old_clips = blend.clips.clone();
                state.state = transition.to.clone();
                let node = &job.controller.states[&state.state];
                blend = initial_blend(&job.controller.graphs[&node.graph], true, step_tick);
                if let AnimationTransitionSync::Phase {
                    source_leaf,
                    target_leaf,
                } = &transition.sync
                {
                    let old = &old_clips[source_leaf];
                    let source_duration = job.rig.clips[&old.clip].duration_ticks;
                    let target = blend
                        .clips
                        .get_mut(target_leaf)
                        .ok_or("Phase target leaf missing")?;
                    let clip = &job.rig.clips[&target.clip];
                    target.position_ticks =
                        ((old.position_ticks as u64 * clip.duration_ticks as u64)
                            / source_duration as u64) as u32;
                    if clip.looped && target.position_ticks == clip.duration_ticks {
                        target.position_ticks = 0;
                    }
                }
                clock::synchronize(node, job.rig, &mut blend.clips)?;
                state.fade = (transition.blend_ticks > 0).then_some(AnimationControllerFade {
                    transition: index,
                    from_pose,
                    elapsed_ticks: 0,
                    live,
                });
            }
            state.sampled_parameters = job.params.clone();
            state.decision = decision;
            state.previous_clips = blend.clips.clone();
            state.advanced = true;
            blend.clips = advance_clocks(
                &job.controller.states[&state.state],
                job.rig,
                &state.previous_clips,
            )?;
            fade::advance(job.controller, job.rig, &mut state.fade, true)?;

            let (final_state, final_blend, final_root, final_poses) =
                prepare_commit_soa(state, blend, scratch)?;
            if final_state.decision.taken {
                out_slot.transition_json =
                    Some(serde_json::to_string(&final_state.decision).map_err(|e| e.to_string())?);
            }
            if !final_state.events.is_empty() {
                out_slot.events.reserve(final_state.events.len());
                for event in &final_state.events {
                    let payload = serde_json::to_string(event).map_err(|e| e.to_string())?;
                    out_slot.events.push((event.clone(), payload));
                }
            }
            out_slot.state = Some(final_state);
            out_slot.blend = Some(final_blend);
            out_slot.root = final_root;
            out_slot.commit_poses = Some(final_poses);
            Ok(())
        };

        let use_parallel = parallel
            && jobs.len() >= PARALLEL_CONTROLLER_THRESHOLD
            && crate::parallel::worker_count() > 1;
        if use_parallel {
            crate::parallel::try_for_each_chunk_mut(&mut outputs, 1, |start, out_chunk| {
                let mut chunk_scratch = crate::animation_blend::take_blend_eval_scratch();
                let chunk_res = (|| {
                    for (offset, out_slot) in out_chunk.iter_mut().enumerate() {
                        eval_job(&jobs[start + offset], out_slot, &mut chunk_scratch)?;
                    }
                    Ok::<(), String>(())
                })();
                crate::animation_blend::return_blend_eval_scratch(chunk_scratch);
                chunk_res
            })?;
        } else {
            let mut scratch = crate::animation_blend::take_blend_eval_scratch();
            let seq_res = (|| {
                for (job, out_slot) in jobs.iter().zip(outputs.iter_mut()) {
                    eval_job(job, out_slot, &mut scratch)?;
                }
                Ok::<(), String>(())
            })();
            crate::animation_blend::return_blend_eval_scratch(scratch);
            seq_res?;
        }

        // Phase 3: stage IK (if any), SkeletonPose FK, handle-based component writes, observations, and events.
        let mut controller_states = Vec::with_capacity(jobs.len());
        let mut blend_states = Vec::with_capacity(jobs.len());
        let mut skeleton_pose_writes = Vec::new();
        let mut root_states = Vec::new();
        let mut obs_writes = Vec::new();
        let mut transform_writes = Vec::new();

        for (job, out_slot) in jobs.into_iter().zip(outputs) {
            let handle = job.handle;
            let id = job.id;
            let cur_transforms = &joint_transforms[job.joint_transforms_range];

            // Complete IK validation on saved pose if this controller has IK modifiers.
            if let Some(saved_poses) = out_slot.saved_poses_for_ik {
                let mut pose_map: BTreeMap<String, Transform> = job
                    .dense
                    .joints
                    .iter()
                    .enumerate()
                    .map(|(i, j)| (j.name.to_string(), saved_poses.to_transform(i)))
                    .collect();
                crate::ik::validate_sample(world, id, &mut pose_map)?;
                for (joint, slot) in job.dense.joints.iter().zip(cur_transforms.iter()) {
                    let expected = &pose_map[joint.name.as_ref()];
                    if *slot != Some(expected) {
                        return Err(
                            "Controller joint pose disagrees with clocks, fade and sampled modifiers"
                                .into(),
                        );
                    }
                }
            }

            let existing_obs = world.get_by_handle::<AnimationObservations>(handle)?;
            let mut obs = existing_obs.cloned().unwrap_or_default();
            let source_hash = if obs.streams.contains_key(&AnimationProducer::Controller) {
                String::new()
            } else {
                behavior_animation::source_hash_read(world, id, AnimationProducer::Controller)?
            };
            let mut obs_dirty = behavior_animation::begin_frame_in_place(
                &mut obs,
                AnimationProducer::Controller,
                world_tick,
                &source_hash,
            );

            if let Some(commit_poses) = out_slot.commit_poses {
                if job.dense.has_skeleton_pose {
                    let mut skel = world
                        .get_by_handle::<crate::SkeletonPose>(handle)?
                        .ok_or("Packed controller rig is missing SkeletonPose")?
                        .clone();
                    let rig_world = if world.parent(id)?.is_none()
                        && let Some(t) = world.get_by_handle::<Transform>(handle)?
                    {
                        crate::simd_pose::trs_to_mat4(t.translation, t.rotation, t.scale)
                    } else {
                        world.world_matrix(id)?
                    };
                    if job.has_ik {
                        let mut pose_map: BTreeMap<String, Transform> = job
                            .dense
                            .joints
                            .iter()
                            .enumerate()
                            .map(|(i, j)| (j.name.to_string(), commit_poses.to_transform(i)))
                            .collect();
                        let ik = crate::ik::prepare_sample(world, id, &mut pose_map)?;
                        skel.ensure_current_arrays();
                        for joint in job.dense.joints {
                            if let Some(t) = pose_map.get(joint.name.as_ref()) {
                                let sidx = usize::from(joint.skeleton_index);
                                if sidx < skel.positions.len() {
                                    skel.positions[sidx] = t.translation;
                                    skel.rotations[sidx] = t.rotation;
                                    skel.scales[sidx] = t.scale;
                                }
                            }
                        }
                        skel.recompute_fk(rig_world)?;
                        for (joint, slot) in job.dense.joints.iter().zip(cur_transforms.iter()) {
                            if joint.materialized && slot.is_none() {
                                return Err("Controller joint missing transform".into());
                            }
                        }
                        ik.commit_parallel(out)?;
                        for joint in job.dense.joints {
                            if !joint.materialized {
                                continue;
                            }
                            let t = if joint.socket_direct_to_rig {
                                crate::simd_pose::compose_rig_local_trs(
                                    usize::from(joint.skeleton_index),
                                    &skel.parent_indices,
                                    &skel.positions,
                                    &skel.rotations,
                                    &skel.scales,
                                )
                            } else {
                                pose_map.remove(joint.name.as_ref()).unwrap_or_else(|| {
                                    skel.local_transform(usize::from(joint.skeleton_index))
                                })
                            };
                            transform_writes.push((joint.handle, t));
                        }
                    } else {
                        commit_poses.write_to_skeleton_pose(
                            job.dense.joints,
                            &mut skel,
                            rig_world,
                        )?;
                        commit_poses.push_materialized_sockets(
                            job.dense.joints,
                            &skel,
                            &mut transform_writes,
                        );
                    }
                    skeleton_pose_writes.push((handle, skel));
                } else if job.has_ik {
                    let mut pose_map: BTreeMap<String, Transform> = job
                        .dense
                        .joints
                        .iter()
                        .enumerate()
                        .map(|(i, j)| (j.name.to_string(), commit_poses.to_transform(i)))
                        .collect();
                    let ik = crate::ik::prepare_sample(world, id, &mut pose_map)?;
                    for slot in cur_transforms {
                        if slot.is_none() {
                            return Err("Controller joint missing transform".into());
                        }
                    }
                    ik.commit_parallel(out)?;
                    for joint in job.dense.joints {
                        if let Some(pose) = pose_map.remove(joint.name.as_ref()) {
                            transform_writes.push((joint.handle, pose));
                        }
                    }
                } else {
                    commit_poses.push_transforms_by_handle(job.dense.joints, &mut transform_writes);
                }
                if let Some(root) = out_slot.root {
                    root_states.push((handle, root));
                }
                if let Some(blend) = out_slot.blend {
                    blend_states.push((handle, blend));
                }
                if let Some(state) = out_slot.state {
                    controller_states.push((handle, state));
                }
            } else if let Some(root) = out_slot.root {
                root_states.push((handle, root));
            }

            if !out_slot.inactive_initialized {
                if let Some(payload) = out_slot.transition_json {
                    out.emit("animation.controller.transition", id, None, payload);
                }
                for (event, payload) in out_slot.events {
                    behavior_animation::record_in_place(
                        &mut obs,
                        AnimationProducer::Controller,
                        world_tick,
                        &source_hash,
                        AnimationOccurrence {
                            clip: event.clip.clone(),
                            kind: event.kind.into(),
                            marker: event.marker.clone(),
                        },
                    )?;
                    obs_dirty = true;
                    let kind = match event.kind {
                        AnimationControllerEventKind::Marker => "animation.controller.marker",
                        AnimationControllerEventKind::Looped => "animation.controller.looped",
                        AnimationControllerEventKind::Finished => "animation.controller.finished",
                    };
                    out.emit(kind, id, None, payload);
                }
            }
            if obs_dirty {
                obs_writes.push((handle, obs));
            }
        }

        if !root_states.is_empty() {
            out.set_components_by_handle(root_states)?;
        }
        if !blend_states.is_empty() {
            out.set_components_by_handle(blend_states)?;
        }
        if !controller_states.is_empty() {
            out.set_components_by_handle(controller_states)?;
        }
        if !skeleton_pose_writes.is_empty() {
            out.set_components_by_handle(skeleton_pose_writes)?;
        }
        if !transform_writes.is_empty() {
            out.set_components_by_handle(transform_writes)?;
        }
        if !obs_writes.is_empty() {
            out.set_components_by_handle(obs_writes)?;
        }
        Ok(())
    })();
    crate::rig::return_dense_rig_table(dense_table);
    result
}

fn validate_owner_with_joints<'id, W: crate::world_read::AnimWorldRead>(
    world: &W,
    id: &'id str,
    joints: crate::rig::RigJoints,
) -> Result<CheckedController<'id>, String> {
    let checked = definitions_with_joints(world, id, joints)?;
    let c = world.get::<AnimationController>(id)?.unwrap();
    let Some(state) = world.get::<AnimationControllerState>(id)? else {
        if world.get::<AnimationBlendState>(id)?.is_some() {
            return Err("Controller clock state is missing its observation".into());
        }
        return Ok(checked);
    };
    let blend = world
        .get::<AnimationBlendState>(id)?
        .ok_or("Controller observation has no clocks")?;
    validate_state(state)?;
    let node = c
        .states
        .get(&state.state)
        .ok_or("Unknown selected controller state")?;
    let graph = &c.graphs[&node.graph];
    let rig = world.get::<Rig>(id)?.unwrap();

    // Definitions already checked this controller and rig, and validate_state
    // checked the sampled parameters. Their bindings still need checking
    // because the saved sample can differ from the current input parameters.
    validate_bindings(
        c,
        rig,
        &state.sampled_parameters,
        &checked.joints.keys().map(String::as_str).collect(),
        false,
    )?;
    crate::animation_blend::validate_clocks(graph, rig, blend)?;
    validate_sync_clocks(node, rig, &blend.clips)?;
    if blend.sampled_tick > world.tick() || state.decision.tick != blend.sampled_tick {
        return Err("Controller observation tick disagrees with sampled graph".into());
    }
    if blend.sampled_parameters
        != crate::animation_blend::parameters(graph, &state.sampled_parameters)?
    {
        return Err("Controller sampled typed/numeric parameters disagree".into());
    }
    let decision = decide(
        c,
        &state.decision.from,
        &state.sampled_parameters,
        state.decision.fade_before.clone(),
        state.decision.tick,
        state.decision.kind,
    )?;
    if decision != state.decision
        || (decision.kind == AnimationDecisionKind::Initialize
            && (state.state != c.initial || decision.from != c.initial))
    {
        return Err("Controller decision disagrees with sampled parameters".into());
    }
    let expected_state = if decision.taken {
        c.transitions[decision.selected.unwrap() as usize]
            .to
            .as_str()
    } else {
        decision.from.as_str()
    };
    if state.state != expected_state
        || state.advanced != (decision.kind == AnimationDecisionKind::Tick)
    {
        return Err("Controller selected state/advancement disagrees with decision".into());
    }
    crate::animation_blend::validate_clip_map(graph, rig, &state.previous_clips)?;
    validate_sync_clocks(node, rig, &state.previous_clips)?;
    let clocks_match = if state.advanced {
        advance_clocks(node, rig, &state.previous_clips)? == blend.clips
    } else {
        state.previous_clips == blend.clips
    };
    if !clocks_match
        || clock::events(
            node,
            rig,
            &state.previous_clips,
            &blend.clips,
            state.advanced,
            &state.sampled_parameters,
        )? != state.events
    {
        return Err("Controller clock interval or emitted events disagree".into());
    }
    let expected_fade = match decision.kind {
        AnimationDecisionKind::Initialize | AnimationDecisionKind::Seek => None,
        AnimationDecisionKind::Sample => decision.fade_before.clone(),
        AnimationDecisionKind::Tick => {
            let mut p = if decision.taken {
                Some(AnimationFadeProgress {
                    transition: decision.selected.unwrap(),
                    elapsed_ticks: 0,
                })
            } else {
                decision.fade_before.clone()
            };
            if let Some(fade) = &mut p {
                fade.elapsed_ticks += 1;
                if fade.elapsed_ticks >= c.transitions[fade.transition as usize].blend_ticks {
                    p = None;
                }
            }
            p
        }
    };
    if progress(state.fade.as_ref()) != expected_fade {
        return Err("Controller fade progress disagrees with its decision".into());
    }
    let (mut poses, weights) = checked.evaluate(world, graph, blend)?;
    if weights != blend.weights {
        return Err("Controller graph weights disagree with sampled parameters".into());
    }
    crate::root_motion::strip_pose(world, id, &mut poses)?;
    fade::apply(world, &checked, c, state, &mut poses)?;
    crate::ik::validate_sample(world, id, &mut poses)?;
    let joints = &checked.joints;
    for (name, pose) in poses {
        if world.get::<Transform>(&joints[&name].0)? != Some(&pose) {
            return Err(
                "Controller joint pose disagrees with clocks, fade and sampled modifiers".into(),
            );
        }
    }
    Ok(checked)
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<AnimationControllerState>()
        && !world.has_component_type::<AnimationController>()
    {
        return Ok(());
    }
    if world.has_component_type::<AnimationControllerState>() {
        for (id, _) in world.iter::<AnimationControllerState>() {
            if !owns(world, id) {
                return Err("Controller observation has no authored controller".into());
            }
        }
    }
    if world.has_component_type::<AnimationController>() {
        let mut by_rig: Option<BTreeMap<String, crate::rig::RigJoints>> = None;
        for (id, _) in world.iter::<AnimationController>() {
            let joints = by_rig
                .get_or_insert_with(|| crate::rig::joints_by_rig(world))
                .remove(id)
                .unwrap_or_default();
            validate_owner_with_joints(world, id, joints)?;
        }
    }
    Ok(())
}
