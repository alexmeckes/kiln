//! Dense cached joint/clip-binding tables and steady-state pose evaluation for rigs.
use super::validation::{valid_name, validate_pose, validate_rig_clips};
use super::{Joint, MAX_JOINTS, MAX_RIG_KEYS, Rig, RigBlend, RigClip, RigJoints};
use crate::AnimationProperty;
use engine_core::{EngineWorld, EntityHandle, Transform};
use glam::{Quat, Vec3};
use std::collections::BTreeMap;

const MAX_DENSE_RIG_JOINTS_CAP: usize = 32 * MAX_JOINTS;

std::thread_local! {
    static DENSE_RIG_TABLE_CACHE: std::cell::RefCell<DenseRigTable> =
        std::cell::RefCell::new(DenseRigTable::default());
}

pub(crate) fn joints(world: &EngineWorld, rig_id: &str) -> RigJoints {
    joints_read(world, rig_id).unwrap_or_default()
}

pub(crate) fn joints_read<W: crate::world_read::AnimWorldRead>(
    world: &W,
    rig_id: &str,
) -> Result<RigJoints, String> {
    let mut out = RigJoints::new();
    if world.has_component_type::<Joint>() {
        world.for_each::<Joint>(|id, joint| {
            if joint.rig == rig_id {
                out.insert(joint.name.clone(), (id.to_owned(), joint.rest.clone()));
            }
        })?;
    }
    Ok(out)
}

pub(crate) fn joints_by_rig(world: &EngineWorld) -> BTreeMap<String, RigJoints> {
    joints_by_rig_read(world).unwrap_or_default()
}

pub(crate) fn joints_by_rig_read<W: crate::world_read::AnimWorldRead>(
    world: &W,
) -> Result<BTreeMap<String, RigJoints>, String> {
    let mut by_rig: BTreeMap<String, RigJoints> = BTreeMap::new();
    if world.has_component_type::<Joint>() {
        world.for_each::<Joint>(|id, joint| {
            by_rig
                .entry(joint.rig.clone())
                .or_default()
                .insert(joint.name.clone(), (id.to_owned(), joint.rest.clone()));
        })?;
    }
    Ok(by_rig)
}

/// Compact per-joint entry inside a cached [`DenseRigTable`].
#[derive(Clone)]
pub(crate) struct DenseJoint {
    pub(crate) handle: EntityHandle,
    /// Parent entity handle in `EngineWorld` (for O(1) structural cache validation).
    parent_handle: Option<EntityHandle>,
    pub(crate) rest: Transform,
    pub(crate) name: Box<str>,
    pub(crate) entity_id: Box<str>,
}

/// Pre-resolved clip track binding mapping `clip.tracks[i]` directly to a dense `u16` joint index.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BoundTrack {
    pub(crate) joint_idx: u16,
    pub(crate) property: AnimationProperty,
}

#[derive(Clone)]
pub(crate) struct DenseClipBinding {
    pub(crate) name: Box<str>,
    pub(crate) tracks: Vec<BoundTrack>,
}

/// Borrowed slice view of a single rig's dense joints, rest poses, and clip bindings.
#[derive(Clone, Copy)]
pub(crate) struct DenseRigView<'a> {
    pub(crate) joints: &'a [DenseJoint],
    pub(crate) rest_poses: &'a [Transform],
    pub(crate) clip_bindings: &'a [DenseClipBinding],
}

/// Parameters selecting the clip/tick/crossfade to sample for a rig.
#[derive(Clone, Copy)]
pub(super) struct RigEvalTarget<'a> {
    pub(super) clip_name: Option<&'a str>,
    pub(super) clip_idx: Option<usize>,
    pub(super) position_ticks: u32,
    pub(super) blend: Option<(&'a RigBlend, u32, u32)>,
}

pub(crate) struct DenseRig {
    handle: Option<EntityHandle>,
    id: Box<str>,
    joints_range: std::ops::Range<usize>,
    pub(crate) clip_bindings: Vec<DenseClipBinding>,
}

#[derive(Clone, Copy)]
struct JointVerifySlot {
    handle: EntityHandle,
    rig_idx: u16,
    joint_global_idx: u16,
}

