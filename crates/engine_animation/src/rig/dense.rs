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

/// Cached joint capacity across all rigs in a world (`256 * 256 = 65,536` joints).
pub(crate) const MAX_DENSE_RIG_JOINTS_CAP: usize = 256 * MAX_JOINTS;
const MAX_CACHED_TABLES: usize = 16;

static DENSE_RIG_TABLE_POOL: Mutex<Vec<DenseRigTable>> = Mutex::new(Vec::new());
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
            out.push((joint.handle, self.to_transform(i)));
        }
    }

    /// Blend from an ordered iterator of source `Transform`s into `self` in-place
    /// (`self = blend_pose(from, self, amount)`), bit-identical to `blend_pose`.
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
        for (i, from) in from_iter.enumerate() {
            let ft = Vec3::from_array(from.translation);
            let fr = Quat::from_array(from.rotation);
            let fs = Vec3::from_array(from.scale);
            self.translations[i] = ft.lerp(self.translations[i], amount);
            let mut to_r = self.rotations[i];
            if fr.dot(to_r) < 0.0 {
                to_r = -to_r;
            }
            self.rotations[i] = (fr + (to_r - fr) * amount).normalize();
            self.scales[i] = fs.lerp(self.scales[i], amount);
        }
    }

    /// Blend from a source `SoaPoseBuffer` into `self` in-place (`self = blend_pose(from, self, amount)`).
    pub(crate) fn blend_from_soa(&mut self, from: &SoaPoseBuffer, amount: f32) {
        debug_assert_eq!(self.len(), from.len());
        if amount == 0.0 {
            self.translations.copy_from_slice(&from.translations);
            self.rotations.copy_from_slice(&from.rotations);
            self.scales.copy_from_slice(&from.scales);
            return;
        }
        if amount == 1.0 {
            return;
        }
        for (dst, &src) in self.translations.iter_mut().zip(from.translations.iter()) {
            *dst = src.lerp(*dst, amount);
        }
        for (dst, &src) in self.rotations.iter_mut().zip(from.rotations.iter()) {
            let mut to = *dst;
            if src.dot(to) < 0.0 {
                to = -to;
            }
            *dst = (src + (to - src) * amount).normalize();
        }
        for (dst, &src) in self.scales.iter_mut().zip(from.scales.iter()) {
            *dst = src.lerp(*dst, amount);
        }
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
    verify_order: Vec<JointVerifySlot>,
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
        self.rest_translations.reserve(raw.len());
        self.rest_rotations.reserve(raw.len());
        self.rest_scales.reserve(raw.len());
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
                    parent_handle: item.parent_handle,
                    rest: item.rest.clone(),
                    name: Box::from(item.name.as_str()),
                    entity_id: Box::from(item.entity_id.as_str()),
                });
                self.verify_order[item.iter_pos] = JointVerifySlot {
                    handle: item.handle,
                    rig_idx,
                    joint_global_idx: global_idx,
                };
            }
            let joints_end = self.joints.len();

            // Pre-resolve clip track bindings and compiled SoA clips for this rig.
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

            self.rigs.push(DenseRig {
                handle: rig_handle,
                id: Box::from(rig_id),
                joints_range: joints_start..joints_end,
                rest_poses_valid,
                clips_stamp,
                all_clips_bound,
                compiled_clips,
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
    let world_id = world.world_instance_id();
    let mut table = {
        let mut pool = DENSE_RIG_TABLE_POOL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = pool
            .iter()
            .position(|t| t.stamp.valid && t.stamp.world_instance_id == world_id)
        {
            pool.swap_remove(pos)
        } else if pool.len() >= MAX_CACHED_TABLES {
            pool.remove(0)
        } else {
            DenseRigTable::default()
        }
    };
    table.sync_from_world(world)?;
    Ok(table)
}

pub(crate) fn return_dense_rig_table(mut table: DenseRigTable) {
    table.cap();
    if let Ok(mut pool) = DENSE_RIG_TABLE_POOL.lock() {
        if table.stamp.valid {
            // Avoid duplicate slots for the same world instance.
            if let Some(pos) = pool.iter().position(|t| {
                t.stamp.valid && t.stamp.world_instance_id == table.stamp.world_instance_id
            }) {
                pool[pos] = table;
                return;
            }
        }
        if pool.len() >= MAX_CACHED_TABLES {
            pool.remove(0);
        }
        pool.push(table);
    }
}

#[cfg(test)]
pub(crate) fn cached_dense_rig_table_stats(world_instance_id: u64) -> Option<(u64, usize)> {
    let pool = DENSE_RIG_TABLE_POOL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    pool.iter()
        .find(|t| t.stamp.valid && t.stamp.world_instance_id == world_instance_id)
        .map(|t| (t.rebuild_count(), t.cached_joint_count()))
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
    for (bound, soa) in bindings.iter().zip(soa_tracks.iter()) {
        soa.sample_into_soa(
            tick,
            bound.joint_idx as usize,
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
