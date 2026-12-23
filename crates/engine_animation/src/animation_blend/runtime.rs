//! Blend-graph playback controls, dense steady-state evaluation, and serial/parallel updates.
use super::eval;
use super::validation::{
    parameters, validate_blend_graph, validate_clocks, validate_mapping,
    validate_mapping_and_sample_params_stack, validate_state, write_sampled_parameters_in_place,
};
use super::{
    AnimationBlendGraph, AnimationBlendState, BlendClipState, BlendNode, MAX_LEAVES, MAX_NODES,
};
use crate::world_read::AnimWorldRead;
use crate::{AnimationParameters, Rig, RigState};
use engine_core::{EngineWorld, EntityHandle, MAX_TICK, TickContext, Transform};
use std::collections::BTreeMap;

const MAX_BLEND_SCRATCH_CAP: usize = 64;
const PARALLEL_BLEND_THRESHOLD: usize = 4;

#[derive(Default)]
struct BlendUpdateScratch {
    graph_handles: Vec<EntityHandle>,
    pose_slots: Vec<Vec<Transform>>,
    weight_slots: Vec<eval::CompactBlendWeights>,
}

std::thread_local! {
    static BLEND_EVAL_SCRATCH: std::cell::RefCell<eval::BlendEvalScratch> =
        std::cell::RefCell::new(eval::BlendEvalScratch::default());
    static BLEND_UPDATE_SCRATCH: std::cell::RefCell<BlendUpdateScratch> =
        std::cell::RefCell::new(BlendUpdateScratch::default());
}

pub(super) fn take_blend_eval_scratch() -> eval::BlendEvalScratch {
    BLEND_EVAL_SCRATCH.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::take(&mut *s))
            .unwrap_or_default()
    })
}

pub(super) fn return_blend_eval_scratch(scratch: eval::BlendEvalScratch) {
    BLEND_EVAL_SCRATCH.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
}

#[derive(Clone, Copy)]
struct BlendWorldFlags {
    has_activation: bool,
    has_any_root_motion: bool,
    has_any_ik: bool,
}

impl BlendWorldFlags {
    fn from_read<W: AnimWorldRead>(world: &W, has_activation: bool) -> Self {
        Self {
            has_activation,
            has_any_root_motion: world.has_component_type::<crate::RootMotion>(),
            has_any_ik: world.has_component_type::<crate::TwoBoneIk>()
                || world.has_component_type::<crate::FullBodyIk>()
                || world.has_component_type::<crate::FootPlant>()
                || world.has_component_type::<crate::JointConstraint>(),
        }
    }
}

struct DenseBlendBuffers<'a> {
    poses: &'a mut Vec<Transform>,
    weights: &'a mut eval::CompactBlendWeights,
    scratch: &'a mut eval::BlendEvalScratch,
}

struct ParallelBlendStage<'a, 'b> {
    blend_states: &'a mut Vec<(String, AnimationBlendState)>,
    root_motions: &'a mut Vec<(String, crate::RootMotionState)>,
    transforms: &'a mut Vec<(String, Transform)>,
    out: &'a mut engine_core::ParallelWriteBuffer<'b>,
}

/// Pure scalar clock & parameter plan for advancing one blend graph without cloning
/// `AnimationBlendState` (`clips`, `sampled_parameters`, `weights` BTreeMaps).
struct PendingBlendPlan {
    handle: EntityHandle,
    leaf_count: usize,
    /// Next `(position_ticks, cycles)` in canonical `state.clips` BTreeMap iteration order.
    next_clocks: [(u32, u64); MAX_LEAVES],
    previous_clips: Option<BTreeMap<String, BlendClipState>>,
}

fn initial_state_from_graph(graph: &AnimationBlendGraph, tick: u64) -> AnimationBlendState {
    AnimationBlendState {
        playing: graph.autoplay,
        clips: graph
            .nodes
            .iter()
            .filter_map(|(node_id, node)| match node {
                BlendNode::Clip { clip } => Some((
                    node_id.clone(),
                    BlendClipState {
                        clip: clip.clone(),
                        position_ticks: 0,
                        cycles: 0,
                    },
                )),
                _ => None,
            })
            .collect(),
        sampled_parameters: BTreeMap::new(),
        weights: BTreeMap::new(),
        sampled_tick: tick,
    }
}

fn initial_state(world: &EngineWorld, id: &str) -> Result<AnimationBlendState, String> {
    let graph = world
        .get::<AnimationBlendGraph>(id)
        .ok_or("Entity has no blend graph")?;
    Ok(initial_state_from_graph(graph, world.tick()))
}

fn advance_leaf_clock(clock: &BlendClipState, rig: &Rig) -> Result<(u32, u64), String> {
    let clip = &rig.clips[&clock.clip];
    let next = clock.position_ticks + 1;
    if clip.looped && next >= clip.duration_ticks {
        let cycles = clock
            .cycles
            .checked_add(1)
            .filter(|c| *c <= MAX_TICK)
            .ok_or("Blend cycle limit")?;
        Ok((0u32, cycles))
    } else {
        Ok((next.min(clip.duration_ticks), clock.cycles))
    }
}

