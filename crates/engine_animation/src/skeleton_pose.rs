//! Packed per-rig skeletal pose component (`engine.skeleton_pose@1`) with flat
//! parent-index forward kinematics, optional materialized socket writeback, and
//! automatic GPU VAT promotion at distant animation LOD tiers.
//!
//! Storing a rig's entire joint hierarchy (`positions`, `rotations`, `scales`,
//! `world_matrices`, `skin_matrices`) in contiguous flat arrays on the rig entity
//! collapses 60,000 per-joint ECS entities into 1,000 rig entities while remaining
//! 100% backwards-compatible with legacy `Joint` ECS entities and hybrid socket/IK setups.
use crate::animation_lod::AnimationLodTier;
use crate::rig::{MAX_JOINTS, validate_pose};
use crate::simd_pose::compute_flat_fk;
use engine_core::{Component, EngineBuilder, EngineWorld, Plugin, RenderSkin, Transform};
use engine_model::vat_crowd::VatCrowdEntry;
use glam::Mat4;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

pub const SKELETON_POSE: &str = "engine.skeleton_pose@1";
pub const MAX_PACKED_RIGS_PER_SCENE: usize = 2_048;
pub const MAX_SKIN_INDEX: u32 = 31;

fn default_vat_promotion_tier() -> AnimationLodTier {
    AnimationLodTier::Distant
}

fn default_vat_speed() -> f32 {
    1.0
}

fn default_vat_tint() -> [f32; 4] {
    [1.0, 1.0, 1.0, 1.0]
}

/// Optional `KVAT1` Vertex Animation Texture binding enabling automatic GPU VAT
/// promotion when a rig's deterministic [`AnimationLodTier`] reaches `min_tier`
/// (default [`AnimationLodTier::Distant`], i.e., `Far`/`Frozen`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VatPromotionBinding {
    /// Content-addressed SHA-256 ID of the baked `KVAT1` `.vat` atlas asset.
    pub atlas_asset: String,
    /// Mapping from rig clip names to `KVAT1` clip indices (`0..256`).
    #[serde(default)]
    pub clip_indices: BTreeMap<String, u16>,
    /// Minimum [`AnimationLodTier`] at which GPU VAT promotion activates (default `Distant`).
    #[serde(default = "default_vat_promotion_tier")]
    pub min_tier: AnimationLodTier,
    /// Playback speed multiplier forwarded to GPU VAT phase calculation (default `1.0`).
    #[serde(default = "default_vat_speed")]
    pub speed: f32,
    /// Per-instance RGBA tint forwarded to the promoted VAT crowd instance.
    #[serde(default = "default_vat_tint")]
    pub tint: [f32; 4],
}

impl VatPromotionBinding {
    pub fn new(atlas_asset: impl Into<String>, clip_indices: BTreeMap<String, u16>) -> Self {
        Self {
            atlas_asset: atlas_asset.into(),
            clip_indices,
            min_tier: default_vat_promotion_tier(),
            speed: default_vat_speed(),
            tint: default_vat_tint(),
        }
    }
}

/// Compact per-rig skeletal pose component storing flat joint local TRS and
/// computed world/skinning `Mat4` palettes directly on the rig entity.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkeletonPose {
    /// Unique joint names (`1..=MAX_JOINTS`) in skeleton order.
    pub joint_names: Vec<String>,
    /// Flat parent index per joint (`-1` for root joints parented to the rig entity,
    /// or `0..joint_names.len() as i16` for child joints). Must be acyclic.
    pub parent_indices: Vec<i16>,
    /// Authored rest local translations (parallel to `joint_names`).
    pub rest_positions: Vec<[f32; 3]>,
    /// Authored rest local rotations as unit quaternions `[x, y, z, w]`.
    pub rest_rotations: Vec<[f32; 4]>,
    /// Authored rest local scales.
    pub rest_scales: Vec<[f32; 3]>,
    /// Current evaluated local translations (parallel to `joint_names`).
    #[serde(default)]
    pub positions: Vec<[f32; 3]>,
    /// Current evaluated local rotations as unit quaternions `[x, y, z, w]`.
    #[serde(default)]
    pub rotations: Vec<[f32; 4]>,
    /// Current evaluated local scales.
    #[serde(default)]
    pub scales: Vec<[f32; 3]>,
    /// Optional inverse bind matrices (`len == 0` or `len == joint_names.len()`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inverse_bind_matrices: Vec<[[f32; 4]; 4]>,
    /// Computed joint world matrices (`rig_world * rig_local[i]`), ready for [`RenderSkin`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub world_matrices: Vec<[[f32; 4]; 4]>,
    /// Computed mesh-local skinning palette matrices (`rig_local[i] * inv_bind[i]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skin_matrices: Vec<[[f32; 4]; 4]>,
    /// Skin index matching the source asset skin (default `0`).
    #[serde(default)]
    pub skin_index: u32,
    /// Optional VAT atlas binding for automatic GPU VAT promotion at distant LOD tiers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat_binding: Option<VatPromotionBinding>,
    /// Runtime flag: `true` when automatic GPU VAT promotion is active (CPU joint FK skipped).
    #[serde(default)]
    pub vat_promoted: bool,
    /// Active `KVAT1` clip index when `vat_promoted == true`.
    #[serde(default)]
    pub vat_clip_index: u16,
    /// Normalized clip phase `[0, 1)` when `vat_promoted == true`.
    #[serde(default)]
    pub vat_phase: f32,
    /// Monotonic revision bumped whenever pose matrices or VAT promotion state change.
    #[serde(default)]
    pub pose_revision: u64,
}

#[inline]
fn fnv1a_u32(mut hash: u64, word: u32) -> u64 {
    hash ^= u64::from(word);
    hash.wrapping_mul(0x0000_0100_0000_01b3)
}

/// Deterministic 53-bit wire-safe pose fingerprint (pure function of pose state, zero call-count
/// dependence so serial, parallel 1T, parallel NT, and Wasm always produce identical revisions).
fn compute_pose_fingerprint(pose: &SkeletonPose) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h = FNV_OFFSET;
    h = fnv1a_u32(h, u32::from(pose.vat_promoted));
    h = fnv1a_u32(h, u32::from(pose.vat_clip_index));
    h = fnv1a_u32(h, pose.vat_phase.to_bits());
    h = fnv1a_u32(h, pose.skin_index);
    for mat in &pose.world_matrices {
        for col in mat {
            for &v in col {
                h = fnv1a_u32(h, v.to_bits());
            }
        }
    }
    let masked = h & crate::SAFE_WIRE_U64_LIMIT;
    if masked == 0 { 1 } else { masked }
}

