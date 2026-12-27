//! Rig playback controls, crossfades, and serial/parallel fixed-tick evaluation.
use super::dense::{
    DENSE_RIG_TABLE_POOL, DenseRigTablePool, DenseRigView, RigEvalTarget, SoaPoseBuffer,
    apply_clip_tracks_into_slice, blend_pose, evaluate_rig_poses_soa, joints, joints_read,
    return_dense_rig_table, take_dense_rig_table, validate_rig_with_dense,
};
use super::validation::{validate_pose, validate_rig, validate_rig_state};
use super::{Rig, RigBlend, RigJoints, RigState};
use crate::animation_lod::{
    AnimationLod, AnimationLodDecision, AnimationLodFocus, AnimationLodState, AnimationLodTier,
    evaluate_rig_lod, next_lod_state, validate_animation_lod, validate_animation_lod_focus,
};
use crate::behavior_animation::{
    self, AnimationOccurrence, AnimationOccurrenceKind, AnimationProducer,
};
use crate::world_read::AnimWorldRead;
use engine_core::{EngineWorld, EntityHandle, TickContext, Transform};
use std::collections::BTreeMap;

const PARALLEL_RIG_THRESHOLD: usize = 4;

#[derive(Default)]
struct RigUpdateScratch {
    rig_handles: Vec<EntityHandle>,
    poses: SoaPoseBuffer,
    pose_slots: Vec<SoaPoseBuffer>,
}

std::thread_local! {
    static RIG_UPDATE_SCRATCH: std::cell::RefCell<RigUpdateScratch> =
        std::cell::RefCell::new(RigUpdateScratch::default());
}

/// Reusable scratch buffer for contiguous per-rig pose sampling without intermediate
/// `BTreeMap<String, Transform>` or joint-name `String` allocations.
#[derive(Default)]
struct RigPoseScratch {
    poses: Vec<Transform>,
}

/// Accumulated writes staged by [`start_parallel`] for a single animation machine tick.
#[derive(Default)]
pub(crate) struct PendingRigStart {
    pub(crate) rig_state: Option<RigState>,
    pub(crate) transforms: BTreeMap<String, Transform>,
    pub(crate) modifiers: Vec<crate::ik::PreparedModifiers>,
}

struct PendingRigEvents {
    handle: EntityHandle,
    markers: Vec<String>,
    looped: bool,
    finished: bool,
    clip_name: Option<String>,
}

/// Pure scalar/metadata plan for advancing one rig without cloning `RigBlend::from_pose`.
struct PendingRigStep {
    handle: EntityHandle,
    clip_idx: Option<usize>,
    position_ticks: u32,
    cycles: u64,
    playing: bool,
    /// `Some(next_elapsed)` when an active crossfade continues; `None` when no blend or blend finishes.
    blend_elapsed_ticks: Option<u32>,
    blend_duration_ticks: u32,
    clear_blend: bool,
    evaluate_pose: bool,
    /// `true` when automatic GPU VAT promotion handles deformation (skipping CPU pose/FK).
    vat_promoted: bool,
    events: PendingRigEvents,
}

struct ParallelRigStage<'a, 'b> {
    rig_states: &'a mut Vec<(EntityHandle, RigState)>,
    skeleton_poses: &'a mut Vec<(EntityHandle, crate::SkeletonPose)>,
    transforms: &'a mut Vec<(EntityHandle, Transform)>,
    out: &'a mut engine_core::ParallelWriteBuffer<'b>,
    has_ik: bool,
}

fn rig_world_matrix(
    world: &EngineWorld,
    handle: EntityHandle,
    id: &str,
) -> Result<glam::Mat4, String> {
    if world.parent_handle(handle).is_none()
        && let Some(t) = world.get_by_handle::<Transform>(handle)
    {
        return Ok(crate::simd_pose::trs_to_mat4(
            t.translation,
            t.rotation,
            t.scale,
        ));
    }
    world.world_matrix(id)
}

fn rig_world_matrix_read(
    world: &engine_core::ReadWorld<'_>,
    handle: EntityHandle,
    id: &str,
) -> Result<glam::Mat4, String> {
    if world.parent(id)?.is_none()
        && let Some(t) = world.get_by_handle::<Transform>(handle)?
    {
        return Ok(crate::simd_pose::trs_to_mat4(
            t.translation,
            t.rotation,
            t.scale,
        ));
    }
    world.world_matrix(id)
}

#[inline]
fn rig_clip_duration(rig: &Rig, clip_name: Option<&str>) -> u32 {
    clip_name
        .and_then(|name| rig.clips.get(name))
        .map_or(0, |clip| clip.duration_ticks)
}

fn has_any_ik<W: AnimWorldRead>(world: &W) -> bool {
    world.has_component_type::<crate::TwoBoneIk>()
        || world.has_component_type::<crate::FullBodyIk>()
        || world.has_component_type::<crate::FootPlant>()
        || world.has_component_type::<crate::JointConstraint>()
}

fn rig_world_position(
    world: &EngineWorld,
    handle: EntityHandle,
    id: &str,
) -> Result<[f32; 3], String> {
    if world.parent_handle(handle).is_none()
        && let Some(t) = world.get_by_handle::<Transform>(handle)
    {
        return Ok(t.translation);
    }
    Ok(world.world_transform(id)?.translation)
}

fn rig_world_position_read(
    world: &engine_core::ReadWorld<'_>,
    handle: EntityHandle,
    id: &str,
) -> Result<[f32; 3], String> {
    if world.parent(id)?.is_none()
        && let Some(t) = world.get_by_handle::<Transform>(handle)?
    {
        return Ok(t.translation);
    }
    Ok(world.world_transform(id)?.translation)
}

fn write_lod_state_engine(
    world: &mut EngineWorld,
    handle: EntityHandle,
    id: &str,
    state: AnimationLodState,
) -> Result<(), String> {
    if let Some(existing) = world.get_by_handle::<AnimationLodState>(handle) {
        if *existing != state {
            *world
                .get_mut_by_handle::<AnimationLodState>(handle)
                .unwrap() = state;
        }
    } else {
        world.insert(id, state)?;
    }
    Ok(())
}

fn collect_standalone_rig_handles<W: AnimWorldRead>(
    world: &W,
    out: &mut Vec<EntityHandle>,
) -> Result<(), String> {
    out.clear();
    let has_blend = world.has_component_type::<crate::AnimationBlendGraph>();
    let has_controller = world.has_component_type::<crate::AnimationController>();
    let mut err: Option<String> = None;
    world.for_each_handle::<Rig>(|handle, _| {
        if err.is_some() {
            return;
        }
        if has_blend {
            match world.get_by_handle::<crate::AnimationBlendGraph>(handle) {
                Ok(Some(_)) => return,
                Ok(None) => {}
                Err(e) => {
                    err = Some(e);
                    return;
                }
            }
        }
        if has_controller {
            match world.get_by_handle::<crate::AnimationController>(handle) {
                Ok(Some(_)) => return,
                Ok(None) => {}
                Err(e) => {
                    err = Some(e);
                    return;
                }
            }
        }
        out.push(handle);
    })?;
    if let Some(e) = err {
        return Err(e);
    }
    Ok(())
}

/// Shared pure scalar advancement for a playing rig, used identically by serial and parallel paths.
fn compute_rig_step(
    handle: EntityHandle,
    rig: &Rig,
    state: &RigState,
) -> Result<PendingRigStep, String> {
    let clip_name_ref = state.clip.as_deref().ok_or("Playing rig has no clip")?;
    let mut clip_idx = None;
    let mut found_clip = None;
    for (i, (k, v)) in rig.clips.iter().enumerate() {
        if k.as_str() == clip_name_ref {
            clip_idx = Some(i);
            found_clip = Some(v);
            break;
        }
    }
    let clip = found_clip.ok_or("Unknown rig clip")?;
    if clip.duration_ticks == 0 {
        validate_rig(rig)?;
    }
    if state.position_ticks > clip.duration_ticks {
        return Err("Rig state exceeds clip duration".into());
    }
    let previous = state.position_ticks;
    let next = previous.saturating_add(1);
    let looped = clip.looped && next >= clip.duration_ticks;
    let (next_position, next_cycles) = if looped {
        let cycles = state
            .cycles
            .checked_add(1)
            .filter(|v| *v <= engine_core::MAX_TICK)
            .ok_or("Rig cycle limit")?;
        (0u32, cycles)
    } else {
        (next.min(clip.duration_ticks), state.cycles)
    };
    let (blend_elapsed_ticks, blend_duration_ticks, clear_blend) = if let Some(blend) = &state.blend
    {
        let next_elapsed = blend.elapsed_ticks + 1;
        if next_elapsed >= blend.duration_ticks {
            (None, 0, true)
        } else {
            (Some(next_elapsed), blend.duration_ticks, false)
        }
    } else {
        (None, 0, false)
    };
    let next_playing =
        !(!clip.looped && next_position == clip.duration_ticks && blend_elapsed_ticks.is_none());
    let markers: Vec<_> = if clip.markers.is_empty() {
        Vec::new()
    } else {
        clip.markers
            .iter()
            .filter(|marker| {
                (marker.tick > previous && marker.tick <= next.min(clip.duration_ticks))
                    || (looped && marker.tick == 0)
            })
            .map(|marker| marker.name.clone())
            .collect()
    };
    let finished = !next_playing;
    let needs_clip_name = !markers.is_empty() || looped || finished;
    let clip_name = needs_clip_name.then(|| state.clip.clone()).flatten();
    Ok(PendingRigStep {
        handle,
        clip_idx,
        position_ticks: next_position,
        cycles: next_cycles,
        playing: next_playing,
        blend_elapsed_ticks,
        blend_duration_ticks,
        clear_blend,
        evaluate_pose: true,
        vat_promoted: false,
        events: PendingRigEvents {
            handle,
            markers,
            looped,
            finished,
            clip_name,
        },
    })
}

