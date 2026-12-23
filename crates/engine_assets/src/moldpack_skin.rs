//! Deterministic `MOLDPAK1` skeletal pose evaluation, multi-clip animation blending,
//! GPU joint-matrix skinning palettes, and named bone-socket attachments.
//!
//! All transcendental math is routed through `libm` so native and `wasm32-unknown-unknown`
//! builds produce identical bone transforms and skinning palettes under Kiln's determinism policy.

use crate::{MAX_JOINTS, NodeTransform};
use glam::{Mat3, Mat4, Quat, Vec3};
use mold_runtime::{Clip, Frame, PackBone, PackSkin, PackSocket, PoseKey};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Local bone transform in parent-bone space (`translation`, unit XYZW `rotation`, `scale`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BoneLocalTransform {
    pub translation: [f32; 3],
    /// Unit quaternion in XYZW order.
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

impl Default for BoneLocalTransform {
    fn default() -> Self {
        Self {
            translation: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        }
    }
}

impl BoneLocalTransform {
    /// Convert a rigid `mold-runtime` [`Frame`] (translation + row-major 3×3 rotation) into TRS.
    pub fn from_frame(frame: &Frame) -> Result<Self, String> {
        let quat = rot3_row_major_to_quat(&frame.rotation)?;
        if !frame.translation.iter().all(|v| v.is_finite()) {
            return Err("Bone frame translation contains non-finite values".into());
        }
        Ok(Self {
            translation: frame.translation,
            rotation: quat.to_array(),
            scale: [1.0, 1.0, 1.0],
        })
    }

    /// Convert a [`PackBone`]'s rest transform into TRS.
    pub fn from_pack_bone(bone: &PackBone) -> Result<Self, String> {
        let quat = rot3_row_major_to_quat(&bone.rest_rotation)?;
        if !bone.rest_translation.iter().all(|v| v.is_finite()) {
            return Err(format!(
                "PackBone '{}' rest_translation contains non-finite values",
                bone.name
            ));
        }
        Ok(Self {
            translation: bone.rest_translation,
            rotation: quat.to_array(),
            scale: [1.0, 1.0, 1.0],
        })
    }

    /// Column-major 4×4 matrix `T * R * S`.
    #[inline]
    pub fn to_mat4(&self) -> Mat4 {
        Mat4::from_scale_rotation_translation(
            Vec3::from_array(self.scale),
            normalize_quat_array(self.rotation),
            Vec3::from_array(self.translation),
        )
    }

    /// Deterministic linear translation/scale + shortest-arc `libm` quaternion slerp interpolation.
    #[inline]
    pub fn lerp(&self, other: &Self, t: f32) -> Self {
        let alpha = t.clamp(0.0, 1.0);
        let translation = [
            self.translation[0] + (other.translation[0] - self.translation[0]) * alpha,
            self.translation[1] + (other.translation[1] - self.translation[1]) * alpha,
            self.translation[2] + (other.translation[2] - self.translation[2]) * alpha,
        ];
        let scale = [
            self.scale[0] + (other.scale[0] - self.scale[0]) * alpha,
            self.scale[1] + (other.scale[1] - self.scale[1]) * alpha,
            self.scale[2] + (other.scale[2] - self.scale[2]) * alpha,
        ];
        let qa = normalize_quat_array(self.rotation);
        let qb = normalize_quat_array(other.rotation);
        let rotation = slerp_quat(qa, qb, alpha).to_array();
        Self {
            translation,
            rotation,
            scale,
        }
    }
}

/// Convert a row-major orthonormal 3×3 rotation matrix into a normalized [`Quat`].
fn rot3_row_major_to_quat(r: &[[f32; 3]; 3]) -> Result<Quat, String> {
    if !r.iter().flatten().all(|v| v.is_finite()) {
        return Err("Bone rotation matrix contains non-finite values".into());
    }
    let rot3 = Mat3::from_cols_array_2d(&[
        [r[0][0], r[1][0], r[2][0]],
        [r[0][1], r[1][1], r[2][1]],
        [r[0][2], r[1][2], r[2][2]],
    ]);
    let q = Quat::from_mat3(&rot3);
    let len_sq = q.length_squared();
    if !len_sq.is_finite() || len_sq <= 1e-12 {
        return Ok(Quat::IDENTITY);
    }
    Ok(q / len_sq.sqrt())
}

#[inline]
fn normalize_quat_array(raw: [f32; 4]) -> Quat {
    let q = Quat::from_array(raw);
    let len_sq = q.length_squared();
    if !len_sq.is_finite() || len_sq <= 1e-12 {
        Quat::IDENTITY
    } else {
        q / len_sq.sqrt()
    }
}

/// Deterministic shortest-arc quaternion spherical linear interpolation using pinned `libm`.
#[inline]
pub fn slerp_quat(a: Quat, b: Quat, t: f32) -> Quat {
    let alpha = t.clamp(0.0, 1.0);
    let mut dot = a.x * b.x + a.y * b.y + a.z * b.z + a.w * b.w;
    let mut end = b;
    if dot < 0.0 {
        dot = -dot;
        end = Quat::from_xyzw(-b.x, -b.y, -b.z, -b.w);
    }
    if dot > 0.9995 {
        let res = Quat::from_xyzw(
            a.x + (end.x - a.x) * alpha,
            a.y + (end.y - a.y) * alpha,
            a.z + (end.z - a.z) * alpha,
            a.w + (end.w - a.w) * alpha,
        );
        let len_sq = res.length_squared();
        return if len_sq > 1e-12 {
            res / len_sq.sqrt()
        } else {
            Quat::IDENTITY
        };
    }
    let clamped_dot = dot.clamp(-1.0, 1.0);
    let theta_0 = libm::acosf(clamped_dot);
    let sin_theta_0 = libm::sinf(theta_0);
    if sin_theta_0.abs() <= 1e-7 {
        return a;
    }
    let theta = theta_0 * alpha;
    let s0 = libm::sinf(theta_0 - theta) / sin_theta_0;
    let s1 = libm::sinf(theta) / sin_theta_0;
    let res = Quat::from_xyzw(
        a.x * s0 + end.x * s1,
        a.y * s0 + end.y * s1,
        a.z * s0 + end.z * s1,
        a.w * s0 + end.w * s1,
    );
    let len_sq = res.length_squared();
    if len_sq > 1e-12 {
        res / len_sq.sqrt()
    } else {
        Quat::IDENTITY
    }
}

/// Evaluated skeletal pose ready for GPU skinning upload and bone-socket resolution.
#[derive(Clone, Debug, PartialEq)]
pub struct EvaluatedPose {
    /// Local bone transforms in skeleton order.
    pub local_transforms: Vec<BoneLocalTransform>,
    /// Model-space bone world matrices (`M_parent * M_local`, column-major).
    pub world_matrices: Vec<[[f32; 4]; 4]>,
    /// GPU skinning palette matrices (`bone_world * inverse_bind_matrix`, column-major).
    pub skin_matrices: Vec<[[f32; 4]; 4]>,
    /// Evaluated morph-target weights keyed by target name.
    pub morph_weights: BTreeMap<String, f32>,
}

impl EvaluatedPose {
    /// Compute world-space joint matrices (`entity_world * bone_world`) in Kiln's
    /// `RenderSkin::joint_world_matrices` convention.
    pub fn joint_world_matrices_for_entity(
        &self,
        entity_world: [[f32; 4]; 4],
    ) -> Vec<[[f32; 4]; 4]> {
        let root = Mat4::from_cols_array_2d(&entity_world);
        self.world_matrices
            .iter()
            .map(|bone_world| (root * Mat4::from_cols_array_2d(bone_world)).to_cols_array_2d())
            .collect()
    }
}

#[derive(Clone, Debug)]
struct CompiledClipKey {
    time: f32,
    locals: Vec<BoneLocalTransform>,
    morph_weights: BTreeMap<String, f32>,
}

#[derive(Clone, Debug)]
struct CompiledClip {
    duration: f32,
    keys: Vec<CompiledClipKey>,
}

/// Deterministic `MOLDPAK1` skeletal pose evaluator for a [`PackSkin`].
///
/// Validates bone topology, evaluates keyframed clips with `libm` quaternion slerp,
/// propagates hierarchical bone transforms in topological order, and computes both
/// model-space bone transforms and GPU inverse-bind skinning palettes.
#[derive(Clone, Debug)]
pub struct MoldPackPoseEvaluator {
    bone_names: Vec<String>,
    bone_parents: Vec<Option<usize>>,
    eval_order: Vec<usize>,
    rest_locals: Vec<BoneLocalTransform>,
    inverse_bind_matrices: Vec<Mat4>,
    bone_index_by_name: BTreeMap<String, usize>,
    clips: BTreeMap<String, CompiledClip>,
    sockets: BTreeMap<String, PackSocket>,
}

impl MoldPackPoseEvaluator {
    /// Validate and compile a [`PackSkin`] into a reusable pose evaluator.
    pub fn from_pack_skin(skin: &PackSkin) -> Result<Self, String> {
        let bone_count = skin.bones.len();
        if bone_count == 0 || bone_count > MAX_JOINTS {
            return Err(format!(
                "PackSkin bone count {bone_count} outside valid range 1..={MAX_JOINTS}"
            ));
        }

        let mut bone_names = Vec::with_capacity(bone_count);
        let mut bone_parents = Vec::with_capacity(bone_count);
        let mut rest_locals = Vec::with_capacity(bone_count);
        let mut inverse_bind_matrices = Vec::with_capacity(bone_count);
        let mut bone_index_by_name = BTreeMap::new();

        for (idx, bone) in skin.bones.iter().enumerate() {
            let parent = match bone.parent {
                Some(p) => {
                    let p_idx = p as usize;
                    if p_idx >= bone_count || p_idx == idx {
                        return Err(format!(
                            "PackBone '{}' (index {idx}) has invalid parent index {p_idx}",
                            bone.name
                        ));
                    }
                    Some(p_idx)
                }
                None => None,
            };
            let inv_bind = Mat4::from_cols_array(&bone.inverse_bind_matrix);
            if !inv_bind.is_finite() {
                return Err(format!(
                    "PackBone '{}' has non-finite inverse_bind_matrix",
                    bone.name
                ));
            }
            let rest_local = BoneLocalTransform::from_pack_bone(bone)?;
            bone_names.push(bone.name.clone());
            bone_parents.push(parent);
            rest_locals.push(rest_local);
            inverse_bind_matrices.push(inv_bind);
            bone_index_by_name.entry(bone.name.clone()).or_insert(idx);
        }

        let eval_order = topological_bone_order(&bone_parents)?;

        let mut clips = BTreeMap::new();
        for clip in &skin.clips {
            clips.insert(
                clip.name.clone(),
                compile_clip(clip, &rest_locals, bone_count)?,
            );
        }

        let mut sockets = BTreeMap::new();
        for socket in &skin.sockets {
            let bone_idx = socket.bone_index as usize;
            if bone_idx >= bone_count {
                return Err(format!(
                    "PackSocket '{}' references out-of-range bone_index {}",
                    socket.name, socket.bone_index
                ));
            }
            if !socket.local_translation.iter().all(|v| v.is_finite())
                || !socket.local_rotation_quat.iter().all(|v| v.is_finite())
            {
                return Err(format!(
                    "PackSocket '{}' contains non-finite transform values",
                    socket.name
                ));
            }
            sockets.insert(socket.name.clone(), socket.clone());
        }

        Ok(Self {
            bone_names,
            bone_parents,
            eval_order,
            rest_locals,
            inverse_bind_matrices,
            bone_index_by_name,
            clips,
            sockets,
        })
    }

    /// Number of bones in the skeleton.
    #[inline]
    pub fn bone_count(&self) -> usize {
        self.bone_names.len()
    }

    /// Bone names in skeleton index order.
    #[inline]
    pub fn bone_names(&self) -> &[String] {
        &self.bone_names
    }

    /// Look up a bone index by name.
    #[inline]
    pub fn bone_index(&self, name: &str) -> Option<usize> {
        self.bone_index_by_name.get(name).copied()
    }

    /// Sorted list of available animation clip names.
    pub fn clip_names(&self) -> Vec<&str> {
        self.clips.keys().map(String::as_str).collect()
    }

    /// Duration in seconds of a named clip, if present.
    pub fn clip_duration(&self, clip_name: &str) -> Option<f32> {
        self.clips.get(clip_name).map(|c| c.duration)
    }

    /// Authored [`PackSocket`] definitions keyed by socket name.
    #[inline]
    pub fn sockets(&self) -> &BTreeMap<String, PackSocket> {
        &self.sockets
    }

    /// Evaluate the skeleton in its rest pose.
    pub fn evaluate_rest(&self) -> EvaluatedPose {
        self.propagate_pose(&self.rest_locals, BTreeMap::new())
    }

    /// Sample a named animation clip at `time_sec` and evaluate bone world + GPU skin matrices.
    pub fn evaluate_clip(
        &self,
        clip_name: &str,
        time_sec: f32,
        looping: bool,
    ) -> Result<EvaluatedPose, String> {
        let (locals, morphs) = self.sample_clip_locals(clip_name, time_sec, looping)?;
        Ok(self.propagate_pose(&locals, morphs))
    }

    /// Evaluate hierarchical bone world matrices and GPU skinning palette from custom local TRS.
    pub fn evaluate_local_pose(
        &self,
        locals: &[BoneLocalTransform],
        morph_weights: BTreeMap<String, f32>,
    ) -> Result<EvaluatedPose, String> {
        if locals.len() != self.bone_count() {
            return Err(format!(
                "Expected {} bone local transforms, got {}",
                self.bone_count(),
                locals.len()
            ));
        }
        Ok(self.propagate_pose(locals, morph_weights))
    }

    /// Resolve a bone's world transform (`owner_world * bone_world`) by bone name.
    pub fn bone_world_transform(
        &self,
        pose: &EvaluatedPose,
        owner_world: [[f32; 4]; 4],
        bone_name: &str,
    ) -> Option<[[f32; 4]; 4]> {
        let idx = self.bone_index(bone_name)?;
        let bone_world = pose.world_matrices.get(idx)?;
        let m = Mat4::from_cols_array_2d(&owner_world) * Mat4::from_cols_array_2d(bone_world);
        Some(m.to_cols_array_2d())
    }

    /// Resolve an authored [`PackSocket`] or named bone world transform (`owner_world * socket_world`).
    pub fn socket_or_bone_world_transform(
        &self,
        pose: &EvaluatedPose,
        owner_world: [[f32; 4]; 4],
        name: &str,
    ) -> Option<[[f32; 4]; 4]> {
        if let Some(socket) = self.sockets.get(name) {
            let bone_world = pose.world_matrices.get(socket.bone_index as usize)?;
            let socket_local = Mat4::from_rotation_translation(
                normalize_quat_array(socket.local_rotation_quat),
                Vec3::from_array(socket.local_translation),
            );
            let m = Mat4::from_cols_array_2d(&owner_world)
                * Mat4::from_cols_array_2d(bone_world)
                * socket_local;
            return Some(m.to_cols_array_2d());
        }
        self.bone_world_transform(pose, owner_world, name)
    }

    fn sample_clip_locals(
        &self,
        clip_name: &str,
        time_sec: f32,
        looping: bool,
    ) -> Result<(Vec<BoneLocalTransform>, BTreeMap<String, f32>), String> {
        if !time_sec.is_finite() {
            return Err("Animation sample time must be finite".into());
        }
        let clip = self
            .clips
            .get(clip_name)
            .ok_or_else(|| format!("Unknown MOLDPAK1 animation clip '{clip_name}'"))?;
        if clip.keys.is_empty() {
            return Ok((self.rest_locals.clone(), BTreeMap::new()));
        }
        if clip.keys.len() == 1 || clip.duration <= 1e-7 {
            let k = &clip.keys[0];
            return Ok((k.locals.clone(), k.morph_weights.clone()));
        }

        let t = if looping {
            let mut wrapped = time_sec % clip.duration;
            if wrapped < 0.0 {
                wrapped += clip.duration;
            }
            wrapped
        } else {
            time_sec.clamp(0.0, clip.duration)
        };

        let mut prev_idx = 0usize;
        let mut next_idx = clip.keys.len() - 1;
        for i in 0..(clip.keys.len() - 1) {
            if t >= clip.keys[i].time && t <= clip.keys[i + 1].time {
                prev_idx = i;
                next_idx = i + 1;
                break;
            }
        }
        if t < clip.keys[0].time {
            let k = &clip.keys[0];
            return Ok((k.locals.clone(), k.morph_weights.clone()));
        }
        if t >= clip.keys[clip.keys.len() - 1].time {
            let k = &clip.keys[clip.keys.len() - 1];
            return Ok((k.locals.clone(), k.morph_weights.clone()));
        }

        let k0 = &clip.keys[prev_idx];
        let k1 = &clip.keys[next_idx];
        let span = k1.time - k0.time;
        let alpha = if span > 1e-7 {
            ((t - k0.time) / span).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let locals = k0
            .locals
            .iter()
            .zip(&k1.locals)
            .map(|(a, b)| a.lerp(b, alpha))
            .collect();

        let mut morphs = BTreeMap::new();
        for name in k0.morph_weights.keys().chain(k1.morph_weights.keys()) {
            if morphs.contains_key(name) {
                continue;
            }
            let w0 = k0.morph_weights.get(name).copied().unwrap_or(0.0);
            let w1 = k1.morph_weights.get(name).copied().unwrap_or(0.0);
            morphs.insert(name.clone(), w0 + (w1 - w0) * alpha);
        }

        Ok((locals, morphs))
    }

    fn propagate_pose(
        &self,
        locals: &[BoneLocalTransform],
        morph_weights: BTreeMap<String, f32>,
    ) -> EvaluatedPose {
        let bone_count = self.bone_count();
        let mut world_mats = vec![Mat4::IDENTITY; bone_count];
        for &idx in &self.eval_order {
            let local_m = locals[idx].to_mat4();
            world_mats[idx] = match self.bone_parents[idx] {
                Some(parent_idx) => world_mats[parent_idx] * local_m,
                None => local_m,
            };
        }

        let mut world_matrices = Vec::with_capacity(bone_count);
        let mut skin_matrices = Vec::with_capacity(bone_count);
        for (w, inv_bind) in world_mats.iter().zip(&self.inverse_bind_matrices) {
            world_matrices.push(w.to_cols_array_2d());
            skin_matrices.push((*w * *inv_bind).to_cols_array_2d());
        }

        EvaluatedPose {
            local_transforms: locals.to_vec(),
            world_matrices,
            skin_matrices,
            morph_weights,
        }
    }
}

fn topological_bone_order(parents: &[Option<usize>]) -> Result<Vec<usize>, String> {
    let n = parents.len();
    let mut children = vec![Vec::new(); n];
    let mut in_degree = vec![0usize; n];
    let mut ready = BTreeSet::new();

    for (idx, &parent) in parents.iter().enumerate() {
        match parent {
            Some(p) => {
                children[p].push(idx);
                in_degree[idx] = 1;
            }
            None => {
                ready.insert(idx);
            }
        }
    }

    let mut order = Vec::with_capacity(n);
    while let Some(idx) = ready.pop_first() {
        order.push(idx);
        for &child in &children[idx] {
            in_degree[child] -= 1;
            if in_degree[child] == 0 {
                ready.insert(child);
            }
        }
    }

    if order.len() != n {
        return Err("PackSkin bone hierarchy contains a parent cycle".into());
    }
    Ok(order)
}

fn compile_clip(
    clip: &Clip,
    rest_locals: &[BoneLocalTransform],
    bone_count: usize,
) -> Result<CompiledClip, String> {
    let mut sorted_keys: Vec<&PoseKey> = clip.keys.iter().collect();
    for key in &sorted_keys {
        if !key.time.is_finite() || key.time < 0.0 {
            return Err(format!(
                "Clip '{}' contains invalid keyframe time {}",
                clip.name, key.time
            ));
        }
    }
    sorted_keys.sort_by(|a, b| a.time.total_cmp(&b.time));

    let mut keys = Vec::with_capacity(sorted_keys.len());
    for key in sorted_keys {
        let mut locals = rest_locals.to_vec();
        for (idx, frame) in key
            .pose
            .local_transforms
            .iter()
            .take(bone_count)
            .enumerate()
        {
            locals[idx] = BoneLocalTransform::from_frame(frame)?;
        }
        keys.push(CompiledClipKey {
            time: key.time,
            locals,
            morph_weights: key.pose.morph_weights.clone(),
        });
    }

    let duration = keys.last().map_or(0.0, |k| k.time.max(0.0));
    Ok(CompiledClip { duration, keys })
}

/// One weighted clip sample in a multi-clip blend (e.g. `idle ↔ walk ↔ attack`).
#[derive(Clone, Debug, PartialEq)]
pub struct ClipBlendLayer {
    pub clip_name: String,
    pub time_sec: f32,
    pub weight: f32,
    pub looping: bool,
}

#[derive(Clone, Debug)]
struct ActiveClipCursor {
    clip_name: String,
    time_sec: f32,
    looping: bool,
}

#[derive(Clone, Debug)]
struct ActiveCrossfade {
    from: ActiveClipCursor,
    elapsed_sec: f32,
    duration_sec: f32,
}

/// Deterministic multi-clip pose blender & stateful crossfade controller for `MOLDPAK1` rigs.
#[derive(Clone, Debug)]
pub struct MoldPackAnimBlender {
    evaluator: MoldPackPoseEvaluator,
    current: Option<ActiveClipCursor>,
    crossfade: Option<ActiveCrossfade>,
}

impl MoldPackAnimBlender {
    /// Create a blender backed by a validated [`MoldPackPoseEvaluator`].
    pub fn new(evaluator: MoldPackPoseEvaluator) -> Self {
        Self {
            evaluator,
            current: None,
            crossfade: None,
        }
    }

    /// Borrow the underlying pose evaluator.
    #[inline]
    pub fn evaluator(&self) -> &MoldPackPoseEvaluator {
        &self.evaluator
    }

    /// Active target clip name (if playback has been started).
    pub fn active_clip(&self) -> Option<&str> {
        self.current.as_ref().map(|c| c.clip_name.as_str())
    }

    /// Returns `true` while a smooth crossfade transition is active.
    pub fn is_transitioning(&self) -> bool {
        self.crossfade.is_some()
    }

    /// Immediately switch playback to `clip_name` at `t = 0.0`.
    pub fn set_clip(&mut self, clip_name: &str, looping: bool) -> Result<(), String> {
        if self.evaluator.clip_duration(clip_name).is_none() {
            return Err(format!("Unknown MOLDPAK1 animation clip '{clip_name}'"));
        }
        self.current = Some(ActiveClipCursor {
            clip_name: clip_name.to_owned(),
            time_sec: 0.0,
            looping,
        });
        self.crossfade = None;
        Ok(())
    }

    /// Smoothly crossfade from the active clip into `clip_name` over `blend_duration_sec`.
    pub fn transition_to(
        &mut self,
        clip_name: &str,
        blend_duration_sec: f32,
        looping: bool,
    ) -> Result<(), String> {
        if self.evaluator.clip_duration(clip_name).is_none() {
            return Err(format!("Unknown MOLDPAK1 animation clip '{clip_name}'"));
        }
        if !blend_duration_sec.is_finite() || blend_duration_sec <= 1e-6 {
            return self.set_clip(clip_name, looping);
        }
        let prev = self.current.take();
        self.current = Some(ActiveClipCursor {
            clip_name: clip_name.to_owned(),
            time_sec: 0.0,
            looping,
        });
        self.crossfade = prev.map(|from| ActiveCrossfade {
            from,
            elapsed_sec: 0.0,
            duration_sec: blend_duration_sec,
        });
        Ok(())
    }

    /// Advance active playback and any in-flight crossfade by `dt_sec`.
    pub fn advance(&mut self, dt_sec: f32) -> Result<(), String> {
        if !dt_sec.is_finite() || dt_sec < 0.0 {
            return Err("Animation advance dt_sec must be finite and non-negative".into());
        }
        if let Some(cur) = self.current.as_mut() {
            cur.time_sec += dt_sec;
        }
        if let Some(xf) = self.crossfade.as_mut() {
            xf.from.time_sec += dt_sec;
            xf.elapsed_sec += dt_sec;
            if xf.elapsed_sec >= xf.duration_sec {
                self.crossfade = None;
            }
        }
        Ok(())
    }

    /// Evaluate the current playback / crossfade pose.
    pub fn evaluate(&self) -> Result<EvaluatedPose, String> {
        let Some(cur) = self.current.as_ref() else {
            return Ok(self.evaluator.evaluate_rest());
        };
        let Some(xf) = self.crossfade.as_ref() else {
            return self
                .evaluator
                .evaluate_clip(&cur.clip_name, cur.time_sec, cur.looping);
        };
        let alpha = (xf.elapsed_sec / xf.duration_sec).clamp(0.0, 1.0);
        self.crossfade_clips(
            &xf.from.clip_name,
            xf.from.time_sec,
            xf.from.looping,
            &cur.clip_name,
            cur.time_sec,
            cur.looping,
            alpha,
        )
    }

    /// Stateless 2-clip crossfade between `from_clip` and `to_clip` with factor `alpha` in `0..=1`.
    #[allow(clippy::too_many_arguments)]
    pub fn crossfade_clips(
        &self,
        from_clip: &str,
        from_time_sec: f32,
        from_looping: bool,
        to_clip: &str,
        to_time_sec: f32,
        to_looping: bool,
        alpha: f32,
    ) -> Result<EvaluatedPose, String> {
        let a = alpha.clamp(0.0, 1.0);
        self.blend_clips(&[
            ClipBlendLayer {
                clip_name: from_clip.to_owned(),
                time_sec: from_time_sec,
                weight: 1.0 - a,
                looping: from_looping,
            },
            ClipBlendLayer {
                clip_name: to_clip.to_owned(),
                time_sec: to_time_sec,
                weight: a,
                looping: to_looping,
            },
        ])
    }

    /// Deterministically blend any number of weighted clip layers (`idle ↔ walk ↔ attack`)
    /// using normalized shortest-arc quaternion slerp and linear TRS/morph weights.
    pub fn blend_clips(&self, layers: &[ClipBlendLayer]) -> Result<EvaluatedPose, String> {
        let mut active_layers: Vec<(f32, Vec<BoneLocalTransform>, BTreeMap<String, f32>)> =
            Vec::new();
        let mut total_weight = 0.0_f32;

        for layer in layers {
            if !layer.weight.is_finite() || layer.weight < 0.0 {
                return Err(format!(
                    "ClipBlendLayer '{}' weight must be finite and non-negative",
                    layer.clip_name
                ));
            }
            if layer.weight <= 1e-7 {
                continue;
            }
            let (locals, morphs) = self.evaluator.sample_clip_locals(
                &layer.clip_name,
                layer.time_sec,
                layer.looping,
            )?;
            total_weight += layer.weight;
            active_layers.push((layer.weight, locals, morphs));
        }

        if active_layers.is_empty() || total_weight <= 1e-7 {
            return Ok(self.evaluator.evaluate_rest());
        }

        let bone_count = self.evaluator.bone_count();
        let mut blended_locals = active_layers[0].1.clone();
        let mut accum_weight = active_layers[0].0;

        for (weight, locals, _) in active_layers.iter().skip(1) {
            let next_accum = accum_weight + *weight;
            let step_t = (*weight / next_accum).clamp(0.0, 1.0);
            for bone_idx in 0..bone_count {
                blended_locals[bone_idx] = blended_locals[bone_idx].lerp(&locals[bone_idx], step_t);
            }
            accum_weight = next_accum;
        }

        let mut blended_morphs: BTreeMap<String, f32> = BTreeMap::new();
        for (weight, _, morphs) in &active_layers {
            let norm_w = *weight / total_weight;
            for (name, val) in morphs {
                *blended_morphs.entry(name.clone()).or_insert(0.0) += *val * norm_w;
            }
        }

        self.evaluator
            .evaluate_local_pose(&blended_locals, blended_morphs)
    }
}

/// Child asset attachment bound to a named skeleton bone or authored `PackSocket`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BoneSocketAttachment {
    pub owner_id: String,
    pub attachment_id: String,
    pub bone_name: String,
    pub local_offset: NodeTransform,
    pub child_asset_id: String,
}

/// Resolved world transform of a bone-socket attachment for one rendered frame.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedSocketTransform {
    pub owner_id: String,
    pub attachment_id: String,
    pub bone_name: String,
    pub child_asset_id: String,
    pub world_matrix: [[f32; 4]; 4],
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

/// Deterministic registry of bone-socket attachments (weapons, shields, helmets, pauldrons)
/// that track live animated bones on `MOLDPAK1` characters.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MoldPackBoneSockets {
    /// Keyed by `(owner_id, attachment_id)` for deterministic iteration order.
    attachments: BTreeMap<(String, String), BoneSocketAttachment>,
}

impl MoldPackBoneSockets {
    /// Create an empty bone-socket registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of active bone-socket attachments across all owners.
    #[inline]
    pub fn len(&self) -> usize {
        self.attachments.len()
    }

    /// Returns `true` when no attachments are registered.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.attachments.is_empty()
    }

    /// Attach `child_asset_id` to `owner_id`'s named bone or authored `PackSocket`
    /// (`hand_r`, `hand_l`, `back`, `head`, `spine`, `shoulder_l`, `shoulder_r`, etc.).
    pub fn attach_to_bone_socket(
        &mut self,
        owner_id: &str,
        attachment_id: &str,
        bone_name: &str,
        local_offset: NodeTransform,
        child_asset_id: &str,
    ) -> Result<(), String> {
        if owner_id.is_empty() || attachment_id.is_empty() || bone_name.is_empty() {
            return Err("owner_id, attachment_id, and bone_name must be non-empty".into());
        }
        if child_asset_id.is_empty() {
            return Err("child_asset_id must be non-empty".into());
        }
        if !local_offset.translation.iter().all(|v| v.is_finite())
            || !local_offset.rotation.iter().all(|v| v.is_finite())
            || !local_offset.scale.iter().all(|v| v.is_finite())
        {
            return Err("Bone-socket local_offset contains non-finite transform values".into());
        }
        self.attachments.insert(
            (owner_id.to_owned(), attachment_id.to_owned()),
            BoneSocketAttachment {
                owner_id: owner_id.to_owned(),
                attachment_id: attachment_id.to_owned(),
                bone_name: bone_name.to_owned(),
                local_offset,
                child_asset_id: child_asset_id.to_owned(),
            },
        );
        Ok(())
    }

    /// Detach a single attachment from `owner_id`, returning `true` if it existed.
    pub fn detach(&mut self, owner_id: &str, attachment_id: &str) -> bool {
        self.attachments
            .remove(&(owner_id.to_owned(), attachment_id.to_owned()))
            .is_some()
    }

    /// Remove all attachments belonging to `owner_id`.
    pub fn clear_owner(&mut self, owner_id: &str) {
        self.attachments.retain(|(owner, _), _| owner != owner_id);
    }

    /// Deterministically list all attachments registered for `owner_id`.
    pub fn attachments_for_owner(&self, owner_id: &str) -> Vec<&BoneSocketAttachment> {
        self.attachments
            .iter()
            .filter(|((owner, _), _)| owner == owner_id)
            .map(|(_, att)| att)
            .collect()
    }

    /// Resolve a bone or authored `PackSocket` world transform (`owner_world * socket_or_bone_world`).
    pub fn bone_world_transform(
        evaluator: &MoldPackPoseEvaluator,
        pose: &EvaluatedPose,
        owner_world: [[f32; 4]; 4],
        bone_name: &str,
    ) -> Option<[[f32; 4]; 4]> {
        evaluator.socket_or_bone_world_transform(pose, owner_world, bone_name)
    }

    /// Resolve world transforms for every attachment registered on `owner_id` against `pose`.
    pub fn resolve_owner_attachments(
        &self,
        owner_id: &str,
        evaluator: &MoldPackPoseEvaluator,
        pose: &EvaluatedPose,
        owner_world: [[f32; 4]; 4],
    ) -> Vec<ResolvedSocketTransform> {
        let mut resolved = Vec::new();
        for att in self.attachments_for_owner(owner_id) {
            let Some(socket_world) =
                Self::bone_world_transform(evaluator, pose, owner_world, &att.bone_name)
            else {
                continue;
            };
            let local_m = Mat4::from_cols_array_2d(&att.local_offset.matrix());
            let world_m = Mat4::from_cols_array_2d(&socket_world) * local_m;
            if !world_m.is_finite() {
                continue;
            }
            let (scale_vec, rot_q, pos_vec) = world_m.to_scale_rotation_translation();
            let rot = if rot_q.is_finite() && rot_q.length_squared() > 1e-12 {
                (rot_q / rot_q.length_squared().sqrt()).to_array()
            } else {
                [0.0, 0.0, 0.0, 1.0]
            };
            resolved.push(ResolvedSocketTransform {
                owner_id: att.owner_id.clone(),
                attachment_id: att.attachment_id.clone(),
                bone_name: att.bone_name.clone(),
                child_asset_id: att.child_asset_id.clone(),
                world_matrix: world_m.to_cols_array_2d(),
                translation: pos_vec.to_array(),
                rotation: rot,
                scale: scale_vec.to_array(),
            });
        }
        resolved
    }
}