impl SkeletonPose {
    /// Construct a packed [`SkeletonPose`] initialized to its authored rest poses and
    /// identity-rig forward kinematics.
    pub fn from_rest_joints(
        joint_names: Vec<String>,
        parent_indices: Vec<i16>,
        rest_transforms: &[Transform],
        inverse_bind_matrices: Vec<[[f32; 4]; 4]>,
    ) -> Result<Self, String> {
        let n = joint_names.len();
        if n == 0 || n > MAX_JOINTS || parent_indices.len() != n || rest_transforms.len() != n {
            return Err("SkeletonPose requires 1..=256 joints with matching rest arrays".into());
        }
        let mut rest_positions = Vec::with_capacity(n);
        let mut rest_rotations = Vec::with_capacity(n);
        let mut rest_scales = Vec::with_capacity(n);
        for rest in rest_transforms {
            validate_pose(rest)?;
            rest_positions.push(rest.translation);
            rest_rotations.push(rest.rotation);
            rest_scales.push(rest.scale);
        }
        let positions = rest_positions.clone();
        let rotations = rest_rotations.clone();
        let scales = rest_scales.clone();
        let mut pose = Self {
            joint_names,
            parent_indices,
            rest_positions,
            rest_rotations,
            rest_scales,
            positions,
            rotations,
            scales,
            inverse_bind_matrices,
            world_matrices: Vec::with_capacity(n),
            skin_matrices: Vec::with_capacity(n),
            skin_index: 0,
            vat_binding: None,
            vat_promoted: false,
            vat_clip_index: 0,
            vat_phase: 0.0,
            pose_revision: 0,
        };
        pose.recompute_fk(Mat4::IDENTITY)?;
        validate_skeleton_pose(&pose)?;
        Ok(pose)
    }

    #[inline]
    pub fn with_skin_index(mut self, skin_index: u32) -> Self {
        self.skin_index = skin_index;
        self
    }

    #[inline]
    pub fn with_vat_binding(mut self, binding: VatPromotionBinding) -> Self {
        self.vat_binding = Some(binding);
        self
    }

    #[inline]
    pub fn joint_count(&self) -> usize {
        self.joint_names.len()
    }

    #[inline]
    pub fn find_joint(&self, name: &str) -> Option<usize> {
        self.joint_names.iter().position(|n| n == name)
    }

    #[inline]
    pub fn rest_transform(&self, index: usize) -> Transform {
        Transform {
            translation: self.rest_positions[index],
            rotation: self.rest_rotations[index],
            scale: self.rest_scales[index],
        }
    }

    #[inline]
    pub fn local_transform(&self, index: usize) -> Transform {
        if self.positions.len() == self.joint_names.len() {
            Transform {
                translation: self.positions[index],
                rotation: self.rotations[index],
                scale: self.scales[index],
            }
        } else {
            self.rest_transform(index)
        }
    }

    #[inline]
    pub fn set_local_transform(&mut self, index: usize, transform: &Transform) {
        self.ensure_current_arrays();
        self.positions[index] = transform.translation;
        self.rotations[index] = transform.rotation;
        self.scales[index] = transform.scale;
    }

    /// Ensure current `positions`/`rotations`/`scales` are initialized from rest if omitted.
    #[inline]
    pub fn ensure_current_arrays(&mut self) {
        let n = self.joint_names.len();
        if self.positions.len() != n {
            self.positions = self.rest_positions.clone();
        }
        if self.rotations.len() != n {
            self.rotations = self.rest_rotations.clone();
        }
        if self.scales.len() != n {
            self.scales = self.rest_scales.clone();
        }
    }

    /// Recompute flat parent-index forward kinematics directly into `world_matrices`
    /// and (when inverse bind matrices are present) `skin_matrices`, clearing `vat_promoted`.
    pub fn recompute_fk(&mut self, rig_world: Mat4) -> Result<(), String> {
        self.ensure_current_arrays();
        compute_flat_fk(
            rig_world,
            &self.parent_indices,
            &self.positions,
            &self.rotations,
            &self.scales,
            &self.inverse_bind_matrices,
            &mut self.world_matrices,
            &mut self.skin_matrices,
        )?;
        self.vat_promoted = false;
        self.pose_revision = compute_pose_fingerprint(self);
        Ok(())
    }

    /// Returns `true` when this rig has a VAT atlas binding and `tier` qualifies for
    /// automatic GPU VAT promotion (by default `AnimationLodTier::Distant` or `Frozen`).
    #[inline]
    pub fn should_promote_to_vat(&self, tier: AnimationLodTier) -> bool {
        self.vat_binding
            .as_ref()
            .is_some_and(|binding| tier >= binding.min_tier)
    }

    /// Activate GPU VAT promotion for this rig, updating `vat_clip_index` and normalized
    /// `vat_phase` while skipping CPU joint sampling and forward kinematics.
    pub fn apply_vat_promotion(
        &mut self,
        clip_name: Option<&str>,
        position_ticks: u32,
        duration_ticks: u32,
    ) {
        let clip_index = self
            .vat_binding
            .as_ref()
            .and_then(|binding| {
                clip_name
                    .and_then(|name| binding.clip_indices.get(name).copied())
                    .or_else(|| binding.clip_indices.values().next().copied())
            })
            .unwrap_or(0);
        let phase = if duration_ticks > 0 {
            (position_ticks as f32) / (duration_ticks as f32)
        } else {
            0.0
        };
        self.vat_promoted = true;
        self.vat_clip_index = clip_index;
        self.vat_phase = phase;
        self.pose_revision = compute_pose_fingerprint(self);
    }

    /// Build a [`RenderSkin`] directly from `world_matrices` without touching ECS `Joint`
    /// entities. Returns `None` when promoted to GPU VAT or when FK has not populated matrices.
    pub fn to_render_skin(&self) -> Option<RenderSkin> {
        if self.vat_promoted || self.world_matrices.len() != self.joint_names.len() {
            return None;
        }
        Some(RenderSkin {
            skin_index: self.skin_index,
            joint_world_matrices: self.world_matrices.clone(),
        })
    }

    /// Copy `world_matrices` directly into an existing [`RenderSkin`] buffer (zero allocation
    /// once capacity is reached). Returns `false` if promoted to GPU VAT or unpopulated.
    pub fn write_render_skin_into(&self, dst: &mut RenderSkin) -> bool {
        if self.vat_promoted || self.world_matrices.len() != self.joint_names.len() {
            return false;
        }
        dst.skin_index = self.skin_index;
        dst.joint_world_matrices.clear();
        dst.joint_world_matrices
            .extend_from_slice(&self.world_matrices);
        true
    }