fn apply_step_to_state(state: &mut RigState, step: &PendingRigStep) {
    state.position_ticks = step.position_ticks;
    state.cycles = step.cycles;
    state.playing = step.playing;
    if step.clear_blend {
        state.blend = None;
    } else if let (Some(elapsed), Some(blend)) = (step.blend_elapsed_ticks, &mut state.blend) {
        blend.elapsed_ticks = elapsed;
    }
}

fn ensure_state(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    if world.get::<crate::AnimationBlendGraph>(id).is_some()
        || crate::animation_controller::owns(world, id)
    {
        return Err("Rig playback is owned by its animation blend graph".into());
    }
    if world.get::<RigState>(id).is_none() {
        if world.has_component_type::<crate::SkeletonPose>()
            && world.get::<crate::SkeletonPose>(id).is_some()
        {
            let handle = world.entity_handle(id).ok_or("Unknown rig entity")?;
            let dense_table = take_dense_rig_table(world);
            let mut poses = SoaPoseBuffer::default();
            let res = ensure_state_with_dense_joints(
                world,
                handle,
                dense_table.rig_view_for_handle(handle),
                &mut poses,
            );
            return_dense_rig_table(dense_table);
            return res;
        }
        let rig_joints = joints(world, id);
        ensure_state_with_joints(world, id, &rig_joints)?;
    }
    Ok(())
}

fn ensure_state_with_joints(
    world: &mut EngineWorld,
    id: &str,
    rig_joints: &RigJoints,
) -> Result<(), String> {
    if world.get::<crate::AnimationBlendGraph>(id).is_some()
        || crate::animation_controller::owns(world, id)
    {
        return Err("Rig playback is owned by its animation blend graph".into());
    }
    if world.get::<RigState>(id).is_none() {
        let rig = world.get::<Rig>(id).ok_or("Entity has no rig")?;
        if rig.clips.is_empty() {
            return Err("Rig clips_asset must be hydrated before runtime playback".into());
        }
        let state = RigState {
            clip: rig.autoplay.clone(),
            playing: rig.autoplay.is_some(),
            ..Default::default()
        };
        sample_rig_state_with_joints(world, id, state, rig_joints, false)?;
    }
    Ok(())
}

fn base_poses_into_vec(
    rig: &Rig,
    state: &RigState,
    rig_joints: &RigJoints,
    out: &mut Vec<Transform>,
    rig_validated: bool,
) -> Result<(), String> {
    if !rig_validated {
        validate_rig(rig)?;
    }
    if rig.clips.is_empty() {
        return Err("Rig clips_asset must be hydrated before runtime playback".into());
    }
    validate_rig_state(state)?;
    out.clear();
    out.reserve(rig_joints.len());
    let mut joint_names: Vec<&str> = Vec::with_capacity(rig_joints.len());
    for (name, (_, rest)) in rig_joints {
        validate_pose(rest)?;
        joint_names.push(name.as_str());
        out.push(rest.clone());
    }
    if let Some(name) = &state.clip {
        let clip = rig
            .clips
            .get(name)
            .ok_or("Rig state names an unknown clip")?;
        if state.position_ticks > clip.duration_ticks {
            return Err("Rig state exceeds clip duration".into());
        }
        apply_clip_tracks_into_slice(&joint_names, out, clip, state.position_ticks)?;
    }
    if let Some(blend) = &state.blend {
        if joint_names.len() != blend.from_pose.len()
            || !joint_names
                .iter()
                .copied()
                .eq(blend.from_pose.keys().map(String::as_str))
        {
            return Err("Crossfade source must contain every rig joint exactly".into());
        }
        let amount = blend.elapsed_ticks as f32 / blend.duration_ticks as f32;
        for (pose, from) in out.iter_mut().zip(blend.from_pose.values()) {
            *pose = blend_pose(from, pose, amount);
        }
    }
    Ok(())
}

/// Reconstruct the unmodified animation pose, including an interrupted crossfade.
/// IK sampling, validation and crossfade capture all share this immutable path.
pub(crate) fn base_poses(
    world: &EngineWorld,
    id: &str,
) -> Result<BTreeMap<String, Transform>, String> {
    let state = world
        .get::<RigState>(id)
        .ok_or("Rig state has not been initialized")?;
    if world.has_component_type::<crate::SkeletonPose>()
        && world.get::<crate::SkeletonPose>(id).is_some()
    {
        let handle = world.entity_handle(id).ok_or("Unknown rig entity")?;
        let rig = world.get::<Rig>(id).ok_or("Entity has no rig")?;
        let dense_table = take_dense_rig_table(world);
        let dense = dense_table.rig_view_for_handle(handle);
        let clip_idx = state
            .clip
            .as_deref()
            .and_then(|name| rig.clips.keys().position(|k| k.as_str() == name));
        let target = RigEvalTarget {
            clip_name: state.clip.as_deref(),
            clip_idx,
            position_ticks: state.position_ticks,
            blend: state
                .blend
                .as_ref()
                .map(|b| (b, b.elapsed_ticks, b.duration_ticks)),
        };
        let mut soa = SoaPoseBuffer::default();
        let res = evaluate_rig_poses_soa(rig, target, dense, &mut soa, true).map(|()| {
            dense
                .joints
                .iter()
                .enumerate()
                .map(|(i, j)| (j.name.to_string(), soa.to_transform(i)))
                .collect()
        });
        return_dense_rig_table(dense_table);
        return res;
    }
    let rig_joints = joints(world, id);
    base_poses_for_state(world, id, state, &rig_joints, false)
}

fn base_poses_for_state(
    world: &EngineWorld,
    id: &str,
    state: &RigState,
    rig_joints: &RigJoints,
    rig_validated: bool,
) -> Result<BTreeMap<String, Transform>, String> {
    let rig = world.get::<Rig>(id).ok_or("Entity has no rig")?;
    base_poses_from_rig(rig, state, rig_joints, rig_validated)
}

fn base_poses_from_rig(
    rig: &Rig,
    state: &RigState,
    rig_joints: &RigJoints,
    rig_validated: bool,
) -> Result<BTreeMap<String, Transform>, String> {
    let mut poses = Vec::with_capacity(rig_joints.len());
    base_poses_into_vec(rig, state, rig_joints, &mut poses, rig_validated)?;
    Ok(rig_joints
        .keys()
        .zip(poses)
        .map(|(name, pose)| (name.clone(), pose))
        .collect())
}

/// Evaluate base animation and IK without advancing time. Untracked channels use rest.
pub fn sample_rig(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let state = world
        .get::<RigState>(id)
        .ok_or("Rig state has not been initialized")?
        .clone();
    sample_rig_state(world, id, state)
}

/// Prepare candidate playback and modifier outputs before changing any of them.
/// This also makes failed play/restart/seek requests leave the prior sample intact.
fn sample_rig_state(world: &mut EngineWorld, id: &str, state: RigState) -> Result<(), String> {
    if world.has_component_type::<crate::SkeletonPose>()
        && world.get::<crate::SkeletonPose>(id).is_some()
    {
        let handle = world.entity_handle(id).ok_or("Unknown rig entity")?;
        let dense_table = take_dense_rig_table(world);
        let result = (|| -> Result<(), String> {
            let dense = dense_table.rig_view_for_handle(handle);
            let rig = world.get::<Rig>(id).ok_or("Entity has no rig")?;
            validate_rig_state(&state)?;
            let clip_idx = state
                .clip
                .as_deref()
                .and_then(|name| rig.clips.keys().position(|k| k.as_str() == name));
            let target = RigEvalTarget {
                clip_name: state.clip.as_deref(),
                clip_idx,
                position_ticks: state.position_ticks,
                blend: state
                    .blend
                    .as_ref()
                    .map(|b| (b, b.elapsed_ticks, b.duration_ticks)),
            };
            let mut soa = SoaPoseBuffer::default();
            evaluate_rig_poses_soa(rig, target, dense, &mut soa, true)?;
            commit_rig_state_insert_dense(world, handle, state, &soa, dense)
        })();
        return_dense_rig_table(dense_table);
        return result;
    }
    let rig_joints = joints(world, id);
    sample_rig_state_with_joints(world, id, state, &rig_joints, false)
}

fn sample_rig_state_with_joints(
    world: &mut EngineWorld,
    id: &str,
    state: RigState,
    rig_joints: &RigJoints,
    rig_validated: bool,
) -> Result<(), String> {
    let mut scratch = RigPoseScratch::default();
    sample_rig_state_with_scratch(world, id, state, rig_joints, rig_validated, &mut scratch)
}