/// Shared dense evaluation & state population for both serial initial sample and parallel update.
fn evaluate_state_dense<W: AnimWorldRead>(
    world: &W,
    handle: EntityHandle,
    graph: &AnimationBlendGraph,
    state: &mut AnimationBlendState,
    dense: crate::rig::DenseRigView<'_>,
    buffers: &mut DenseBlendBuffers<'_>,
) -> Result<(), String> {
    if world.get_by_handle::<RigState>(handle)?.is_some()
        || world
            .get_by_handle::<crate::AnimationMachine>(handle)?
            .is_some()
    {
        return Err("Blend graph has conflicting playback authority".into());
    }
    let rig = world
        .get_by_handle::<Rig>(handle)?
        .ok_or("Blend graph requires Rig")?;
    let bindings_valid =
        crate::rig::validate_rig_with_dense(rig, dense.joints, dense.clip_bindings)?;
    let values = world
        .get_by_handle::<AnimationParameters>(handle)?
        .ok_or("Blend graph requires AnimationParameters")?;
    for rest in dense.rest_poses {
        crate::rig::validate_pose(rest)?;
    }
    validate_blend_graph(graph)?;
    let mut sampled_buf = [("", 0.0f64); 64];
    let sampled_len = validate_mapping_and_sample_params_stack(
        graph,
        rig,
        values,
        dense.joints,
        &mut sampled_buf,
    )?;
    validate_clocks(graph, rig, state)?;
    let mut leaf_ticks = [("", 0u32); MAX_LEAVES];
    let mut leaf_len = 0usize;
    for (k, c) in &state.clips {
        leaf_ticks[leaf_len] = (k.as_str(), c.position_ticks);
        leaf_len += 1;
    }
    eval::evaluate_dense_with_scratch(
        graph,
        rig,
        dense,
        eval::DenseEvalInput {
            bindings_valid,
            leaf_ticks: &leaf_ticks[..leaf_len],
            sampled_params: &sampled_buf[..sampled_len],
        },
        eval::DenseEvalOutput {
            dst_poses: buffers.poses,
            dst_weights: buffers.weights,
            scratch: buffers.scratch,
        },
    )?;
    buffers.weights.validate()?;
    write_sampled_parameters_in_place(&sampled_buf[..sampled_len], &mut state.sampled_parameters);
    buffers.weights.write_into(graph, &mut state.weights);
    state.sampled_tick = world.tick();
    validate_state(state)
}

fn ensure_state(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    if crate::animation_controller::owns(world, id) {
        return Err("Use controller helpers for controller-owned playback".into());
    }
    if world.get::<AnimationBlendState>(id).is_none() {
        reset_blend_graph(world, id)?;
    }
    Ok(())
}

fn commit_sample(
    world: &mut EngineWorld,
    id: &str,
    state: AnimationBlendState,
    previous_clips: Option<&BTreeMap<String, BlendClipState>>,
) -> Result<(), String> {
    let joints = crate::rig::joints(world, id);
    let mut scratch = eval::BlendEvalScratch::default();
    commit_sample_with_joints(world, id, state, previous_clips, &joints, &mut scratch)
}

fn commit_sample_with_joints(
    world: &mut EngineWorld,
    id: &str,
    mut state: AnimationBlendState,
    previous_clips: Option<&BTreeMap<String, BlendClipState>>,
    joints: &crate::rig::RigJoints,
    scratch: &mut eval::BlendEvalScratch,
) -> Result<(), String> {
    let graph = world
        .get::<AnimationBlendGraph>(id)
        .ok_or("Entity has no blend graph")?;
    if world.get::<RigState>(id).is_some() || world.get::<crate::AnimationMachine>(id).is_some() {
        return Err("Blend graph has conflicting playback authority".into());
    }
    let rig = world.get::<Rig>(id).ok_or("Blend graph requires Rig")?;
    // The ordinary end-of-tick validator is too late for malformed live keys:
    // the shared sampler assumes nonempty, correctly sized validated tracks.
    crate::rig::validate_rig(rig)?;
    let values = world
        .get::<AnimationParameters>(id)
        .ok_or("Blend graph requires AnimationParameters")?;
    for (_, rest) in joints.values() {
        crate::rig::validate_pose(rest)?;
    }
    let names = joints.keys().map(String::as_str).collect();
    validate_blend_graph(graph)?;
    validate_mapping(graph, rig, values, &names)?;
    validate_clocks(graph, rig, &state)?;
    state.sampled_parameters = parameters(graph, values)?;
    let evaluated = eval::evaluate_with_scratch(graph, rig, joints, &state, scratch)?;
    commit_evaluated_with_joints(world, id, state, evaluated, previous_clips, joints)
}

fn commit_evaluated_with_joints(
    world: &mut EngineWorld,
    id: &str,
    mut state: AnimationBlendState,
    mut evaluated: eval::Evaluated,
    previous_clips: Option<&BTreeMap<String, BlendClipState>>,
    joints: &crate::rig::RigJoints,
) -> Result<(), String> {
    state.weights = evaluated.weights;
    state.sampled_tick = world.tick();
    validate_state(&state)?;
    let root_motion = crate::root_motion::prepare_sample(
        world,
        id,
        &state,
        previous_clips,
        &mut evaluated.poses,
    )?;
    let modifiers = crate::ik::prepare_sample(world, id, &mut evaluated.poses)?;
    // Complete validation precedes writes. All target transforms are guaranteed
    // by Joint's required component and checked here for direct helper callers.
    for name in evaluated.poses.keys() {
        if world.get::<Transform>(&joints[name].0).is_none() {
            return Err("Blend joint has no Transform".into());
        }
    }
    modifiers.commit(world)?;
    if let Some(current) = world.get_mut::<AnimationBlendState>(id) {
        *current = state;
    } else {
        world.insert(id, state)?;
    }
    if let Some(output) = root_motion {
        world.insert(id, output)?;
    }
    for (name, pose) in evaluated.poses {
        *world.get_mut::<Transform>(&joints[&name].0).unwrap() = pose;
    }
    Ok(())
}

/// Initialize or reset all leaf clocks and sample current numeric parameters.
pub fn reset_blend_graph(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    if crate::animation_controller::owns(world, id) {
        return Err("Use controller helpers for controller-owned playback".into());
    }
    let state = initial_state(world, id)?;
    commit_sample(world, id, state, None)
}

/// Resample without advancing clocks. Useful after a parameter edit while paused.
pub fn sample_blend_graph(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    ensure_state(world, id)?;
    commit_sample(
        world,
        id,
        world.get::<AnimationBlendState>(id).unwrap().clone(),
        None,
    )
}

pub fn pause_blend_graph(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    ensure_state(world, id)?;
    world.get_mut::<AnimationBlendState>(id).unwrap().playing = false;
    crate::root_motion::clear_output(world, id)
}

pub fn resume_blend_graph(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    ensure_state(world, id)?;
    world.get_mut::<AnimationBlendState>(id).unwrap().playing = true;
    Ok(())
}