    /// Build a [`VatCrowdEntry`] paired with its `KVAT1` `atlas_asset` ID when this rig
    /// is actively promoted to GPU VAT.
    pub fn to_vat_crowd_entry(
        &self,
        rig_world_transform: &Transform,
    ) -> Option<(&str, VatCrowdEntry)> {
        if !self.vat_promoted {
            return None;
        }
        let binding = self.vat_binding.as_ref()?;
        Some((
            binding.atlas_asset.as_str(),
            VatCrowdEntry {
                translation: rig_world_transform.translation,
                rotation: rig_world_transform.rotation,
                scale: rig_world_transform.scale,
                clip_index: self.vat_clip_index,
                phase: self.vat_phase,
                speed: binding.speed,
                tint: binding.tint,
                visible: true,
            },
        ))
    }
}

/// Optional plugin registering `engine.skeleton_pose@1` and automatically wiring
/// parallel read/write access on `features.rig`, `features.animation_blend`, and
/// `features.animation_machine` when installed alongside `FeaturesPlugin`.
pub struct SkeletonPosePlugin;

impl Plugin for SkeletonPosePlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        register(builder)?;
        for system in [
            "features.rig",
            "features.animation_blend",
            "features.animation_machine",
        ] {
            if builder.has_tick_system(system) {
                builder.add_system_write(system, SKELETON_POSE)?;
            }
        }
        builder.add_restore_validator(validate_world);
        Ok(())
    }
}

fn valid_joint_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 96 {
        return false;
    }
    if name.is_ascii() {
        name.bytes().all(|b| b >= 0x20 && b != 0x7f)
    } else {
        !name.chars().any(char::is_control)
    }
}

fn validate_mat4_slice(
    matrices: &[[[f32; 4]; 4]],
    expected_len: usize,
    label: &str,
) -> Result<(), String> {
    if !matrices.is_empty() && matrices.len() != expected_len {
        return Err(format!(
            "SkeletonPose {label} length ({}) must be 0 or match joint count ({expected_len})",
            matrices.len()
        ));
    }
    for mat in matrices {
        for col in mat {
            for &v in col {
                if !v.is_finite() || !crate::wire_f32(v) {
                    return Err(format!(
                        "SkeletonPose {label} must contain finite wire-safe floats"
                    ));
                }
            }
        }
    }
    Ok(())
}

pub fn validate_vat_promotion_binding(binding: &VatPromotionBinding) -> Result<(), String> {
    if !crate::asset_id(&binding.atlas_asset) {
        return Err(
            "VatPromotionBinding atlas_asset must be a 64-character lowercase SHA-256".into(),
        );
    }
    if binding.clip_indices.len() > crate::MAX_RIG_CLIPS {
        return Err(format!(
            "VatPromotionBinding supports at most {} clip mappings",
            crate::MAX_RIG_CLIPS
        ));
    }
    for (name, &clip_idx) in &binding.clip_indices {
        if !valid_joint_name(name) || usize::from(clip_idx) >= crate::MAX_RIG_CLIPS {
            return Err("VatPromotionBinding clip mapping contains invalid name or index".into());
        }
    }
    if !binding.speed.is_finite() || binding.speed.abs() > 100.0 {
        return Err("VatPromotionBinding speed must be finite within +/-100".into());
    }
    if binding.tint[0..3]
        .iter()
        .any(|v| !v.is_finite() || !(0.0..=16.0).contains(v))
        || !binding.tint[3].is_finite()
        || !(0.0..=1.0).contains(&binding.tint[3])
    {
        return Err(
            "VatPromotionBinding tint must be finite RGB in 0..=16 and alpha in 0..=1".into(),
        );
    }
    Ok(())
}

pub fn validate_skeleton_pose(pose: &SkeletonPose) -> Result<(), String> {
    let n = pose.joint_names.len();
    if n == 0 || n > MAX_JOINTS {
        return Err(format!("SkeletonPose requires 1..={MAX_JOINTS} joints"));
    }
    if pose.parent_indices.len() != n
        || pose.rest_positions.len() != n
        || pose.rest_rotations.len() != n
        || pose.rest_scales.len() != n
    {
        return Err(
            "SkeletonPose joint metadata and rest TRS arrays must match joint count".into(),
        );
    }
    let has_current =
        !pose.positions.is_empty() || !pose.rotations.is_empty() || !pose.scales.is_empty();
    if has_current
        && (pose.positions.len() != n || pose.rotations.len() != n || pose.scales.len() != n)
    {
        return Err("SkeletonPose current TRS arrays must be empty or match joint count".into());
    }
    if pose.skin_index > MAX_SKIN_INDEX {
        return Err(format!(
            "SkeletonPose skin_index must be in 0..={MAX_SKIN_INDEX}"
        ));
    }
    if !crate::wire_u64(pose.pose_revision) {
        return Err("SkeletonPose pose_revision exceeds deterministic wire bounds".into());
    }
    if !pose.vat_phase.is_finite() || pose.vat_phase.abs() > 10_000.0 {
        return Err("SkeletonPose vat_phase must be finite within +/-10000".into());
    }
    if let Some(binding) = &pose.vat_binding {
        validate_vat_promotion_binding(binding)?;
    }

    let mut seen_names = BTreeSet::new();
    for i in 0..n {
        let name = &pose.joint_names[i];
        if !valid_joint_name(name) || !seen_names.insert(name.as_str()) {
            return Err("SkeletonPose joint names must be valid and unique".into());
        }
        let p = pose.parent_indices[i];
        if p < -1 || p >= n as i16 || p == i as i16 {
            return Err(format!(
                "Invalid SkeletonPose parent index {p} for joint {i}"
            ));
        }
        validate_pose(&Transform {
            translation: pose.rest_positions[i],
            rotation: pose.rest_rotations[i],
            scale: pose.rest_scales[i],
        })?;
        if has_current {
            validate_pose(&Transform {
                translation: pose.positions[i],
                rotation: pose.rotations[i],
                scale: pose.scales[i],
            })?;
        }
    }

    // Verify parent_indices is strictly acyclic.
    let mut state = [0u8; MAX_JOINTS]; // 0 = unvisited, 1 = visiting, 2 = done
    for start in 0..n {
        if state[start] != 0 {
            continue;
        }
        let mut cursor = start;
        let mut stack_len = 0usize;
        let mut stack = [0usize; MAX_JOINTS];
        loop {
            if state[cursor] == 1 {
                return Err("SkeletonPose parent_indices contains a cycle".into());
            }
            if state[cursor] == 2 {
                break;
            }
            state[cursor] = 1;
            stack[stack_len] = cursor;
            stack_len += 1;
            let p = pose.parent_indices[cursor];
            if p < 0 {
                break;
            }
            cursor = p as usize;
        }
        for &node in &stack[..stack_len] {
            state[node] = 2;
        }
    }

    validate_mat4_slice(&pose.inverse_bind_matrices, n, "inverse_bind_matrices")?;
    validate_mat4_slice(&pose.world_matrices, n, "world_matrices")?;
    validate_mat4_slice(&pose.skin_matrices, n, "skin_matrices")?;
    Ok(())
}