fn sample_rig_state_with_scratch(
    world: &mut EngineWorld,
    id: &str,
    state: RigState,
    rig_joints: &RigJoints,
    rig_validated: bool,
    scratch: &mut RigPoseScratch,
) -> Result<(), String> {
    if world.get::<crate::AnimationBlendGraph>(id).is_some()
        || crate::animation_controller::owns(world, id)
    {
        return Err("Rig playback is owned by its animation blend graph".into());
    }
    let rig = world.get::<Rig>(id).ok_or("Entity has no rig")?;
    base_poses_into_vec(rig, &state, rig_joints, &mut scratch.poses, rig_validated)?;
    commit_rig_state_with_slice(world, id, state, &scratch.poses, rig_joints)
}

fn commit_rig_state_with_slice(
    world: &mut EngineWorld,
    id: &str,
    state: RigState,
    poses: &[Transform],
    rig_joints: &RigJoints,
) -> Result<(), String> {
    if world.get::<crate::AnimationBlendGraph>(id).is_some()
        || crate::animation_controller::owns(world, id)
    {
        return Err("Rig playback is owned by its animation blend graph".into());
    }
    if crate::ik::owns_rig(world, id) {
        let pose_map: BTreeMap<String, Transform> = rig_joints
            .keys()
            .zip(poses.iter().cloned())
            .map(|(name, pose)| (name.clone(), pose))
            .collect();
        return commit_rig_state_with_poses(world, id, state, pose_map, rig_joints);
    }
    for (entity_id, _) in rig_joints.values() {
        if world.get::<Transform>(entity_id).is_none() {
            return Err("Joint transform is missing".into());
        }
    }
    if let Some(current) = world.get_mut::<RigState>(id) {
        *current = state;
    } else {
        world.insert(id, state)?;
    }
    for ((entity_id, _), pose) in rig_joints.values().zip(poses.iter()) {
        *world.get_mut::<Transform>(entity_id).unwrap() = pose.clone();
    }
    Ok(())
}

fn commit_rig_state_with_poses(
    world: &mut EngineWorld,
    id: &str,
    state: RigState,
    mut poses: BTreeMap<String, Transform>,
    rig_joints: &RigJoints,
) -> Result<(), String> {
    if world.get::<crate::AnimationBlendGraph>(id).is_some()
        || crate::animation_controller::owns(world, id)
    {
        return Err("Rig playback is owned by its animation blend graph".into());
    }
    let modifiers = crate::ik::prepare_sample(world, id, &mut poses)?;
    for name in poses.keys() {
        if world.get::<Transform>(&rig_joints[name].0).is_none() {
            return Err("Joint transform is missing".into());
        }
    }
    if let Some(current) = world.get_mut::<RigState>(id) {
        *current = state;
    } else {
        world.insert(id, state)?;
    }
    modifiers.commit(world)?;
    for (name, pose) in poses {
        *world.get_mut::<Transform>(&rig_joints[&name].0).unwrap() = pose;
    }
    Ok(())
}

/// Choose a clip. Repeated requests for the current clip preserve progress and
/// finished state; use restart_rig to explicitly restart a one-shot clip.
pub fn play_rig(
    world: &mut EngineWorld,
    id: &str,
    clip: &str,
    fade_ticks: u32,
) -> Result<(), String> {
    start(world, id, clip, fade_ticks, false)
}

pub fn restart_rig(
    world: &mut EngineWorld,
    id: &str,
    clip: &str,
    fade_ticks: u32,
) -> Result<(), String> {
    start(world, id, clip, fade_ticks, true)
}

fn start(
    world: &mut EngineWorld,
    id: &str,
    clip: &str,
    fade_ticks: u32,
    restart: bool,
) -> Result<(), String> {
    if fade_ticks > 3600 {
        return Err("Crossfade exceeds 3600 ticks".into());
    }
    if !world
        .get::<Rig>(id)
        .ok_or("Entity has no rig")?
        .clips
        .contains_key(clip)
    {
        return Err("Unknown rig clip".into());
    }
    ensure_state(world, id)?;
    if !restart && world.get::<RigState>(id).unwrap().clip.as_deref() == Some(clip) {
        return Ok(());
    }
    let blend = if fade_ticks == 0 {
        None
    } else {
        // Modifiers must not be baked into a crossfade and then applied again.
        let from_pose = if crate::ik::owns_rig(world, id) {
            base_poses(world, id)?
        } else if world.has_component_type::<crate::SkeletonPose>()
            && let Some(skel) = world.get::<crate::SkeletonPose>(id)
        {
            (0..skel.joint_count())
                .map(|i| (skel.joint_names[i].clone(), skel.local_transform(i)))
                .collect()
        } else {
            joints(world, id)
                .into_iter()
                .map(|(name, (id, _))| {
                    world
                        .get::<Transform>(&id)
                        .cloned()
                        .map(|pose| (name, pose))
                        .ok_or("Missing joint transform".to_owned())
                })
                .collect::<Result<_, _>>()?
        };
        Some(RigBlend {
            duration_ticks: fade_ticks,
            elapsed_ticks: 0,
            from_pose,
        })
    };
    sample_rig_state(
        world,
        id,
        RigState {
            clip: Some(clip.into()),
            playing: true,
            position_ticks: 0,
            cycles: 0,
            blend,
        },
    )
}

pub fn pause_rig(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    ensure_state(world, id)?;
    let state = world.get_mut::<RigState>(id).unwrap();
    let was_playing = state.playing;
    state.playing = false;
    // A decimated rig may stop on a tick whose pose was skipped. Nothing re-poses a paused
    // rig at an unchanged tier, so write the pose at the paused position now.
    if was_playing
        && world.get::<AnimationLodState>(id).is_some_and(|lod| {
            matches!(
                lod.tier,
                AnimationLodTier::Reduced | AnimationLodTier::Distant
            ) && !lod.evaluated_this_tick
        })
    {
        sample_rig(world, id)?;
    }
    Ok(())
}

pub fn resume_rig(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    ensure_state(world, id)?;
    let state = world.get_mut::<RigState>(id).unwrap();
    if state.clip.is_some() {
        state.playing = true;
    }
    Ok(())
}

pub fn seek_rig(world: &mut EngineWorld, id: &str, tick: u32) -> Result<(), String> {
    ensure_state(world, id)?;
    let name = world
        .get::<RigState>(id)
        .unwrap()
        .clip
        .as_ref()
        .ok_or("Rig has no selected clip")?;
    let clip = world
        .get::<Rig>(id)
        .unwrap()
        .clips
        .get(name)
        .ok_or("Rig state names an unknown clip")?;
    if tick > clip.duration_ticks {
        return Err("Seek is outside the selected clip".into());
    }
    let mut state = world.get::<RigState>(id).unwrap().clone();
    state.position_ticks = tick;
    state.blend = None;
    sample_rig_state(world, id, state)
}

/// Admit one standalone rig without advancing time or replacing an existing sample.
/// Physics bridges may call this before their bodies are initialized; ordinary rigs
/// remain admitted by FeaturesPlugin after grounding has sampled its targets.
pub fn initialize_rig(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    if world.has_component_type::<AnimationLod>()
        && let Some(lod) = world.get::<AnimationLod>(id).cloned()
    {
        validate_animation_lod(&lod)?;
        if world.get::<AnimationLodState>(id).is_none()
            && let Some(focus) = world.resource::<AnimationLodFocus>().cloned()
            && !focus.points.is_empty()
        {
            validate_animation_lod_focus(&focus)?;
            let pos = world.world_transform(id)?.translation;
            let tick = world.tick();
            let decision = evaluate_rig_lod(&lod, pos, Some(&focus), None, id, tick);
            let initial_state = next_lod_state(None, decision, tick, true, false, false);
            world.insert(id, initial_state)?;
        }
    }
    ensure_state(world, id)?;
    behavior_animation::ensure_stream(world, id, AnimationProducer::Rig)
}

pub(crate) fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<Rig>() {
        return Ok(());
    }
    for id in world.query::<Rig>() {
        if world.get::<crate::AnimationBlendGraph>(&id).is_some()
            || crate::animation_controller::owns(world, &id)
        {
            continue;
        }
        initialize_rig(world, &id)?;
    }
    Ok(())
}

fn finish_rig_events(world: &mut EngineWorld, events: PendingRigEvents) -> Result<(), String> {
    let PendingRigEvents {
        handle,
        markers,
        looped,
        finished,
        clip_name,
    } = events;
    let has_any = !markers.is_empty() || looped || finished;
    let id = match world.entity_id(handle) {
        Some(id) => id,
        None => return Ok(()),
    };
    let deactivated = !finished && !world.is_entity_active(id);
    if !has_any && !deactivated {
        return Ok(());
    }
    let id_owned = id.to_owned();
    let clip_name = if deactivated && clip_name.is_none() {
        world
            .get_by_handle::<RigState>(handle)
            .and_then(|s| s.clip.clone())
    } else {
        clip_name
    };
    for marker in markers {
        behavior_animation::record(
            world,
            &id_owned,
            AnimationProducer::Rig,
            AnimationOccurrence {
                clip: clip_name.clone().unwrap(),
                kind: AnimationOccurrenceKind::Marker,
                marker: Some(marker.clone()),
            },
        )?;
        world.emit("rig.marker", &id_owned, None, &marker);
    }
    if looped {
        behavior_animation::record(
            world,
            &id_owned,
            AnimationProducer::Rig,
            AnimationOccurrence {
                clip: clip_name.clone().unwrap(),
                kind: AnimationOccurrenceKind::Looped,
                marker: None,
            },
        )?;
        world.emit("rig.looped", &id_owned, None, clip_name.as_deref().unwrap());
    }
    if finished || deactivated {
        behavior_animation::record(
            world,
            &id_owned,
            AnimationProducer::Rig,
            AnimationOccurrence {
                clip: clip_name.clone().unwrap(),
                kind: AnimationOccurrenceKind::Finished,
                marker: None,
            },
        )?;
        world.emit(
            "rig.finished",
            &id_owned,
            None,
            clip_name.as_deref().unwrap(),
        );
    }
    Ok(())
}

