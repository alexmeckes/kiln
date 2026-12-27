//! Dense cached joint/clip-binding tables, generation-tracked invalidation, and
//! packed SoA pose evaluation for rigs.
use super::shared_clips::CompiledSoaClips;
use super::validation::{valid_name, validate_pose};
use super::{Joint, MAX_JOINTS, Rig, RigBlend, RigClip, RigJoints};
use crate::{AnimationProperty, SoaTrack};
use engine_core::{EngineWorld, EntityHandle, Transform};
use glam::{Quat, Vec3};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// Cached joint capacity across all rigs in a world (`512 * 256 = 131,072` joints),
/// comfortably accommodating 1,000+ packed 60-joint `SkeletonPose` rigs without eviction.
pub(crate) const MAX_DENSE_RIG_JOINTS_CAP: usize = 512 * MAX_JOINTS;
const MAX_CACHED_TABLES: usize = 16;

pub(super) static DENSE_RIG_TABLE_POOL: DenseRigTablePool = DenseRigTablePool::new();
static EMPTY_RESULT_OK: Result<(), String> = Ok(());

/// Contiguous Structure-of-Arrays (SoA) pose buffer storing joint translations,
/// rotations, and scales in separate tightly packed vectors parallel to `DenseJoint`s.
#[derive(Clone, Debug, Default)]
pub(crate) struct SoaPoseBuffer {
    pub(crate) translations: Vec<Vec3>,
    pub(crate) rotations: Vec<Quat>,
    pub(crate) scales: Vec<Vec3>,
}

impl SoaPoseBuffer {
    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.translations.len()
    }

    #[inline]
    pub(crate) fn clear(&mut self) {
        self.translations.clear();
        self.rotations.clear();
        self.scales.clear();
    }

    #[inline]
    pub(crate) fn copy_from_soa_slices(
        &mut self,
        rest_t: &[Vec3],
        rest_r: &[Quat],
        rest_s: &[Vec3],
    ) {
        debug_assert_eq!(rest_t.len(), rest_r.len());
        debug_assert_eq!(rest_t.len(), rest_s.len());
        self.translations.clear();
        self.translations.extend_from_slice(rest_t);
        self.rotations.clear();
        self.rotations.extend_from_slice(rest_r);
        self.scales.clear();
        self.scales.extend_from_slice(rest_s);
    }

    #[inline]
    pub(crate) fn to_transform(&self, idx: usize) -> Transform {
        Transform {
            translation: self.translations[idx].to_array(),
            rotation: self.rotations[idx].to_array(),
            scale: self.scales[idx].to_array(),
        }
    }

    #[inline]
    pub(crate) fn write_to_transforms(&self, out: &mut Vec<Transform>) {
        out.clear();
        out.reserve(self.len());
        for i in 0..self.len() {
            out.push(self.to_transform(i));
        }
    }

    #[inline]
    pub(crate) fn push_transforms_by_handle(
        &self,
        joints: &[DenseJoint],
        out: &mut Vec<(EntityHandle, Transform)>,
    ) {
        debug_assert_eq!(joints.len(), self.len());
        out.reserve(joints.len());
        for (i, joint) in joints.iter().enumerate() {
            if joint.materialized {
                out.push((joint.handle, self.to_transform(i)));
            }
        }
    }

    /// Scatter evaluated SoA local TRS into a packed [`crate::SkeletonPose`] and run flat
    /// parent-index forward kinematics into `world_matrices` / `skin_matrices`.
    pub(crate) fn write_to_skeleton_pose(
        &self,
        joints: &[DenseJoint],
        pose: &mut crate::SkeletonPose,
        rig_world: glam::Mat4,
    ) -> Result<(), String> {
        pose.ensure_current_arrays();
        for (i, joint) in joints.iter().enumerate() {
            let skel_idx = usize::from(joint.skeleton_index);
            if skel_idx < pose.positions.len() {
                pose.positions[skel_idx] = self.translations[i].to_array();
                pose.rotations[skel_idx] = self.rotations[i].to_array();
                pose.scales[skel_idx] = self.scales[i].to_array();
            }
        }
        pose.recompute_fk(rig_world)
    }

    /// Push transforms ONLY for materialized socket `Joint` entities belonging to a packed
    /// [`crate::SkeletonPose`] rig (using composed rig-local TRS for direct-to-rig sockets).
    pub(crate) fn push_materialized_sockets(
        &self,
        joints: &[DenseJoint],
        pose: &crate::SkeletonPose,
        out: &mut Vec<(EntityHandle, Transform)>,
    ) {
        for (i, joint) in joints.iter().enumerate() {
            if !joint.materialized {
                continue;
            }
            let transform = if joint.socket_direct_to_rig {
                crate::simd_pose::compose_rig_local_trs(
                    usize::from(joint.skeleton_index),
                    &pose.parent_indices,
                    &pose.positions,
                    &pose.rotations,
                    &pose.scales,
                )
            } else {
                self.to_transform(i)
            };
            out.push((joint.handle, transform));
        }
    }

    /// Blend from an ordered iterator of source `Transform`s into `self` in-place
    /// (`self = blend_pose(from, self, amount)`), using 4-wide FMA-free IEEE-754 SIMD
    /// arithmetic bit-identical to `blend_pose`.
    pub(crate) fn blend_from_transforms<'a>(
        &mut self,
        from_iter: impl Iterator<Item = &'a Transform>,
        amount: f32,
    ) {
        if amount == 0.0 {
            for (i, from) in from_iter.enumerate() {
                self.translations[i] = Vec3::from_array(from.translation);
                self.rotations[i] = Quat::from_array(from.rotation);
                self.scales[i] = Vec3::from_array(from.scale);
            }
            return;
        }
        if amount == 1.0 {
            return;
        }
        let mut iter = from_iter;
        let mut i = 0usize;
        while i + 4 <= self.translations.len() {
            let Some(f0) = iter.next() else { break };
            let Some(f1) = iter.next() else {
                // Should not happen when lengths match, fall back cleanly.
                let t = [Vec3::from_array(f0.translation)];
                let r = [Quat::from_array(f0.rotation)];
                let s = [Vec3::from_array(f0.scale)];
                crate::simd_pose::blend_soa_from_4wide(
                    &mut self.translations[i..i + 1],
                    &mut self.rotations[i..i + 1],
                    &mut self.scales[i..i + 1],
                    &t,
                    &r,
                    &s,
                    amount,
                );
                return;
            };
            let Some(f2) = iter.next() else {
                let t = [
                    Vec3::from_array(f0.translation),
                    Vec3::from_array(f1.translation),
                ];
                let r = [Quat::from_array(f0.rotation), Quat::from_array(f1.rotation)];
                let s = [Vec3::from_array(f0.scale), Vec3::from_array(f1.scale)];
                crate::simd_pose::blend_soa_from_4wide(
                    &mut self.translations[i..i + 2],
                    &mut self.rotations[i..i + 2],
                    &mut self.scales[i..i + 2],
                    &t,
                    &r,
                    &s,
                    amount,
                );
                return;
            };
            let Some(f3) = iter.next() else {
                let t = [
                    Vec3::from_array(f0.translation),
                    Vec3::from_array(f1.translation),
                    Vec3::from_array(f2.translation),
                ];
                let r = [
                    Quat::from_array(f0.rotation),
                    Quat::from_array(f1.rotation),
                    Quat::from_array(f2.rotation),
                ];
                let s = [
                    Vec3::from_array(f0.scale),
                    Vec3::from_array(f1.scale),
                    Vec3::from_array(f2.scale),
                ];
                crate::simd_pose::blend_soa_from_4wide(
                    &mut self.translations[i..i + 3],
                    &mut self.rotations[i..i + 3],
                    &mut self.scales[i..i + 3],
                    &t,
                    &r,
                    &s,
                    amount,
                );
                return;
            };
            let ft = [
                Vec3::from_array(f0.translation),
                Vec3::from_array(f1.translation),
                Vec3::from_array(f2.translation),
                Vec3::from_array(f3.translation),
            ];
            let fr = [
                Quat::from_array(f0.rotation),
                Quat::from_array(f1.rotation),
                Quat::from_array(f2.rotation),
                Quat::from_array(f3.rotation),
            ];
            let fs = [
                Vec3::from_array(f0.scale),
                Vec3::from_array(f1.scale),
                Vec3::from_array(f2.scale),
                Vec3::from_array(f3.scale),
            ];
            crate::simd_pose::blend_soa_from_4wide(
                &mut self.translations[i..i + 4],
                &mut self.rotations[i..i + 4],
                &mut self.scales[i..i + 4],
                &ft,
                &fr,
                &fs,
                amount,
            );
            i += 4;
        }
        for from in iter {
            let ft = [Vec3::from_array(from.translation)];
            let fr = [Quat::from_array(from.rotation)];
            let fs = [Vec3::from_array(from.scale)];
            crate::simd_pose::blend_soa_from_4wide(
                &mut self.translations[i..i + 1],
                &mut self.rotations[i..i + 1],
                &mut self.scales[i..i + 1],
                &ft,
                &fr,
                &fs,
                amount,
            );
            i += 1;
        }
    }

    /// Blend from a source `SoaPoseBuffer` into `self` in-place (`self = blend_pose(from, self, amount)`)
    /// using 4-wide FMA-free IEEE-754 SIMD arithmetic.
    pub(crate) fn blend_from_soa(&mut self, from: &SoaPoseBuffer, amount: f32) {
        debug_assert_eq!(self.len(), from.len());
        crate::simd_pose::blend_soa_from_4wide(
            &mut self.translations,
            &mut self.rotations,
            &mut self.scales,
            &from.translations,
            &from.rotations,
            &from.scales,
            amount,
        );
    }

    /// Validate every joint pose in this buffer identically to `validate_pose`.
    #[inline]
    pub(crate) fn validate_all(&self) -> Result<(), String> {
        validate_soa_pose_slices(&self.translations, &self.rotations, &self.scales)
    }
}