pub(crate) fn skeleton_pose_runtime_eligible(pose: &SkeletonPose) -> bool {
    let f32_slice_ok =
        |slice: &[[f32; 3]]| slice.iter().all(|v| v.iter().all(|&c| crate::wire_f32(c)));
    let quat_slice_ok =
        |slice: &[[f32; 4]]| slice.iter().all(|v| v.iter().all(|&c| crate::wire_f32(c)));
    let mat_slice_ok = |slice: &[[[f32; 4]; 4]]| {
        slice
            .iter()
            .all(|m| m.iter().all(|col| col.iter().all(|&c| crate::wire_f32(c))))
    };
    crate::wire_u64(pose.pose_revision)
        && crate::wire_f32(pose.vat_phase)
        && f32_slice_ok(&pose.rest_positions)
        && quat_slice_ok(&pose.rest_rotations)
        && f32_slice_ok(&pose.rest_scales)
        && f32_slice_ok(&pose.positions)
        && quat_slice_ok(&pose.rotations)
        && f32_slice_ok(&pose.scales)
        && mat_slice_ok(&pose.inverse_bind_matrices)
        && mat_slice_ok(&pose.world_matrices)
        && mat_slice_ok(&pose.skin_matrices)
}

pub fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    if builder.model_registry().contains(SKELETON_POSE) {
        return Ok(());
    }
    builder.register_component::<SkeletonPose>(
        SKELETON_POSE,
        json!({
            "requires": ["engine.transform3d@1"],
            "description": "Packed per-rig skeletal pose storing flat joint local TRS, flat parent-index forward kinematics matrices, optional socket writeback compatibility, and automatic GPU VAT promotion at distant animation LOD tiers.",
            "fields": {
                "joint_names": {"type": "array", "min_length": 1, "max_length": MAX_JOINTS},
                "parent_indices": {"type": "array", "min_length": 1, "max_length": MAX_JOINTS},
                "rest_positions": {"type": "array"},
                "rest_rotations": {"type": "array"},
                "rest_scales": {"type": "array"},
                "positions": {"type": "array", "default": []},
                "rotations": {"type": "array", "default": []},
                "scales": {"type": "array", "default": []},
                "inverse_bind_matrices": {"type": "array", "default": []},
                "world_matrices": {"type": "array", "default": []},
                "skin_matrices": {"type": "array", "default": []},
                "skin_index": {"type": "integer", "minimum": 0, "maximum": MAX_SKIN_INDEX, "default": 0},
                "vat_binding": {"type": "object_or_null", "default": null},
                "vat_promoted": {"type": "boolean", "default": false},
                "vat_clip_index": {"type": "integer", "default": 0},
                "vat_phase": {"type": "number", "default": 0.0},
                "pose_revision": {"type": "integer", "default": 0}
            }
        }),
        validate_skeleton_pose,
    )?;
    builder.enable_runtime_component_validation::<SkeletonPose>(
        SKELETON_POSE,
        skeleton_pose_runtime_eligible,
    )?;
    builder.enable_runtime_component_hash::<SkeletonPose>(SKELETON_POSE)?;
    builder
        .model_registry_mut()
        .cache_component_decode::<SkeletonPose>(SKELETON_POSE)?;
    Ok(())
}