/// Seek every leaf to the same elapsed tick: loops use modulo and cycle count;
/// one-shots clamp. This does not change playing and emits no events.
pub fn seek_blend_graph(world: &mut EngineWorld, id: &str, tick: u64) -> Result<(), String> {
    if tick > MAX_TICK {
        return Err("Blend seek exceeds maximum tick".into());
    }
    ensure_state(world, id)?;
    let mut state = world.get::<AnimationBlendState>(id).unwrap().clone();
    let rig = world.get::<Rig>(id).ok_or("Blend graph requires Rig")?;
    validate_clocks(world.get::<AnimationBlendGraph>(id).unwrap(), rig, &state)?;
    for clock in state.clips.values_mut() {
        let clip = rig
            .clips
            .get(&clock.clip)
            .ok_or("Blend clock references missing clip")?;
        if clip.looped {
            clock.position_ticks = (tick % clip.duration_ticks as u64) as u32;
            clock.cycles = tick / clip.duration_ticks as u64;
        } else {
            clock.position_ticks = tick.min(clip.duration_ticks as u64) as u32;
            clock.cycles = 0;
        }
    }
    commit_sample(world, id, state, None)
}

/// Restart one leaf independently without resetting locomotion or changing pause.
pub fn restart_blend_clip(world: &mut EngineWorld, id: &str, node: &str) -> Result<(), String> {
    ensure_state(world, id)?;
    let mut state = world.get::<AnimationBlendState>(id).unwrap().clone();
    let clock = state
        .clips
        .get_mut(node)
        .ok_or("Restart requires a clip leaf node ID")?;
    clock.position_ticks = 0;
    clock.cycles = 0;
    commit_sample(world, id, state, None)
}

pub(crate) fn initialize(world: &mut EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<AnimationBlendGraph>() {
        return Ok(());
    }
    for id in world.query::<AnimationBlendGraph>() {
        ensure_state(world, &id)?;
    }
    Ok(())
}

pub(crate) fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    crate::animation_controller::update(world, context)?;
    update_graphs_with_mode(world, true)
}

pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    context: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    crate::animation_controller::update_parallel(world, context, out)?;
    if !world.has_component_type::<AnimationBlendGraph>() {
        return Ok(());
    }
    let mut graph_handles = Vec::new();
    for (handle, _) in world.iter_handles::<AnimationBlendGraph>()? {
        graph_handles.push(handle);
    }
    if graph_handles.is_empty() {
        return Ok(());
    }
    let flags = BlendWorldFlags::from_read(world, true);
    let dense_table = crate::rig::take_dense_rig_table_read(world)?;
    let mut scratch = take_blend_eval_scratch();
    let result = (|| -> Result<(), String> {
        let mut poses_buf = Vec::new();
        let mut weights_buf = eval::CompactBlendWeights::default();
        let mut blend_state_writes = Vec::new();
        let mut root_motion_writes = Vec::new();
        let mut transform_writes = Vec::new();

        for handle in graph_handles {
            if world
                .get_by_handle::<crate::AnimationController>(handle)?
                .is_some()
            {
                return Err("Use controller helpers for controller-owned playback".into());
            }
            let id = world.entity_id(handle)?.ok_or("Unknown blend entity")?;
            let graph = world
                .get_by_handle::<AnimationBlendGraph>(handle)?
                .ok_or("Entity has no blend graph")?;
            let dense = dense_table.rig_view_for_handle(handle);

            let (mut state, freshly_initialized) =
                match world.get_by_handle::<AnimationBlendState>(handle)? {
                    Some(existing) => (existing.clone(), false),
                    None => (initial_state_from_graph(graph, world.tick()), true),
                };

            let active = world.is_entity_active(id)?;
            if !state.playing || !active {
                if freshly_initialized {
                    let mut buffers = DenseBlendBuffers {
                        poses: &mut poses_buf,
                        weights: &mut weights_buf,
                        scratch: &mut scratch,
                    };
                    let mut stage = ParallelBlendStage {
                        blend_states: &mut blend_state_writes,
                        root_motions: &mut root_motion_writes,
                        transforms: &mut transform_writes,
                        out,
                    };
                    stage_blend_commit_parallel(
                        world,
                        ParallelBlendTarget {
                            handle,
                            id,
                            graph,
                            previous_clips: None,
                            dense,
                            flags,
                        },
                        state,
                        &mut buffers,
                        &mut stage,
                    )?;
                } else if flags.has_any_root_motion
                    && let Some(output) =
                        crate::root_motion::prepare_clear_output(world, id, &state, Some(graph))?
                {
                    root_motion_writes.push((id.to_owned(), output));
                }
                continue;
            }

            if world.get_by_handle::<RigState>(handle)?.is_some()
                || world
                    .get_by_handle::<crate::AnimationMachine>(handle)?
                    .is_some()
            {
                return Err("Blend graph has conflicting playback authority".into());
            }
            let rig = world
                .get_by_handle::<Rig>(handle)?
                .ok_or("Blend graph requires Rig")?;
            validate_clocks(graph, rig, &state)?;
            let previous_clips = (flags.has_any_root_motion
                && world.get_by_handle::<crate::RootMotion>(handle)?.is_some())
            .then(|| state.clips.clone());
            for clock in state.clips.values_mut() {
                let (pos, cyc) = advance_leaf_clock(clock, rig)?;
                clock.position_ticks = pos;
                clock.cycles = cyc;
            }
            let mut buffers = DenseBlendBuffers {
                poses: &mut poses_buf,
                weights: &mut weights_buf,
                scratch: &mut scratch,
            };
            let mut stage = ParallelBlendStage {
                blend_states: &mut blend_state_writes,
                root_motions: &mut root_motion_writes,
                transforms: &mut transform_writes,
                out,
            };
            stage_blend_commit_parallel(
                world,
                ParallelBlendTarget {
                    handle,
                    id,
                    graph,
                    previous_clips: previous_clips.as_ref(),
                    dense,
                    flags,
                },
                state,
                &mut buffers,
                &mut stage,
            )?;
        }

        if !blend_state_writes.is_empty() {
            out.set_components(blend_state_writes)?;
        }
        if !root_motion_writes.is_empty() {
            out.set_components(root_motion_writes)?;
        }
        if !transform_writes.is_empty() {
            out.set_components(transform_writes)?;
        }
        Ok(())
    })();
    return_blend_eval_scratch(scratch);
    crate::rig::return_dense_rig_table(dense_table);
    result
}