/// Cached dense joint & clip-binding table across all rigs in a world.
///
/// Verified in a single zero-allocation pass over `world.iter_handles::<Joint>()`.
/// Steady-state ticks perform zero sorting, zero `String` allocations, and zero binary
/// searches for joint lookup or clip track binding.
#[derive(Default)]
pub(crate) struct DenseRigTable {
    rigs: Vec<DenseRig>,
    joints: Vec<DenseJoint>,
    /// Contiguous rest poses strictly parallel to `joints` for `clone_from_slice` initialization.
    rest_poses: Vec<Transform>,
    /// Parallel to `world.iter_handles::<Joint>()` for zero-alloc steady-state verification.
    verify_order: Vec<JointVerifySlot>,
    /// Dense `EntityHandle::index() -> rig_idx` table for O(1) lookup by rig `EntityHandle`.
    handle_to_rig: Vec<Option<u16>>,
}

impl DenseRigTable {
    fn is_in_sync<W: crate::world_read::AnimWorldRead>(&self, world: &W) -> Result<bool, String> {
        if !world.has_component_type::<Joint>() {
            return Ok(self.verify_order.is_empty());
        }
        // First verify every cached rig's EntityHandle still points to the same rig UUID.
        for rig in &self.rigs {
            let expected = world.entity_handle(rig.id.as_ref())?;
            if expected != rig.handle {
                return Ok(false);
            }
        }
        let mut count = 0usize;
        let mut mismatch = false;
        let mut err: Option<String> = None;
        world.for_each_handle::<Joint>(|handle, joint| {
            if mismatch || err.is_some() {
                return;
            }
            let Some(&slot) = self.verify_order.get(count) else {
                mismatch = true;
                return;
            };
            if slot.handle != handle {
                mismatch = true;
                return;
            }
            let dj = &self.joints[slot.joint_global_idx as usize];
            let dr = &self.rigs[slot.rig_idx as usize];
            let parent_handle = match world.parent_handle(handle) {
                Ok(h) => h,
                Err(e) => {
                    err = Some(e);
                    return;
                }
            };
            if dj.rest != joint.rest
                || dj.name.as_ref() != joint.name.as_str()
                || dr.id.as_ref() != joint.rig.as_str()
                || dj.parent_handle != parent_handle
            {
                mismatch = true;
                return;
            }
            count += 1;
        })?;
        if let Some(e) = err {
            return Err(e);
        }
        Ok(!mismatch && count == self.verify_order.len())
    }

    pub(crate) fn sync_from_world<W: crate::world_read::AnimWorldRead>(
        &mut self,
        world: &W,
    ) -> Result<(), String> {
        if self.is_in_sync(world)? {
            return Ok(());
        }
        self.rebuild_from_world(world)
    }

    fn rebuild_from_world<W: crate::world_read::AnimWorldRead>(
        &mut self,
        world: &W,
    ) -> Result<(), String> {
        self.rigs.clear();
        self.joints.clear();
        self.rest_poses.clear();
        self.verify_order.clear();
        self.handle_to_rig.clear();

        if !world.has_component_type::<Joint>() {
            return Ok(());
        }

        struct RawJoint {
            iter_pos: usize,
            handle: EntityHandle,
            parent_handle: Option<EntityHandle>,
            rig_id: String,
            name: String,
            entity_id: String,
            rest: Transform,
        }

        let mut raw = Vec::new();
        let mut iter_pos = 0usize;
        let mut err: Option<String> = None;
        world.for_each_handle::<Joint>(|handle, joint| {
            let pos = iter_pos;
            iter_pos += 1;
            if err.is_some() {
                return;
            }
            let entity_id = match world.entity_id(handle) {
                Ok(Some(id)) => id.to_owned(),
                Ok(None) => return,
                Err(e) => {
                    err = Some(e);
                    return;
                }
            };
            let parent_handle = match world.parent_handle(handle) {
                Ok(h) => h,
                Err(e) => {
                    err = Some(e);
                    return;
                }
            };
            raw.push(RawJoint {
                iter_pos: pos,
                handle,
                parent_handle,
                rig_id: joint.rig.clone(),
                name: joint.name.clone(),
                entity_id,
                rest: joint.rest.clone(),
            });
        })?;
        if let Some(e) = err {
            return Err(e);
        }
        if raw.is_empty() {
            return Ok(());
        }

        raw.sort_unstable_by(|a, b| a.rig_id.cmp(&b.rig_id).then_with(|| a.name.cmp(&b.name)));

        self.joints.reserve(raw.len());
        self.rest_poses.reserve(raw.len());
        self.verify_order.resize(
            raw.len(),
            JointVerifySlot {
                handle: raw[0].handle,
                rig_idx: 0,
                joint_global_idx: 0,
            },
        );

        let mut start = 0usize;
        while start < raw.len() {
            let rig_id = raw[start].rig_id.as_str();
            let mut end = start + 1;
            while end < raw.len() && raw[end].rig_id == rig_id {
                end += 1;
            }
            let rig_idx = self.rigs.len() as u16;
            let rig_handle = world.entity_handle(rig_id)?;
            let joints_start = self.joints.len();

            for item in &raw[start..end] {
                let global_idx = self.joints.len() as u16;
                self.joints.push(DenseJoint {
                    handle: item.handle,
                    parent_handle: item.parent_handle,
                    rest: item.rest.clone(),
                    name: Box::from(item.name.as_str()),
                    entity_id: Box::from(item.entity_id.as_str()),
                });
                self.rest_poses.push(item.rest.clone());
                self.verify_order[item.iter_pos] = JointVerifySlot {
                    handle: item.handle,
                    rig_idx,
                    joint_global_idx: global_idx,
                };
            }
            let joints_end = self.joints.len();

            // Pre-resolve clip track bindings for this rig if the Rig component exists.
            let mut clip_bindings = Vec::new();
            if let Some(rh) = rig_handle
                && let Some(rig) = world.get_by_handle::<Rig>(rh)?
            {
                let rig_joints = &self.joints[joints_start..joints_end];
                clip_bindings.reserve(rig.clips.len());
                for (clip_name, clip) in &rig.clips {
                    let mut tracks = Vec::with_capacity(clip.tracks.len());
                    let mut all_resolved = true;
                    for track in &clip.tracks {
                        if let Ok(j_idx) = rig_joints
                            .binary_search_by(|j| j.name.as_ref().cmp(track.joint.as_str()))
                        {
                            tracks.push(BoundTrack {
                                joint_idx: j_idx as u16,
                                property: track.property,
                            });
                        } else {
                            all_resolved = false;
                            break;
                        }
                    }
                    if all_resolved {
                        clip_bindings.push(DenseClipBinding {
                            name: Box::from(clip_name.as_str()),
                            tracks,
                        });
                    }
                }
            }

            if let Some(rh) = rig_handle {
                let idx = rh.index();
                if self.handle_to_rig.len() <= idx {
                    self.handle_to_rig.resize(idx + 1, None);
                }
                self.handle_to_rig[idx] = Some(rig_idx);
            }

            self.rigs.push(DenseRig {
                handle: rig_handle,
                id: Box::from(rig_id),
                joints_range: joints_start..joints_end,
                clip_bindings,
            });
            start = end;
        }
        Ok(())
    }