pub fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<SkeletonPose>() {
        return Ok(());
    }
    for (_, pose) in world.iter::<SkeletonPose>() {
        validate_skeleton_pose(pose)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ANIMATION_BLEND_GRAPH, ANIMATION_BLEND_STATE, ANIMATION_LOD, ANIMATION_LOD_FOCUS,
        ANIMATION_LOD_STATE, ANIMATION_PARAMETERS, AnimationBlendGraph, AnimationLod,
        AnimationLodFocus, AnimationLodState, AnimationParameter, AnimationParameters,
        AnimationProperty, BlendNode, BlendSample, JOINT, Joint, JointTrack, Keyframe, RIG,
        RIG_STATE, Rig, RigClip, RigState, SharedRigClips, play_rig,
    };
    use engine_core::{EngineBuilder, InputState, SystemDescriptor, TickContext};
    use engine_model::{EntityDef, Scene};
    use glam::{Quat, Vec3};

    fn rig_uuid(index: usize) -> String {
        format!("9c000000-0000-4000-8000-{index:012}")
    }

    fn make_chain_skeleton(joint_count: usize) -> SkeletonPose {
        let joint_names: Vec<String> = (0..joint_count).map(|i| format!("j{i:02}")).collect();
        let parent_indices: Vec<i16> = (0..joint_count)
            .map(|i| if i == 0 { -1 } else { (i - 1) as i16 })
            .collect();
        let rest: Vec<Transform> = (0..joint_count)
            .map(|i| Transform {
                translation: if i == 0 {
                    [0.0, 0.0, 0.0]
                } else {
                    [0.0, 0.25, 0.0]
                },
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0, 1.0, 1.0],
            })
            .collect();
        let inv_binds: Vec<[[f32; 4]; 4]> = (0..joint_count)
            .map(|i| {
                Mat4::from_translation(Vec3::new(0.0, -(i as f32) * 0.25, 0.0)).to_cols_array_2d()
            })
            .collect();
        SkeletonPose::from_rest_joints(joint_names, parent_indices, &rest, inv_binds).unwrap()
    }

    fn make_chain_clip(joint_count: usize, duration_ticks: u32, angle_peak: f32) -> RigClip {
        let mut tracks = Vec::with_capacity(joint_count * 2);
        for i in 0..joint_count {
            let name = format!("j{i:02}");
            let phase = (i as f32 + 1.0) / (joint_count as f32);
            tracks.push(JointTrack {
                joint: name.clone(),
                property: AnimationProperty::Translation,
                keys: vec![
                    Keyframe {
                        tick: 0,
                        value: vec![0.0, if i == 0 { 0.0 } else { 0.25 }, 0.0],
                    },
                    Keyframe {
                        tick: duration_ticks / 2,
                        value: vec![0.05 * phase, if i == 0 { 0.1 } else { 0.25 }, 0.0],
                    },
                    Keyframe {
                        tick: duration_ticks,
                        value: vec![0.0, if i == 0 { 0.0 } else { 0.25 }, 0.0],
                    },
                ],
            });
            tracks.push(JointTrack {
                joint: name,
                property: AnimationProperty::Rotation,
                keys: vec![
                    Keyframe {
                        tick: 0,
                        value: Quat::IDENTITY.to_array().to_vec(),
                    },
                    Keyframe {
                        tick: duration_ticks / 2,
                        value: Quat::from_rotation_z(angle_peak * phase)
                            .to_array()
                            .to_vec(),
                    },
                    Keyframe {
                        tick: duration_ticks,
                        value: Quat::IDENTITY.to_array().to_vec(),
                    },
                ],
            });
        }
        RigClip {
            duration_ticks,
            looped: true,
            markers: Vec::new(),
            tracks,
        }
    }

    fn build_rig_engine(scene: Scene, parallel_system: bool) -> engine_core::Engine {
        let mut builder = EngineBuilder::new();
        crate::rig::register(&mut builder).unwrap();
        crate::animation_lod::register(&mut builder).unwrap();
        crate::animation_observations::register(&mut builder).unwrap();
        crate::ik::register(&mut builder).unwrap();
        crate::full_body_ik::register(&mut builder).unwrap();
        crate::foot_plant::register(&mut builder).unwrap();
        crate::pose_constraints::register(&mut builder).unwrap();
        crate::animation_machine::register(&mut builder).unwrap();
        crate::animation_blend::register(&mut builder).unwrap();
        crate::animation_controller::register(&mut builder).unwrap();
        crate::root_motion::register(&mut builder).unwrap();
        builder.add_plugin(SkeletonPosePlugin).unwrap();
        if parallel_system {
            builder
                .add_parallel_write_system_when(
                    SystemDescriptor::new("test.rig_parallel")
                        .reads(engine_core::system_access::ENTITIES)
                        .reads(RIG)
                        .reads(JOINT)
                        .reads(ANIMATION_LOD)
                        .reads(ANIMATION_LOD_FOCUS)
                        .reads(ANIMATION_BLEND_GRAPH)
                        .reads(crate::ANIMATION_CONTROLLER)
                        .reads(crate::TWO_BONE_IK)
                        .reads(crate::FULL_BODY_IK)
                        .reads(crate::FOOT_PLANT)
                        .reads(crate::FOOT_PLANT_SURFACE)
                        .reads(crate::JOINT_CONSTRAINT)
                        .writes(RIG_STATE)
                        .writes(SKELETON_POSE)
                        .writes(ANIMATION_LOD_STATE)
                        .writes(crate::ANIMATION_OBSERVATIONS)
                        .writes(crate::TWO_BONE_IK_STATE)
                        .writes(crate::FULL_BODY_IK_STATE)
                        .writes(crate::FOOT_PLANT_STATE)
                        .writes(crate::JOINT_CONSTRAINT_STATE)
                        .writes("engine.transform3d@1"),
                    |w, _| w.has_component_type::<Rig>(),
                    crate::rig::update_parallel,
                )
                .unwrap();
        } else {
            builder
                .add_system(
                    SystemDescriptor::new("test.rig_serial"),
                    |world, ctx: &TickContext| crate::rig::update(world, ctx),
                )
                .unwrap();
        }
        builder.build(scene, 11).unwrap()
    }

    #[test]
    fn skeleton_pose_validation_rejects_cycles_oob_parents_and_bad_vat_binding() {
        let mut pose = make_chain_skeleton(4);
        assert!(validate_skeleton_pose(&pose).is_ok());

        // Cycle in parent_indices
        pose.parent_indices = vec![1, 0, 1, 2];
        assert!(validate_skeleton_pose(&pose).is_err());

        // Out-of-bounds parent index
        pose.parent_indices = vec![-1, 0, 99, 2];
        assert!(validate_skeleton_pose(&pose).is_err());

        // Invalid VAT atlas SHA-256
        pose.parent_indices = vec![-1, 0, 1, 2];
        pose.vat_binding = Some(VatPromotionBinding::new("not-a-sha256", BTreeMap::new()));
        assert!(validate_skeleton_pose(&pose).is_err());

        // Valid VAT binding passes
        pose.vat_binding = Some(VatPromotionBinding::new("a".repeat(64), BTreeMap::new()));
        assert!(validate_skeleton_pose(&pose).is_ok());
    }

    #[test]
    fn packed_1000_rigs_60_joints_evaluates_in_1000_entities_with_1t_nt_bit_exact_parity() {
        const RIG_COUNT: usize = 1_000;
        const JOINTS_PER_RIG: usize = 60;

        let shared_clips = SharedRigClips::new(BTreeMap::from([(
            "walk".into(),
            make_chain_clip(JOINTS_PER_RIG, 30, 0.35),
        )]));
        let base_rig = Rig {
            autoplay: Some("walk".into()),
            clips: shared_clips,
            clips_asset: None,
        };
        let base_skel = make_chain_skeleton(JOINTS_PER_RIG);
        let rig_json = serde_json::to_value(&base_rig).unwrap();
        let skel_json = serde_json::to_value(&base_skel).unwrap();

        let mut entities = BTreeMap::new();
        for i in 0..RIG_COUNT {
            let transform = Transform {
                translation: [(i % 50) as f32 * 2.0, 0.0, (i / 50) as f32 * 2.0],
                rotation: Quat::IDENTITY.to_array(),
                scale: [1.0, 1.0, 1.0],
            };
            entities.insert(
                rig_uuid(i + 1),
                EntityDef {
                    label: format!("CrowdRig-{i}"),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            serde_json::to_value(transform).unwrap(),
                        ),
                        (RIG.into(), rig_json.clone()),
                        (SKELETON_POSE.into(), skel_json.clone()),
                    ]),
                },
            );
        }
        let scene = Scene {
            schema_version: 1,
            id: rig_uuid(0),
            label: "1000 packed rigs x 60 joints".into(),
            entities,
        };

        let mut engine_par = build_rig_engine(scene.clone(), true);
        let mut engine_ser = build_rig_engine(scene, false);

        assert_eq!(engine_par.world().iter::<Joint>().count(), 0);
        assert_eq!(engine_par.world().iter::<SkeletonPose>().count(), RIG_COUNT);

        // Advance 4 ticks on both parallel and serial paths and verify bit-exact parity.
        for _ in 0..4 {
            engine_par.step(InputState::default()).unwrap();
            engine_ser.step(InputState::default()).unwrap();
        }

        // Spot-check first, middle, and last rig's 60 world + skin matrices bit-for-bit!
        for idx in [1usize, 500, 1000] {
            let id = rig_uuid(idx);
            let p_par = engine_par.world().get::<SkeletonPose>(&id).unwrap();
            let p_ser = engine_ser.world().get::<SkeletonPose>(&id).unwrap();
            assert_eq!(p_par.world_matrices.len(), JOINTS_PER_RIG);
            assert_eq!(p_par.skin_matrices.len(), JOINTS_PER_RIG);
            assert_eq!(p_par.positions, p_ser.positions);
            assert_eq!(p_par.rotations, p_ser.rotations);
            assert_eq!(p_par.world_matrices, p_ser.world_matrices);
            assert_eq!(p_par.skin_matrices, p_ser.skin_matrices);
            // Confirm animation actually moved tip bone from rest position!
            let rest_tip = base_skel.world_matrices[JOINTS_PER_RIG - 1];
            assert_ne!(p_par.world_matrices[JOINTS_PER_RIG - 1], rest_tip);
        }
        assert_eq!(
            engine_par.state_hash().unwrap(),
            engine_ser.state_hash().unwrap()
        );
    }

    #[test]
    fn packed_skeleton_pose_matches_legacy_joint_entities_world_matrices_bit_exact() {
        const JOINTS: usize = 8;
        let clips = SharedRigClips::new(BTreeMap::from([
            ("walk".into(), make_chain_clip(JOINTS, 20, 0.4)),
            ("run".into(), make_chain_clip(JOINTS, 20, -0.6)),
        ]));
        let rig = Rig {
            autoplay: Some("walk".into()),
            clips,
            clips_asset: None,
        };
        let rig_transform = Transform {
            translation: [3.5, 1.0, -2.25],
            rotation: Quat::from_rotation_y(0.45).to_array(),
            scale: [1.0, 1.0, 1.0],
        };
        let skel = make_chain_skeleton(JOINTS);
        let rig_id = rig_uuid(1);

        // Scene A: packed SkeletonPose (1 entity, 0 Joint entities).
        let packed_scene = Scene {
            schema_version: 1,
            id: rig_uuid(0),
            label: "Packed rig".into(),
            entities: BTreeMap::from([(
                rig_id.clone(),
                EntityDef {
                    label: "Packed".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            serde_json::to_value(&rig_transform).unwrap(),
                        ),
                        (RIG.into(), serde_json::to_value(&rig).unwrap()),
                        (SKELETON_POSE.into(), serde_json::to_value(&skel).unwrap()),
                    ]),
                },
            )]),
        };

        // Scene B: legacy Joint ECS entities (1 rig + 8 child Joint entities).
        let mut legacy_entities = BTreeMap::new();
        legacy_entities.insert(
            rig_id.clone(),
            EntityDef {
                label: "Legacy".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        serde_json::to_value(&rig_transform).unwrap(),
                    ),
                    (RIG.into(), serde_json::to_value(&rig).unwrap()),
                ]),
            },
        );
        let mut joint_ids = Vec::with_capacity(JOINTS);
        for i in 0..JOINTS {
            let jid = rig_uuid(100 + i);
            let parent = if i == 0 {
                Some(rig_id.clone())
            } else {
                Some(rig_uuid(100 + i - 1))
            };
            let rest = skel.rest_transform(i);
            legacy_entities.insert(
                jid.clone(),
                EntityDef {
                    label: format!("j{i:02}"),
                    parent,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            serde_json::to_value(&rest).unwrap(),
                        ),
                        (
                            JOINT.into(),
                            serde_json::to_value(Joint {
                                rig: rig_id.clone(),
                                name: format!("j{i:02}"),
                                rest,
                            })
                            .unwrap(),
                        ),
                    ]),
                },
            );
            joint_ids.push(jid);
        }
        let legacy_scene = Scene {
            schema_version: 1,
            id: rig_uuid(0),
            label: "Legacy rig".into(),
            entities: legacy_entities,
        };

        let mut packed_engine = build_rig_engine(packed_scene, true);
        let mut legacy_engine = build_rig_engine(legacy_scene, true);

        packed_engine.advance(6, InputState::default()).unwrap();
        legacy_engine.advance(6, InputState::default()).unwrap();

        // Trigger a 4-tick crossfade on both engines and advance through the blend!
        packed_engine = packed_engine
            .edited_candidate(|world| play_rig(world, &rig_id, "run", 4))
            .unwrap();
        legacy_engine = legacy_engine
            .edited_candidate(|world| play_rig(world, &rig_id, "run", 4))
            .unwrap();

        for tick_idx in 0..8 {
            packed_engine.step(InputState::default()).unwrap();
            legacy_engine.step(InputState::default()).unwrap();

            let packed_pose = packed_engine.world().get::<SkeletonPose>(&rig_id).unwrap();
            for (i, jid) in joint_ids.iter().enumerate() {
                let legacy_local = legacy_engine.world().get::<Transform>(jid).unwrap();
                assert_eq!(
                    packed_pose.local_transform(i),
                    *legacy_local,
                    "local TRS mismatch at tick {tick_idx} joint {i}"
                );
                let legacy_world = legacy_engine
                    .world()
                    .world_matrix(jid)
                    .unwrap()
                    .to_cols_array_2d();
                for (pcol, lcol) in packed_pose.world_matrices[i].iter().zip(&legacy_world) {
                    for (&pv, &lv) in pcol.iter().zip(lcol) {
                        let diff = (pv - lv).abs();
                        assert!(
                            diff < 1e-5,
                            "world_matrix mismatch at tick {tick_idx} joint {i}: diff={diff}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn hybrid_socket_compatibility_updates_only_materialized_sockets_accurately() {
        const JOINTS: usize = 16;
        let rig_id = rig_uuid(1);
        let root_socket_id = rig_uuid(200);
        let hand_socket_id = rig_uuid(201);
        let skel = make_chain_skeleton(JOINTS);
        let rig = Rig {
            autoplay: Some("walk".into()),
            clips: SharedRigClips::new(BTreeMap::from([(
                "walk".into(),
                make_chain_clip(JOINTS, 20, 0.5),
            )])),
            clips_asset: None,
        };
        let rig_transform = Transform {
            translation: [2.0, 0.5, -1.0],
            rotation: Quat::from_rotation_y(0.3).to_array(),
            scale: [1.0, 1.0, 1.0],
        };

        // Spawn 1 packed 16-joint rig + ONLY 2 materialized socket Joint entities directly under
        // the rig: `j00` (root) and `j05` (depth-5 hand socket with 4 non-materialized ancestors!).
        let scene = Scene {
            schema_version: 1,
            id: rig_uuid(0),
            label: "Hybrid socket rig".into(),
            entities: BTreeMap::from([
                (
                    rig_id.clone(),
                    EntityDef {
                        label: "HybridRig".into(),
                        parent: None,
                        components: BTreeMap::from([
                            (
                                "engine.transform3d@1".into(),
                                serde_json::to_value(&rig_transform).unwrap(),
                            ),
                            (RIG.into(), serde_json::to_value(&rig).unwrap()),
                            (SKELETON_POSE.into(), serde_json::to_value(&skel).unwrap()),
                        ]),
                    },
                ),
                (
                    root_socket_id.clone(),
                    EntityDef {
                        label: "SocketRoot".into(),
                        parent: Some(rig_id.clone()),
                        components: BTreeMap::from([
                            (
                                "engine.transform3d@1".into(),
                                serde_json::to_value(skel.rest_transform(0)).unwrap(),
                            ),
                            (
                                JOINT.into(),
                                serde_json::to_value(Joint {
                                    rig: rig_id.clone(),
                                    name: "j00".into(),
                                    rest: skel.rest_transform(0),
                                })
                                .unwrap(),
                            ),
                        ]),
                    },
                ),
                (
                    hand_socket_id.clone(),
                    EntityDef {
                        label: "SocketHand".into(),
                        parent: Some(rig_id.clone()),
                        components: BTreeMap::from([
                            (
                                "engine.transform3d@1".into(),
                                serde_json::to_value(skel.rest_transform(5)).unwrap(),
                            ),
                            (
                                JOINT.into(),
                                serde_json::to_value(Joint {
                                    rig: rig_id.clone(),
                                    name: "j05".into(),
                                    rest: skel.rest_transform(5),
                                })
                                .unwrap(),
                            ),
                        ]),
                    },
                ),
            ]),
        };

        let mut engine = build_rig_engine(scene, true);
        assert_eq!(engine.world().iter::<Joint>().count(), 2);
        engine.advance(7, InputState::default()).unwrap();

        let pose = engine.world().get::<SkeletonPose>(&rig_id).unwrap();
        let socket_world = engine.world().world_matrix(&hand_socket_id).unwrap();
        let expected_world = Mat4::from_cols_array_2d(&pose.world_matrices[5]);
        let max_diff = (socket_world - expected_world)
            .to_cols_array()
            .into_iter()
            .map(f32::abs)
            .fold(0.0f32, f32::max);
        assert!(
            max_diff < 1e-5,
            "direct-to-rig depth-5 socket world matrix must match packed SkeletonPose FK (diff={max_diff})"
        );
    }

    #[test]
    fn automatic_vat_promotion_at_far_lod_skips_cpu_fk_and_resumes_on_approach() {
        const JOINTS: usize = 12;
        let rig_id = rig_uuid(1);
        let atlas_id = "b".repeat(64);
        let skel = make_chain_skeleton(JOINTS).with_vat_binding(VatPromotionBinding::new(
            atlas_id.clone(),
            BTreeMap::from([("walk".into(), 2u16)]),
        ));
        let rig = Rig {
            autoplay: Some("walk".into()),
            clips: SharedRigClips::new(BTreeMap::from([(
                "walk".into(),
                make_chain_clip(JOINTS, 20, 0.45),
            )])),
            clips_asset: None,
        };
        let lod = AnimationLod {
            near_distance: 10.0,
            mid_distance: 25.0,
            far_distance: 60.0,
            mid_step_interval: 2,
            far_step_interval: 4,
            hysteresis: 1.0,
        };
        let scene = Scene {
            schema_version: 1,
            id: rig_uuid(0),
            label: "Auto VAT promotion".into(),
            entities: BTreeMap::from([(
                rig_id.clone(),
                EntityDef {
                    label: "VatRig".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            serde_json::to_value(Transform::default()).unwrap(),
                        ),
                        (RIG.into(), serde_json::to_value(&rig).unwrap()),
                        (SKELETON_POSE.into(), serde_json::to_value(&skel).unwrap()),
                        (ANIMATION_LOD.into(), serde_json::to_value(&lod).unwrap()),
                    ]),
                },
            )]),
        };

        for parallel in [false, true] {
            let mut engine = build_rig_engine(scene.clone(), parallel);
            engine = engine
                .edited_candidate(|world| {
                    *world.resource_mut::<AnimationLodFocus>().unwrap() =
                        AnimationLodFocus::single([0.0, 0.0, 0.0]);
                    Ok(())
                })
                .unwrap();
            engine.advance(3, InputState::default()).unwrap();

            let near_pose = engine.world().get::<SkeletonPose>(&rig_id).unwrap().clone();
            assert!(!near_pose.vat_promoted);
            assert!(near_pose.to_render_skin().is_some());
            assert!(
                near_pose
                    .to_vat_crowd_entry(&Transform::default())
                    .is_none()
            );

            // Move focus far away -> AnimationLodTier::Distant (FAR) activates VAT promotion!
            engine = engine
                .edited_candidate(|world| {
                    world.resource_mut::<AnimationLodFocus>().unwrap().points =
                        vec![[40.0, 0.0, 0.0]];
                    Ok(())
                })
                .unwrap();
            engine.advance(5, InputState::default()).unwrap();

            let far_pose = engine.world().get::<SkeletonPose>(&rig_id).unwrap().clone();
            let far_lod = engine.world().get::<AnimationLodState>(&rig_id).unwrap();
            let far_state = engine.world().get::<RigState>(&rig_id).unwrap();
            assert_eq!(far_lod.tier, AnimationLodTier::FAR);
            assert!(far_pose.vat_promoted);
            assert_eq!(far_pose.vat_clip_index, 2);
            assert!((far_pose.vat_phase - (far_state.position_ticks as f32 / 20.0)).abs() < 1e-6);
            // CPU joint FK was completely skipped while promoted!
            assert_eq!(far_pose.world_matrices, near_pose.world_matrices);
            assert_eq!(far_lod.pose_evals_skipped, 5);
            assert!(far_pose.to_render_skin().is_none());
            let (entry_atlas, entry) = far_pose.to_vat_crowd_entry(&Transform::default()).unwrap();
            assert_eq!(entry_atlas, atlas_id);
            assert_eq!(entry.clip_index, 2);

            // Approach back to near -> seamlessly resumes CPU FK on the exact next tick!
            engine = engine
                .edited_candidate(|world| {
                    world.resource_mut::<AnimationLodFocus>().unwrap().points =
                        vec![[0.0, 0.0, 0.0]];
                    Ok(())
                })
                .unwrap();
            engine.step(InputState::default()).unwrap();

            let resumed = engine.world().get::<SkeletonPose>(&rig_id).unwrap();
            assert!(!resumed.vat_promoted);
            assert_ne!(resumed.world_matrices, near_pose.world_matrices);
            assert!(resumed.to_render_skin().is_some());
        }
    }

    #[test]
    fn packed_skeleton_pose_blend_graph_1t_matches_nt_bit_exact() {
        const RIG_COUNT: usize = 8;
        const JOINTS: usize = 16;
        let clips = SharedRigClips::new(BTreeMap::from([
            ("idle".into(), make_chain_clip(JOINTS, 20, 0.1)),
            ("run".into(), make_chain_clip(JOINTS, 20, 0.7)),
        ]));
        let rig = Rig {
            autoplay: None,
            clips,
            clips_asset: None,
        };
        let graph = AnimationBlendGraph {
            root: "loco".into(),
            autoplay: true,
            nodes: BTreeMap::from([
                (
                    "idle".into(),
                    BlendNode::Clip {
                        clip: "idle".into(),
                    },
                ),
                ("run".into(), BlendNode::Clip { clip: "run".into() }),
                (
                    "loco".into(),
                    BlendNode::Blend1d {
                        parameter: "speed".into(),
                        samples: vec![
                            BlendSample {
                                node: "idle".into(),
                                position: 0.0,
                            },
                            BlendSample {
                                node: "run".into(),
                                position: 1.0,
                            },
                        ],
                    },
                ),
            ]),
        };
        let params = AnimationParameters {
            values: BTreeMap::from([("speed".into(), AnimationParameter::Number(0.65))]),
        };
        let skel = make_chain_skeleton(JOINTS);

        let mut entities = BTreeMap::new();
        for i in 0..RIG_COUNT {
            entities.insert(
                rig_uuid(i + 1),
                EntityDef {
                    label: format!("BlendRig-{i}"),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            serde_json::to_value(Transform::default()).unwrap(),
                        ),
                        (RIG.into(), serde_json::to_value(&rig).unwrap()),
                        (SKELETON_POSE.into(), serde_json::to_value(&skel).unwrap()),
                        (
                            ANIMATION_BLEND_GRAPH.into(),
                            serde_json::to_value(&graph).unwrap(),
                        ),
                        (
                            ANIMATION_PARAMETERS.into(),
                            serde_json::to_value(&params).unwrap(),
                        ),
                    ]),
                },
            );
        }
        let scene = Scene {
            schema_version: 1,
            id: rig_uuid(0),
            label: "Packed blend graph rigs".into(),
            entities,
        };

        let make_blend_engine = |parallel: bool| {
            let mut builder = EngineBuilder::new();
            crate::rig::register(&mut builder).unwrap();
            crate::animation_lod::register(&mut builder).unwrap();
            crate::animation_observations::register(&mut builder).unwrap();
            crate::ik::register(&mut builder).unwrap();
            crate::full_body_ik::register(&mut builder).unwrap();
            crate::foot_plant::register(&mut builder).unwrap();
            crate::pose_constraints::register(&mut builder).unwrap();
            crate::animation_machine::register(&mut builder).unwrap();
            crate::animation_blend::register(&mut builder).unwrap();
            crate::animation_controller::register(&mut builder).unwrap();
            crate::root_motion::register(&mut builder).unwrap();
            builder.add_plugin(SkeletonPosePlugin).unwrap();
            if parallel {
                builder
                    .add_parallel_write_system_when(
                        SystemDescriptor::new("test.blend_parallel")
                            .reads(engine_core::system_access::ENTITIES)
                            .reads(ANIMATION_BLEND_GRAPH)
                            .reads(crate::ANIMATION_CONTROLLER)
                            .reads(ANIMATION_PARAMETERS)
                            .reads(crate::ANIMATION_MACHINE)
                            .reads(crate::ANIMATION_MACHINE_STATE)
                            .reads(RIG)
                            .reads(RIG_STATE)
                            .reads(ANIMATION_LOD_STATE)
                            .reads(JOINT)
                            .reads(crate::ROOT_MOTION)
                            .reads(crate::TWO_BONE_IK)
                            .reads(crate::FULL_BODY_IK)
                            .reads(crate::FOOT_PLANT)
                            .reads(crate::FOOT_PLANT_SURFACE)
                            .reads(crate::JOINT_CONSTRAINT)
                            .writes(crate::ANIMATION_OBSERVATIONS)
                            .writes(ANIMATION_BLEND_STATE)
                            .writes(crate::ANIMATION_CONTROLLER_STATE)
                            .writes(crate::ROOT_MOTION_STATE)
                            .writes(crate::TWO_BONE_IK_STATE)
                            .writes(crate::FULL_BODY_IK_STATE)
                            .writes(crate::FOOT_PLANT_STATE)
                            .writes(crate::JOINT_CONSTRAINT_STATE)
                            .writes(SKELETON_POSE)
                            .writes("engine.transform3d@1"),
                        |w, _| w.has_component_type::<AnimationBlendGraph>(),
                        crate::animation_blend::update_parallel,
                    )
                    .unwrap();
            } else {
                builder
                    .add_system(
                        SystemDescriptor::new("test.blend_serial"),
                        |world, ctx: &TickContext| crate::animation_blend::update(world, ctx),
                    )
                    .unwrap();
            }
            builder.build(scene.clone(), 13).unwrap()
        };

        let mut e_par = make_blend_engine(true);
        let mut e_ser = make_blend_engine(false);
        e_par.advance(6, InputState::default()).unwrap();
        e_ser.advance(6, InputState::default()).unwrap();

        for i in 1..=RIG_COUNT {
            let id = rig_uuid(i);
            assert_eq!(
                e_par.world().get::<SkeletonPose>(&id).unwrap(),
                e_ser.world().get::<SkeletonPose>(&id).unwrap()
            );
        }
        assert_eq!(e_par.state_hash().unwrap(), e_ser.state_hash().unwrap());
    }
}