#[derive(Clone, Copy)]
struct ParallelBlendTarget<'a> {
    handle: EntityHandle,
    id: &'a str,
    graph: &'a AnimationBlendGraph,
    previous_clips: Option<&'a BTreeMap<String, BlendClipState>>,
    dense: crate::rig::DenseRigView<'a>,
    flags: BlendWorldFlags,
}

fn stage_blend_commit_parallel(
    world: &engine_core::ReadWorld<'_>,
    target: ParallelBlendTarget<'_>,
    mut state: AnimationBlendState,
    buffers: &mut DenseBlendBuffers<'_>,
    stage: &mut ParallelBlendStage<'_, '_>,
) -> Result<(), String> {
    let ParallelBlendTarget {
        handle,
        id,
        graph,
        previous_clips,
        dense,
        flags,
    } = target;
    evaluate_state_dense(world, handle, graph, &mut state, dense, buffers)?;

    let has_root_motion =
        flags.has_any_root_motion && world.get_by_handle::<crate::RootMotion>(handle)?.is_some();
    let has_ik = flags.has_any_ik && crate::ik::owns_rig_read(world, id)?;
    if !has_ik {
        let root_motion = if has_root_motion {
            crate::root_motion::prepare_sample_slice(
                world,
                id,
                &state,
                previous_clips,
                dense.joints,
                buffers.poses,
            )?
        } else {
            None
        };
        for joint in dense.joints {
            if world.get_by_handle::<Transform>(joint.handle)?.is_none() {
                return Err("Blend joint has no Transform".into());
            }
        }
        stage.blend_states.push((id.to_owned(), state));
        if let Some(output) = root_motion {
            stage.root_motions.push((id.to_owned(), output));
        }
        for (joint, pose) in dense.joints.iter().zip(buffers.poses.iter()) {
            stage
                .transforms
                .push((joint.entity_id.to_string(), pose.clone()));
        }
        return Ok(());
    }

    let mut pose_map: BTreeMap<String, Transform> = dense
        .joints
        .iter()
        .zip(buffers.poses.iter().cloned())
        .map(|(j, pose)| (j.name.to_string(), pose))
        .collect();
    let root_motion = if has_root_motion {
        crate::root_motion::prepare_sample(world, id, &state, previous_clips, &mut pose_map)?
    } else {
        None
    };
    let modifiers = crate::ik::prepare_sample(world, id, &mut pose_map)?;
    for joint in dense.joints {
        if world.get_by_handle::<Transform>(joint.handle)?.is_none() {
            return Err("Blend joint has no Transform".into());
        }
    }
    modifiers.commit_parallel(stage.out)?;
    stage.blend_states.push((id.to_owned(), state));
    if let Some(output) = root_motion {
        stage.root_motions.push((id.to_owned(), output));
    }
    for joint in dense.joints {
        if let Some(pose) = pose_map.remove(joint.name.as_ref()) {
            stage.transforms.push((joint.entity_id.to_string(), pose));
        }
    }
    Ok(())
}

fn ensure_state_with_dense_joints(
    world: &mut EngineWorld,
    handle: EntityHandle,
    dense: crate::rig::DenseRigView<'_>,
    buffers: &mut DenseBlendBuffers<'_>,
) -> Result<(), String> {
    if world
        .get_by_handle::<crate::AnimationController>(handle)
        .is_some()
    {
        return Err("Use controller helpers for controller-owned playback".into());
    }
    if world.get_by_handle::<AnimationBlendState>(handle).is_none() {
        let id = world.entity_id(handle).unwrap().to_owned();
        let state = initial_state(world, &id)?;
        commit_initial_sample_dense(world, handle, &id, state, dense, buffers)?;
    }
    Ok(())
}