/// Validate SoA pose slices with bit-identical predicates to `validate_pose`.
#[inline]
pub(crate) fn validate_soa_pose_slices(
    translations: &[Vec3],
    rotations: &[Quat],
    scales: &[Vec3],
) -> Result<(), String> {
    debug_assert_eq!(translations.len(), rotations.len());
    debug_assert_eq!(translations.len(), scales.len());
    for i in 0..translations.len() {
        let t = translations[i].to_array();
        let s = scales[i].to_array();
        let r = rotations[i].to_array();
        if t.iter().any(|v| !v.is_finite() || v.abs() > 100000.)
            || s.iter()
                .any(|v| !v.is_finite() || !(0.001..=1000.).contains(v))
            || r.iter().any(|v| !v.is_finite())
            || (r.iter().map(|v| v * v).sum::<f32>() - 1.).abs() > 0.0001
        {
            return Err(
                "Rig poses require bounded translation, positive scale and a normalized quaternion"
                    .into(),
            );
        }
    }
    Ok(())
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
    /// `true` when this joint is backed by a materialized `Joint` ECS entity.
    pub(crate) materialized: bool,
    /// Index inside the rig's packed [`crate::SkeletonPose`] arrays (`u16::MAX` when legacy-only).
    pub(crate) skeleton_index: u16,
    /// `true` when this materialized socket `Joint` entity is parented directly to the rig
    /// entity while its bone in [`crate::SkeletonPose`] has an ancestor (`parent_indices >= 0`).
    pub(crate) socket_direct_to_rig: bool,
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

/// Borrowed slice view of a single rig's dense joints, SoA rest poses, and clip bindings.
#[derive(Clone, Copy)]
pub(crate) struct DenseRigView<'a> {
    pub(crate) joints: &'a [DenseJoint],
    pub(crate) rest_translations: &'a [Vec3],
    pub(crate) rest_rotations: &'a [Quat],
    pub(crate) rest_scales: &'a [Vec3],
    pub(crate) rest_poses_valid: &'a Result<(), String>,
    pub(crate) clip_bindings: &'a [DenseClipBinding],
    pub(crate) compiled_clips: Option<&'a CompiledSoaClips>,
    pub(crate) clips_stamp: (u64, u64),
    pub(crate) all_clips_bound: bool,
    pub(crate) has_skeleton_pose: bool,
    pub(crate) materialized_count: usize,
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
    rest_poses_valid: Result<(), String>,
    clips_stamp: (u64, u64),
    all_clips_bound: bool,
    has_skeleton_pose: bool,
    materialized_count: usize,
    compiled_clips: Option<Arc<CompiledSoaClips>>,
    pub(crate) clip_bindings: Vec<DenseClipBinding>,
}