fn stage_start_pose_parallel(
    world: &engine_core::ReadWorld<'_>,
    id: &str,
    rig: &Rig,
    state: RigState,
    rig_joints: &RigJoints,
    pending: &mut PendingRigStart,
) -> Result<(), String> {
    let mut poses = base_poses_from_rig(rig, &state, rig_joints, false)?;
    let modifiers = crate::ik::prepare_sample(world, id, &mut poses)?;
    for name in poses.keys() {
        if world.get::<Transform>(&rig_joints[name].0)?.is_none() {
            return Err("Joint transform is missing".into());
        }
    }
    pending.rig_state = Some(state);
    pending.modifiers.push(modifiers);
    for (name, pose) in poses {
        pending.transforms.insert(rig_joints[&name].0.clone(), pose);
    }
    Ok(())
}

pub(crate) fn start_parallel(
    world: &engine_core::ReadWorld<'_>,
    id: &str,
    clip: &str,
    fade_ticks: u32,
    restart: bool,
    pending: &mut PendingRigStart,
) -> Result<(), String> {
    if fade_ticks > 3600 {
        return Err("Crossfade exceeds 3600 ticks".into());
    }
    let rig = world.get::<Rig>(id)?.ok_or("Entity has no rig")?;
    if !rig.clips.contains_key(clip) {
        return Err("Unknown rig clip".into());
    }
    if world.get::<crate::AnimationBlendGraph>(id)?.is_some()
        || crate::animation_controller::owns_read(world, id)?
    {
        return Err("Rig playback is owned by its animation blend graph".into());
    }
    let rig_joints = joints_read(world, id)?;
    if pending.rig_state.is_none() && world.get::<RigState>(id)?.is_none() {
        if rig.clips.is_empty() {
            return Err("Rig clips_asset must be hydrated before runtime playback".into());
        }
        let init_state = RigState {
            clip: rig.autoplay.clone(),
            playing: rig.autoplay.is_some(),
            ..Default::default()
        };
        stage_start_pose_parallel(world, id, rig, init_state, &rig_joints, pending)?;
    }
    let current_clip = pending
        .rig_state
        .as_ref()
        .or(world.get::<RigState>(id)?)
        .and_then(|s| s.clip.as_deref());
    if !restart && current_clip == Some(clip) {
        return Ok(());
    }
    let blend = if fade_ticks == 0 {
        None
    } else {
        let from_pose = if crate::ik::owns_rig_read(world, id)? {
            let cur_state = pending
                .rig_state
                .as_ref()
                .or(world.get::<RigState>(id)?)
                .ok_or("Rig state has not been initialized")?;
            base_poses_from_rig(rig, cur_state, &rig_joints, false)?
        } else {
            let mut map = BTreeMap::new();
            for (name, (joint_id, _)) in &rig_joints {
                let pose = pending
                    .transforms
                    .get(joint_id)
                    .or(world.get::<Transform>(joint_id)?)
                    .cloned()
                    .ok_or("Missing joint transform".to_owned())?;
                map.insert(name.clone(), pose);
            }
            map
        };
        Some(RigBlend {
            duration_ticks: fade_ticks,
            elapsed_ticks: 0,
            from_pose,
        })
    };
    let next_state = RigState {
        clip: Some(clip.into()),
        playing: true,
        position_ticks: 0,
        cycles: 0,
        blend,
    };
    stage_start_pose_parallel(world, id, rig, next_state, &rig_joints, pending)
}

pub(crate) fn update(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    update_with_mode(world, true)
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
    _: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
    parallel: bool,
) -> Result<(), String> {
    update_parallel_in_pool(world, out, parallel, &DENSE_RIG_TABLE_POOL)
}