    #[inline]
    pub(crate) fn rig_view_for_handle(&self, handle: EntityHandle) -> DenseRigView<'_> {
        if let Some(&Some(rig_idx)) = self.handle_to_rig.get(handle.index()) {
            let rig = &self.rigs[rig_idx as usize];
            DenseRigView {
                joints: &self.joints[rig.joints_range.clone()],
                rest_poses: &self.rest_poses[rig.joints_range.clone()],
                clip_bindings: &rig.clip_bindings,
            }
        } else {
            DenseRigView {
                joints: &[],
                rest_poses: &[],
                clip_bindings: &[],
            }
        }
    }

    fn cap(&mut self) {
        if self.joints.len() > MAX_DENSE_RIG_JOINTS_CAP {
            self.rigs.clear();
            self.joints.clear();
            self.joints.shrink_to_fit();
            self.rest_poses.clear();
            self.rest_poses.shrink_to_fit();
            self.verify_order.clear();
            self.verify_order.shrink_to_fit();
            self.handle_to_rig.clear();
            self.handle_to_rig.shrink_to_fit();
        }
    }
}

pub(crate) fn take_dense_rig_table(world: &EngineWorld) -> DenseRigTable {
    take_dense_rig_table_read(world).expect("EngineWorld dense rig table sync")
}

pub(crate) fn take_dense_rig_table_read<W: crate::world_read::AnimWorldRead>(
    world: &W,
) -> Result<DenseRigTable, String> {
    let mut table = DENSE_RIG_TABLE_CACHE.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::take(&mut *s))
            .unwrap_or_default()
    });
    table.sync_from_world(world)?;
    Ok(table)
}

pub(crate) fn return_dense_rig_table(mut table: DenseRigTable) {
    table.cap();
    DENSE_RIG_TABLE_CACHE.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            *s = table;
        }
    });
}

pub(crate) fn blend_pose(from: &Transform, to: &Transform, amount: f32) -> Transform {
    if amount == 0. {
        return from.clone();
    }
    if amount == 1. {
        return to.clone();
    }
    let a = Quat::from_array(from.rotation);
    let mut b = Quat::from_array(to.rotation);
    if a.dot(b) < 0. {
        b = -b;
    }
    Transform {
        translation: Vec3::from_array(from.translation)
            .lerp(Vec3::from_array(to.translation), amount)
            .to_array(),
        rotation: (a + (b - a) * amount).normalize().to_array(),
        scale: Vec3::from_array(from.scale)
            .lerp(Vec3::from_array(to.scale), amount)
            .to_array(),
    }
}

