//! Controller decisions, interruption capture and exact reconstruction. Visual
//! transitions never become root displacement or bake a previous IK correction.
use super::*;
use crate::behavior_animation::{self, AnimationOccurrence, AnimationProducer};
use engine_core::TickContext;
type Pose = BTreeMap<String, Transform>;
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
fn commit(
    world: &mut EngineWorld,
    checked: &CheckedController<'_>,
    mut state: AnimationControllerState,
    mut blend: AnimationBlendState,
) -> Result<(), String> {
    let id = checked.id;
    let controller = world.get::<AnimationController>(id).unwrap();
    let node = controller
        .states
        .get(&state.state)
        .ok_or("Unknown controller state")?;
    let graph = &controller.graphs[&node.graph];
    let rig = world.get::<Rig>(id).unwrap();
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
    for name in poses.keys() {
        if world.get::<Transform>(&joints[name].0).is_none() {
            return Err("Controller joint missing transform".into());
        }
    }
    // All preparation is complete. Ordinary engine system-error quarantine still
    // applies if a trusted custom codec fails during the following writes.
    ik.commit(world)?;
    if let Some(output) = root {
        if let Some(slot) = world.get_mut::<crate::RootMotionState>(id) {
            *slot = output;
        } else {
            world.insert(id, output)?;
        }
    }
    if let Some(slot) = world.get_mut::<AnimationBlendState>(id) {
        *slot = blend;
    } else {
        world.insert(id, blend)?;
    }
    if let Some(slot) = world.get_mut::<AnimationControllerState>(id) {
        *slot = state;
    } else {
        world.insert(id, state)?;
    }
    for (name, pose) in poses {
        *world.get_mut::<Transform>(&joints[&name].0).unwrap() = pose;
    }
    Ok(())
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
    let c = world.get::<AnimationController>(id).unwrap();
    let values = world.get::<AnimationParameters>(id).unwrap().clone();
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
        let c = world.get::<AnimationController>(&id).unwrap();
        let rig = world.get::<Rig>(&id).unwrap();
        let mut state = world.get::<AnimationControllerState>(&id).unwrap().clone();
        let values = world.get::<AnimationParameters>(&id).unwrap().clone();
        let decision = decide(
            c,
            &state.state,
            &values,
            progress(state.fade.as_ref()),
            context.tick,
            AnimationDecisionKind::Tick,
        )?;
        if decision.taken {
            let index = decision.selected.unwrap();
            let transition = &c.transitions[index as usize];
            let (from_pose, live) = match transition.fade_mode {
                AnimationFadeMode::Frozen => (raw_pose(world, &checked, &state, &blend)?, None),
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
            blend = initial_blend(&c.graphs[&node.graph], true, context.tick);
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
        fade::advance(c, rig, &mut state.fade, true)?;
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
#[allow(clippy::type_complexity)]
fn prepare_commit_read(
    world: &engine_core::ReadWorld<'_>,
    checked: &CheckedController<'_>,
    mut state: AnimationControllerState,
    mut blend: AnimationBlendState,
) -> Result<
    (
        AnimationControllerState,
        AnimationBlendState,
        Option<crate::RootMotionState>,
        crate::ik::PreparedModifiers,
        Vec<(String, Transform)>,
    ),
    String,
> {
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
    Ok((state, blend, root, ik, transforms))
}

pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    context: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    if !world.has_component_type::<AnimationController>() {
        return Ok(());
    }
    let ids = world.query::<AnimationController>()?;
    if ids.is_empty() {
        return Ok(());
    }
    let mut by_rig = crate::rig::joints_by_rig_read(world)?;
    let mut controller_states = Vec::new();
    let mut blend_states = Vec::new();
    let mut root_states = Vec::new();
    let mut obs_writes = Vec::new();
    let mut transform_writes = Vec::new();

    for id in ids {
        let joints = by_rig.remove(&id).unwrap_or_default();
        let (checked, mut state, mut blend, init_commit) = match (
            world.get::<AnimationControllerState>(&id)?,
            world.get::<AnimationBlendState>(&id)?,
        ) {
            (None, None) => {
                let checked = definitions_with_joints(world, &id, joints)?;
                let c = world.get::<AnimationController>(&id)?.unwrap();
                let values = world.get::<AnimationParameters>(&id)?.unwrap().clone();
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
                let (state, blend, root, ik, transforms) =
                    prepare_commit_read(world, &checked, state, blend)?;
                (checked, state, blend, Some((root, ik, transforms)))
            }
            (Some(state), Some(blend)) => {
                let checked = validate_owner_with_joints(world, &id, joints)?;
                (checked, state.clone(), blend.clone(), None)
            }
            _ => {
                definitions_with_joints(world, &id, joints)?;
                return Err(
                    "Controller and blend observation states must initialize together".into(),
                );
            }
        };

        let existing_obs = world.get::<AnimationObservations>(&id)?;
        let mut obs = existing_obs.cloned().unwrap_or_default();
        let source_hash = if obs.streams.contains_key(&AnimationProducer::Controller) {
            String::new()
        } else {
            behavior_animation::source_hash_read(world, &id, AnimationProducer::Controller)?
        };
        let mut obs_dirty = behavior_animation::begin_frame_in_place(
            &mut obs,
            AnimationProducer::Controller,
            world.tick(),
            &source_hash,
        );

        if !blend.playing || !world.is_entity_active(&id)? {
            let c = world.get::<AnimationController>(&id)?.unwrap();
            let graph = &c.graphs[&c.states[&state.state].graph];
            let cleared_root =
                crate::root_motion::prepare_clear_output(world, &id, &blend, Some(graph))?;
            if let Some((init_root, init_ik, init_transforms)) = init_commit {
                init_ik.commit_parallel(out)?;
                if let Some(root) = cleared_root.or(init_root) {
                    root_states.push((id.clone(), root));
                }
                blend_states.push((id.clone(), blend));
                controller_states.push((id.clone(), state));
                transform_writes.extend(init_transforms);
            } else if let Some(root) = cleared_root {
                root_states.push((id.clone(), root));
            }
            if obs_dirty {
                obs_writes.push((id, obs));
            }
            continue;
        }

        let c = world.get::<AnimationController>(&id)?.unwrap();
        let rig = world.get::<Rig>(&id)?.unwrap();
        let values = world.get::<AnimationParameters>(&id)?.unwrap().clone();
        let decision = decide(
            c,
            &state.state,
            &values,
            progress(state.fade.as_ref()),
            context.tick,
            AnimationDecisionKind::Tick,
        )?;
        if decision.taken {
            let index = decision.selected.unwrap();
            let transition = &c.transitions[index as usize];
            let (from_pose, live) = match transition.fade_mode {
                AnimationFadeMode::Frozen => (raw_pose(world, &checked, &state, &blend)?, None),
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
            blend = initial_blend(&c.graphs[&node.graph], true, context.tick);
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
        fade::advance(c, rig, &mut state.fade, true)?;

        let (state, blend, root, ik, transforms) =
            prepare_commit_read(world, &checked, state, blend)?;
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

        ik.commit_parallel(out)?;
        if let Some(root) = root {
            root_states.push((id.clone(), root));
        }
        blend_states.push((id.clone(), blend));
        controller_states.push((id.clone(), state));
        transform_writes.extend(transforms);

        if let Some(payload) = transition_json {
            out.emit("animation.controller.transition", &id, None, payload);
        }
        for event in events {
            behavior_animation::record_in_place(
                &mut obs,
                AnimationProducer::Controller,
                world.tick(),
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
            out.emit(
                kind,
                &id,
                None,
                serde_json::to_string(&event).map_err(|e| e.to_string())?,
            );
        }
        if obs_dirty {
            obs_writes.push((id, obs));
        }
    }

    if !root_states.is_empty() {
        out.set_components(root_states)?;
    }
    if !blend_states.is_empty() {
        out.set_components(blend_states)?;
    }
    if !controller_states.is_empty() {
        out.set_components(controller_states)?;
    }
    if !transform_writes.is_empty() {
        out.set_components(transform_writes)?;
    }
    if !obs_writes.is_empty() {
        out.set_components(obs_writes)?;
    }
    Ok(())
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