pub(super) fn update_parallel_in_pool(
    world: &engine_core::ReadWorld<'_>,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
    parallel: bool,
    pool: &DenseRigTablePool,
) -> Result<(), String> {
    if !world.has_component_type::<Rig>() {
        return Ok(());
    }
    let has_ik = has_any_ik(world);
    let has_lod = world.has_component_type::<AnimationLod>();
    let lod_focus = if has_lod && world.is_resource_registered::<AnimationLodFocus>() {
        let focus = world.resource::<AnimationLodFocus>()?;
        if let Some(f) = focus {
            validate_animation_lod_focus(f)?;
        }
        focus
    } else {
        None
    };
    let mut rig_handles = Vec::new();
    collect_standalone_rig_handles(world, &mut rig_handles)?;
    if rig_handles.is_empty() {
        return Ok(());
    }

    enum RigJobAction<'w> {
        ValidateOnly,
        PromoteVat {
            state: std::borrow::Cow<'w, RigState>,
            step: Option<PendingRigStep>,
            freshly_initialized: bool,
        },
        EvalIdle {
            state: std::borrow::Cow<'w, RigState>,
            clip_idx: Option<usize>,
        },
        EvalActive {
            state: std::borrow::Cow<'w, RigState>,
            step: PendingRigStep,
        },
        EvalInitSkipActive {
            state: std::borrow::Cow<'w, RigState>,
            init_clip_idx: Option<usize>,
            step: PendingRigStep,
        },
        ValidateSkipActive {
            state: std::borrow::Cow<'w, RigState>,
            step: PendingRigStep,
        },
    }

    struct RigParallelJob<'w, 'd> {
        handle: EntityHandle,
        id: &'w str,
        rig: &'w Rig,
        dense: DenseRigView<'d>,
        lod_tier: Option<AnimationLodTier>,
        next_lod_write: Option<AnimationLodState>,
        action: RigJobAction<'w>,
    }

    let dense_table = pool.take(world)?;
    let has_skeleton_pose_type = world.has_component_type::<crate::SkeletonPose>();
    let result = (|| -> Result<(), String> {
        let tick = world.tick();

        // Phase 1: gather immutable per-rig inputs & advance scalar clocks/LOD in canonical handle order.
        let mut jobs = Vec::with_capacity(rig_handles.len());
        let mut eval_count = 0usize;
        for handle in rig_handles {
            let id = world.entity_id(handle)?.ok_or("Unknown rig entity")?;
            let rig = world
                .get_by_handle::<Rig>(handle)?
                .ok_or("Entity has no rig")?;
            let dense = dense_table.rig_view_for_handle(handle);

            let lod_eval: Option<(Option<&AnimationLodState>, AnimationLodDecision)> = if has_lod {
                if let Some(lod) = world.get_by_handle::<AnimationLod>(handle)? {
                    validate_animation_lod(lod)?;
                    let pos = rig_world_position_read(world, handle, id)?;
                    let prev_lod = world.get_by_handle::<AnimationLodState>(handle)?;
                    let decision =
                        evaluate_rig_lod(lod, pos, lod_focus, prev_lod.map(|s| s.tier), id, tick);
                    Some((prev_lod, decision))
                } else {
                    None
                }
            } else {
                None
            };
            let lod_tier = lod_eval.map(|(_, d)| d.tier);
            let existing_skel = if has_skeleton_pose_type && dense.has_skeleton_pose {
                world.get_by_handle::<crate::SkeletonPose>(handle)?
            } else {
                None
            };
            let vat_promote = existing_skel
                .is_some_and(|skel| lod_tier.is_some_and(|tier| skel.should_promote_to_vat(tier)));
            let vat_depromote = existing_skel.is_some_and(|skel| skel.vat_promoted) && !vat_promote;

            let (state_cow, freshly_initialized) = match world.get_by_handle::<RigState>(handle)? {
                Some(existing) => (std::borrow::Cow::Borrowed(existing), false),
                None => {
                    if rig.clips.is_empty() {
                        return Err(
                            "Rig clips_asset must be hydrated before runtime playback".into()
                        );
                    }
                    let init_state = RigState {
                        clip: rig.autoplay.clone(),
                        playing: rig.autoplay.is_some(),
                        ..Default::default()
                    };
                    validate_rig_state(&init_state)?;
                    (std::borrow::Cow::Owned(init_state), true)
                }
            };

            validate_rig_state(state_cow.as_ref())?;
            let active = world.is_entity_active_by_handle(handle)?;

            let (next_lod_write, action) = if !state_cow.playing || !active {
                let force_eval = active
                    && !vat_promote
                    && (lod_eval.is_some_and(|(_, d)| d.tier_upgraded) || vat_depromote);
                let next_lod_write = if let Some((prev_lod, decision)) = lod_eval {
                    let rig_has_modifiers = has_ik && crate::ik::has_modifiers_read(world, id)?;
                    let evaluated = !vat_promote && (freshly_initialized || force_eval);
                    // A promoted rig needs no joint pose, and leaving promotion re-poses it.
                    let decision = if evaluated || vat_promote {
                        decision
                    } else {
                        decision.hold_upgrade(prev_lod)
                    };
                    let next_lod = next_lod_state(
                        prev_lod,
                        decision,
                        tick,
                        evaluated,
                        vat_promote,
                        force_eval && rig_has_modifiers && !decision.evaluate_secondary_solvers,
                    );
                    (prev_lod != Some(&next_lod)).then_some(next_lod)
                } else {
                    None
                };
                let action = if vat_promote {
                    RigJobAction::PromoteVat {
                        state: state_cow,
                        step: None,
                        freshly_initialized,
                    }
                } else if freshly_initialized || force_eval {
                    let clip_idx = state_cow
                        .clip
                        .as_deref()
                        .and_then(|name| rig.clips.keys().position(|k| k.as_str() == name));
                    eval_count += 1;
                    RigJobAction::EvalIdle {
                        state: state_cow,
                        clip_idx,
                    }
                } else {
                    RigJobAction::ValidateOnly
                };
                (next_lod_write, action)
            } else {
                let mut step = compute_rig_step(handle, rig, state_cow.as_ref())?;
                let evaluate_pose = !vat_promote
                    && (vat_depromote
                        || lod_eval.is_none_or(|(_, d)| d.evaluates_step(step.events.finished)));
                step.evaluate_pose = evaluate_pose;
                step.vat_promoted = vat_promote;
                let next_lod_write = if let Some((prev_lod, decision)) = lod_eval {
                    let rig_has_modifiers = has_ik && crate::ik::has_modifiers_read(world, id)?;
                    let next_lod = next_lod_state(
                        prev_lod,
                        decision,
                        tick,
                        !vat_promote && (evaluate_pose || freshly_initialized),
                        !evaluate_pose,
                        rig_has_modifiers && !decision.evaluate_secondary_solvers,
                    );
                    if rig_has_modifiers && !decision.tier.secondary_solvers_enabled() {
                        let feet = crate::foot_plant::released(world, id)?;
                        if !feet.is_empty() {
                            out.set_components(feet)?;
                        }
                    }
                    (prev_lod != Some(&next_lod)).then_some(next_lod)
                } else {
                    None
                };
                let action = if vat_promote {
                    RigJobAction::PromoteVat {
                        state: state_cow,
                        step: Some(step),
                        freshly_initialized,
                    }
                } else if evaluate_pose {
                    eval_count += 1;
                    RigJobAction::EvalActive {
                        state: state_cow,
                        step,
                    }
                } else if freshly_initialized {
                    let init_clip_idx = state_cow
                        .clip
                        .as_deref()
                        .and_then(|name| rig.clips.keys().position(|k| k.as_str() == name));
                    eval_count += 1;
                    RigJobAction::EvalInitSkipActive {
                        state: state_cow,
                        init_clip_idx,
                        step,
                    }
                } else {
                    RigJobAction::ValidateSkipActive {
                        state: state_cow,
                        step,
                    }
                };
                (next_lod_write, action)
            };

            jobs.push(RigParallelJob {
                handle,
                id,
                rig,
                dense,
                lod_tier,
                next_lod_write,
                action,
            });
        }

        // Phase 2: fan out flat SoA clip sampling & pose evaluation across worker pool.
        let mut pose_outputs: Vec<SoaPoseBuffer> =
            (0..jobs.len()).map(|_| SoaPoseBuffer::default()).collect();
        let eval_job =
            |job: &RigParallelJob<'_, '_>, pose_out: &mut SoaPoseBuffer| -> Result<(), String> {
                match &job.action {
                    RigJobAction::ValidateOnly
                    | RigJobAction::PromoteVat { .. }
                    | RigJobAction::ValidateSkipActive { .. } => {
                        validate_rig_with_dense(job.rig, job.dense)?;
                        Ok(())
                    }
                    RigJobAction::EvalIdle { state, clip_idx } => {
                        let target = RigEvalTarget {
                            clip_name: state.clip.as_deref(),
                            clip_idx: *clip_idx,
                            position_ticks: state.position_ticks,
                            blend: state
                                .blend
                                .as_ref()
                                .map(|b| (b, b.elapsed_ticks, b.duration_ticks)),
                        };
                        evaluate_rig_poses_soa(job.rig, target, job.dense, pose_out, true)
                    }
                    RigJobAction::EvalActive { state, step } => {
                        let target = eval_step_target(state.as_ref(), step);
                        evaluate_rig_poses_soa(job.rig, target, job.dense, pose_out, true)
                    }
                    RigJobAction::EvalInitSkipActive {
                        state,
                        init_clip_idx,
                        ..
                    } => {
                        validate_rig_with_dense(job.rig, job.dense)?;
                        let init_target = RigEvalTarget {
                            clip_name: state.clip.as_deref(),
                            clip_idx: *init_clip_idx,
                            position_ticks: state.position_ticks,
                            blend: None,
                        };
                        evaluate_rig_poses_soa(job.rig, init_target, job.dense, pose_out, true)
                    }
                }
            };

        let use_parallel =
            parallel && eval_count >= PARALLEL_RIG_THRESHOLD && crate::parallel::worker_count() > 1;
        if use_parallel {
            crate::parallel::try_for_each_chunk_mut(&mut pose_outputs, 1, |start, chunk| {
                for (offset, pose_out) in chunk.iter_mut().enumerate() {
                    eval_job(&jobs[start + offset], pose_out)?;
                }
                Ok::<(), String>(())
            })?;
        } else {
            for (job, pose_out) in jobs.iter().zip(pose_outputs.iter_mut()) {
                eval_job(job, pose_out)?;
            }
        }

        // Phase 3: stage IK, SkeletonPose FK, joint transforms, states, observations, and events.
        let mut rig_state_writes = Vec::with_capacity(jobs.len());
        let mut skeleton_pose_writes = Vec::new();
        let mut lod_state_writes = Vec::new();
        let mut transform_writes = Vec::new();
        let mut obs_writes = Vec::new();

        for (job, poses) in jobs.into_iter().zip(pose_outputs.iter()) {
            let handle = job.handle;
            let id = job.id;
            let existing_obs = world.get_by_handle::<crate::AnimationObservations>(handle)?;
            let mut obs = existing_obs.cloned().unwrap_or_default();
            let source_hash = if obs.streams.contains_key(&AnimationProducer::Rig) {
                String::new()
            } else {
                behavior_animation::source_hash_read(world, id, AnimationProducer::Rig)?
            };
            let mut obs_dirty = behavior_animation::begin_frame_in_place(
                &mut obs,
                AnimationProducer::Rig,
                tick,
                &source_hash,
            );

            if let Some(next_lod) = job.next_lod_write {
                lod_state_writes.push((handle, next_lod));
            }

            let step_events = match job.action {
                RigJobAction::ValidateOnly => None,
                RigJobAction::PromoteVat {
                    state,
                    step,
                    freshly_initialized,
                } => {
                    let (next_state, events) = if let Some(step) = step {
                        let mut next = state.into_owned();
                        apply_step_to_state(&mut next, &step);
                        (Some(next), Some(step.events))
                    } else if freshly_initialized {
                        (Some(state.into_owned()), None)
                    } else {
                        (None, None)
                    };
                    let (clip_name_owned, pos_ticks) = if let Some(ns) = &next_state {
                        (ns.clip.clone(), ns.position_ticks)
                    } else {
                        let existing = world.get_by_handle::<RigState>(handle)?;
                        (
                            existing.and_then(|s| s.clip.clone()),
                            existing.map_or(0, |s| s.position_ticks),
                        )
                    };
                    if let Some(ns) = next_state {
                        rig_state_writes.push((handle, ns));
                    }
                    if let Some(existing_skel) =
                        world.get_by_handle::<crate::SkeletonPose>(handle)?
                    {
                        let mut updated = existing_skel.clone();
                        let dur = rig_clip_duration(job.rig, clip_name_owned.as_deref());
                        updated.apply_vat_promotion(clip_name_owned.as_deref(), pos_ticks, dur);
                        if &updated != existing_skel {
                            skeleton_pose_writes.push((handle, updated));
                        }
                    }
                    events
                }
                RigJobAction::EvalIdle { state, .. } => {
                    let mut stage = ParallelRigStage {
                        rig_states: &mut rig_state_writes,
                        skeleton_poses: &mut skeleton_pose_writes,
                        transforms: &mut transform_writes,
                        out,
                        has_ik,
                    };
                    stage_rig_commit_parallel_soa(
                        world,
                        (handle, id),
                        state.into_owned(),
                        poses,
                        job.dense,
                        job.lod_tier,
                        &mut stage,
                    )?;
                    None
                }
                RigJobAction::EvalActive { state, step }
                | RigJobAction::EvalInitSkipActive { state, step, .. } => {
                    let mut next_state = state.into_owned();
                    apply_step_to_state(&mut next_state, &step);
                    let mut stage = ParallelRigStage {
                        rig_states: &mut rig_state_writes,
                        skeleton_poses: &mut skeleton_pose_writes,
                        transforms: &mut transform_writes,
                        out,
                        has_ik,
                    };
                    stage_rig_commit_parallel_soa(
                        world,
                        (handle, id),
                        next_state,
                        poses,
                        job.dense,
                        job.lod_tier,
                        &mut stage,
                    )?;
                    Some(step.events)
                }
                RigJobAction::ValidateSkipActive { state, step } => {
                    let mut next_state = state.into_owned();
                    apply_step_to_state(&mut next_state, &step);
                    rig_state_writes.push((handle, next_state));
                    Some(step.events)
                }
            };

            if let Some(events) = step_events {
                let clip_name = events.clip_name;
                for marker in events.markers {
                    behavior_animation::record_in_place(
                        &mut obs,
                        AnimationProducer::Rig,
                        tick,
                        &source_hash,
                        AnimationOccurrence {
                            clip: clip_name.clone().unwrap(),
                            kind: AnimationOccurrenceKind::Marker,
                            marker: Some(marker.clone()),
                        },
                    )?;
                    obs_dirty = true;
                    out.emit("rig.marker", id, None, marker);
                }
                if events.looped {
                    let name = clip_name.clone().unwrap();
                    behavior_animation::record_in_place(
                        &mut obs,
                        AnimationProducer::Rig,
                        tick,
                        &source_hash,
                        AnimationOccurrence {
                            clip: name.clone(),
                            kind: AnimationOccurrenceKind::Looped,
                            marker: None,
                        },
                    )?;
                    obs_dirty = true;
                    out.emit("rig.looped", id, None, name);
                }
                if events.finished {
                    let name = clip_name.clone().unwrap();
                    behavior_animation::record_in_place(
                        &mut obs,
                        AnimationProducer::Rig,
                        tick,
                        &source_hash,
                        AnimationOccurrence {
                            clip: name.clone(),
                            kind: AnimationOccurrenceKind::Finished,
                            marker: None,
                        },
                    )?;
                    obs_dirty = true;
                    out.emit("rig.finished", id, None, name);
                }
            }
            if obs_dirty {
                obs_writes.push((handle, obs));
            }
        }

        if !rig_state_writes.is_empty() {
            out.set_components_by_handle(rig_state_writes)?;
        }
        if !skeleton_pose_writes.is_empty() {
            out.set_components_by_handle(skeleton_pose_writes)?;
        }
        if !lod_state_writes.is_empty() {
            out.set_components_by_handle(lod_state_writes)?;
        }
        if !transform_writes.is_empty() {
            out.set_components_by_handle(transform_writes)?;
        }
        if !obs_writes.is_empty() {
            out.set_components_by_handle(obs_writes)?;
        }
        Ok(())
    })();
    pool.put(dense_table);
    result
}