/// Apply clip track samples directly into a contiguous pose slice indexed by
/// sorted `joint_names` (matching `RigJoints` canonical order). Caller must
/// initialize `dst` with each joint's authored rest pose before calling.
pub(crate) fn apply_clip_tracks_into_slice(
    joint_names: &[&str],
    dst: &mut [Transform],
    clip: &RigClip,
    tick: u32,
) -> Result<(), String> {
    debug_assert_eq!(joint_names.len(), dst.len());
    for track in &clip.tracks {
        let idx = joint_names
            .binary_search(&track.joint.as_str())
            .map_err(|_| "Rig track names a missing joint")?;
        crate::animation::sample_keyframes_into_transform(
            track.property,
            &track.keys,
            tick,
            &mut dst[idx],
        )?;
    }
    Ok(())
}

/// Validate `rig` and check whether pre-resolved `clip_bindings` still match `rig.clips`
/// against `joints`. When bindings match (steady state), duplicate track detection uses an
/// O(1) stack bitset instead of sorting track names, and sampling can index directly by `u16`.
pub(crate) fn validate_rig_with_dense(
    rig: &Rig,
    joints: &[DenseJoint],
    clip_bindings: &[DenseClipBinding],
) -> Result<bool, String> {
    if let Some(asset_id) = &rig.clips_asset
        && !engine_model::is_lowercase_sha256(asset_id)
    {
        return Err("Rig clips_asset must be a 64-character lowercase SHA256 content ID".into());
    }
    if rig.clips.is_empty() {
        if rig.clips_asset.is_none() {
            return Err("A rig requires 1..32 named clips".into());
        }
        if rig.autoplay.as_ref().is_some_and(|name| !valid_name(name)) {
            return Err("Autoplay must name a valid rig clip".into());
        }
        return Ok(false);
    }
    if rig.clips.len() > 32 {
        return Err("A rig requires 1..32 named clips".into());
    }
    if rig
        .autoplay
        .as_ref()
        .is_some_and(|name| !rig.clips.contains_key(name))
    {
        return Err("Autoplay must name an existing rig clip".into());
    }
    if clip_bindings.len() != rig.clips.len() || joints.len() > MAX_JOINTS {
        validate_rig_clips(&rig.clips)?;
        return Ok(false);
    }

    let mut total_keys = 0usize;
    for ((clip_name, clip), binding) in rig.clips.iter().zip(clip_bindings.iter()) {
        if clip_name.as_str() != binding.name.as_ref()
            || clip.tracks.len() != binding.tracks.len()
            || !valid_name(clip_name)
            || clip.tracks.len() > MAX_JOINTS * 3
            || clip.tracks.is_empty()
        {
            validate_rig_clips(&rig.clips)?;
            return Ok(false);
        }
        crate::animation::validate_markers(&clip.markers, clip.duration_ticks)?;
        // 128 joints * 3 transform properties = 384 bits = 6 u64s on stack.
        let mut seen = [0u64; 6];
        for (track, bound) in clip.tracks.iter().zip(binding.tracks.iter()) {
            let j_idx = bound.joint_idx as usize;
            let Some(joint) = joints.get(j_idx) else {
                validate_rig_clips(&rig.clips)?;
                return Ok(false);
            };
            if joint.name.as_ref() != track.joint.as_str() || bound.property != track.property {
                validate_rig_clips(&rig.clips)?;
                return Ok(false);
            }
            let prop_idx = match track.property {
                AnimationProperty::Translation => 0usize,
                AnimationProperty::Rotation => 1usize,
                AnimationProperty::Scale => 2usize,
                _ => {
                    return Err(
                        "Rig tracks require unique joint/property targets and transform properties"
                            .into(),
                    );
                }
            };
            let bit = j_idx * 3 + prop_idx;
            let word = bit >> 6;
            let mask = 1u64 << (bit & 63);
            if (seen[word] & mask) != 0 {
                return Err(
                    "Rig tracks require unique joint/property targets and transform properties"
                        .into(),
                );
            }
            seen[word] |= mask;
            total_keys += track.keys.len();
            if total_keys > MAX_RIG_KEYS {
                return Err("Rig exceeds 131072 authored keyframes; the scene's 8 MiB input limit also applies".into());
            }
            crate::animation::validate_track_keys(
                track.property,
                &track.keys,
                clip.duration_ticks,
            )?;
        }
    }
    Ok(true)
}

