//! Blend-graph playback controls, dense steady-state evaluation, and serial/parallel updates.
use super::eval;
use super::validation::{
    parameters, validate_blend_graph, validate_clocks, validate_mapping,
    validate_mapping_and_sample_params_stack, validate_state, write_sampled_parameters_in_place,
};
use super::{
    AnimationBlendGraph, AnimationBlendState, BlendClipState, BlendNode, MAX_LEAVES, MAX_NODES,
};
use crate::rig::SoaPoseBuffer;
use crate::world_read::AnimWorldRead;
use crate::{AnimationParameters, Rig, RigState};
use engine_core::{EngineWorld, EntityHandle, MAX_TICK, TickContext, Transform};
use std::collections::BTreeMap;

const MAX_BLEND_SCRATCH_CAP: usize = 256;
const PARALLEL_BLEND_THRESHOLD: usize = 4;

#[derive(Default)]
struct BlendUpdateScratch {
    graph_handles: Vec<EntityHandle>,
    pose_slots: Vec<SoaPoseBuffer>,
    weight_slots: Vec<eval::CompactBlendWeights>,
}

std::thread_local! {
    static BLEND_EVAL_SCRATCH: std::cell::RefCell<eval::BlendEvalScratch> =
        std::cell::RefCell::new(eval::BlendEvalScratch::default());
    static BLEND_UPDATE_SCRATCH: std::cell::RefCell<BlendUpdateScratch> =
        std::cell::RefCell::new(BlendUpdateScratch::default());
}

pub(crate) fn take_blend_eval_scratch() -> eval::BlendEvalScratch {
    BLEND_EVAL_SCRATCH.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::take(&mut *s))
            .unwrap_or_default()
    })
}