#[derive(Clone, Copy)]
struct JointVerifySlot {
    handle: EntityHandle,
    rig_idx: u32,
    joint_global_idx: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct DenseRigWorldStamp {
    world_instance_id: u64,
    world_swap_epoch: u64,
    topology_epoch: u64,
    persistent_epoch: u64,
    asset_ref_epoch: u64,
    valid: bool,
}

/// Cached dense joint & compiled SoA clip-binding table across all rigs in a world.
///
/// Keyed by `(world_instance_id, world_swap_epoch, topology_epoch, persistent_epoch, asset_ref_epoch)`:
/// - Steady-state ticks take an **O(1)** cache hit without scanning `Joint` entities or
///   re-comparing clip track names.
/// - In-place `Rig` mutations rebind only affected rigs in O(R).
/// - In-place `Joint` mutations verify and rebuild cleanly.
/// - Retains up to `65_536` cached joints (`256 * MAX_JOINTS`).
#[derive(Default)]
pub(crate) struct DenseRigTable {
    stamp: DenseRigWorldStamp,
    rebuild_count: u64,
    rigs: Vec<DenseRig>,
    joints: Vec<DenseJoint>,
    /// Contiguous SoA rest poses parallel to `joints` for `copy_from_slice` initialization.
    rest_translations: Vec<Vec3>,
    rest_rotations: Vec<Quat>,
    rest_scales: Vec<Vec3>,
    /// Parallel to `world.iter_handles::<Joint>()` for fallback in-place mutation checks.
    verify_order: Vec<Option<JointVerifySlot>>,
    /// Dense `EntityHandle::index() -> rig_idx` table for O(1) lookup by rig `EntityHandle`.
    handle_to_rig: Vec<Option<u32>>,
}

fn bind_rig_clips(
    rig: &Rig,
    rig_joints: &[DenseJoint],
) -> (Vec<DenseClipBinding>, Option<Arc<CompiledSoaClips>>, bool) {
    let mut clip_bindings = Vec::with_capacity(rig.clips.len());
    let mut all_clips_bound = !rig.clips.is_empty() && rig_joints.len() <= MAX_JOINTS;
    for (clip_name, clip) in &rig.clips {
        let mut tracks = Vec::with_capacity(clip.tracks.len());
        let mut all_resolved = true;
        for track in &clip.tracks {
            if let Ok(j_idx) =
                rig_joints.binary_search_by(|j| j.name.as_ref().cmp(track.joint.as_str()))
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
        } else {
            all_clips_bound = false;
        }
    }
    let compiled_clips = rig.clips.compiled_soa_cached();
    if compiled_clips.is_none() {
        all_clips_bound = false;
    }
    (clip_bindings, compiled_clips, all_clips_bound)
}

impl DenseRigTable {
    #[cfg(test)]
    pub(crate) fn rebuild_count(&self) -> u64 {
        self.rebuild_count
    }

    #[cfg(test)]
    pub(crate) fn cached_joint_count(&self) -> usize {
        self.joints.len()
    }

    fn current_stamp<W: crate::world_read::AnimWorldRead>(world: &W) -> DenseRigWorldStamp {
        DenseRigWorldStamp {
            world_instance_id: world.world_instance_id(),
            world_swap_epoch: world.world_swap_epoch(),
            topology_epoch: world.topology_epoch(),
            persistent_epoch: world.persistent_epoch(),
            asset_ref_epoch: world.asset_ref_epoch(),
            valid: true,
        }
    }

    fn refresh_changed_rig_bindings<W: crate::world_read::AnimWorldRead>(
        &mut self,
        world: &W,
    ) -> Result<(), String> {
        for rig_entry in &mut self.rigs {
            let Some(rh) = rig_entry.handle else {
                continue;
            };
            let Some(rig) = world.get_by_handle::<Rig>(rh)? else {
                rig_entry.clips_stamp = (0, 0);
                rig_entry.all_clips_bound = false;
                rig_entry.compiled_clips = None;
                rig_entry.clip_bindings.clear();
                continue;
            };
            let stamp = rig.clips.stamp();
            if stamp != rig_entry.clips_stamp {
                let rig_joints = &self.joints[rig_entry.joints_range.clone()];
                let (bindings, compiled, all_bound) = bind_rig_clips(rig, rig_joints);
                rig_entry.clip_bindings = bindings;
                rig_entry.compiled_clips = compiled;
                rig_entry.all_clips_bound = all_bound;
                rig_entry.clips_stamp = stamp;
            }
        }
        Ok(())
    }