fn stage_rig_commit_parallel_soa(
    world: &engine_core::ReadWorld<'_>,
    (handle, id): (EntityHandle, &str),
    state: RigState,
    poses: &SoaPoseBuffer,
    dense: DenseRigView<'_>,
    lod_tier: Option<AnimationLodTier>,
    stage: &mut ParallelRigStage<'_, '_>,
) -> Result<(), String> {
    let joints = dense.joints;
    let run_ik = if let Some(tier) = lod_tier {
        stage.has_ik
            && tier.secondary_solvers_enabled()
            && crate::ik::has_modifiers_read(world, id)?
    } else {
        stage.has_ik && crate::ik::owns_rig_read(world, id)?
    };
    if dense.has_skeleton_pose {
        let mut skel = world
            .get_by_handle::<crate::SkeletonPose>(handle)?
            .ok_or("Packed rig is missing SkeletonPose")?
            .clone();
        let rig_world = rig_world_matrix_read(world, handle, id)?;
        if run_ik {
            let mut pose_map: BTreeMap<String, Transform> = joints
                .iter()
                .enumerate()
                .map(|(i, j)| (j.name.to_string(), poses.to_transform(i)))
                .collect();
            let modifiers =
                crate::ik::prepare_sample_with_tier(world, id, &mut pose_map, lod_tier)?;
            skel.ensure_current_arrays();
            for joint in joints {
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
            for joint in joints {
                if joint.materialized && world.get_by_handle::<Transform>(joint.handle)?.is_none() {
                    return Err("Joint transform is missing".into());
                }
            }
            stage.rig_states.push((handle, state));
            modifiers.commit_parallel(stage.out)?;
            for joint in joints {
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
                    pose_map
                        .remove(joint.name.as_ref())
                        .unwrap_or_else(|| skel.local_transform(usize::from(joint.skeleton_index)))
                };
                stage.transforms.push((joint.handle, t));
            }
            stage.skeleton_poses.push((handle, skel));
            return Ok(());
        }
        poses.write_to_skeleton_pose(joints, &mut skel, rig_world)?;
        if dense.materialized_count > 0 {
            for joint in joints {
                if joint.materialized && world.get_by_handle::<Transform>(joint.handle)?.is_none() {
                    return Err("Joint transform is missing".into());
                }
            }
            poses.push_materialized_sockets(joints, &skel, stage.transforms);
        }
        stage.rig_states.push((handle, state));
        stage.skeleton_poses.push((handle, skel));
        return Ok(());
    }
    if run_ik {
        let mut pose_map: BTreeMap<String, Transform> = joints
            .iter()
            .enumerate()
            .map(|(i, j)| (j.name.to_string(), poses.to_transform(i)))
            .collect();
        let modifiers = crate::ik::prepare_sample_with_tier(world, id, &mut pose_map, lod_tier)?;
        for joint in joints {
            if world.get_by_handle::<Transform>(joint.handle)?.is_none() {
                return Err("Joint transform is missing".into());
            }
        }
        stage.rig_states.push((handle, state));
        modifiers.commit_parallel(stage.out)?;
        for joint in joints {
            if let Some(pose) = pose_map.remove(joint.name.as_ref()) {
                stage.transforms.push((joint.handle, pose));
            }
        }
        return Ok(());
    }
    for joint in joints {
        if world.get_by_handle::<Transform>(joint.handle)?.is_none() {
            return Err("Joint transform is missing".into());
        }
    }
    stage.rig_states.push((handle, state));
    poses.push_transforms_by_handle(joints, stage.transforms);
    Ok(())
}

fn ensure_state_with_dense_joints(
    world: &mut EngineWorld,
    handle: EntityHandle,
    dense: DenseRigView<'_>,
    poses: &mut SoaPoseBuffer,
) -> Result<(), String> {
    if world
        .get_by_handle::<crate::AnimationBlendGraph>(handle)
        .is_some()
        || world
            .get_by_handle::<crate::AnimationController>(handle)
            .is_some()
    {
        return Err("Rig playback is owned by its animation blend graph".into());
    }
    if world.get_by_handle::<RigState>(handle).is_none() {
        let rig = world
            .get_by_handle::<Rig>(handle)
            .ok_or("Entity has no rig")?;
        if rig.clips.is_empty() {
            return Err("Rig clips_asset must be hydrated before runtime playback".into());
        }
        let state = RigState {
            clip: rig.autoplay.clone(),
            playing: rig.autoplay.is_some(),
            ..Default::default()
        };
        let clip_idx = state
            .clip
            .as_deref()
            .and_then(|name| rig.clips.keys().position(|k| k.as_str() == name));
        validate_rig_state(&state)?;
        let target = RigEvalTarget {
            clip_name: state.clip.as_deref(),
            clip_idx,
            position_ticks: state.position_ticks,
            blend: None,
        };
        evaluate_rig_poses_soa(rig, target, dense, poses, true)?;
        commit_rig_state_insert_dense(world, handle, state, poses, dense)?;
    }
    Ok(())
}

fn commit_packed_skeleton_in_place(
    world: &mut EngineWorld,
    handle: EntityHandle,
    id: &str,
    poses: &SoaPoseBuffer,
    dense: DenseRigView<'_>,
    ik_pose_map: Option<&BTreeMap<String, Transform>>,
) -> Result<(), String> {
    let joints = dense.joints;
    let rig_world = rig_world_matrix(world, handle, id)?;
    if dense.materialized_count > 0 {
        for joint in joints {
            if joint.materialized && world.get_by_handle::<Transform>(joint.handle).is_none() {
                return Err("Joint transform is missing".into());
            }
        }
    }
    let mut socket_writes: Vec<(EntityHandle, Transform)> =
        Vec::with_capacity(dense.materialized_count);
    {
        let skel = world
            .get_mut_by_handle::<crate::SkeletonPose>(handle)
            .ok_or("Packed rig is missing SkeletonPose")?;
        if let Some(pose_map) = ik_pose_map {
            skel.ensure_current_arrays();
            for joint in joints {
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
            for joint in joints {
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
                    pose_map
                        .get(joint.name.as_ref())
                        .cloned()
                        .unwrap_or_else(|| skel.local_transform(usize::from(joint.skeleton_index)))
                };
                socket_writes.push((joint.handle, t));
            }
        } else {
            poses.write_to_skeleton_pose(joints, skel, rig_world)?;
            if dense.materialized_count > 0 {
                poses.push_materialized_sockets(joints, skel, &mut socket_writes);
            }
        }
    }
    for (jh, t) in socket_writes {
        *world.get_mut_by_handle::<Transform>(jh).unwrap() = t;
    }
    Ok(())
}