pub(crate) fn return_blend_eval_scratch(scratch: eval::BlendEvalScratch) {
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
    poses: &'a mut SoaPoseBuffer,
    weights: &'a mut eval::CompactBlendWeights,
    scratch: &'a mut eval::BlendEvalScratch,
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
    let bindings_valid = crate::rig::validate_rig_with_dense(rig, dense)?;
    let values = world
        .get_by_handle::<AnimationParameters>(handle)?
        .ok_or("Blend graph requires AnimationParameters")?;
    dense.rest_poses_valid.clone()?;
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
    eval::evaluate_dense_soa_with_scratch(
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
    update_parallel_with_mode(world, context, out, true)
}

pub(crate) fn update_parallel_with_mode(
    world: &engine_core::ReadWorld<'_>,
    context: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
    parallel: bool,
) -> Result<(), String> {
    if parallel {
        crate::animation_controller::update_parallel(world, context, out)?;
    } else {
        crate::animation_controller::update_parallel_with_mode(world, context, out, false)?;
    }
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

    enum BlendJobKind<'w> {
        InactiveClearRootMotion {
            state: &'w AnimationBlendState,
        },
        Evaluate {
            rig: &'w Rig,
            values: &'w AnimationParameters,
            previous_clips: Option<BTreeMap<String, BlendClipState>>,
            root_motion: Option<(&'w crate::RootMotion, Result<&'w crate::Joint, String>)>,
            has_ik: bool,
        },
    }

    struct BlendParallelJob<'w, 'd> {
        handle: EntityHandle,
        id: &'w str,
        graph: &'w AnimationBlendGraph,
        dense: crate::rig::DenseRigView<'d>,
        kind: BlendJobKind<'w>,
    }

    struct BlendParallelOutput {
        state: Option<AnimationBlendState>,
        poses: SoaPoseBuffer,
        weights: eval::CompactBlendWeights,
        root_motion: Option<crate::RootMotionState>,
    }

    let flags = BlendWorldFlags::from_read(world, true);
    let tick = world.tick();
    let dense_table = crate::rig::take_dense_rig_table_read(world)?;
    let result = (|| -> Result<(), String> {
        // Phase 1: gather immutable per-graph inputs and advance leaf clocks in canonical order.
        let mut jobs = Vec::with_capacity(graph_handles.len());
        let mut outputs = Vec::with_capacity(graph_handles.len());
        let mut eval_count = 0usize;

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
                    None => (initial_state_from_graph(graph, tick), true),
                };

            let active = world.is_entity_active_by_handle(handle)?;
            if !state.playing || !active {
                if !freshly_initialized {
                    let existing = world.get_by_handle::<AnimationBlendState>(handle)?.unwrap();
                    jobs.push(BlendParallelJob {
                        handle,
                        id,
                        graph,
                        dense,
                        kind: BlendJobKind::InactiveClearRootMotion { state: existing },
                    });
                    outputs.push(BlendParallelOutput {
                        state: None,
                        poses: SoaPoseBuffer::default(),
                        weights: eval::CompactBlendWeights::default(),
                        root_motion: None,
                    });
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
                let values = world
                    .get_by_handle::<AnimationParameters>(handle)?
                    .ok_or("Blend graph requires AnimationParameters")?;
                let root_motion = if flags.has_any_root_motion
                    && let Some(def) = world.get_by_handle::<crate::RootMotion>(handle)?
                {
                    Some((def, crate::root_motion::resolve_source(world, id, def)))
                } else {
                    None
                };
                let has_ik = flags.has_any_ik && crate::ik::owns_rig_read(world, id)?;
                eval_count += 1;
                jobs.push(BlendParallelJob {
                    handle,
                    id,
                    graph,
                    dense,
                    kind: BlendJobKind::Evaluate {
                        rig,
                        values,
                        previous_clips: None,
                        root_motion,
                        has_ik,
                    },
                });
                outputs.push(BlendParallelOutput {
                    state: Some(state),
                    poses: SoaPoseBuffer::default(),
                    weights: eval::CompactBlendWeights::default(),
                    root_motion: None,
                });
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
            let values = world
                .get_by_handle::<AnimationParameters>(handle)?
                .ok_or("Blend graph requires AnimationParameters")?;
            validate_clocks(graph, rig, &state)?;
            let root_motion = if flags.has_any_root_motion
                && let Some(def) = world.get_by_handle::<crate::RootMotion>(handle)?
            {
                Some((def, crate::root_motion::resolve_source(world, id, def)))
            } else {
                None
            };
            let previous_clips = root_motion.is_some().then(|| state.clips.clone());
            for clock in state.clips.values_mut() {
                let (pos, cyc) = advance_leaf_clock(clock, rig)?;
                clock.position_ticks = pos;
                clock.cycles = cyc;
            }
            let has_ik = flags.has_any_ik && crate::ik::owns_rig_read(world, id)?;
            eval_count += 1;
            jobs.push(BlendParallelJob {
                handle,
                id,
                graph,
                dense,
                kind: BlendJobKind::Evaluate {
                    rig,
                    values,
                    previous_clips,
                    root_motion,
                    has_ik,
                },
            });
            outputs.push(BlendParallelOutput {
                state: Some(state),
                poses: SoaPoseBuffer::default(),
                weights: eval::CompactBlendWeights::default(),
                root_motion: None,
            });
        }

        // Phase 2: fan out flat SoA blend-graph evaluation & non-IK root motion across worker pool.
        let eval_job = |job: &BlendParallelJob<'_, '_>,
                        out_slot: &mut BlendParallelOutput,
                        chunk_scratch: &mut eval::BlendEvalScratch|
         -> Result<(), String> {
            let BlendJobKind::Evaluate {
                rig,
                values,
                previous_clips,
                root_motion,
                has_ik,
            } = &job.kind
            else {
                return Ok(());
            };
            let state = out_slot.state.as_mut().unwrap();
            let bindings_valid = crate::rig::validate_rig_with_dense(rig, job.dense)?;
            job.dense.rest_poses_valid.clone()?;
            validate_blend_graph(job.graph)?;
            let mut sampled_buf = [("", 0.0f64); 64];
            let sampled_len = validate_mapping_and_sample_params_stack(
                job.graph,
                rig,
                values,
                job.dense.joints,
                &mut sampled_buf,
            )?;
            validate_clocks(job.graph, rig, state)?;
            let mut leaf_ticks = [("", 0u32); MAX_LEAVES];
            let mut leaf_len = 0usize;
            for (k, c) in &state.clips {
                leaf_ticks[leaf_len] = (k.as_str(), c.position_ticks);
                leaf_len += 1;
            }
            eval::evaluate_dense_soa_with_scratch(
                job.graph,
                rig,
                job.dense,
                eval::DenseEvalInput {
                    bindings_valid,
                    leaf_ticks: &leaf_ticks[..leaf_len],
                    sampled_params: &sampled_buf[..sampled_len],
                },
                eval::DenseEvalOutput {
                    dst_poses: &mut out_slot.poses,
                    dst_weights: &mut out_slot.weights,
                    scratch: chunk_scratch,
                },
            )?;
            out_slot.weights.validate()?;
            write_sampled_parameters_in_place(
                &sampled_buf[..sampled_len],
                &mut state.sampled_parameters,
            );
            out_slot.weights.write_into(job.graph, &mut state.weights);
            state.sampled_tick = tick;
            validate_state(state)?;

            if !*has_ik && let Some((def, joint_res)) = root_motion {
                let joint = joint_res.as_ref().map_err(Clone::clone)?;
                let rm = crate::root_motion::prepare_sample_soa_pure(
                    rig,
                    job.graph,
                    def,
                    joint,
                    state,
                    previous_clips.as_ref(),
                    tick,
                    false,
                    job.dense.joints,
                    &mut out_slot.poses,
                )?;
                out_slot.root_motion = Some(rm);
            }
            Ok(())
        };

        let use_parallel = parallel
            && eval_count >= PARALLEL_BLEND_THRESHOLD
            && crate::parallel::worker_count() > 1;
        if use_parallel {
            crate::parallel::try_for_each_chunk_mut(&mut outputs, 1, |start, out_chunk| {
                let mut chunk_scratch = take_blend_eval_scratch();
                let chunk_res = (|| {
                    for (offset, out_slot) in out_chunk.iter_mut().enumerate() {
                        eval_job(&jobs[start + offset], out_slot, &mut chunk_scratch)?;
                    }
                    Ok::<(), String>(())
                })();
                return_blend_eval_scratch(chunk_scratch);
                chunk_res
            })?;
        } else {
            let mut scratch = take_blend_eval_scratch();
            let seq_res = (|| {
                for (job, out_slot) in jobs.iter().zip(outputs.iter_mut()) {
                    eval_job(job, out_slot, &mut scratch)?;
                }
                Ok::<(), String>(())
            })();
            return_blend_eval_scratch(scratch);
            seq_res?;
        }

        // Phase 3: stage IK (if present), SkeletonPose FK, joint transforms, states, and root motion.
        let mut blend_state_writes = Vec::with_capacity(jobs.len());
        let mut skeleton_pose_writes = Vec::new();
        let mut root_motion_writes = Vec::new();
        let mut transform_writes = Vec::new();

        for (job, out_slot) in jobs.into_iter().zip(outputs) {
            match job.kind {
                BlendJobKind::InactiveClearRootMotion { state } => {
                    if flags.has_any_root_motion
                        && let Some(output) = crate::root_motion::prepare_clear_output(
                            world,
                            job.id,
                            state,
                            Some(job.graph),
                        )?
                    {
                        root_motion_writes.push((job.handle, output));
                    }
                }
                BlendJobKind::Evaluate {
                    previous_clips,
                    root_motion,
                    has_ik,
                    ..
                } => {
                    let state = out_slot.state.unwrap();
                    if job.dense.has_skeleton_pose {
                        let mut skel = world
                            .get_by_handle::<crate::SkeletonPose>(job.handle)?
                            .ok_or("Packed blend rig is missing SkeletonPose")?
                            .clone();
                        let rig_world = if world.parent(job.id)?.is_none()
                            && let Some(t) = world.get_by_handle::<Transform>(job.handle)?
                        {
                            crate::simd_pose::trs_to_mat4(t.translation, t.rotation, t.scale)
                        } else {
                            world.world_matrix(job.id)?
                        };
                        if !has_ik {
                            out_slot.poses.write_to_skeleton_pose(
                                job.dense.joints,
                                &mut skel,
                                rig_world,
                            )?;
                            for joint in job.dense.joints {
                                if joint.materialized
                                    && world.get_by_handle::<Transform>(joint.handle)?.is_none()
                                {
                                    return Err("Blend joint has no Transform".into());
                                }
                            }
                            out_slot.poses.push_materialized_sockets(
                                job.dense.joints,
                                &skel,
                                &mut transform_writes,
                            );
                            blend_state_writes.push((job.handle, state));
                            if let Some(output) = out_slot.root_motion {
                                root_motion_writes.push((job.handle, output));
                            }
                            skeleton_pose_writes.push((job.handle, skel));
                        } else {
                            let mut pose_map: BTreeMap<String, Transform> = job
                                .dense
                                .joints
                                .iter()
                                .enumerate()
                                .map(|(i, j)| (j.name.to_string(), out_slot.poses.to_transform(i)))
                                .collect();
                            let rm_out = if root_motion.is_some() {
                                crate::root_motion::prepare_sample(
                                    world,
                                    job.id,
                                    &state,
                                    previous_clips.as_ref(),
                                    &mut pose_map,
                                )?
                            } else {
                                None
                            };
                            let modifiers =
                                crate::ik::prepare_sample(world, job.id, &mut pose_map)?;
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
                            for joint in job.dense.joints {
                                if joint.materialized
                                    && world.get_by_handle::<Transform>(joint.handle)?.is_none()
                                {
                                    return Err("Blend joint has no Transform".into());
                                }
                            }
                            modifiers.commit_parallel(out)?;
                            blend_state_writes.push((job.handle, state));
                            if let Some(output) = rm_out {
                                root_motion_writes.push((job.handle, output));
                            }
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
                            skeleton_pose_writes.push((job.handle, skel));
                        }
                    } else if !has_ik {
                        for joint in job.dense.joints {
                            if world.get_by_handle::<Transform>(joint.handle)?.is_none() {
                                return Err("Blend joint has no Transform".into());
                            }
                        }
                        blend_state_writes.push((job.handle, state));
                        if let Some(output) = out_slot.root_motion {
                            root_motion_writes.push((job.handle, output));
                        }
                        out_slot
                            .poses
                            .push_transforms_by_handle(job.dense.joints, &mut transform_writes);
                    } else {
                        let mut pose_map: BTreeMap<String, Transform> = job
                            .dense
                            .joints
                            .iter()
                            .enumerate()
                            .map(|(i, j)| (j.name.to_string(), out_slot.poses.to_transform(i)))
                            .collect();
                        let rm_out = if root_motion.is_some() {
                            crate::root_motion::prepare_sample(
                                world,
                                job.id,
                                &state,
                                previous_clips.as_ref(),
                                &mut pose_map,
                            )?
                        } else {
                            None
                        };
                        let modifiers = crate::ik::prepare_sample(world, job.id, &mut pose_map)?;
                        for joint in job.dense.joints {
                            if world.get_by_handle::<Transform>(joint.handle)?.is_none() {
                                return Err("Blend joint has no Transform".into());
                            }
                        }
                        modifiers.commit_parallel(out)?;
                        blend_state_writes.push((job.handle, state));
                        if let Some(output) = rm_out {
                            root_motion_writes.push((job.handle, output));
                        }
                        for joint in job.dense.joints {
                            if let Some(pose) = pose_map.remove(joint.name.as_ref()) {
                                transform_writes.push((joint.handle, pose));
                            }
                        }
                    }
                }
            }
        }

        if !blend_state_writes.is_empty() {
            out.set_components_by_handle(blend_state_writes)?;
        }
        if !skeleton_pose_writes.is_empty() {
            out.set_components_by_handle(skeleton_pose_writes)?;
        }
        if !root_motion_writes.is_empty() {
            out.set_components_by_handle(root_motion_writes)?;
        }
        if !transform_writes.is_empty() {
            out.set_components_by_handle(transform_writes)?;
        }
        Ok(())
    })();
    crate::rig::return_dense_rig_table(dense_table);
    result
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
    if dense.has_skeleton_pose && !has_root_motion && !has_ik {
        for joint in dense.joints {
            if joint.materialized && world.get_by_handle::<Transform>(joint.handle).is_none() {
                return Err("Blend joint has no Transform".into());
            }
        }
        let rig_world = if world.parent_handle(handle).is_none()
            && let Some(t) = world.get_by_handle::<Transform>(handle)
        {
            crate::simd_pose::trs_to_mat4(t.translation, t.rotation, t.scale)
        } else {
            world.world_matrix(id)?
        };
        if let Some(current) = world.get_mut_by_handle::<AnimationBlendState>(handle) {
            *current = state;
        } else {
            world.insert(id, state)?;
        }
        let mut socket_writes = Vec::with_capacity(dense.materialized_count);
        {
            let skel = world
                .get_mut_by_handle::<crate::SkeletonPose>(handle)
                .ok_or("Packed blend rig is missing SkeletonPose")?;
            buffers
                .poses
                .write_to_skeleton_pose(dense.joints, skel, rig_world)?;
            if dense.materialized_count > 0 {
                buffers
                    .poses
                    .push_materialized_sockets(dense.joints, skel, &mut socket_writes);
            }
        }
        for (jh, t) in socket_writes {
            *world.get_mut_by_handle::<Transform>(jh).unwrap() = t;
        }
        return Ok(());
    }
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
        for (i, joint) in dense.joints.iter().enumerate() {
            *world.get_mut_by_handle::<Transform>(joint.handle).unwrap() =
                buffers.poses.to_transform(i);
        }
        return Ok(());
    }
    if has_root_motion && !has_ik {
        let root_motion = {
            let def = world.get_by_handle::<crate::RootMotion>(handle).unwrap();
            let graph = crate::animation_controller::active_animation_graph_read(world, id)?;
            let rig = world.get_by_handle::<Rig>(handle).unwrap();
            let joint = crate::root_motion::resolve_source(world, id, def)?;
            Some(crate::root_motion::prepare_sample_soa_pure(
                rig,
                graph,
                def,
                joint,
                &state,
                None,
                world.tick(),
                false,
                dense.joints,
                buffers.poses,
            )?)
        };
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
        for (i, joint) in dense.joints.iter().enumerate() {
            *world.get_mut_by_handle::<Transform>(joint.handle).unwrap() =
                buffers.poses.to_transform(i);
        }
        return Ok(());
    }
    let mut pose_map: BTreeMap<String, Transform> = dense
        .joints
        .iter()
        .enumerate()
        .map(|(i, j)| (j.name.to_string(), buffers.poses.to_transform(i)))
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
    let bindings_valid = crate::rig::validate_rig_with_dense(rig, dense)?;
    dense.rest_poses_valid.clone()?;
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
    eval::evaluate_dense_soa_with_scratch(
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
    poses: &mut SoaPoseBuffer,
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
            if joint.materialized && world.get_by_handle::<Transform>(joint.handle).is_none() {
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
        if world.has_component_type::<crate::SkeletonPose>()
            && world
                .get_by_handle::<crate::SkeletonPose>(plan.handle)
                .is_some()
        {
            let id = world.entity_id(plan.handle).unwrap().to_owned();
            let rig_world = if world.parent_handle(plan.handle).is_none()
                && let Some(t) = world.get_by_handle::<Transform>(plan.handle)
            {
                crate::simd_pose::trs_to_mat4(t.translation, t.rotation, t.scale)
            } else {
                world.world_matrix(&id)?
            };
            let mut socket_writes = Vec::new();
            {
                let skel = world
                    .get_mut_by_handle::<crate::SkeletonPose>(plan.handle)
                    .unwrap();
                poses.write_to_skeleton_pose(joints, skel, rig_world)?;
                poses.push_materialized_sockets(joints, skel, &mut socket_writes);
            }
            for (jh, t) in socket_writes {
                *world.get_mut_by_handle::<Transform>(jh).unwrap() = t;
            }
            return Ok(());
        }
        for (i, joint) in joints.iter().enumerate() {
            *world.get_mut_by_handle::<Transform>(joint.handle).unwrap() = poses.to_transform(i);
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
        let root_motion = {
            let def = world
                .get_by_handle::<crate::RootMotion>(plan.handle)
                .unwrap();
            let graph = crate::animation_controller::active_animation_graph_read(world, &id)?;
            let rig = world.get_by_handle::<Rig>(plan.handle).unwrap();
            let joint = crate::root_motion::resolve_source(world, &id, def)?;
            Some(crate::root_motion::prepare_sample_soa_pure(
                rig,
                graph,
                def,
                joint,
                &state,
                plan.previous_clips.as_ref(),
                tick,
                false,
                joints,
                poses,
            )?)
        };
        for joint in joints {
            if joint.materialized && world.get_by_handle::<Transform>(joint.handle).is_none() {
                return Err("Blend joint has no Transform".into());
            }
        }
        *world
            .get_mut_by_handle::<AnimationBlendState>(plan.handle)
            .unwrap() = state;
        if let Some(output) = root_motion {
            world.insert(&id, output)?;
        }
        if world.has_component_type::<crate::SkeletonPose>()
            && world
                .get_by_handle::<crate::SkeletonPose>(plan.handle)
                .is_some()
        {
            let id = world.entity_id(plan.handle).unwrap().to_owned();
            let rig_world = if world.parent_handle(plan.handle).is_none()
                && let Some(t) = world.get_by_handle::<Transform>(plan.handle)
            {
                crate::simd_pose::trs_to_mat4(t.translation, t.rotation, t.scale)
            } else {
                world.world_matrix(&id)?
            };
            let mut socket_writes = Vec::new();
            {
                let skel = world
                    .get_mut_by_handle::<crate::SkeletonPose>(plan.handle)
                    .unwrap();
                poses.write_to_skeleton_pose(joints, skel, rig_world)?;
                poses.push_materialized_sockets(joints, skel, &mut socket_writes);
            }
            for (jh, t) in socket_writes {
                *world.get_mut_by_handle::<Transform>(jh).unwrap() = t;
            }
            return Ok(());
        }
        for (i, joint) in joints.iter().enumerate() {
            *world.get_mut_by_handle::<Transform>(joint.handle).unwrap() = poses.to_transform(i);
        }
        return Ok(());
    }
    let mut pose_map: BTreeMap<String, Transform> = joints
        .iter()
        .enumerate()
        .map(|(i, j)| (j.name.to_string(), poses.to_transform(i)))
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
        update_scratch.pose_slots.push(SoaPoseBuffer::default());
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
                .resize_with(pending.len(), SoaPoseBuffer::default);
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
            let mut paired: Vec<(SoaPoseBuffer, eval::CompactBlendWeights)> = update_scratch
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