fn commit_initial_sample_dense(
    world: &mut EngineWorld,
    handle: EntityHandle,
    id: &str,
    mut state: AnimationBlendState,
    dense: crate::rig::DenseRigView<'_>,
    buffers: &mut DenseBlendBuffers<'_>,
) -> Result<(), String> {
    {
        let graph = world
            .get_by_handle::<AnimationBlendGraph>(handle)
            .ok_or("Entity has no blend graph")?;
        evaluate_state_dense(world, handle, graph, &mut state, dense, buffers)?;
    }

    let has_root_motion = world.get_by_handle::<crate::RootMotion>(handle).is_some();
    let has_ik = crate::ik::owns_rig(world, id);
    if !has_root_motion && !has_ik {
        for joint in dense.joints {
            if world.get_by_handle::<Transform>(joint.handle).is_none() {
                return Err("Blend joint has no Transform".into());
            }
        }
        if let Some(current) = world.get_mut_by_handle::<AnimationBlendState>(handle) {
            *current = state;
        } else {
            world.insert(id, state)?;
        }
        for (joint, pose) in dense.joints.iter().zip(buffers.poses.iter()) {
            *world.get_mut_by_handle::<Transform>(joint.handle).unwrap() = pose.clone();
        }
        return Ok(());
    }
    if has_root_motion && !has_ik {
        let root_motion = crate::root_motion::prepare_sample_slice(
            world,
            id,
            &state,
            None,
            dense.joints,
            buffers.poses,
        )?;
        for joint in dense.joints {
            if world.get_by_handle::<Transform>(joint.handle).is_none() {
                return Err("Blend joint has no Transform".into());
            }
        }
        if let Some(current) = world.get_mut_by_handle::<AnimationBlendState>(handle) {
            *current = state;
        } else {
            world.insert(id, state)?;
        }
        if let Some(output) = root_motion {
            world.insert(id, output)?;
        }
        for (joint, pose) in dense.joints.iter().zip(buffers.poses.iter()) {
            *world.get_mut_by_handle::<Transform>(joint.handle).unwrap() = pose.clone();
        }
        return Ok(());
    }
    let mut pose_map: BTreeMap<String, Transform> = dense
        .joints
        .iter()
        .zip(buffers.poses.iter().cloned())
        .map(|(j, pose)| (j.name.to_string(), pose))
        .collect();
    let root_motion = crate::root_motion::prepare_sample(world, id, &state, None, &mut pose_map)?;
    let modifiers = crate::ik::prepare_sample(world, id, &mut pose_map)?;
    for joint in dense.joints {
        if world.get_by_handle::<Transform>(joint.handle).is_none() {
            return Err("Blend joint has no Transform".into());
        }
    }
    modifiers.commit(world)?;
    if let Some(current) = world.get_mut_by_handle::<AnimationBlendState>(handle) {
        *current = state;
    } else {
        world.insert(id, state)?;
    }
    if let Some(output) = root_motion {
        world.insert(id, output)?;
    }
    for (joint, (_, pose)) in dense.joints.iter().zip(pose_map) {
        *world.get_mut_by_handle::<Transform>(joint.handle).unwrap() = pose;
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct BlendPlanInput<'a> {
    graph: &'a AnimationBlendGraph,
    rig: &'a Rig,
    values: &'a AnimationParameters,
    cur_state: &'a AnimationBlendState,
    dense: crate::rig::DenseRigView<'a>,
}

fn evaluate_plan_dense(
    input: BlendPlanInput<'_>,
    plan: &PendingBlendPlan,
    buffers: &mut DenseBlendBuffers<'_>,
) -> Result<(), String> {
    let BlendPlanInput {
        graph,
        rig,
        values,
        cur_state,
        dense,
    } = input;
    let bindings_valid =
        crate::rig::validate_rig_with_dense(rig, dense.joints, dense.clip_bindings)?;
    for rest in dense.rest_poses {
        crate::rig::validate_pose(rest)?;
    }
    validate_blend_graph(graph)?;
    let mut sampled_buf = [("", 0.0f64); 64];
    let sampled_len = validate_mapping_and_sample_params_stack(
        graph,
        rig,
        values,
        dense.joints,
        &mut sampled_buf,
    )?;
    let mut leaf_ticks = [("", 0u32); MAX_LEAVES];
    for (i, (node_id, _)) in cur_state.clips.iter().enumerate() {
        leaf_ticks[i] = (node_id.as_str(), plan.next_clocks[i].0);
    }
    eval::evaluate_dense_with_scratch(
        graph,
        rig,
        dense,
        eval::DenseEvalInput {
            bindings_valid,
            leaf_ticks: &leaf_ticks[..plan.leaf_count],
            sampled_params: &sampled_buf[..sampled_len],
        },
        eval::DenseEvalOutput {
            dst_poses: buffers.poses,
            dst_weights: buffers.weights,
            scratch: buffers.scratch,
        },
    )?;
    buffers.weights.validate()
}

fn commit_plan_in_place_dense(
    world: &mut EngineWorld,
    plan: &PendingBlendPlan,
    poses: &mut [Transform],
    compact_weights: &eval::CompactBlendWeights,
    joints: &[crate::rig::DenseJoint],
    flags: BlendWorldFlags,
) -> Result<(), String> {
    let tick = world.tick();
    if tick > MAX_TICK {
        return Err("Invalid bounded animation blend observation state".into());
    }
    let has_root_motion = flags.has_any_root_motion
        && world
            .get_by_handle::<crate::RootMotion>(plan.handle)
            .is_some();
    let has_ik =
        flags.has_any_ik && crate::ik::owns_rig(world, world.entity_id(plan.handle).unwrap());

    if !has_root_motion && !has_ik {
        for joint in joints {
            if world.get_by_handle::<Transform>(joint.handle).is_none() {
                return Err("Blend joint has no Transform".into());
            }
        }
        // Sample current parameters onto stack (already validated in evaluate_plan_dense).
        let mut param_keys = [("", 0.0f64); 64];
        let param_len = {
            let graph = world
                .get_by_handle::<AnimationBlendGraph>(plan.handle)
                .unwrap();
            let rig = world.get_by_handle::<Rig>(plan.handle).unwrap();
            let values = world
                .get_by_handle::<AnimationParameters>(plan.handle)
                .unwrap();
            validate_mapping_and_sample_params_stack(graph, rig, values, joints, &mut param_keys)?
        };
        // Fast in-place update of AnimationBlendState without cloning BTreeMaps or Strings.
        // Check if existing keys already match so we can avoid cloning `graph`.
        let mut param_vals = [0.0f64; 64];
        let keys_match_params = {
            let cur = world
                .get_by_handle::<AnimationBlendState>(plan.handle)
                .unwrap();
            cur.sampled_parameters.len() == param_len
                && cur
                    .sampled_parameters
                    .keys()
                    .zip(param_keys[..param_len].iter())
                    .all(|(k, &(name, _))| k.as_str() == name)
        };
        for (dst, &(_, v)) in param_vals[..param_len]
            .iter_mut()
            .zip(param_keys[..param_len].iter())
        {
            *dst = v;
        }

        // Check whether existing `weights` map keys already match the graph structure so we can
        // update all f32 weights in-place without cloning `graph`.
        let weights_match = {
            let graph = world
                .get_by_handle::<AnimationBlendGraph>(plan.handle)
                .unwrap();
            let cur = world
                .get_by_handle::<AnimationBlendState>(plan.handle)
                .unwrap();
            if cur.weights.len() != compact_weights.nodes.len() {
                false
            } else {
                let mut graph_nodes = [("", None::<&BlendNode>); MAX_NODES];
                for (i, (k, v)) in graph.nodes.iter().enumerate() {
                    graph_nodes[i] = (k.as_str(), Some(v));
                }
                let mut ok = true;
                for &(node_idx, _, len) in &compact_weights.nodes {
                    let (node_name, node_def) = graph_nodes[usize::from(node_idx)];
                    let Some(child_map) = cur.weights.get(node_name) else {
                        ok = false;
                        break;
                    };
                    if child_map.len() != usize::from(len) {
                        ok = false;
                        break;
                    }
                    match node_def.unwrap() {
                        BlendNode::Blend1d { samples, .. } => {
                            if samples.iter().any(|s| !child_map.contains_key(&s.node)) {
                                ok = false;
                                break;
                            }
                        }
                        BlendNode::Blend2d { samples, .. } => {
                            if samples.iter().any(|s| !child_map.contains_key(&s.node)) {
                                ok = false;
                                break;
                            }
                        }
                        BlendNode::Layer { base, overlay, .. } => {
                            if !child_map.contains_key(base) || !child_map.contains_key(overlay) {
                                ok = false;
                                break;
                            }
                        }
                        BlendNode::Clip { .. } => unreachable!(),
                    }
                }
                ok
            }
        };

        if keys_match_params && weights_match {
            // Map compact_weights entries to BTreeMap iteration order of `cur.weights` in one stack pass.
            let mut sorted_weights_buf = [0.0f32; MAX_NODES * 16];
            let mut sorted_len = 0usize;
            {
                let graph = world
                    .get_by_handle::<AnimationBlendGraph>(plan.handle)
                    .unwrap();
                let cur = world
                    .get_by_handle::<AnimationBlendState>(plan.handle)
                    .unwrap();
                let mut graph_nodes = [("", None::<&BlendNode>); MAX_NODES];
                for (i, (k, v)) in graph.nodes.iter().enumerate() {
                    graph_nodes[i] = (k.as_str(), Some(v));
                }
                for (w_node_name, child_map) in &cur.weights {
                    let &(node_idx, start, len) = compact_weights
                        .nodes
                        .iter()
                        .find(|&&(ni, _, _)| graph_nodes[usize::from(ni)].0 == w_node_name.as_str())
                        .unwrap();
                    let node_def = graph_nodes[usize::from(node_idx)].1.unwrap();
                    let entries = &compact_weights.entries
                        [usize::from(start)..usize::from(start) + usize::from(len)];
                    for child_name in child_map.keys() {
                        let w = match node_def {
                            BlendNode::Blend1d { samples, .. } => samples
                                .iter()
                                .zip(entries.iter())
                                .find_map(|(s, &w)| (s.node == *child_name).then_some(w))
                                .unwrap(),
                            BlendNode::Blend2d { samples, .. } => samples
                                .iter()
                                .zip(entries.iter())
                                .find_map(|(s, &w)| (s.node == *child_name).then_some(w))
                                .unwrap(),
                            BlendNode::Layer { base, overlay, .. } => {
                                if *child_name == *base {
                                    entries[0]
                                } else {
                                    debug_assert_eq!(*child_name, *overlay);
                                    entries[1]
                                }
                            }
                            BlendNode::Clip { .. } => unreachable!(),
                        };
                        sorted_weights_buf[sorted_len] = w;
                        sorted_len += 1;
                    }
                }
            }
            let current = world
                .get_mut_by_handle::<AnimationBlendState>(plan.handle)
                .unwrap();
            for (clock, &(pos, cyc)) in current
                .clips
                .values_mut()
                .zip(plan.next_clocks[..plan.leaf_count].iter())
            {
                clock.position_ticks = pos;
                clock.cycles = cyc;
            }
            for (slot, &val) in current
                .sampled_parameters
                .values_mut()
                .zip(param_vals[..param_len].iter())
            {
                *slot = val;
            }
            let mut cursor = 0usize;
            for child_map in current.weights.values_mut() {
                for slot in child_map.values_mut() {
                    *slot = sorted_weights_buf[cursor];
                    cursor += 1;
                }
            }
            current.sampled_tick = tick;
        } else {
            // Cold fallback: keys changed (e.g., first tick after structural edit).
            let graph = world
                .get_by_handle::<AnimationBlendGraph>(plan.handle)
                .unwrap()
                .clone();
            let values = world
                .get_by_handle::<AnimationParameters>(plan.handle)
                .unwrap()
                .clone();
            let new_params = parameters(&graph, &values)?;
            let current = world
                .get_mut_by_handle::<AnimationBlendState>(plan.handle)
                .unwrap();
            for (clock, &(pos, cyc)) in current
                .clips
                .values_mut()
                .zip(plan.next_clocks[..plan.leaf_count].iter())
            {
                clock.position_ticks = pos;
                clock.cycles = cyc;
            }
            current.sampled_parameters = new_params;
            compact_weights.write_into(&graph, &mut current.weights);
            current.sampled_tick = tick;
        }
        for (joint, pose) in joints.iter().zip(poses.iter()) {
            *world.get_mut_by_handle::<Transform>(joint.handle).unwrap() = pose.clone();
        }
        return Ok(());
    }

    // RootMotion / IK path: build candidate AnimationBlendState before mutating world.
    let id = world.entity_id(plan.handle).unwrap().to_owned();
    let mut state = {
        let graph = world
            .get_by_handle::<AnimationBlendGraph>(plan.handle)
            .unwrap();
        let values = world
            .get_by_handle::<AnimationParameters>(plan.handle)
            .unwrap();
        let mut s = world
            .get_by_handle::<AnimationBlendState>(plan.handle)
            .unwrap()
            .clone();
        for (clock, &(pos, cyc)) in s
            .clips
            .values_mut()
            .zip(plan.next_clocks[..plan.leaf_count].iter())
        {
            clock.position_ticks = pos;
            clock.cycles = cyc;
        }
        s.sampled_parameters = parameters(graph, values)?;
        compact_weights.write_into(graph, &mut s.weights);
        s.sampled_tick = tick;
        validate_state(&s)?;
        s
    };
    if has_root_motion && !has_ik {
        let root_motion = crate::root_motion::prepare_sample_slice(
            world,
            &id,
            &state,
            plan.previous_clips.as_ref(),
            joints,
            poses,
        )?;
        for joint in joints {
            if world.get_by_handle::<Transform>(joint.handle).is_none() {
                return Err("Blend joint has no Transform".into());
            }
        }
        *world
            .get_mut_by_handle::<AnimationBlendState>(plan.handle)
            .unwrap() = state;
        if let Some(output) = root_motion {
            world.insert(&id, output)?;
        }
        for (joint, pose) in joints.iter().zip(poses.iter()) {
            *world.get_mut_by_handle::<Transform>(joint.handle).unwrap() = pose.clone();
        }
        return Ok(());
    }
    let mut pose_map: BTreeMap<String, Transform> = joints
        .iter()
        .zip(poses.iter().cloned())
        .map(|(j, pose)| (j.name.to_string(), pose))
        .collect();
    let root_motion = crate::root_motion::prepare_sample(
        world,
        &id,
        &state,
        plan.previous_clips.as_ref(),
        &mut pose_map,
    )?;
    let modifiers = crate::ik::prepare_sample(world, &id, &mut pose_map)?;
    for joint in joints {
        if world.get_by_handle::<Transform>(joint.handle).is_none() {
            return Err("Blend joint has no Transform".into());
        }
    }
    modifiers.commit(world)?;
    state.sampled_tick = tick;
    *world
        .get_mut_by_handle::<AnimationBlendState>(plan.handle)
        .unwrap() = state;
    if let Some(output) = root_motion {
        world.insert(&id, output)?;
    }
    for (joint, (_, pose)) in joints.iter().zip(pose_map) {
        *world.get_mut_by_handle::<Transform>(joint.handle).unwrap() = pose;
    }
    Ok(())
}

fn prepare_blend_plan(
    world: &mut EngineWorld,
    handle: EntityHandle,
    dense: crate::rig::DenseRigView<'_>,
    flags: BlendWorldFlags,
    buffers: &mut DenseBlendBuffers<'_>,
) -> Result<Option<PendingBlendPlan>, String> {
    ensure_state_with_dense_joints(world, handle, dense, buffers)?;
    {
        let state = world.get_by_handle::<AnimationBlendState>(handle).unwrap();
        let active =
            !flags.has_activation || world.is_entity_active(world.entity_id(handle).unwrap());
        if !state.playing || !active {
            if flags.has_any_root_motion
                && world.get_by_handle::<crate::RootMotion>(handle).is_some()
            {
                let id = world.entity_id(handle).unwrap().to_owned();
                crate::root_motion::clear_output(world, &id)?;
            }
            return Ok(None);
        }
    }
    let graph = world
        .get_by_handle::<AnimationBlendGraph>(handle)
        .ok_or("Entity has no blend graph")?;
    if world.get_by_handle::<RigState>(handle).is_some()
        || world
            .get_by_handle::<crate::AnimationMachine>(handle)
            .is_some()
    {
        return Err("Blend graph has conflicting playback authority".into());
    }
    let rig = world
        .get_by_handle::<Rig>(handle)
        .ok_or("Blend graph requires Rig")?;
    let state = world.get_by_handle::<AnimationBlendState>(handle).unwrap();
    validate_clocks(graph, rig, state)?;

    let mut next_clocks = [(0u32, 0u64); MAX_LEAVES];
    let mut leaf_count = 0usize;
    for clock in state.clips.values() {
        next_clocks[leaf_count] = advance_leaf_clock(clock, rig)?;
        leaf_count += 1;
    }
    let previous_clips = (flags.has_any_root_motion
        && world.get_by_handle::<crate::RootMotion>(handle).is_some())
    .then(|| state.clips.clone());

    Ok(Some(PendingBlendPlan {
        handle,
        leaf_count,
        next_clocks,
        previous_clips,
    }))
}

pub(super) fn update_graphs_with_mode(
    world: &mut EngineWorld,
    parallel: bool,
) -> Result<(), String> {
    if !world.has_component_type::<AnimationBlendGraph>() {
        return Ok(());
    }
    let mut update_scratch = BLEND_UPDATE_SCRATCH.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut v| std::mem::take(&mut *v))
            .unwrap_or_default()
    });
    update_scratch.graph_handles.clear();
    for (handle, _) in world.iter_handles::<AnimationBlendGraph>() {
        update_scratch.graph_handles.push(handle);
    }
    let graph_count = update_scratch.graph_handles.len();
    if graph_count == 0 {
        BLEND_UPDATE_SCRATCH.with(|cell| {
            if let Ok(mut slot) = cell.try_borrow_mut() {
                *slot = update_scratch;
            }
        });
        return Ok(());
    }
    let flags = BlendWorldFlags::from_read(world, world.has_activation_overrides());
    let dense_table = crate::rig::take_dense_rig_table(world);
    let mut scratch = take_blend_eval_scratch();
    if update_scratch.pose_slots.is_empty() {
        update_scratch.pose_slots.push(Vec::new());
    }
    if update_scratch.weight_slots.is_empty() {
        update_scratch
            .weight_slots
            .push(eval::CompactBlendWeights::default());
    }
    let result = (|| -> Result<(), String> {
        let active_handles = &update_scratch.graph_handles[..graph_count];
        let use_parallel = parallel
            && graph_count >= PARALLEL_BLEND_THRESHOLD
            && crate::parallel::worker_count() > 1;
        if !use_parallel {
            let poses_buf = &mut update_scratch.pose_slots[0];
            let weights_buf = &mut update_scratch.weight_slots[0];
            for &handle in active_handles {
                let dense = dense_table.rig_view_for_handle(handle);
                let Some(plan) = prepare_blend_plan(
                    world,
                    handle,
                    dense,
                    flags,
                    &mut DenseBlendBuffers {
                        poses: poses_buf,
                        weights: weights_buf,
                        scratch: &mut scratch,
                    },
                )?
                else {
                    continue;
                };
                {
                    let input = BlendPlanInput {
                        graph: world.get_by_handle::<AnimationBlendGraph>(handle).unwrap(),
                        rig: world.get_by_handle::<Rig>(handle).unwrap(),
                        values: world
                            .get_by_handle::<AnimationParameters>(handle)
                            .ok_or("Blend graph requires AnimationParameters")?,
                        cur_state: world.get_by_handle::<AnimationBlendState>(handle).unwrap(),
                        dense,
                    };
                    evaluate_plan_dense(
                        input,
                        &plan,
                        &mut DenseBlendBuffers {
                            poses: poses_buf,
                            weights: weights_buf,
                            scratch: &mut scratch,
                        },
                    )?;
                }
                commit_plan_in_place_dense(
                    world,
                    &plan,
                    poses_buf,
                    weights_buf,
                    dense.joints,
                    flags,
                )?;
            }
            return Ok(());
        }

        // Phase 1: sequential initialization and scalar clock advancement in canonical handle order.
        let mut pending = Vec::with_capacity(graph_count);
        for &handle in active_handles {
            let dense = dense_table.rig_view_for_handle(handle);
            if let Some(plan) = prepare_blend_plan(
                world,
                handle,
                dense,
                flags,
                &mut DenseBlendBuffers {
                    poses: &mut update_scratch.pose_slots[0],
                    weights: &mut update_scratch.weight_slots[0],
                    scratch: &mut scratch,
                },
            )? {
                pending.push(plan);
            }
        }
        if pending.is_empty() {
            return Ok(());
        }
        if pending.len() < PARALLEL_BLEND_THRESHOLD {
            let poses_buf = &mut update_scratch.pose_slots[0];
            let weights_buf = &mut update_scratch.weight_slots[0];
            for plan in &pending {
                let dense = dense_table.rig_view_for_handle(plan.handle);
                {
                    let input = BlendPlanInput {
                        graph: world
                            .get_by_handle::<AnimationBlendGraph>(plan.handle)
                            .unwrap(),
                        rig: world.get_by_handle::<Rig>(plan.handle).unwrap(),
                        values: world
                            .get_by_handle::<AnimationParameters>(plan.handle)
                            .ok_or("Blend graph requires AnimationParameters")?,
                        cur_state: world
                            .get_by_handle::<AnimationBlendState>(plan.handle)
                            .unwrap(),
                        dense,
                    };
                    evaluate_plan_dense(
                        input,
                        plan,
                        &mut DenseBlendBuffers {
                            poses: poses_buf,
                            weights: weights_buf,
                            scratch: &mut scratch,
                        },
                    )?;
                }
                commit_plan_in_place_dense(
                    world,
                    plan,
                    poses_buf,
                    weights_buf,
                    dense.joints,
                    flags,
                )?;
            }
            return Ok(());
        }

        // Phase 2: validate and evaluate independent blend graphs concurrently into reused slots.
        if update_scratch.pose_slots.len() < pending.len() {
            update_scratch
                .pose_slots
                .resize_with(pending.len(), Vec::new);
        }
        if update_scratch.weight_slots.len() < pending.len() {
            update_scratch
                .weight_slots
                .resize_with(pending.len(), eval::CompactBlendWeights::default);
        }
        {
            let mut inputs = Vec::with_capacity(pending.len());
            for plan in &pending {
                inputs.push(BlendPlanInput {
                    graph: world
                        .get_by_handle::<AnimationBlendGraph>(plan.handle)
                        .ok_or("Entity has no blend graph")?,
                    rig: world
                        .get_by_handle::<Rig>(plan.handle)
                        .ok_or("Blend graph requires Rig")?,
                    values: world
                        .get_by_handle::<AnimationParameters>(plan.handle)
                        .ok_or("Blend graph requires AnimationParameters")?,
                    cur_state: world
                        .get_by_handle::<AnimationBlendState>(plan.handle)
                        .unwrap(),
                    dense: dense_table.rig_view_for_handle(plan.handle),
                });
            }
            // Pair reused pose & weight buffers into disjoint per-rig slots without reallocating.
            let mut paired: Vec<(Vec<Transform>, eval::CompactBlendWeights)> = update_scratch
                .pose_slots
                .drain(..pending.len())
                .zip(update_scratch.weight_slots.drain(..pending.len()))
                .collect();
            let par_res =
                crate::parallel::try_for_each_chunk_mut(&mut paired, 1, |start, out_chunk| {
                    let mut chunk_scratch = take_blend_eval_scratch();
                    let chunk_res = (|| {
                        for (offset, (dst_poses, dst_weights)) in out_chunk.iter_mut().enumerate() {
                            let idx = start + offset;
                            evaluate_plan_dense(
                                inputs[idx],
                                &pending[idx],
                                &mut DenseBlendBuffers {
                                    poses: dst_poses,
                                    weights: dst_weights,
                                    scratch: &mut chunk_scratch,
                                },
                            )?;
                        }
                        Ok::<(), String>(())
                    })();
                    return_blend_eval_scratch(chunk_scratch);
                    chunk_res
                });
            for (p, w) in paired {
                update_scratch.pose_slots.push(p);
                update_scratch.weight_slots.push(w);
            }
            par_res?;
        }

        // Phase 3: sequential root motion, IK, and in-place world writes in canonical handle order.
        let tail_start = update_scratch.pose_slots.len() - pending.len();
        for (idx, plan) in pending.iter().enumerate() {
            let dense = dense_table.rig_view_for_handle(plan.handle);
            let slot_idx = tail_start + idx;
            commit_plan_in_place_dense(
                world,
                plan,
                &mut update_scratch.pose_slots[slot_idx],
                &update_scratch.weight_slots[slot_idx],
                dense.joints,
                flags,
            )?;
        }
        Ok(())
    })();
    crate::rig::return_dense_rig_table(dense_table);
    return_blend_eval_scratch(scratch);
    if update_scratch.graph_handles.capacity() > MAX_BLEND_SCRATCH_CAP {
        update_scratch.graph_handles.clear();
        update_scratch
            .graph_handles
            .shrink_to(MAX_BLEND_SCRATCH_CAP);
    }
    if update_scratch.pose_slots.len() > MAX_BLEND_SCRATCH_CAP {
        update_scratch.pose_slots.truncate(MAX_BLEND_SCRATCH_CAP);
        update_scratch.pose_slots.shrink_to(MAX_BLEND_SCRATCH_CAP);
    }
    if update_scratch.weight_slots.len() > MAX_BLEND_SCRATCH_CAP {
        update_scratch.weight_slots.truncate(MAX_BLEND_SCRATCH_CAP);
        update_scratch.weight_slots.shrink_to(MAX_BLEND_SCRATCH_CAP);
    }
    BLEND_UPDATE_SCRATCH.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = update_scratch;
        }
    });
    result
}

/// Sample an explicit graph through the same evaluator as standalone playback.
pub(crate) type GraphPoses = BTreeMap<String, Transform>;
pub(crate) type GraphWeights = BTreeMap<String, BTreeMap<String, f32>>;

// Controller admission checked every graph and its rig before any clocks
// advanced. Incoming and outgoing samples still need their own clock checks.
pub(crate) fn evaluate_controller_graph(
    rig: &Rig,
    joints: &crate::rig::RigJoints,
    graph: &AnimationBlendGraph,
    state: &AnimationBlendState,
) -> Result<(GraphPoses, GraphWeights), String> {
    validate_clocks(graph, rig, state)?;
    let evaluated = eval::evaluate(graph, rig, joints, state)?;
    Ok((evaluated.poses, evaluated.weights))
}