    fn is_in_sync<W: crate::world_read::AnimWorldRead>(&self, world: &W) -> Result<bool, String> {
        let has_joints = world.has_component_type::<Joint>();
        let has_skeleton = world.has_component_type::<crate::SkeletonPose>();
        if !has_joints && !has_skeleton {
            return Ok(self.verify_order.is_empty() && self.rigs.is_empty());
        }
        // First verify every cached rig's EntityHandle still points to the same rig UUID
        // and that packed SkeletonPose structural metadata (joint names/rest) still matches.
        let mut packed_rig_count = 0usize;
        for rig in &self.rigs {
            let expected = world.entity_handle(rig.id.as_ref())?;
            if expected != rig.handle {
                return Ok(false);
            }
            if rig.has_skeleton_pose {
                packed_rig_count += 1;
                if !has_skeleton {
                    return Ok(false);
                }
                let Some(rh) = rig.handle else {
                    return Ok(false);
                };
                let Some(pose) = world.get_by_handle::<crate::SkeletonPose>(rh)? else {
                    return Ok(false);
                };
                let rig_joints = &self.joints[rig.joints_range.clone()];
                if pose.joint_names.len() != rig_joints.len() {
                    return Ok(false);
                }
                for dj in rig_joints {
                    let sidx = usize::from(dj.skeleton_index);
                    if sidx >= pose.joint_names.len()
                        || pose.joint_names[sidx].as_str() != dj.name.as_ref()
                        || pose.rest_positions[sidx] != dj.rest.translation
                        || pose.rest_rotations[sidx] != dj.rest.rotation
                        || pose.rest_scales[sidx] != dj.rest.scale
                    {
                        return Ok(false);
                    }
                }
            } else if has_skeleton
                && let Some(rh) = rig.handle
                && world.get_by_handle::<crate::SkeletonPose>(rh)?.is_some()
            {
                return Ok(false);
            }
        }
        if has_skeleton {
            let mut live_packed = 0usize;
            world.for_each_handle::<crate::SkeletonPose>(|_, _| {
                live_packed += 1;
            })?;
            if live_packed != packed_rig_count {
                return Ok(false);
            }
        }
        if !has_joints {
            return Ok(self.verify_order.is_empty());
        }
        let mut count = 0usize;
        let mut mismatch = false;
        let mut err: Option<String> = None;
        world.for_each_handle::<Joint>(|handle, joint| {
            if mismatch || err.is_some() {
                return;
            }
            let Some(Some(slot)) = self.verify_order.get(count).copied() else {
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
            if !dj.materialized
                || dj.rest != joint.rest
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
        let current = Self::current_stamp(world);
        let same_world =
            self.stamp.valid && self.stamp.world_instance_id == current.world_instance_id;
        if same_world
            && self.stamp.world_swap_epoch == current.world_swap_epoch
            && self.stamp.topology_epoch == current.topology_epoch
        {
            if self.stamp.persistent_epoch == current.persistent_epoch {
                if self.stamp.asset_ref_epoch == current.asset_ref_epoch {
                    // O(1) steady-state cache hit: zero entity, joint, or rig scans.
                    return Ok(());
                }
                // Only asset_ref_epoch changed (e.g., particles ran or a Rig mutated in-place):
                // check O(R) rig clip stamps and rebind only mutated rigs without touching joints.
                self.refresh_changed_rig_bindings(world)?;
                self.stamp.asset_ref_epoch = current.asset_ref_epoch;
                return Ok(());
            }
            // persistent_epoch changed while topology stayed identical: verify whether any Joint
            // actually mutated before rebuilding.
            if self.is_in_sync(world)? {
                if self.stamp.asset_ref_epoch != current.asset_ref_epoch {
                    self.refresh_changed_rig_bindings(world)?;
                }
                self.stamp = current;
                return Ok(());
            }
        }
        if !same_world {
            self.rebuild_count = 0;
        }
        self.rebuild_from_world(world)?;
        self.stamp = current;
        self.rebuild_count = self.rebuild_count.wrapping_add(1);
        Ok(())
    }

    fn rebuild_from_world<W: crate::world_read::AnimWorldRead>(
        &mut self,
        world: &W,
    ) -> Result<(), String> {
        self.rigs.clear();
        self.joints.clear();
        self.rest_translations.clear();
        self.rest_rotations.clear();
        self.rest_scales.clear();
        self.verify_order.clear();
        self.handle_to_rig.clear();

        let has_joints = world.has_component_type::<Joint>();
        let has_skeleton = world.has_component_type::<crate::SkeletonPose>();
        if !has_joints && !has_skeleton {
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
        if has_joints {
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
        }

        raw.sort_unstable_by(|a, b| a.rig_id.cmp(&b.rig_id).then_with(|| a.name.cmp(&b.name)));
        if !raw.is_empty() {
            self.verify_order.resize(raw.len(), None);
        }

        // Track which rig UUIDs are backed by a packed `SkeletonPose` component.
        let mut packed_rig_ids: std::collections::BTreeSet<String> =
            std::collections::BTreeSet::new();
        if has_skeleton {
            let mut skel_handles: Vec<(EntityHandle, String)> = Vec::new();
            let mut skel_err: Option<String> = None;
            world.for_each_handle::<crate::SkeletonPose>(|handle, _| {
                if skel_err.is_some() {
                    return;
                }
                match world.entity_id(handle) {
                    Ok(Some(id)) => skel_handles.push((handle, id.to_owned())),
                    Ok(None) => {}
                    Err(e) => skel_err = Some(e),
                }
            })?;
            if let Some(e) = skel_err {
                return Err(e);
            }

            for (rig_handle, rig_id) in skel_handles {
                let Some(pose) = world.get_by_handle::<crate::SkeletonPose>(rig_handle)? else {
                    continue;
                };
                packed_rig_ids.insert(rig_id.clone());
                let rig_idx = self.rigs.len() as u32;
                let joints_start = self.joints.len();
                let mut rest_poses_valid = crate::skeleton_pose::validate_skeleton_pose(pose);

                // Find any materialized socket `Joint` entities belonging to this rig in `raw`.
                let mat_start = raw.partition_point(|r| r.rig_id.as_str() < rig_id.as_str());
                let mut mat_end = mat_start;
                while mat_end < raw.len() && raw[mat_end].rig_id == rig_id {
                    mat_end += 1;
                }
                let mat_slice = &raw[mat_start..mat_end];

                // Sort packed joint indices canonically by name for O(log J) binary search and
                // crossfade `BTreeMap` order parity, preserving `skeleton_index` back into `pose`.
                let n = pose.joint_names.len();
                let mut sorted_indices: Vec<usize> = (0..n).collect();
                sorted_indices
                    .sort_unstable_by(|&a, &b| pose.joint_names[a].cmp(&pose.joint_names[b]));

                self.joints.reserve(n);
                self.rest_translations.reserve(n);
                self.rest_rotations.reserve(n);
                self.rest_scales.reserve(n);

                let mut materialized_count = 0usize;
                for skel_idx in sorted_indices {
                    let name = pose.joint_names[skel_idx].as_str();
                    let rest = pose.rest_transform(skel_idx);
                    if rest_poses_valid.is_ok()
                        && let Err(e) = validate_pose(&rest)
                    {
                        rest_poses_valid = Err(e);
                    }
                    let global_idx = self.joints.len() as u32;
                    let matched_socket = mat_slice
                        .binary_search_by(|r| r.name.as_str().cmp(name))
                        .ok()
                        .map(|pos| &mat_slice[pos]);

                    let (handle, materialized, socket_direct_to_rig, parent_handle, entity_id) =
                        if let Some(socket) = matched_socket {
                            materialized_count += 1;
                            self.verify_order[socket.iter_pos] = Some(JointVerifySlot {
                                handle: socket.handle,
                                rig_idx,
                                joint_global_idx: global_idx,
                            });
                            let direct_to_rig = socket.parent_handle == Some(rig_handle)
                                && pose.parent_indices.get(skel_idx).copied().unwrap_or(-1) >= 0;
                            (
                                socket.handle,
                                true,
                                direct_to_rig,
                                socket.parent_handle,
                                Box::from(socket.entity_id.as_str()),
                            )
                        } else {
                            (rig_handle, false, false, None, Box::from(""))
                        };

                    self.rest_translations
                        .push(Vec3::from_array(rest.translation));
                    self.rest_rotations.push(Quat::from_array(rest.rotation));
                    self.rest_scales.push(Vec3::from_array(rest.scale));
                    self.joints.push(DenseJoint {
                        handle,
                        materialized,
                        skeleton_index: skel_idx as u16,
                        socket_direct_to_rig,
                        parent_handle,
                        rest,
                        name: Box::from(name),
                        entity_id,
                    });
                }
                let joints_end = self.joints.len();

                let mut clip_bindings = Vec::new();
                let mut compiled_clips = None;
                let mut clips_stamp = (0, 0);
                let mut all_clips_bound = false;
                if let Some(rig) = world.get_by_handle::<Rig>(rig_handle)? {
                    let rig_joints = &self.joints[joints_start..joints_end];
                    let (bindings, compiled, all_bound) = bind_rig_clips(rig, rig_joints);
                    clip_bindings = bindings;
                    compiled_clips = compiled;
                    all_clips_bound = all_bound;
                    clips_stamp = rig.clips.stamp();
                }

                let idx = rig_handle.index();
                if self.handle_to_rig.len() <= idx {
                    self.handle_to_rig.resize(idx + 1, None);
                }
                self.handle_to_rig[idx] = Some(rig_idx);

                self.rigs.push(DenseRig {
                    handle: Some(rig_handle),
                    id: Box::from(rig_id.as_str()),
                    joints_range: joints_start..joints_end,
                    rest_poses_valid,
                    clips_stamp,
                    all_clips_bound,
                    has_skeleton_pose: true,
                    materialized_count,
                    compiled_clips,
                    clip_bindings,
                });
            }
        }

        // Legacy `Joint`-entity rigs (without `SkeletonPose`): 100% identical to original layout.
        if !raw.is_empty() {
            self.joints.reserve(raw.len());
            self.rest_translations.reserve(raw.len());
            self.rest_rotations.reserve(raw.len());
            self.rest_scales.reserve(raw.len());

            let mut start = 0usize;
            while start < raw.len() {
                let rig_id = raw[start].rig_id.as_str();
                let mut end = start + 1;
                while end < raw.len() && raw[end].rig_id == rig_id {
                    end += 1;
                }
                if packed_rig_ids.contains(rig_id) {
                    start = end;
                    continue;
                }
                let rig_idx = self.rigs.len() as u32;
                let rig_handle = world.entity_handle(rig_id)?;
                let joints_start = self.joints.len();
                let mut rest_poses_valid = Ok(());

                for item in &raw[start..end] {
                    let global_idx = self.joints.len() as u32;
                    if rest_poses_valid.is_ok()
                        && let Err(e) = validate_pose(&item.rest)
                    {
                        rest_poses_valid = Err(e);
                    }
                    self.rest_translations
                        .push(Vec3::from_array(item.rest.translation));
                    self.rest_rotations
                        .push(Quat::from_array(item.rest.rotation));
                    self.rest_scales.push(Vec3::from_array(item.rest.scale));
                    self.joints.push(DenseJoint {
                        handle: item.handle,
                        materialized: true,
                        skeleton_index: u16::MAX,
                        socket_direct_to_rig: false,
                        parent_handle: item.parent_handle,
                        rest: item.rest.clone(),
                        name: Box::from(item.name.as_str()),
                        entity_id: Box::from(item.entity_id.as_str()),
                    });
                    self.verify_order[item.iter_pos] = Some(JointVerifySlot {
                        handle: item.handle,
                        rig_idx,
                        joint_global_idx: global_idx,
                    });
                }
                let joints_end = self.joints.len();

                let mut clip_bindings = Vec::new();
                let mut compiled_clips = None;
                let mut clips_stamp = (0, 0);
                let mut all_clips_bound = false;
                if let Some(rh) = rig_handle
                    && let Some(rig) = world.get_by_handle::<Rig>(rh)?
                {
                    let rig_joints = &self.joints[joints_start..joints_end];
                    let (bindings, compiled, all_bound) = bind_rig_clips(rig, rig_joints);
                    clip_bindings = bindings;
                    compiled_clips = compiled;
                    all_clips_bound = all_bound;
                    clips_stamp = rig.clips.stamp();
                }

                if let Some(rh) = rig_handle {
                    let idx = rh.index();
                    if self.handle_to_rig.len() <= idx {
                        self.handle_to_rig.resize(idx + 1, None);
                    }
                    self.handle_to_rig[idx] = Some(rig_idx);
                }

                let materialized_count = joints_end - joints_start;
                self.rigs.push(DenseRig {
                    handle: rig_handle,
                    id: Box::from(rig_id),
                    joints_range: joints_start..joints_end,
                    rest_poses_valid,
                    clips_stamp,
                    all_clips_bound,
                    has_skeleton_pose: false,
                    materialized_count,
                    compiled_clips,
                    clip_bindings,
                });
                start = end;
            }
        }
        Ok(())
    }

    #[inline]
    pub(crate) fn rig_view_for_handle(&self, handle: EntityHandle) -> DenseRigView<'_> {
        if let Some(&Some(rig_idx)) = self.handle_to_rig.get(handle.index()) {
            let rig = &self.rigs[rig_idx as usize];
            let range = rig.joints_range.clone();
            DenseRigView {
                joints: &self.joints[range.clone()],
                rest_translations: &self.rest_translations[range.clone()],
                rest_rotations: &self.rest_rotations[range.clone()],
                rest_scales: &self.rest_scales[range],
                rest_poses_valid: &rig.rest_poses_valid,
                clip_bindings: &rig.clip_bindings,
                compiled_clips: rig.compiled_clips.as_deref(),
                clips_stamp: rig.clips_stamp,
                all_clips_bound: rig.all_clips_bound,
                has_skeleton_pose: rig.has_skeleton_pose,
                materialized_count: rig.materialized_count,
            }
        } else {
            DenseRigView {
                joints: &[],
                rest_translations: &[],
                rest_rotations: &[],
                rest_scales: &[],
                rest_poses_valid: &EMPTY_RESULT_OK,
                clip_bindings: &[],
                compiled_clips: None,
                clips_stamp: (0, 0),
                all_clips_bound: false,
                has_skeleton_pose: false,
                materialized_count: 0,
            }
        }
    }

    fn cap(&mut self) {
        if self.joints.len() > MAX_DENSE_RIG_JOINTS_CAP {
            self.stamp = DenseRigWorldStamp::default();
            self.rigs.clear();
            self.joints.clear();
            self.joints.shrink_to_fit();
            self.rest_translations.clear();
            self.rest_translations.shrink_to_fit();
            self.rest_rotations.clear();
            self.rest_rotations.shrink_to_fit();
            self.rest_scales.clear();
            self.rest_scales.shrink_to_fit();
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
    DENSE_RIG_TABLE_POOL.take(world)
}

pub(crate) fn return_dense_rig_table(table: DenseRigTable) {
    DENSE_RIG_TABLE_POOL.put(table);
}

/// Keep the most recently used worlds at the back. The lock covers only
/// checkout/return, never world reads, evaluation or rebuilding a table.
pub(super) struct DenseRigTablePool(Mutex<Vec<DenseRigTable>>);

impl DenseRigTablePool {
    pub(super) const fn new() -> Self {
        Self(Mutex::new(Vec::new()))
    }

    fn checkout(&self, world_id: u64) -> DenseRigTable {
        let mut pool = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = pool
            .iter()
            .position(|t| t.stamp.valid && t.stamp.world_instance_id == world_id)
        {
            // swap_remove would make the newest table the next eviction
            // candidate whenever the oldest world is checked out.
            pool.remove(pos)
        } else if pool.len() >= MAX_CACHED_TABLES {
            pool.remove(0)
        } else {
            DenseRigTable::default()
        }
    }

    pub(super) fn take<W: crate::world_read::AnimWorldRead>(
        &self,
        world: &W,
    ) -> Result<DenseRigTable, String> {
        let mut table = self.checkout(world.world_instance_id());
        table.sync_from_world(world)?;
        Ok(table)
    }

    pub(super) fn put(&self, mut table: DenseRigTable) {
        table.cap();
        let mut pool = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if table.stamp.valid
            && let Some(pos) = pool.iter().position(|t| {
                t.stamp.valid && t.stamp.world_instance_id == table.stamp.world_instance_id
            })
        {
            pool.remove(pos);
        }
        if pool.len() >= MAX_CACHED_TABLES {
            pool.remove(0);
        }
        pool.push(table);
    }

    #[cfg(test)]
    pub(super) fn stats(&self, world_id: u64) -> Option<(u64, usize)> {
        let pool = self.0.lock().unwrap_or_else(|e| e.into_inner());
        pool.iter()
            .find(|t| t.stamp.valid && t.stamp.world_instance_id == world_id)
            .map(|t| (t.rebuild_count(), t.cached_joint_count()))
    }
}

#[test]
fn dense_pool_keeps_recent_worlds_across_hits_and_concurrent_returns() {
    let pool = DenseRigTablePool::new();
    let newest = MAX_CACHED_TABLES as u64;
    let store = |id| {
        let mut table = DenseRigTable::default();
        table.stamp.world_instance_id = id;
        table.stamp.valid = true;
        pool.put(table);
    };
    for id in 1..=newest {
        store(id);
    }
    pool.put(pool.checkout(1));
    // Taking the oldest world must not displace the table last used.
    assert_eq!(pool.checkout(newest + 1).stamp.world_instance_id, 2);
    store(newest + 1);
    assert!(pool.stats(newest).is_some());
    assert!(pool.stats(1).is_some());
    // Another thread can return a second table for a world already in the pool.
    store(3);
    store(newest + 2);
    assert!(pool.stats(3).is_some());
    assert!(pool.stats(4).is_none());
    assert_eq!(pool.0.lock().unwrap().len(), MAX_CACHED_TABLES);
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

/// Apply clip track samples directly into flat SoA slices indexed by sorted `joint_names`.
pub(crate) fn apply_clip_tracks_into_soa_names(
    joint_names: &[&str],
    translations: &mut [Vec3],
    rotations: &mut [Quat],
    scales: &mut [Vec3],
    clip: &RigClip,
    soa_tracks: Option<&[SoaTrack]>,
    tick: u32,
) -> Result<(), String> {
    if let Some(soa_tracks) = soa_tracks
        && soa_tracks.len() == clip.tracks.len()
    {
        for (track, soa) in clip.tracks.iter().zip(soa_tracks.iter()) {
            let idx = joint_names
                .binary_search(&track.joint.as_str())
                .map_err(|_| "Rig track names a missing joint")?;
            soa.sample_into_soa(tick, idx, translations, rotations, scales)?;
        }
        return Ok(());
    }
    for track in &clip.tracks {
        let idx = joint_names
            .binary_search(&track.joint.as_str())
            .map_err(|_| "Rig track names a missing joint")?;
        let mut pose = Transform {
            translation: translations[idx].to_array(),
            rotation: rotations[idx].to_array(),
            scale: scales[idx].to_array(),
        };
        crate::animation::sample_keyframes_into_transform(
            track.property,
            &track.keys,
            tick,
            &mut pose,
        )?;
        translations[idx] = Vec3::from_array(pose.translation);
        rotations[idx] = Quat::from_array(pose.rotation);
        scales[idx] = Vec3::from_array(pose.scale);
    }
    Ok(())
}

/// Validate `rig` and check whether pre-resolved `clip_bindings` still match `rig.clips`
/// against `dense`.
///
/// Steady-state ticks hit an **O(1)** fast path via `SharedRigClips::stamp()` and
/// `SharedRigClips::validate_cached()`, performing zero track loops or string comparisons.
pub(crate) fn validate_rig_with_dense(rig: &Rig, dense: DenseRigView<'_>) -> Result<bool, String> {
    if let Some(asset_id) = &rig.clips_asset
        && !engine_model::is_lowercase_sha256(asset_id)
    {
        return Err("Rig clips_asset must be a 64-character lowercase SHA256 content ID".into());
    }
    if rig.clips.is_empty() {
        if rig.clips_asset.is_none() {
            return Err(format!(
                "A rig requires 1..={} named clips",
                super::MAX_RIG_CLIPS
            ));
        }
        if rig.autoplay.as_ref().is_some_and(|name| !valid_name(name)) {
            return Err("Autoplay must name a valid rig clip".into());
        }
        return Ok(false);
    }
    rig.clips.validate_cached()?;
    if rig
        .autoplay
        .as_ref()
        .is_some_and(|name| !rig.clips.contains_key(name))
    {
        return Err("Autoplay must name an existing rig clip".into());
    }
    if dense.all_clips_bound
        && dense.clips_stamp == rig.clips.stamp()
        && dense.joints.len() <= MAX_JOINTS
    {
        return Ok(true);
    }
    if dense.clip_bindings.len() != rig.clips.len() || dense.joints.len() > MAX_JOINTS {
        return Ok(false);
    }
    for ((clip_name, clip), binding) in rig.clips.iter().zip(dense.clip_bindings.iter()) {
        if clip_name.as_str() != binding.name.as_ref() || clip.tracks.len() != binding.tracks.len()
        {
            return Ok(false);
        }
        for (track, bound) in clip.tracks.iter().zip(binding.tracks.iter()) {
            let Some(joint) = dense.joints.get(bound.joint_idx as usize) else {
                return Ok(false);
            };
            if joint.name.as_ref() != track.joint.as_str() || bound.property != track.property {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

#[inline]
pub(crate) fn apply_clip_tracks_bound_soa(
    bindings: &[BoundTrack],
    soa_tracks: &[SoaTrack],
    translations: &mut [Vec3],
    rotations: &mut [Quat],
    scales: &mut [Vec3],
    tick: u32,
) -> Result<(), String> {
    debug_assert_eq!(bindings.len(), soa_tracks.len());
    // Group bound tracks into 4-wide FMA-free SIMD batches per property (even when
    // authored tracks interleave T/R/S per joint), flushing tails with scalar fallback.
    let mut t_idx = [0usize; 4];
    let mut t_len = 0usize;
    let mut r_idx = [0usize; 4];
    let mut r_len = 0usize;
    let mut s_idx = [0usize; 4];
    let mut s_len = 0usize;

    for (i, bound) in bindings.iter().enumerate() {
        match bound.property {
            AnimationProperty::Translation => {
                t_idx[t_len] = i;
                t_len += 1;
                if t_len == 4 {
                    crate::simd_pose::sample_4_tracks_same_property(
                        [
                            &soa_tracks[t_idx[0]],
                            &soa_tracks[t_idx[1]],
                            &soa_tracks[t_idx[2]],
                            &soa_tracks[t_idx[3]],
                        ],
                        [
                            bindings[t_idx[0]].joint_idx as usize,
                            bindings[t_idx[1]].joint_idx as usize,
                            bindings[t_idx[2]].joint_idx as usize,
                            bindings[t_idx[3]].joint_idx as usize,
                        ],
                        tick,
                        translations,
                        rotations,
                        scales,
                    )?;
                    t_len = 0;
                }
            }
            AnimationProperty::Rotation => {
                r_idx[r_len] = i;
                r_len += 1;
                if r_len == 4 {
                    crate::simd_pose::sample_4_tracks_same_property(
                        [
                            &soa_tracks[r_idx[0]],
                            &soa_tracks[r_idx[1]],
                            &soa_tracks[r_idx[2]],
                            &soa_tracks[r_idx[3]],
                        ],
                        [
                            bindings[r_idx[0]].joint_idx as usize,
                            bindings[r_idx[1]].joint_idx as usize,
                            bindings[r_idx[2]].joint_idx as usize,
                            bindings[r_idx[3]].joint_idx as usize,
                        ],
                        tick,
                        translations,
                        rotations,
                        scales,
                    )?;
                    r_len = 0;
                }
            }
            AnimationProperty::Scale => {
                s_idx[s_len] = i;
                s_len += 1;
                if s_len == 4 {
                    crate::simd_pose::sample_4_tracks_same_property(
                        [
                            &soa_tracks[s_idx[0]],
                            &soa_tracks[s_idx[1]],
                            &soa_tracks[s_idx[2]],
                            &soa_tracks[s_idx[3]],
                        ],
                        [
                            bindings[s_idx[0]].joint_idx as usize,
                            bindings[s_idx[1]].joint_idx as usize,
                            bindings[s_idx[2]].joint_idx as usize,
                            bindings[s_idx[3]].joint_idx as usize,
                        ],
                        tick,
                        translations,
                        rotations,
                        scales,
                    )?;
                    s_len = 0;
                }
            }
            _ => {
                soa_tracks[i].sample_into_soa(
                    tick,
                    bound.joint_idx as usize,
                    translations,
                    rotations,
                    scales,
                )?;
            }
        }
    }

    for &i in &t_idx[..t_len] {
        soa_tracks[i].sample_into_soa(
            tick,
            bindings[i].joint_idx as usize,
            translations,
            rotations,
            scales,
        )?;
    }
    for &i in &r_idx[..r_len] {
        soa_tracks[i].sample_into_soa(
            tick,
            bindings[i].joint_idx as usize,
            translations,
            rotations,
            scales,
        )?;
    }
    for &i in &s_idx[..s_len] {
        soa_tracks[i].sample_into_soa(
            tick,
            bindings[i].joint_idx as usize,
            translations,
            rotations,
            scales,
        )?;
    }
    Ok(())
}

pub(crate) fn apply_clip_tracks_into_soa_dense(
    joints: &[DenseJoint],
    translations: &mut [Vec3],
    rotations: &mut [Quat],
    scales: &mut [Vec3],
    clip: &RigClip,
    tick: u32,
) -> Result<(), String> {
    debug_assert_eq!(joints.len(), translations.len());
    for track in &clip.tracks {
        let idx = joints
            .binary_search_by(|j| j.name.as_ref().cmp(track.joint.as_str()))
            .map_err(|_| "Rig track names a missing joint")?;
        let mut pose = Transform {
            translation: translations[idx].to_array(),
            rotation: rotations[idx].to_array(),
            scale: scales[idx].to_array(),
        };
        crate::animation::sample_keyframes_into_transform(
            track.property,
            &track.keys,
            tick,
            &mut pose,
        )?;
        translations[idx] = Vec3::from_array(pose.translation);
        rotations[idx] = Quat::from_array(pose.rotation);
        scales[idx] = Vec3::from_array(pose.scale);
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

/// Evaluate a rig's pose directly into a flat [`SoaPoseBuffer`] using compiled [`SoaTrack`]s.
pub(super) fn evaluate_rig_poses_soa(
    rig: &Rig,
    target: RigEvalTarget<'_>,
    dense: DenseRigView<'_>,
    out: &mut SoaPoseBuffer,
    validate: bool,
) -> Result<(), String> {
    let bindings_valid = if validate {
        validate_rig_with_dense(rig, dense)?
    } else {
        dense.all_clips_bound && dense.clips_stamp == rig.clips.stamp()
    };
    if rig.clips.is_empty() {
        return Err("Rig clips_asset must be hydrated before runtime playback".into());
    }
    dense.rest_poses_valid.clone()?;
    out.copy_from_soa_slices(
        dense.rest_translations,
        dense.rest_rotations,
        dense.rest_scales,
    );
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
            if let Some(compiled) = dense.compiled_clips
                && let Some(soa_clip) = compiled.clips.get(c_idx)
                && soa_clip.tracks.len() == binding.tracks.len()
            {
                apply_clip_tracks_bound_soa(
                    &binding.tracks,
                    &soa_clip.tracks,
                    &mut out.translations,
                    &mut out.rotations,
                    &mut out.scales,
                    target.position_ticks,
                )?;
            } else {
                apply_clip_tracks_into_soa_dense(
                    dense.joints,
                    &mut out.translations,
                    &mut out.rotations,
                    &mut out.scales,
                    clip,
                    target.position_ticks,
                )?;
            }
        } else {
            apply_clip_tracks_into_soa_dense(
                dense.joints,
                &mut out.translations,
                &mut out.rotations,
                &mut out.scales,
                clip,
                target.position_ticks,
            )?;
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
        out.blend_from_transforms(blend_ref.from_pose.values(), amount);
    }
    Ok(())
}

pub(super) fn evaluate_rig_poses_dense(
    rig: &Rig,
    target: RigEvalTarget<'_>,
    dense: DenseRigView<'_>,
    out: &mut Vec<Transform>,
    validate: bool,
) -> Result<(), String> {
    let mut soa = SoaPoseBuffer::default();
    evaluate_rig_poses_soa(rig, target, dense, &mut soa, validate)?;
    soa.write_to_transforms(out);
    Ok(())
}