#[inline]
pub(crate) fn apply_clip_tracks_bound(
    bindings: &[BoundTrack],
    dst: &mut [Transform],
    clip: &RigClip,
    tick: u32,
) -> Result<(), String> {
    debug_assert_eq!(bindings.len(), clip.tracks.len());
    for (bound, track) in bindings.iter().zip(clip.tracks.iter()) {
        crate::animation::sample_keyframes_into_transform(
            bound.property,
            &track.keys,
            tick,
            &mut dst[bound.joint_idx as usize],
        )?;
    }
    Ok(())
}

pub(crate) fn apply_clip_tracks_into_slice_dense(
    joints: &[DenseJoint],
    dst: &mut [Transform],
    clip: &RigClip,
    tick: u32,
) -> Result<(), String> {
    debug_assert_eq!(joints.len(), dst.len());
    for track in &clip.tracks {
        let idx = joints
            .binary_search_by(|j| j.name.as_ref().cmp(track.joint.as_str()))
            .map_err(|_| "Rig track names a missing joint")?;
        crate::animation::sample_keyframes_into_transform(
            track.property,
            &track.keys,
            tick,
            &mut dst[idx],
        )?;
    }
    Ok(())
}

/// Shared clip sampler for legacy playback and blend graphs. Missing tracks use
/// the same authored rest pose; no controller writes or clock advances happen here.
#[cfg(test)]
pub(crate) fn sample_clip_poses_into(
    poses: &mut BTreeMap<String, Transform>,
    clip: &RigClip,
    tick: u32,
) -> Result<(), String> {
    for track in &clip.tracks {
        let pose = poses
            .get_mut(&track.joint)
            .ok_or("Rig track names a missing joint")?;
        let value = crate::animation::sample_keyframes(track.property, &track.keys, tick);
        match track.property {
            AnimationProperty::Translation => pose.translation = value.try_into().unwrap(),
            AnimationProperty::Rotation => pose.rotation = value.try_into().unwrap(),
            AnimationProperty::Scale => pose.scale = value.try_into().unwrap(),
            _ => return Err("Rig clips only animate transforms".into()),
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn sample_clip_poses_from_joints(
    joints: &RigJoints,
    clip: &RigClip,
    tick: u32,
) -> Result<BTreeMap<String, Transform>, String> {
    let mut poses: BTreeMap<String, Transform> = joints
        .iter()
        .map(|(name, (_, rest))| (name.clone(), rest.clone()))
        .collect();
    sample_clip_poses_into(&mut poses, clip, tick)?;
    Ok(poses)
}

pub(super) fn evaluate_rig_poses_dense(
    rig: &Rig,
    target: RigEvalTarget<'_>,
    dense: DenseRigView<'_>,
    out: &mut Vec<Transform>,
    validate: bool,
) -> Result<(), String> {
    let bindings_valid = if validate {
        validate_rig_with_dense(rig, dense.joints, dense.clip_bindings)?
    } else {
        dense.clip_bindings.len() == rig.clips.len()
    };
    if rig.clips.is_empty() {
        return Err("Rig clips_asset must be hydrated before runtime playback".into());
    }
    for rest in dense.rest_poses {
        validate_pose(rest)?;
    }
    out.clear();
    out.extend_from_slice(dense.rest_poses);
    if let Some(name) = target.clip_name {
        let clip = rig
            .clips
            .get(name)
            .ok_or("Rig state names an unknown clip")?;
        if target.position_ticks > clip.duration_ticks {
            return Err("Rig state exceeds clip duration".into());
        }
        if bindings_valid
            && let Some(c_idx) = target.clip_idx
            && let Some(binding) = dense.clip_bindings.get(c_idx)
            && binding.name.as_ref() == name
            && binding.tracks.len() == clip.tracks.len()
        {
            apply_clip_tracks_bound(&binding.tracks, out, clip, target.position_ticks)?;
        } else {
            apply_clip_tracks_into_slice_dense(dense.joints, out, clip, target.position_ticks)?;
        }
    }
    if let Some((blend_ref, elapsed_ticks, duration_ticks)) = target.blend {
        if dense.joints.len() != blend_ref.from_pose.len()
            || !dense
                .joints
                .iter()
                .map(|j| j.name.as_ref())
                .eq(blend_ref.from_pose.keys().map(String::as_str))
        {
            return Err("Crossfade source must contain every rig joint exactly".into());
        }
        let amount = elapsed_ticks as f32 / duration_ticks as f32;
        for (pose, from) in out.iter_mut().zip(blend_ref.from_pose.values()) {
            *pose = blend_pose(from, pose, amount);
        }
    }
    Ok(())
}