fn commit_rig_state_insert_dense(
    world: &mut EngineWorld,
    handle: EntityHandle,
    state: RigState,
    poses: &SoaPoseBuffer,
    dense: DenseRigView<'_>,
) -> Result<(), String> {
    let joints = dense.joints;
    let id = world
        .entity_id(handle)
        .ok_or("Unknown rig entity")?
        .to_owned();
    if dense.has_skeleton_pose {
        if crate::ik::owns_rig(world, &id) {
            let mut pose_map: BTreeMap<String, Transform> = joints
                .iter()
                .enumerate()
                .map(|(i, j)| (j.name.to_string(), poses.to_transform(i)))
                .collect();
            let modifiers = crate::ik::prepare_sample(world, &id, &mut pose_map)?;
            if let Some(current) = world.get_mut_by_handle::<RigState>(handle) {
                *current = state;
            } else {
                world.insert(&id, state)?;
            }
            modifiers.commit(world)?;
            return commit_packed_skeleton_in_place(
                world,
                handle,
                &id,
                poses,
                dense,
                Some(&pose_map),
            );
        }
        if let Some(current) = world.get_mut_by_handle::<RigState>(handle) {
            *current = state;
        } else {
            world.insert(&id, state)?;
        }
        return commit_packed_skeleton_in_place(world, handle, &id, poses, dense, None);
    }
    if crate::ik::owns_rig(world, &id) {
        let pose_map: BTreeMap<String, Transform> = joints
            .iter()
            .enumerate()
            .map(|(i, j)| (j.name.to_string(), poses.to_transform(i)))
            .collect();
        let rig_joints: RigJoints = joints
            .iter()
            .map(|j| {
                (
                    j.name.to_string(),
                    (j.entity_id.to_string(), j.rest.clone()),
                )
            })
            .collect();
        return commit_rig_state_with_poses(world, &id, state, pose_map, &rig_joints);
    }
    for joint in joints {
        if world.get_by_handle::<Transform>(joint.handle).is_none() {
            return Err("Joint transform is missing".into());
        }
    }
    if let Some(current) = world.get_mut_by_handle::<RigState>(handle) {
        *current = state;
    } else {
        world.insert(&id, state)?;
    }
    for (i, joint) in joints.iter().enumerate() {
        *world.get_mut_by_handle::<Transform>(joint.handle).unwrap() = poses.to_transform(i);
    }
    Ok(())
}

fn commit_rig_step_in_place_dense(
    world: &mut EngineWorld,
    step: &PendingRigStep,
    poses: &SoaPoseBuffer,
    dense: DenseRigView<'_>,
    has_ik: bool,
) -> Result<(), String> {
    let joints = dense.joints;
    if dense.has_skeleton_pose {
        let id = world
            .entity_id(step.handle)
            .ok_or("Unknown rig entity")?
            .to_owned();
        if has_ik && crate::ik::owns_rig(world, &id) {
            let mut next_state = world
                .get_by_handle::<RigState>(step.handle)
                .unwrap()
                .clone();
            apply_step_to_state(&mut next_state, step);
            let mut pose_map: BTreeMap<String, Transform> = joints
                .iter()
                .enumerate()
                .map(|(i, j)| (j.name.to_string(), poses.to_transform(i)))
                .collect();
            let modifiers = crate::ik::prepare_sample(world, &id, &mut pose_map)?;
            *world.get_mut_by_handle::<RigState>(step.handle).unwrap() = next_state;
            modifiers.commit(world)?;
            return commit_packed_skeleton_in_place(
                world,
                step.handle,
                &id,
                poses,
                dense,
                Some(&pose_map),
            );
        }
        let current = world.get_mut_by_handle::<RigState>(step.handle).unwrap();
        apply_step_to_state(current, step);
        return commit_packed_skeleton_in_place(world, step.handle, &id, poses, dense, None);
    }
    if has_ik {
        let id = world
            .entity_id(step.handle)
            .ok_or("Unknown rig entity")?
            .to_owned();
        if crate::ik::owns_rig(world, &id) {
            let mut next_state = world
                .get_by_handle::<RigState>(step.handle)
                .unwrap()
                .clone();
            apply_step_to_state(&mut next_state, step);
            let pose_map: BTreeMap<String, Transform> = joints
                .iter()
                .enumerate()
                .map(|(i, j)| (j.name.to_string(), poses.to_transform(i)))
                .collect();
            let rig_joints: RigJoints = joints
                .iter()
                .map(|j| {
                    (
                        j.name.to_string(),
                        (j.entity_id.to_string(), j.rest.clone()),
                    )
                })
                .collect();
            return commit_rig_state_with_poses(world, &id, next_state, pose_map, &rig_joints);
        }
    }
    for joint in joints {
        if world.get_by_handle::<Transform>(joint.handle).is_none() {
            return Err("Joint transform is missing".into());
        }
    }
    let current = world.get_mut_by_handle::<RigState>(step.handle).unwrap();
    apply_step_to_state(current, step);
    for (i, joint) in joints.iter().enumerate() {
        *world.get_mut_by_handle::<Transform>(joint.handle).unwrap() = poses.to_transform(i);
    }
    Ok(())
}

struct RigStepFlags<'a> {
    has_activation: bool,
    has_ik: bool,
    has_lod: bool,
    lod_focus: Option<&'a AnimationLodFocus>,
}

fn prepare_rig_step_dense(
    world: &mut EngineWorld,
    handle: EntityHandle,
    dense: DenseRigView<'_>,
    poses: &mut SoaPoseBuffer,
    flags: &RigStepFlags<'_>,
) -> Result<Option<PendingRigStep>, String> {
    let was_uninitialized = world.get_by_handle::<RigState>(handle).is_none();
    let tick = world.tick();
    let lod_eval: Option<(String, Option<AnimationLodState>, AnimationLodDecision)> = if flags
        .has_lod
    {
        if let Some(lod) = world.get_by_handle::<AnimationLod>(handle).cloned() {
            validate_animation_lod(&lod)?;
            let id = world
                .entity_id(handle)
                .ok_or("Unknown rig entity")?
                .to_owned();
            let pos = rig_world_position(world, handle, &id)?;
            let prev_lod = world.get_by_handle::<AnimationLodState>(handle).cloned();
            let decision = evaluate_rig_lod(
                &lod,
                pos,
                flags.lod_focus,
                prev_lod.as_ref().map(|s| s.tier),
                &id,
                tick,
            );
            if was_uninitialized {
                let seed = next_lod_state(prev_lod.as_ref(), decision, tick, true, false, false);
                write_lod_state_engine(world, handle, &id, seed)?;
            }
            Some((id, prev_lod, decision))
        } else {
            None
        }
    } else {
        None
    };

    ensure_state_with_dense_joints(world, handle, dense, poses)?;
    behavior_animation::begin_frame_by_handle(world, handle, AnimationProducer::Rig)?;
    let state = world.get_by_handle::<RigState>(handle).unwrap();
    validate_rig_state(state)?;
    let rig = world
        .get_by_handle::<Rig>(handle)
        .ok_or("Rig state requires Rig")?;
    let lod_tier = lod_eval.as_ref().map(|(_, _, d)| d.tier);
    let vat_promote = dense.has_skeleton_pose
        && world
            .get_by_handle::<crate::SkeletonPose>(handle)
            .is_some_and(|skel| lod_tier.is_some_and(|tier| skel.should_promote_to_vat(tier)));
    let vat_depromote = dense.has_skeleton_pose
        && world
            .get_by_handle::<crate::SkeletonPose>(handle)
            .is_some_and(|skel| skel.vat_promoted)
        && !vat_promote;

    let active = !flags.has_activation || world.is_entity_active(world.entity_id(handle).unwrap());
    if !state.playing || !active {
        let force_eval = active
            && !vat_promote
            && (lod_eval.as_ref().is_some_and(|(_, _, d)| d.tier_upgraded) || vat_depromote);
        if let Some((id, prev_lod, decision)) = lod_eval {
            let rig_has_modifiers = flags.has_ik && crate::ik::has_modifiers_read(world, &id)?;
            let evaluated = !vat_promote && (was_uninitialized || force_eval);
            // A promoted rig needs no joint pose, and leaving promotion re-poses it.
            let decision = if evaluated || vat_promote {
                decision
            } else {
                decision.hold_upgrade(prev_lod.as_ref())
            };
            let next_lod = next_lod_state(
                prev_lod.as_ref(),
                decision,
                tick,
                evaluated,
                vat_promote,
                force_eval && rig_has_modifiers && !decision.evaluate_secondary_solvers,
            );
            write_lod_state_engine(world, handle, &id, next_lod)?;
            if vat_promote {
                let (clip_name, pos_ticks, dur) = {
                    let st = world.get_by_handle::<RigState>(handle).unwrap();
                    let rg = world.get_by_handle::<Rig>(handle).unwrap();
                    (
                        st.clip.clone(),
                        st.position_ticks,
                        rig_clip_duration(rg, st.clip.as_deref()),
                    )
                };
                if let Some(skel) = world.get_mut_by_handle::<crate::SkeletonPose>(handle) {
                    skel.apply_vat_promotion(clip_name.as_deref(), pos_ticks, dur);
                }
                let rig = world.get_by_handle::<Rig>(handle).unwrap();
                validate_rig_with_dense(rig, dense)?;
                return Ok(None);
            }
            if force_eval {
                let state_clone = world.get_by_handle::<RigState>(handle).unwrap().clone();
                let rig = world.get_by_handle::<Rig>(handle).unwrap();
                let clip_idx = state_clone
                    .clip
                    .as_deref()
                    .and_then(|name| rig.clips.keys().position(|k| k.as_str() == name));
                let target = RigEvalTarget {
                    clip_name: state_clone.clip.as_deref(),
                    clip_idx,
                    position_ticks: state_clone.position_ticks,
                    blend: state_clone
                        .blend
                        .as_ref()
                        .map(|b| (b, b.elapsed_ticks, b.duration_ticks)),
                };
                evaluate_rig_poses_soa(rig, target, dense, poses, true)?;
                commit_rig_state_insert_dense(world, handle, state_clone, poses, dense)?;
                return Ok(None);
            }
        }
        // Still validate live rig on inactive/paused rigs to preserve strict validation parity.
        let rig = world.get_by_handle::<Rig>(handle).unwrap();
        validate_rig_with_dense(rig, dense)?;
        return Ok(None);
    }

    let mut step = compute_rig_step(handle, rig, state)?;
    step.vat_promoted = vat_promote;
    if let Some((id, prev_lod, decision)) = lod_eval {
        step.evaluate_pose =
            !vat_promote && (vat_depromote || decision.evaluates_step(step.events.finished));
        let rig_has_modifiers = flags.has_ik && crate::ik::has_modifiers_read(world, &id)?;
        let next_lod = next_lod_state(
            prev_lod.as_ref(),
            decision,
            tick,
            !vat_promote && (step.evaluate_pose || was_uninitialized),
            !step.evaluate_pose,
            rig_has_modifiers && !decision.evaluate_secondary_solvers,
        );
        write_lod_state_engine(world, handle, &id, next_lod)?;
        if rig_has_modifiers && !decision.tier.secondary_solvers_enabled() {
            for (foot, state) in crate::foot_plant::released(world, &id)? {
                world.insert(&foot, state)?;
            }
        }
        if !step.evaluate_pose {
            let rig = world.get_by_handle::<Rig>(handle).unwrap();
            validate_rig_with_dense(rig, dense)?;
        }
    }
    Ok(Some(step))
}

fn commit_rig_step_skipped_dense(world: &mut EngineWorld, step: &PendingRigStep) {
    let (clip_name, pos_ticks) = {
        let current = world.get_mut_by_handle::<RigState>(step.handle).unwrap();
        apply_step_to_state(current, step);
        (current.clip.clone(), current.position_ticks)
    };
    if step.vat_promoted {
        let dur = world
            .get_by_handle::<Rig>(step.handle)
            .map_or(0, |rig| rig_clip_duration(rig, clip_name.as_deref()));
        if let Some(skel) = world.get_mut_by_handle::<crate::SkeletonPose>(step.handle) {
            skel.apply_vat_promotion(clip_name.as_deref(), pos_ticks, dur);
        }
    }
}

fn eval_step_target<'a>(cur_state: &'a RigState, step: &PendingRigStep) -> RigEvalTarget<'a> {
    RigEvalTarget {
        clip_name: cur_state.clip.as_deref(),
        clip_idx: step.clip_idx,
        position_ticks: step.position_ticks,
        blend: step.blend_elapsed_ticks.and_then(|elapsed| {
            cur_state
                .blend
                .as_ref()
                .map(|b| (b, elapsed, step.blend_duration_ticks))
        }),
    }
}

pub(super) fn update_with_mode(world: &mut EngineWorld, parallel: bool) -> Result<(), String> {
    if !world.has_component_type::<Rig>() {
        return Ok(());
    }
    let has_activation = world.has_activation_overrides();
    let has_ik = has_any_ik(world);
    let has_lod = world.has_component_type::<AnimationLod>();
    let lod_focus = if has_lod {
        let focus = world.resource::<AnimationLodFocus>().cloned();
        if let Some(f) = &focus {
            validate_animation_lod_focus(f)?;
        }
        focus
    } else {
        None
    };
    let flags = RigStepFlags {
        has_activation,
        has_ik,
        has_lod,
        lod_focus: lod_focus.as_ref(),
    };
    let mut update_scratch = RIG_UPDATE_SCRATCH.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::take(&mut *s))
            .unwrap_or_default()
    });
    collect_standalone_rig_handles(world, &mut update_scratch.rig_handles)?;
    let rig_count = update_scratch.rig_handles.len();
    if rig_count == 0 {
        RIG_UPDATE_SCRATCH.with(|cell| {
            if let Ok(mut s) = cell.try_borrow_mut() {
                *s = update_scratch;
            }
        });
        return Ok(());
    }
    let dense_table = take_dense_rig_table(world);
    let result = (|| -> Result<(), String> {
        let rig_handles = &update_scratch.rig_handles[..rig_count];
        let use_parallel =
            parallel && rig_count >= PARALLEL_RIG_THRESHOLD && crate::parallel::worker_count() > 1;
        if !use_parallel {
            for &handle in rig_handles {
                let dense = dense_table.rig_view_for_handle(handle);
                let Some(step) = prepare_rig_step_dense(
                    world,
                    handle,
                    dense,
                    &mut update_scratch.poses,
                    &flags,
                )?
                else {
                    continue;
                };
                if step.evaluate_pose {
                    {
                        let rig = world.get_by_handle::<Rig>(handle).unwrap();
                        let cur_state = world.get_by_handle::<RigState>(handle).unwrap();
                        let target = eval_step_target(cur_state, &step);
                        evaluate_rig_poses_soa(
                            rig,
                            target,
                            dense,
                            &mut update_scratch.poses,
                            true,
                        )?;
                    }
                    commit_rig_step_in_place_dense(
                        world,
                        &step,
                        &update_scratch.poses,
                        dense,
                        has_ik,
                    )?;
                } else {
                    commit_rig_step_skipped_dense(world, &step);
                }
                finish_rig_events(world, step.events)?;
            }
            return Ok(());
        }

        // Phase 1: sequential initialization and scalar clock/marker advancement in canonical handle order.
        let mut pending = Vec::with_capacity(rig_count);
        for &handle in rig_handles {
            let dense = dense_table.rig_view_for_handle(handle);
            if let Some(step) =
                prepare_rig_step_dense(world, handle, dense, &mut update_scratch.poses, &flags)?
            {
                pending.push(step);
            }
        }
        if pending.is_empty() {
            return Ok(());
        }
        let eval_indices: Vec<usize> = pending
            .iter()
            .enumerate()
            .filter_map(|(idx, step)| step.evaluate_pose.then_some(idx))
            .collect();
        if eval_indices.len() < PARALLEL_RIG_THRESHOLD {
            for step in pending {
                if step.evaluate_pose {
                    let dense = dense_table.rig_view_for_handle(step.handle);
                    {
                        let rig = world.get_by_handle::<Rig>(step.handle).unwrap();
                        let cur_state = world.get_by_handle::<RigState>(step.handle).unwrap();
                        let target = eval_step_target(cur_state, &step);
                        evaluate_rig_poses_soa(
                            rig,
                            target,
                            dense,
                            &mut update_scratch.poses,
                            true,
                        )?;
                    }
                    commit_rig_step_in_place_dense(
                        world,
                        &step,
                        &update_scratch.poses,
                        dense,
                        has_ik,
                    )?;
                } else {
                    commit_rig_step_skipped_dense(world, &step);
                }
                finish_rig_events(world, step.events)?;
            }
            return Ok(());
        }

        // Phase 2: validate and evaluate active rig poses concurrently into reused SoA pose_slots.
        if update_scratch.pose_slots.len() < eval_indices.len() {
            update_scratch
                .pose_slots
                .resize_with(eval_indices.len(), SoaPoseBuffer::default);
        }
        {
            let mut inputs = Vec::with_capacity(eval_indices.len());
            for &idx in &eval_indices {
                let step = &pending[idx];
                let rig = world
                    .get_by_handle::<Rig>(step.handle)
                    .ok_or("Entity has no rig")?;
                let cur_state = world.get_by_handle::<RigState>(step.handle).unwrap();
                let dense = dense_table.rig_view_for_handle(step.handle);
                inputs.push((idx, rig, cur_state, dense));
            }
            crate::parallel::try_for_each_chunk_mut(
                &mut update_scratch.pose_slots[..eval_indices.len()],
                1,
                |start, out_chunk| {
                    for (offset, poses) in out_chunk.iter_mut().enumerate() {
                        let (idx, rig, cur_state, dense) = inputs[start + offset];
                        let step = &pending[idx];
                        let target = eval_step_target(cur_state, step);
                        evaluate_rig_poses_soa(rig, target, dense, poses, true)?;
                    }
                    Ok::<(), String>(())
                },
            )?;
        }

        // Phase 3: sequential IK modifiers, world writes, and event emission in canonical handle order.
        let mut eval_cursor = 0usize;
        for step in pending {
            if step.evaluate_pose {
                let dense = dense_table.rig_view_for_handle(step.handle);
                let poses = &update_scratch.pose_slots[eval_cursor];
                eval_cursor += 1;
                commit_rig_step_in_place_dense(world, &step, poses, dense, has_ik)?;
            } else {
                commit_rig_step_skipped_dense(world, &step);
            }
            finish_rig_events(world, step.events)?;
        }
        Ok(())
    })();
    return_dense_rig_table(dense_table);
    update_scratch.poses.clear();
    if update_scratch.pose_slots.len() > 256 {
        update_scratch.pose_slots.truncate(256);
        update_scratch.pose_slots.shrink_to(256);
    }
    if update_scratch.rig_handles.capacity() > 256 {
        update_scratch.rig_handles.clear();
        update_scratch.rig_handles.shrink_to(256);
    }
    RIG_UPDATE_SCRATCH.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            *s = update_scratch;
        }
    });
    result
}
