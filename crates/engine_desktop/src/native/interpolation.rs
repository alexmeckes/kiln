//! Decoupled presentation-side visual interpolation (`alpha` in `0.0..=1.0`) for
//! high-refresh native desktop displays (120–240 Hz) driven by a fixed 60 Hz simulation loop.
//!
//! Strictly presentation-only: captures previous-tick and current-tick visual transforms
//! and camera poses without ever mutating `Engine` / `EngineWorld` or affecting
//! deterministic `state_hash()` / checkpoints.

use engine_core::{
    Engine, EntityHandle, RenderEntity, Skin, SpriteBatches2d, SpriteSkin2d, Transform,
};
use engine_features::{FollowCamera, FollowCameraView, Joint, follow_camera_view};
use engine_runtime::presentation::{
    PresentationMatrices, SpriteBatchesBracket, presentation_matrices_from_cols,
};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

/// Default world-unit displacement threshold per tick above which an entity is treated
/// as teleported and snapped cleanly to its current-tick pose instead of interpolated.
pub const DEFAULT_TELEPORT_DISTANCE_THRESHOLD: f32 = 16.0;

/// Default camera target displacement threshold per tick above which a camera snaps.
pub const DEFAULT_CAMERA_TELEPORT_THRESHOLD: f32 = 16.0;

/// Configuration controlling presentation-side visual interpolation on native desktop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InterpolationConfig {
    /// When `true` (e.g., deterministic capture, scripted playback, or `--fixed-step-only`),
    /// presentation is locked to `alpha = 1.0` and all visual interpolation is skipped.
    pub fixed_step_only: bool,
    /// Maximum single-tick entity translation jump (world units) eligible for interpolation.
    pub teleport_distance_threshold: f32,
    /// Maximum single-tick camera target jump (world units) eligible for interpolation.
    pub camera_teleport_threshold: f32,
}

impl Default for InterpolationConfig {
    fn default() -> Self {
        Self {
            fixed_step_only: false,
            teleport_distance_threshold: DEFAULT_TELEPORT_DISTANCE_THRESHOLD,
            camera_teleport_threshold: DEFAULT_CAMERA_TELEPORT_THRESHOLD,
        }
    }
}

/// Presentation-side local transform snapshot captured at a fixed simulation tick boundary.
#[derive(Clone, Debug, PartialEq)]
pub struct VisualTransform {
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
    pub generation: u64,
    pub version: u64,
    pub parent: Option<String>,
    pub transform_present: bool,
}

impl Default for VisualTransform {
    fn default() -> Self {
        Self {
            translation: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
            generation: 0,
            version: 0,
            parent: None,
            transform_present: false,
        }
    }
}

/// Presentation-side camera snapshot captured at a fixed simulation tick boundary.
#[derive(Clone, Debug, PartialEq)]
pub struct VisualCamera {
    pub view: FollowCameraView,
    pub camera_id: Option<String>,
    pub camera_target: Option<String>,
    pub cut_epoch: u64,
    pub override_active: bool,
    pub protected: bool,
}

/// Telemetry counters for presentation-side visual interpolation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct InterpolationTelemetry {
    pub interpolated_frames: u64,
    pub exact_frames: u64,
    pub snapped_entities: u64,
    pub camera_snaps: u64,
}

/// Compute presentation interpolation factor `alpha` in `0.0..=1.0` from the fixed-step
/// accumulator. Returns `1.0` whenever `fixed_step_only` or `paused` is active so headless,
/// scripted, and deterministic capture modes always render exact tick boundaries.
#[inline]
pub fn compute_alpha(
    accumulator: Duration,
    fixed_dt: f64,
    fixed_step_only: bool,
    paused: bool,
) -> f32 {
    if fixed_step_only || paused || !fixed_dt.is_finite() || fixed_dt <= 0.0 {
        return 1.0;
    }
    (accumulator.as_secs_f64() / fixed_dt).clamp(0.0, 1.0) as f32
}

#[inline]
pub fn lerp_f32(a: f32, b: f32, alpha: f32) -> f32 {
    if alpha <= 0.0 {
        a
    } else if alpha >= 1.0 {
        b
    } else {
        a + (b - a) * alpha
    }
}

#[inline]
pub fn lerp_vec3(a: [f32; 3], b: [f32; 3], alpha: f32) -> [f32; 3] {
    if alpha <= 0.0 {
        return a;
    }
    if alpha >= 1.0 {
        return b;
    }
    [
        a[0] + (b[0] - a[0]) * alpha,
        a[1] + (b[1] - a[1]) * alpha,
        a[2] + (b[2] - a[2]) * alpha,
    ]
}

#[inline]
fn normalize_quat(q: [f32; 4]) -> [f32; 4] {
    let len_sq = q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3];
    if !len_sq.is_finite() || len_sq <= 1e-12 {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let inv = len_sq.sqrt().recip();
    [q[0] * inv, q[1] * inv, q[2] * inv, q[3] * inv]
}

/// Spherical linear interpolation (`slerp`) between two `[x, y, z, w]` quaternions with
/// shortest-arc hemisphere check (`dot < 0` negates the target quaternion).
pub fn slerp_quat(a: [f32; 4], b: [f32; 4], alpha: f32) -> [f32; 4] {
    let qa = normalize_quat(a);
    let mut qb = normalize_quat(b);
    if alpha <= 0.0 {
        return qa;
    }
    if alpha >= 1.0 {
        return qb;
    }
    let mut dot = qa[0] * qb[0] + qa[1] * qb[1] + qa[2] * qb[2] + qa[3] * qb[3];
    if dot < 0.0 {
        qb = [-qb[0], -qb[1], -qb[2], -qb[3]];
        dot = -dot;
    }
    // Nearly identical orientations: normalized linear blend avoids sin(theta) -> 0 cancellation.
    if dot > 0.9995 {
        return normalize_quat([
            qa[0] + (qb[0] - qa[0]) * alpha,
            qa[1] + (qb[1] - qa[1]) * alpha,
            qa[2] + (qb[2] - qa[2]) * alpha,
            qa[3] + (qb[3] - qa[3]) * alpha,
        ]);
    }
    let theta = dot.clamp(-1.0, 1.0).acos();
    let sin_theta = theta.sin();
    let w0 = ((1.0 - alpha) * theta).sin() / sin_theta;
    let w1 = (alpha * theta).sin() / sin_theta;
    normalize_quat([
        w0 * qa[0] + w1 * qb[0],
        w0 * qa[1] + w1 * qb[1],
        w0 * qa[2] + w1 * qb[2],
        w0 * qa[3] + w1 * qb[3],
    ])
}

#[inline]
fn shortest_angle(delta: f32) -> f32 {
    if delta > -std::f32::consts::PI && delta <= std::f32::consts::PI {
        return delta;
    }
    (delta + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI
}

#[inline]
fn distance_sq(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let dz = b[2] - a[2];
    dx * dx + dy * dy + dz * dz
}

#[inline]
fn within_teleport_threshold(a: [f32; 3], b: [f32; 3], threshold: f32) -> bool {
    if !threshold.is_finite() || threshold <= 0.0 {
        return false;
    }
    let d2 = distance_sq(a, b);
    d2.is_finite() && d2 <= threshold * threshold
}

/// Interpolate a single local `VisualTransform` pair, snapping cleanly to `curr` when
/// generation/version/parent changed, teleport threshold is exceeded, or `alpha >= 1.0`.
pub fn interpolate_transform(
    prev: &VisualTransform,
    curr: &VisualTransform,
    alpha: f32,
    teleport_threshold: f32,
) -> (VisualTransform, bool) {
    if alpha >= 1.0
        || prev.transform_present != curr.transform_present
        || prev.generation != curr.generation
        || prev.version != curr.version
        || prev.parent != curr.parent
        || !within_teleport_threshold(prev.translation, curr.translation, teleport_threshold)
    {
        return (curr.clone(), false);
    }
    if alpha <= 0.0 {
        return (prev.clone(), true);
    }
    (
        VisualTransform {
            translation: lerp_vec3(prev.translation, curr.translation, alpha),
            rotation: slerp_quat(prev.rotation, curr.rotation, alpha),
            scale: lerp_vec3(prev.scale, curr.scale, alpha),
            generation: curr.generation,
            version: curr.version,
            parent: curr.parent.clone(),
            transform_present: curr.transform_present,
        },
        true,
    )
}

/// Interpolate a presentation camera pose, snapping cleanly on camera cut, projection change,
/// obstruction protection, target discontinuity, or camera teleport beyond `teleport_threshold`.
pub fn interpolate_camera_view(
    prev: &VisualCamera,
    curr: &VisualCamera,
    alpha: f32,
    teleport_threshold: f32,
) -> (FollowCameraView, bool) {
    if alpha >= 1.0
        || prev.cut_epoch != curr.cut_epoch
        || prev.protected
        || curr.protected
        || prev.view.projection != curr.view.projection
        || (!prev.override_active
            && !curr.override_active
            && (prev.camera_id != curr.camera_id || prev.camera_target != curr.camera_target))
        || !within_teleport_threshold(prev.view.target, curr.view.target, teleport_threshold)
    {
        return (curr.view.clone(), false);
    }
    if alpha <= 0.0 {
        return (prev.view.clone(), true);
    }
    let a = &prev.view;
    let b = &curr.view;
    let distance = if prev.override_active || curr.override_active {
        lerp_f32(a.distance, b.distance, alpha)
    } else {
        lerp_f32(a.distance, b.distance, alpha).min(b.distance)
    };
    (
        FollowCameraView {
            target: lerp_vec3(a.target, b.target, alpha),
            yaw: a.yaw + shortest_angle(b.yaw - a.yaw) * alpha,
            pitch: lerp_f32(a.pitch, b.pitch, alpha),
            distance,
            fov_y: lerp_f32(a.fov_y, b.fov_y, alpha),
            projection: b.projection,
            ortho_height: lerp_f32(a.ortho_height, b.ortho_height, alpha),
            near: b.near,
            far: b.far,
        },
        true,
    )
}

/// Compose column-major 4x4 TRS matrix (`m[col][row]`), matching `glam::Mat4::from_scale_rotation_translation`.
#[inline]
fn mat4_from_trs(scale: [f32; 3], rot: [f32; 4], trans: [f32; 3]) -> [[f32; 4]; 4] {
    let [x, y, z, w] = normalize_quat(rot);
    let x2 = x + x;
    let y2 = y + y;
    let z2 = z + z;
    let xx = x * x2;
    let xy = x * y2;
    let xz = x * z2;
    let yy = y * y2;
    let yz = y * z2;
    let zz = z * z2;
    let wx = w * x2;
    let wy = w * y2;
    let wz = w * z2;

    let [sx, sy, sz] = scale;
    [
        [(1.0 - (yy + zz)) * sx, (xy + wz) * sx, (xz - wy) * sx, 0.0],
        [(xy - wz) * sy, (1.0 - (xx + zz)) * sy, (yz + wx) * sy, 0.0],
        [(xz + wy) * sz, (yz - wx) * sz, (1.0 - (xx + yy)) * sz, 0.0],
        [trans[0], trans[1], trans[2], 1.0],
    ]
}

#[inline]
fn mat4_mul(a: [[f32; 4]; 4], b: [[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut out = [[0.0f32; 4]; 4];
    for col in 0..4 {
        for row in 0..4 {
            out[col][row] = a[0][row] * b[col][0]
                + a[1][row] * b[col][1]
                + a[2][row] * b[col][2]
                + a[3][row] * b[col][3];
        }
    }
    out
}

/// Extract `(translation, rotation, scale)` from a column-major TRS world matrix for
/// inspection fields on `RenderEntity` (the composed `world_matrix` remains authoritative).
fn mat4_to_trs(m: [[f32; 4]; 4]) -> ([f32; 3], [f32; 4], [f32; 3]) {
    let trans = [m[3][0], m[3][1], m[3][2]];
    let det = m[0][0] * (m[1][1] * m[2][2] - m[2][1] * m[1][2])
        - m[1][0] * (m[0][1] * m[2][2] - m[2][1] * m[0][2])
        + m[2][0] * (m[0][1] * m[1][2] - m[1][1] * m[0][2]);
    let len3 = |c: [f32; 4]| (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt();
    let sx = len3(m[0]) * if det < 0.0 { -1.0 } else { 1.0 };
    let sy = len3(m[1]);
    let sz = len3(m[2]);
    let scale = [sx, sy, sz];
    if sx.abs() <= 1e-8 || sy.abs() <= 1e-8 || sz.abs() <= 1e-8 {
        return (trans, [0.0, 0.0, 0.0, 1.0], scale);
    }
    let inv_x = 1.0 / sx;
    let inv_y = 1.0 / sy;
    let inv_z = 1.0 / sz;
    let r00 = m[0][0] * inv_x;
    let r10 = m[0][1] * inv_x;
    let r20 = m[0][2] * inv_x;
    let r01 = m[1][0] * inv_y;
    let r11 = m[1][1] * inv_y;
    let r21 = m[1][2] * inv_y;
    let r02 = m[2][0] * inv_z;
    let r12 = m[2][1] * inv_z;
    let r22 = m[2][2] * inv_z;

    let trace = r00 + r11 + r22;
    let q = if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        [(r21 - r12) / s, (r02 - r20) / s, (r10 - r01) / s, 0.25 * s]
    } else if r00 > r11 && r00 > r22 {
        let s = (1.0 + r00 - r11 - r22).sqrt() * 2.0;
        [0.25 * s, (r01 + r10) / s, (r02 + r20) / s, (r21 - r12) / s]
    } else if r11 > r22 {
        let s = (1.0 + r11 - r00 - r22).sqrt() * 2.0;
        [(r01 + r10) / s, 0.25 * s, (r12 + r21) / s, (r02 - r20) / s]
    } else {
        let s = (1.0 + r22 - r00 - r11).sqrt() * 2.0;
        [(r02 + r20) / s, (r12 + r21) / s, 0.25 * s, (r10 - r01) / s]
    };
    (trans, normalize_quat(q), scale)
}

fn planar_matrix_from_mat4(m: [[f32; 4]; 4]) -> Result<[[f32; 3]; 3], String> {
    if m.iter()
        .flatten()
        .any(|v| !v.is_finite() || v.abs() > 100000.0)
        || m[0][2].abs() > 1e-6
        || m[1][2].abs() > 1e-6
        || m[2][0].abs() > 1e-6
        || m[2][1].abs() > 1e-6
        || m[0][3] != 0.0
        || m[1][3] != 0.0
        || m[2][3] != 0.0
        || m[3][3] != 1.0
        || m[2][2].abs() < 1e-6
    {
        return Err(
            "Sprite skin needs bounded invertible planar XY frames (Z rotation only)".into(),
        );
    }
    let p = [
        [m[0][0], m[0][1], 0.0],
        [m[1][0], m[1][1], 0.0],
        [m[3][0], m[3][1], 1.0],
    ];
    let det = p[0][0] * p[1][1] - p[0][1] * p[1][0];
    if !det.is_finite() || det.abs() <= 1e-6 {
        return Err("Sprite skin planar frame is singular or out of bounds".into());
    }
    Ok(p)
}

const MISSING_SLOT: usize = usize::MAX;

/// Compact `Copy` per-entity local transform stored in dense presentation-index-aligned SoA arrays.
#[derive(Clone, Copy, Debug, PartialEq)]
struct DenseVisualTransform {
    translation: [f32; 3],
    rotation: [f32; 4],
    scale: [f32; 3],
    generation: u64,
    version: u64,
    parent_slot: Option<usize>,
    transform_present: bool,
    /// `false` when the entity did not exist in the previous tick (newly spawned).
    existed: bool,
}

impl Default for DenseVisualTransform {
    fn default() -> Self {
        Self {
            translation: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
            generation: 0,
            version: 0,
            parent_slot: None,
            transform_present: false,
            existed: false,
        }
    }
}

impl DenseVisualTransform {
    #[inline]
    fn from_world_slot(
        world: &engine_core::EngineWorld,
        id: &str,
        handle: Option<EntityHandle>,
        id_to_slot: &BTreeMap<String, usize>,
    ) -> Self {
        let view = handle
            .and_then(|h| world.entity_view_by_handle(h))
            .or_else(|| world.entity_view(id));
        if let Some(view) = view {
            let transform = view.get::<Transform>();
            let t = transform.cloned().unwrap_or_default();
            let parent_slot = view
                .parent()
                .map(|p| id_to_slot.get(p).copied().unwrap_or(MISSING_SLOT));
            Self {
                translation: t.translation,
                rotation: t.rotation,
                scale: t.scale,
                generation: view.generation(),
                version: world.presentation_entity_version(id).unwrap_or(0),
                parent_slot,
                transform_present: transform.is_some(),
                existed: true,
            }
        } else {
            Self::default()
        }
    }

    #[inline]
    fn interpolate_pair(
        prev: Self,
        curr: Self,
        alpha: f32,
        teleport_threshold: f32,
    ) -> (Self, bool) {
        if alpha >= 1.0
            || !prev.existed
            || !curr.existed
            || prev.transform_present != curr.transform_present
            || prev.generation != curr.generation
            || prev.version != curr.version
            || prev.parent_slot != curr.parent_slot
            || !within_teleport_threshold(prev.translation, curr.translation, teleport_threshold)
        {
            return (curr, false);
        }
        if alpha <= 0.0 {
            return (prev, true);
        }
        (
            Self {
                translation: lerp_vec3(prev.translation, curr.translation, alpha),
                rotation: slerp_quat(prev.rotation, curr.rotation, alpha),
                scale: lerp_vec3(prev.scale, curr.scale, alpha),
                generation: curr.generation,
                version: curr.version,
                parent_slot: curr.parent_slot,
                transform_present: curr.transform_present,
                existed: true,
            },
            true,
        )
    }
}

/// Dense presentation-slot topology rebuilt ONLY when entity topology or world swaps change.
#[derive(Clone, Default)]
struct DenseTopology {
    world_instance_id: u64,
    world_swap_epoch: u64,
    topology_epoch: u64,
    reset_epoch: u64,
    scene_id: String,
    /// Entity IDs aligned 1:1 with `engine.presentation_ref()`.
    ids: Vec<String>,
    /// Cached `EntityHandle` per slot for O(1) lookup without string hashing.
    handles: Vec<Option<EntityHandle>>,
    /// Entity ID -> slot index (only built/queried on topology change or camera/skin setup).
    id_to_slot: BTreeMap<String, usize>,
    /// Parent slot index per entity (`Some(MISSING_SLOT)` if parent missing).
    parent_slot: Vec<Option<usize>>,
    /// Direct child slots per entity for O(K) dirty subtree propagation.
    children: Vec<Vec<usize>>,
    /// Optional `Joint` ownership per slot (only populated when `has_joints` is true).
    has_joints: bool,
    joint_owners: Vec<Option<Joint>>,
    joint_rig_slot: Vec<Option<usize>>,
    /// Skinned meshes: `(entity_slot, joint_slots)` and reverse adjacency.
    has_skins: bool,
    skins: Vec<(usize, Vec<usize>)>,
    skin_by_slot: Vec<Option<usize>>,
    joint_to_skins: Vec<Vec<usize>>,
    /// Sprite skins: `(entity_slot, bone_slots)` and reverse adjacency.
    has_sprite_skins: bool,
    sprite_skins: Vec<(usize, Vec<usize>)>,
    sprite_skin_by_slot: Vec<Option<usize>>,
    bone_to_sprite_skins: Vec<Vec<usize>>,
    /// Per-slot continuity override set to `false` if a skin/joint binding changed across topology.
    binding_continuous: Vec<bool>,
}

impl DenseTopology {
    #[inline]
    fn matches_engine(&self, engine: &Engine) -> bool {
        let world = engine.world();
        let hot_len = engine.presentation_hot_world_matrices().len();
        let row_count = if hot_len == world.entity_count() {
            hot_len
        } else {
            engine.presentation_ref().len()
        };
        self.world_instance_id == world.world_instance_id()
            && self.world_swap_epoch == world.world_swap_epoch()
            && self.topology_epoch == world.topology_epoch()
            && self.reset_epoch == world.presentation_reset_epoch()
            && self.scene_id == world.scene_id()
            && self.ids.len() == row_count
    }

    fn rebuild(&mut self, engine: &Engine) {
        let world = engine.world();
        let src = engine.presentation_ref();
        let n = src.len();
        self.world_instance_id = world.world_instance_id();
        self.world_swap_epoch = world.world_swap_epoch();
        self.topology_epoch = world.topology_epoch();
        self.reset_epoch = world.presentation_reset_epoch();
        self.scene_id.clear();
        self.scene_id.push_str(world.scene_id());

        self.ids.clear();
        self.ids.reserve(n);
        self.handles.clear();
        self.handles.reserve(n);
        self.id_to_slot.clear();
        for (slot, row) in src.iter().enumerate() {
            self.ids.push(row.id.clone());
            self.handles.push(world.entity_handle(&row.id));
            self.id_to_slot.insert(row.id.clone(), slot);
        }

        self.parent_slot.clear();
        self.parent_slot.resize(n, None);
        self.children.clear();
        self.children.resize_with(n, Vec::new);
        for slot in 0..n {
            let parent = self.handles[slot]
                .and_then(|h| world.parent_by_handle(h))
                .or_else(|| world.parent(&self.ids[slot]));
            if let Some(p_id) = parent {
                if let Some(&p_slot) = self.id_to_slot.get(p_id) {
                    self.parent_slot[slot] = Some(p_slot);
                    self.children[p_slot].push(slot);
                } else {
                    self.parent_slot[slot] = Some(MISSING_SLOT);
                }
            }
        }

        self.has_joints = world.has_component_type::<Joint>();
        self.joint_owners.clear();
        self.joint_rig_slot.clear();
        if self.has_joints {
            self.joint_owners.resize(n, None);
            self.joint_rig_slot.resize(n, None);
            for (id, joint) in world.iter::<Joint>() {
                if let Some(&slot) = self.id_to_slot.get(id) {
                    let rig_slot = self
                        .id_to_slot
                        .get(&joint.rig)
                        .copied()
                        .unwrap_or(MISSING_SLOT);
                    self.joint_owners[slot] = Some(joint.clone());
                    self.joint_rig_slot[slot] = Some(rig_slot);
                }
            }
        }

        self.has_skins = world.has_component_type::<Skin>();
        self.skins.clear();
        self.skin_by_slot.clear();
        self.joint_to_skins.clear();
        if self.has_skins {
            self.skin_by_slot.resize(n, None);
            self.joint_to_skins.resize_with(n, Vec::new);
            for (id, skin) in world.iter::<Skin>() {
                if let Some(&slot) = self.id_to_slot.get(id) {
                    let skin_idx = self.skins.len();
                    let mut joint_slots = Vec::with_capacity(skin.joints.len());
                    for jid in &skin.joints {
                        let js = self.id_to_slot.get(jid).copied().unwrap_or(MISSING_SLOT);
                        joint_slots.push(js);
                        if js != MISSING_SLOT {
                            self.joint_to_skins[js].push(slot);
                        }
                    }
                    self.skin_by_slot[slot] = Some(skin_idx);
                    self.skins.push((slot, joint_slots));
                }
            }
        }

        self.has_sprite_skins = world.has_component_type::<SpriteSkin2d>();
        self.sprite_skins.clear();
        self.sprite_skin_by_slot.clear();
        self.bone_to_sprite_skins.clear();
        if self.has_sprite_skins {
            self.sprite_skin_by_slot.resize(n, None);
            self.bone_to_sprite_skins.resize_with(n, Vec::new);
            for (id, skin) in world.iter::<SpriteSkin2d>() {
                if let Some(&slot) = self.id_to_slot.get(id) {
                    let skin_idx = self.sprite_skins.len();
                    let mut bone_slots = Vec::with_capacity(skin.bones.len());
                    for bone in &skin.bones {
                        let bs = self
                            .id_to_slot
                            .get(&bone.entity)
                            .copied()
                            .unwrap_or(MISSING_SLOT);
                        bone_slots.push(bs);
                        if bs != MISSING_SLOT {
                            self.bone_to_sprite_skins[bs].push(slot);
                        }
                    }
                    self.sprite_skin_by_slot[slot] = Some(skin_idx);
                    self.sprite_skins.push((slot, bone_slots));
                }
            }
        }

        self.binding_continuous.clear();
        self.binding_continuous.resize(n, true);
    }
}

fn capture_camera(world: &engine_core::EngineWorld) -> Option<VisualCamera> {
    let (camera_id, camera_target) = if world.has_component_type::<FollowCamera>() {
        match world
            .iter::<FollowCamera>()
            .find(|(_, camera)| camera.enabled)
        {
            Some((id, camera)) => (Some(id.to_owned()), Some(camera.target.clone())),
            None => (None, None),
        }
    } else {
        (None, None)
    };
    let override_active =
        engine_features::camera_composition_observation(world).is_some_and(|state| {
            state.output.is_some() && (state.active.is_some() || state.blend.is_some())
        });
    let cut_epoch = engine_features::camera_composition_cut(world);
    let protected = engine_features::camera_composition_obstruction_active(world);
    follow_camera_view(world)
        .ok()
        .flatten()
        .map(|view| VisualCamera {
            view,
            camera_id,
            camera_target,
            cut_epoch,
            override_active,
            protected,
        })
}

fn capture_sprite_batches(
    world: &engine_core::EngineWorld,
    previous_batches: Option<&Arc<SpriteBatches2d>>,
) -> Option<Arc<SpriteBatches2d>> {
    world.sprite_batches().map(|live| {
        if let Some(prev) = previous_batches
            && prev.as_ref() == live
        {
            Arc::clone(prev)
        } else {
            Arc::new(live.clone())
        }
    })
}

#[inline]
fn unflatten_mat4(m: [f32; 16]) -> [[f32; 4]; 4] {
    [
        [m[0], m[1], m[2], m[3]],
        [m[4], m[5], m[6], m[7]],
        [m[8], m[9], m[10], m[11]],
        [m[12], m[13], m[14], m[15]],
    ]
}

#[inline]
fn entity_world_mat(entity: &RenderEntity) -> [[f32; 4]; 4] {
    entity
        .world_matrix
        .unwrap_or_else(|| mat4_from_trs(entity.scale, entity.rotation, entity.translation))
}

/// Presentation-side visual interpolator for native desktop high-refresh rendering.
///
/// Captures dense index/handle-aligned `prev` vs `curr` tick transform arrays strictly outside
/// simulation state, updates only `K` dirty entities per tick from
/// `Engine::last_presentation_dirty_indices()`, interpolates only moving/dependent entities
/// (`lerp` translation/scale + shortest-arc `slerp` rotation) with zero static-entity ULP drift
/// and zero steady-state `RenderEntity` clones, and snaps cleanly on entity spawn, teleport
/// discontinuities, scene load/reset, or `fixed_step_only` mode.
#[derive(Default)]
pub struct DesktopVisualInterpolator {
    topology: DenseTopology,
    has_prev: bool,
    has_curr: bool,
    prev_tick: u64,
    prev_reset_epoch: u64,
    prev_scene_id: String,
    prev_camera: Option<VisualCamera>,
    prev_sprite_batches: Option<Arc<SpriteBatches2d>>,
    curr_tick: u64,
    curr_epoch: u64,
    curr_reset_epoch: u64,
    curr_scene_id: String,
    curr_camera: Option<VisualCamera>,
    curr_sprite_batches: Option<Arc<SpriteBatches2d>>,
    /// Dense SoA previous-tick local transforms (length N, aligned with `topology.ids`).
    prev_transforms: Vec<DenseVisualTransform>,
    /// Dense SoA current-tick local transforms (length N, aligned with `topology.ids`).
    curr_transforms: Vec<DenseVisualTransform>,
    /// Slots whose `prev_transforms[i]` may differ from `curr_transforms[i]` on this tick.
    tick_changed_slots: Vec<usize>,
    /// Slots needing interpolation on the current tick (moving slots + descendants + dependent skins),
    /// ordered topologically (parents before children) for O(K) world-matrix composition.
    active_interp_slots: Vec<usize>,
    /// Continuity flag per `active_interp_slots` entry (computed once per tick in `observe`).
    active_interp_continuous: Vec<bool>,
    /// Number of snapped entities in the current tick bracket.
    snapped_entities_per_tick: u64,
    config: InterpolationConfig,
    /// Persistent presentation entity buffer updated in O(K) without full-scene cloning.
    reusable_entities: Vec<RenderEntity>,
    reusable_valid: bool,
    reusable_tick: u64,
    reusable_pres_rev: u64,
    /// Slots in `reusable_entities` currently holding sub-tick interpolated poses.
    reusable_modified_slots: Vec<usize>,
    /// Slots changed in `engine.presentation_ref()` since `reusable_entities` last synced.
    pending_src_dirty_slots: Vec<usize>,
    pending_src_full_sync: bool,
    /// `true` when every tick observed since `reusable_entities` last synced only patched
    /// transforms (`full_rebuilt_last_step == 0 && modifiers_run_last_step == 0` and
    /// `full_passes` unchanged), allowing O(K) sync directly from `Engine::presentation_hot_*`
    /// without materializing or touching cold ~600B `RenderEntity` rows.
    pending_src_transform_only: bool,
    last_observed_full_passes: u64,
    /// Tracking relative to the previous `sample_entities*` call for exact `RetainedScene` dirty hints
    /// even across `interpolated <-> exact` tick boundaries.
    last_sample_topo_key: Option<(u64, u64, u64, u64)>,
    last_sample_pres_rev: u64,
    last_sample_modified_slots: Vec<usize>,
    pending_emitted_src_dirty: Vec<usize>,
    pending_emitted_full_sync: bool,
    last_dirty_indices: Vec<usize>,
    last_dirty_exact: bool,
    last_sample_interpolated: bool,
    telemetry: InterpolationTelemetry,
    /// Reusable O(1) generation-stamped scratch arrays (zero steady-state heap allocations).
    scratch_stamp: u32,
    slot_stamp: Vec<u32>,
    slot_local_idx: Vec<usize>,
    scratch_queue: Vec<usize>,
    scratch_chain: Vec<usize>,
    scratch_local_poses: Vec<DenseVisualTransform>,
    scratch_world_mats: Vec<[[f32; 4]; 4]>,
    #[cfg(test)]
    pub(crate) render_entity_clones: u64,
    #[cfg(test)]
    pub(crate) hot_soa_sync_updates: u64,
    #[cfg(test)]
    pub(crate) interpolated_entity_updates: u64,
}

impl DesktopVisualInterpolator {
    pub fn new(config: InterpolationConfig) -> Self {
        Self {
            config,
            ..Default::default()
        }
    }

    pub fn config(&self) -> InterpolationConfig {
        self.config
    }

    pub fn telemetry(&self) -> InterpolationTelemetry {
        self.telemetry
    }

    /// `true` when the most recent `sample_entities*` call returned an interpolated
    /// sub-tick slice rather than borrowing `engine.presentation_ref()` directly.
    pub fn last_sample_interpolated(&self) -> bool {
        self.last_sample_interpolated
    }

    /// Exact entity indices whose transforms or presentation fields changed relative to
    /// the previous `sample_entities*` call (`None` when topology changed or a full rebuild occurred).
    pub fn last_dirty_indices(&self) -> Option<&[usize]> {
        self.last_dirty_exact
            .then_some(self.last_dirty_indices.as_slice())
    }

    pub fn prev_camera(&self) -> Option<&VisualCamera> {
        self.has_prev.then_some(self.prev_camera.as_ref()).flatten()
    }

    pub fn curr_camera(&self) -> Option<&VisualCamera> {
        self.has_curr.then_some(self.curr_camera.as_ref()).flatten()
    }

    #[inline]
    fn next_stamp(&mut self, n: usize) -> u32 {
        if self.slot_stamp.len() != n {
            self.slot_stamp.resize(n, 0);
            self.slot_local_idx.resize(n, 0);
        }
        self.scratch_stamp = self.scratch_stamp.wrapping_add(1);
        if self.scratch_stamp == 0 {
            self.slot_stamp.fill(0);
            self.scratch_stamp = 1;
        }
        self.scratch_stamp
    }

    fn slot_continuous(&self, slot: usize, threshold: f32) -> bool {
        let n = self.curr_transforms.len();
        if slot >= n {
            return false;
        }
        let mut cursor = Some(slot);
        for _ in 0..=n {
            let Some(cur) = cursor else {
                return true;
            };
            if cur == MISSING_SLOT || cur >= n {
                return false;
            }
            if !self.topology.binding_continuous[cur] {
                return false;
            }
            let a = self.prev_transforms[cur];
            let b = self.curr_transforms[cur];
            if !a.existed
                || !b.existed
                || a.transform_present != b.transform_present
                || a.generation != b.generation
                || a.version != b.version
                || a.parent_slot != b.parent_slot
                || !within_teleport_threshold(a.translation, b.translation, threshold)
            {
                return false;
            }
            if self.topology.has_joints
                && let Some(rig_slot) = self.topology.joint_rig_slot[cur]
            {
                if rig_slot == MISSING_SLOT || rig_slot >= n {
                    return false;
                }
                let ra = self.prev_transforms[rig_slot];
                let rb = self.curr_transforms[rig_slot];
                if !ra.existed
                    || !rb.existed
                    || ra.generation != rb.generation
                    || ra.version != rb.version
                    || !within_teleport_threshold(ra.translation, rb.translation, threshold)
                {
                    return false;
                }
            }
            cursor = b.parent_slot;
        }
        false
    }

    /// Recompute `active_interp_slots` (topologically ordered) and `active_interp_continuous`
    /// in O(K) from `self.tick_changed_slots` (where K is the number of moving/dependent slots).
    fn rebuild_active_interp_set(&mut self) {
        let n = self.curr_transforms.len();
        self.active_interp_slots.clear();
        self.active_interp_continuous.clear();
        self.snapped_entities_per_tick = 0;
        if !self.has_prev || n == 0 {
            return;
        }
        let threshold = self.config.teleport_distance_threshold;
        let mark_stamp = self.next_stamp(n);
        self.scratch_queue.clear();

        // Seed BFS with every changed slot whose transform/continuity actually changed.
        for &slot in &self.tick_changed_slots {
            if slot < n
                && self.slot_stamp[slot] != mark_stamp
                && (self.prev_transforms[slot] != self.curr_transforms[slot]
                    || !self.topology.binding_continuous[slot])
            {
                self.slot_stamp[slot] = mark_stamp;
                self.scratch_queue.push(slot);
            }
        }

        // Propagate to all children and dependent skins/sprite-skins in O(K).
        let mut head = 0usize;
        while head < self.scratch_queue.len() {
            let cur = self.scratch_queue[head];
            head += 1;
            for &child in &self.topology.children[cur] {
                if self.slot_stamp[child] != mark_stamp {
                    self.slot_stamp[child] = mark_stamp;
                    self.scratch_queue.push(child);
                }
            }
            if self.topology.has_skins {
                for &skin_entity in &self.topology.joint_to_skins[cur] {
                    if self.slot_stamp[skin_entity] != mark_stamp {
                        self.slot_stamp[skin_entity] = mark_stamp;
                        self.scratch_queue.push(skin_entity);
                    }
                }
            }
            if self.topology.has_sprite_skins {
                for &skin_entity in &self.topology.bone_to_sprite_skins[cur] {
                    if self.slot_stamp[skin_entity] != mark_stamp {
                        self.slot_stamp[skin_entity] = mark_stamp;
                        self.scratch_queue.push(skin_entity);
                    }
                }
            }
        }

        if self.scratch_queue.is_empty() {
            return;
        }

        // Order active slots so every active parent appears before its active children.
        let active_stamp = mark_stamp;
        let emitted_stamp = self.next_stamp(n);
        // Re-mark active set using `slot_local_idx` as membership tag (`active_tag = 1` vs `0`).
        // Actually use two separate passes: first collect into `active_interp_slots` via DFS post-parent order.
        // We mark emitted slots with `emitted_stamp` and active slots with `slot_local_idx[s] == active_stamp as usize`.
        for &slot in &self.scratch_queue {
            self.slot_local_idx[slot] = active_stamp as usize;
        }
        let active_marker = active_stamp as usize;
        for i in 0..self.scratch_queue.len() {
            let start = self.scratch_queue[i];
            if self.slot_stamp[start] == emitted_stamp {
                continue;
            }
            self.scratch_chain.clear();
            let mut cursor = Some(start);
            while let Some(cur) = cursor {
                if cur == MISSING_SLOT || cur >= n || self.slot_stamp[cur] == emitted_stamp {
                    break;
                }
                if self.slot_local_idx[cur] != active_marker {
                    // Static ancestor: not in active set, stop walking up.
                    break;
                }
                self.scratch_chain.push(cur);
                if self.scratch_chain.len() > self.scratch_queue.len() {
                    // Cycle guard: break cleanly; sample will report cycle error if hit.
                    break;
                }
                cursor = self.curr_transforms[cur].parent_slot;
            }
            while let Some(cur) = self.scratch_chain.pop() {
                if self.slot_stamp[cur] != emitted_stamp {
                    self.slot_stamp[cur] = emitted_stamp;
                    self.active_interp_slots.push(cur);
                }
            }
        }
        // Clear `slot_local_idx` markers only for the K touched slots.
        for &slot in &self.scratch_queue {
            self.slot_local_idx[slot] = 0;
        }

        // Compute continuity for each active slot in O(K), including skin/sprite-skin joint checks.
        self.active_interp_continuous
            .reserve(self.active_interp_slots.len());
        let mut snapped = 0u64;
        for &slot in &self.active_interp_slots {
            let mut ok = self.slot_continuous(slot, threshold);
            if ok
                && self.topology.has_skins
                && let Some(skin_idx) = self.topology.skin_by_slot[slot]
            {
                let (_, joint_slots) = &self.topology.skins[skin_idx];
                ok = joint_slots
                    .iter()
                    .all(|&js| js != MISSING_SLOT && self.slot_continuous(js, threshold));
            }
            if ok
                && self.topology.has_sprite_skins
                && let Some(skin_idx) = self.topology.sprite_skin_by_slot[slot]
            {
                let (_, bone_slots) = &self.topology.sprite_skins[skin_idx];
                ok = bone_slots
                    .iter()
                    .all(|&bs| bs != MISSING_SLOT && self.slot_continuous(bs, threshold));
            }
            if !ok {
                snapped += 1;
            }
            self.active_interp_continuous.push(ok);
        }
        // If a skinned entity is discontinuous, its bound joints/bones also snap cleanly.
        if (self.topology.has_skins || self.topology.has_sprite_skins) && snapped > 0 {
            let idx_stamp = self.next_stamp(n);
            for (pos, &slot) in self.active_interp_slots.iter().enumerate() {
                self.slot_stamp[slot] = idx_stamp;
                self.slot_local_idx[slot] = pos;
            }
            for pos in 0..self.active_interp_slots.len() {
                if self.active_interp_continuous[pos] {
                    continue;
                }
                let slot = self.active_interp_slots[pos];
                if self.topology.has_skins
                    && let Some(skin_idx) = self.topology.skin_by_slot[slot]
                {
                    let (_, joint_slots) = &self.topology.skins[skin_idx];
                    for &js in joint_slots {
                        if js != MISSING_SLOT
                            && self.slot_stamp[js] == idx_stamp
                            && self.active_interp_continuous[self.slot_local_idx[js]]
                        {
                            self.active_interp_continuous[self.slot_local_idx[js]] = false;
                            snapped += 1;
                        }
                    }
                }
                if self.topology.has_sprite_skins
                    && let Some(skin_idx) = self.topology.sprite_skin_by_slot[slot]
                {
                    let (_, bone_slots) = &self.topology.sprite_skins[skin_idx];
                    for &bs in bone_slots {
                        if bs != MISSING_SLOT
                            && self.slot_stamp[bs] == idx_stamp
                            && self.active_interp_continuous[self.slot_local_idx[bs]]
                        {
                            self.active_interp_continuous[self.slot_local_idx[bs]] = false;
                            snapped += 1;
                        }
                    }
                }
            }
        }
        self.snapped_entities_per_tick = snapped;
    }

    fn capture_full(&mut self, engine: &Engine, preserve_prev_bracket: bool) {
        let world = engine.world();
        let next_tick = engine.tick();
        let next_epoch = world.presentation_epoch();
        let next_reset = world.presentation_reset_epoch();
        let next_scene = world.scene_id();

        let compatible_prev = preserve_prev_bracket
            && self.has_curr
            && self.curr_scene_id == next_scene
            && self.curr_reset_epoch == next_reset
            && self.curr_tick.checked_add(1) == Some(next_tick);

        let old_topo = if compatible_prev {
            Some(std::mem::take(&mut self.topology))
        } else {
            None
        };
        let old_curr_transforms = if compatible_prev {
            Some(std::mem::take(&mut self.curr_transforms))
        } else {
            None
        };
        let prev_batches_ref = if preserve_prev_bracket && self.has_curr {
            self.curr_sprite_batches.as_ref()
        } else {
            None
        };
        let next_batches = capture_sprite_batches(world, prev_batches_ref);
        let next_camera = capture_camera(world);

        self.topology.rebuild(engine);
        let n = self.topology.ids.len();

        self.curr_transforms.clear();
        self.curr_transforms.reserve(n);
        for slot in 0..n {
            self.curr_transforms
                .push(DenseVisualTransform::from_world_slot(
                    world,
                    &self.topology.ids[slot],
                    self.topology.handles[slot],
                    &self.topology.id_to_slot,
                ));
        }

        self.tick_changed_slots.clear();
        if let (Some(old_topo), Some(old_curr)) = (old_topo, old_curr_transforms) {
            self.prev_tick = self.curr_tick;
            self.prev_reset_epoch = self.curr_reset_epoch;
            self.prev_scene_id.clear();
            self.prev_scene_id.push_str(&self.curr_scene_id);
            self.prev_camera = self.curr_camera.take();
            self.prev_sprite_batches = self.curr_sprite_batches.take();
            self.has_prev = true;

            self.prev_transforms.clear();
            self.prev_transforms.reserve(n);
            for slot in 0..n {
                let id = &self.topology.ids[slot];
                if let Some(&old_slot) = old_topo.id_to_slot.get(id) {
                    let mut prev_t = old_curr[old_slot];
                    // Remap old parent slot into new topology indices for continuity check.
                    prev_t.parent_slot = prev_t.parent_slot.map(|old_p| {
                        if old_p == MISSING_SLOT || old_p >= old_topo.ids.len() {
                            MISSING_SLOT
                        } else {
                            self.topology
                                .id_to_slot
                                .get(&old_topo.ids[old_p])
                                .copied()
                                .unwrap_or(MISSING_SLOT)
                        }
                    });
                    // Check Joint / Skin / SpriteSkin2d binding continuity across topology change.
                    let old_joint = if old_topo.has_joints {
                        old_topo.joint_owners.get(old_slot).and_then(Option::as_ref)
                    } else {
                        None
                    };
                    let new_joint = if self.topology.has_joints {
                        self.topology
                            .joint_owners
                            .get(slot)
                            .and_then(Option::as_ref)
                    } else {
                        None
                    };
                    if old_joint != new_joint {
                        self.topology.binding_continuous[slot] = false;
                    }
                    if old_topo.has_skins || self.topology.has_skins {
                        let old_skin_ids: Option<Vec<&str>> = old_topo
                            .skin_by_slot
                            .get(old_slot)
                            .and_then(|&idx| idx)
                            .map(|idx| {
                                old_topo.skins[idx]
                                    .1
                                    .iter()
                                    .map(|&js| old_topo.ids.get(js).map_or("", String::as_str))
                                    .collect()
                            });
                        let new_skin_ids: Option<Vec<&str>> = self
                            .topology
                            .skin_by_slot
                            .get(slot)
                            .and_then(|&idx| idx)
                            .map(|idx| {
                                self.topology.skins[idx]
                                    .1
                                    .iter()
                                    .map(|&js| self.topology.ids.get(js).map_or("", String::as_str))
                                    .collect()
                            });
                        if old_skin_ids != new_skin_ids {
                            self.topology.binding_continuous[slot] = false;
                        }
                    }
                    if old_topo.has_sprite_skins || self.topology.has_sprite_skins {
                        let old_bones: Option<Vec<&str>> = old_topo
                            .sprite_skin_by_slot
                            .get(old_slot)
                            .and_then(|&idx| idx)
                            .map(|idx| {
                                old_topo.sprite_skins[idx]
                                    .1
                                    .iter()
                                    .map(|&bs| old_topo.ids.get(bs).map_or("", String::as_str))
                                    .collect()
                            });
                        let new_bones: Option<Vec<&str>> = self
                            .topology
                            .sprite_skin_by_slot
                            .get(slot)
                            .and_then(|&idx| idx)
                            .map(|idx| {
                                self.topology.sprite_skins[idx]
                                    .1
                                    .iter()
                                    .map(|&bs| self.topology.ids.get(bs).map_or("", String::as_str))
                                    .collect()
                            });
                        if old_bones != new_bones {
                            self.topology.binding_continuous[slot] = false;
                        }
                    }
                    self.prev_transforms.push(prev_t);
                } else {
                    // Newly spawned entity: `existed == false` causes clean snap.
                    self.prev_transforms.push(DenseVisualTransform::default());
                }
                if self.prev_transforms[slot] != self.curr_transforms[slot]
                    || !self.topology.binding_continuous[slot]
                {
                    self.tick_changed_slots.push(slot);
                }
            }
        } else {
            self.has_prev = false;
            self.prev_camera = None;
            self.prev_sprite_batches = None;
            // Pre-seed `prev_transforms` with `curr_transforms` so the very next contiguous
            // `observe()` can take the O(K) incremental path immediately!
            self.prev_transforms.clone_from(&self.curr_transforms);
        }

        self.curr_tick = next_tick;
        self.curr_epoch = next_epoch;
        self.curr_reset_epoch = next_reset;
        self.curr_scene_id.clear();
        self.curr_scene_id.push_str(next_scene);
        self.curr_camera = next_camera;
        self.curr_sprite_batches = next_batches;
        self.has_curr = true;

        self.reusable_valid = false;
        self.reusable_modified_slots.clear();
        self.pending_src_dirty_slots.clear();
        self.pending_src_full_sync = true;
        self.pending_src_transform_only = false;
        self.last_observed_full_passes = engine.presentation_receipt().full_passes;
        self.pending_emitted_src_dirty.clear();
        self.pending_emitted_full_sync = true;
        self.last_sample_topo_key = None;
        self.last_sample_modified_slots.clear();

        self.rebuild_active_interp_set();
    }

    /// Snap cleanly to `engine`'s current state (discarding `prev`), e.g. on initial boot,
    /// scene load, world travel, hot-reload, or chunk-page swap. Never mutates `engine`.
    pub fn snap(&mut self, engine: &Engine) {
        self.capture_full(engine, false);
    }

    /// Record a completed fixed simulation tick boundary, shifting previous `curr` into `prev`
    /// in O(K) when topology is unchanged and `engine.last_presentation_dirty_indices()` is
    /// available, or falling back to a full capture on topology/swap changes. Never mutates `engine`.
    pub fn observe(&mut self, engine: &Engine) {
        let world = engine.world();
        let next_tick = engine.tick();
        let same_topology = self.has_curr
            && self.curr_tick.checked_add(1) == Some(next_tick)
            && self.topology.matches_engine(engine)
            && self.topology.has_joints == world.has_component_type::<Joint>()
            && self.topology.has_skins == world.has_component_type::<Skin>()
            && self.topology.has_sprite_skins == world.has_component_type::<SpriteSkin2d>();

        let dirty_opt = same_topology
            .then(|| engine.last_presentation_dirty_indices())
            .flatten();

        let Some(dirty) = dirty_opt else {
            self.capture_full(engine, true);
            return;
        };

        // Verify no dirty slot mutated parent, Joint, Skin, or SpriteSkin2d topology in place.
        let n = self.topology.ids.len();
        let mut structural_change = false;
        for &slot in dirty {
            if slot >= n {
                structural_change = true;
                break;
            }
            let view = self.topology.handles[slot]
                .and_then(|h| world.entity_view_by_handle(h))
                .or_else(|| world.entity_view(&self.topology.ids[slot]));
            let Some(view) = view else {
                structural_change = true;
                break;
            };
            let cur_parent = view.parent().map(|p| {
                self.topology
                    .id_to_slot
                    .get(p)
                    .copied()
                    .unwrap_or(MISSING_SLOT)
            });
            if cur_parent != self.topology.parent_slot[slot] {
                structural_change = true;
                break;
            }
            if self.topology.has_joints
                && view.get::<Joint>() != self.topology.joint_owners[slot].as_ref()
            {
                structural_change = true;
                break;
            }
            if self.topology.has_skins && self.topology.skin_by_slot[slot].is_some() {
                let Some(skin) = view.get::<Skin>() else {
                    structural_change = true;
                    break;
                };
                let skin_idx = self.topology.skin_by_slot[slot].unwrap();
                let (_, existing_joints) = &self.topology.skins[skin_idx];
                if skin.joints.len() != existing_joints.len()
                    || skin
                        .joints
                        .iter()
                        .zip(existing_joints.iter())
                        .any(|(jid, &js)| {
                            self.topology
                                .id_to_slot
                                .get(jid)
                                .copied()
                                .unwrap_or(MISSING_SLOT)
                                != js
                        })
                {
                    structural_change = true;
                    break;
                }
            }
            if self.topology.has_sprite_skins && self.topology.sprite_skin_by_slot[slot].is_some() {
                let Some(skin) = view.get::<SpriteSkin2d>() else {
                    structural_change = true;
                    break;
                };
                let skin_idx = self.topology.sprite_skin_by_slot[slot].unwrap();
                let (_, existing_bones) = &self.topology.sprite_skins[skin_idx];
                if skin.bones.len() != existing_bones.len()
                    || skin
                        .bones
                        .iter()
                        .zip(existing_bones.iter())
                        .any(|(b, &bs)| {
                            self.topology
                                .id_to_slot
                                .get(&b.entity)
                                .copied()
                                .unwrap_or(MISSING_SLOT)
                                != bs
                        })
                {
                    structural_change = true;
                    break;
                }
            }
        }
        if structural_change {
            self.capture_full(engine, true);
            return;
        }

        let receipt = engine.presentation_receipt();
        let tick_transform_only = receipt.full_rebuilt_last_step == 0
            && receipt.modifiers_run_last_step == 0
            && receipt.full_passes == self.last_observed_full_passes;
        self.last_observed_full_passes = receipt.full_passes;
        if !tick_transform_only {
            self.pending_src_transform_only = false;
        }

        // O(K) incremental shift: roll `prev_transforms` forward ONLY at the previous tick's changed slots!
        for &slot in &self.tick_changed_slots {
            self.prev_transforms[slot] = self.curr_transforms[slot];
            self.topology.binding_continuous[slot] = true;
        }
        self.tick_changed_slots.clear();

        // O(K) incremental capture: read ONLY the `K` dirty slots into `curr_transforms`!
        for &slot in dirty {
            self.curr_transforms[slot] = DenseVisualTransform::from_world_slot(
                world,
                &self.topology.ids[slot],
                self.topology.handles[slot],
                &self.topology.id_to_slot,
            );
            self.tick_changed_slots.push(slot);
            if !self.pending_src_full_sync {
                self.pending_src_dirty_slots.push(slot);
            }
            if !self.pending_emitted_full_sync {
                self.pending_emitted_src_dirty.push(slot);
            }
        }

        let next_batches = capture_sprite_batches(world, self.curr_sprite_batches.as_ref());
        let next_camera = capture_camera(world);

        self.prev_tick = self.curr_tick;
        self.prev_reset_epoch = self.curr_reset_epoch;
        self.prev_scene_id.clear();
        self.prev_scene_id.push_str(&self.curr_scene_id);
        self.prev_camera = self.curr_camera.take();
        self.prev_sprite_batches = self.curr_sprite_batches.take();
        self.has_prev = true;

        self.curr_tick = next_tick;
        self.curr_epoch = world.presentation_epoch();
        self.curr_reset_epoch = world.presentation_reset_epoch();
        self.curr_camera = next_camera;
        self.curr_sprite_batches = next_batches;
        self.has_curr = true;

        self.rebuild_active_interp_set();
    }

    #[inline]
    fn has_valid_bracket(&self, engine: &Engine, alpha: f32) -> bool {
        if self.config.fixed_step_only
            || !alpha.is_finite()
            || alpha >= 1.0
            || !self.has_prev
            || !self.has_curr
        {
            return false;
        }
        let world = engine.world();
        self.curr_tick == engine.tick()
            && self.curr_epoch == world.presentation_epoch()
            && self.curr_reset_epoch == world.presentation_reset_epoch()
            && self.curr_scene_id == world.scene_id()
            && self.prev_scene_id == self.curr_scene_id
            && self.prev_reset_epoch == self.curr_reset_epoch
            && self.prev_tick.checked_add(1) == Some(self.curr_tick)
            && self.topology.matches_engine(engine)
    }

    /// Return either a shared `Arc<SpriteBatches2d>` or an interpolation bracket for `alpha`,
    /// mirroring `PresentationHistory::sprite_batches_bracket` without requiring a duplicate observer.
    pub fn sprite_batches_bracket(
        &self,
        engine: &Engine,
        alpha: f32,
    ) -> Result<Option<SpriteBatchesBracket>, String> {
        if !alpha.is_finite() || !(0.0..=1.0).contains(&alpha) {
            return Err("Render interpolation alpha must be finite and within 0..=1".into());
        }
        let Some(live) = engine.sprite_batches() else {
            return Ok(None);
        };
        if self.has_valid_bracket(engine, alpha)
            && let (Some(prev_batches), Some(curr_batches)) =
                (&self.prev_sprite_batches, &self.curr_sprite_batches)
        {
            if alpha == 1.0 || Arc::ptr_eq(prev_batches, curr_batches) {
                curr_batches.validate()?;
                return Ok(Some(SpriteBatchesBracket::Shared(Arc::clone(curr_batches))));
            }
            return Ok(Some(SpriteBatchesBracket::Interpolate {
                previous: Arc::clone(prev_batches),
                current: Arc::clone(curr_batches),
                alpha,
            }));
        }
        if self.has_curr
            && self.curr_tick == engine.tick()
            && let Some(curr_batches) = &self.curr_sprite_batches
            && curr_batches.as_ref() == live
        {
            curr_batches.validate()?;
            return Ok(Some(SpriteBatchesBracket::Shared(Arc::clone(curr_batches))));
        }
        live.validate()?;
        Ok(Some(SpriteBatchesBracket::Shared(Arc::new(live.clone()))))
    }

    /// Produce interpolated `RenderEntity` slice for presentation at `alpha` (`0.0..=1.0`).
    /// When `fixed_step_only` is active, `alpha == 1.0`, or no continuous tick bracket exists,
    /// borrows `engine.presentation_ref()` directly with zero allocation.
    pub fn sample_entities<'a>(
        &'a mut self,
        engine: &'a Engine,
        alpha: f32,
    ) -> Result<&'a [RenderEntity], String> {
        let (entities, _) = self.sample_entities_with_matrices(engine, alpha, false)?;
        Ok(entities)
    }

    /// Produce interpolated `RenderEntity` slice, optional composed world matrices,
    /// and exact dirty-entity-index hints in one borrow so callers can forward both
    /// `entities` and `dirty_indices` directly to `SceneRenderer::draw_entities_with_trails_hint`.
    #[allow(clippy::type_complexity)]
    pub fn sample_entities_with_matrices_and_dirty<'a>(
        &'a mut self,
        engine: &'a Engine,
        alpha: f32,
        include_matrices: bool,
    ) -> Result<
        (
            &'a [RenderEntity],
            Option<PresentationMatrices>,
            bool,
            Option<&'a [usize]>,
        ),
        String,
    > {
        let (_, matrices) = self.sample_entities_with_matrices(engine, alpha, include_matrices)?;
        let entities: &'a [RenderEntity] = if self.last_sample_interpolated {
            self.reusable_entities.as_slice()
        } else {
            engine.presentation_ref()
        };
        let dirty = self
            .last_dirty_exact
            .then_some(self.last_dirty_indices.as_slice());
        Ok((entities, matrices, self.last_sample_interpolated, dirty))
    }

    /// Produce interpolated `RenderEntity` slice and optional composed world matrices
    /// (for `UiWorldAnchor` projection) in a single pass without a duplicate observer.
    pub fn sample_entities_with_matrices<'a>(
        &'a mut self,
        engine: &'a Engine,
        alpha: f32,
        include_matrices: bool,
    ) -> Result<(&'a [RenderEntity], Option<PresentationMatrices>), String> {
        if !alpha.is_finite() || !(0.0..=1.0).contains(&alpha) {
            return Err("Render interpolation alpha must be finite and within 0..=1".into());
        }
        let world = engine.world();
        let hot_mats = engine.presentation_hot_world_matrices();
        let hot_trs = engine.presentation_hot_trs();
        let hot_active = engine.presentation_hot_active();
        let hot_available = hot_mats.len() == world.entity_count()
            && hot_trs.len() == hot_mats.len()
            && hot_active.len() == hot_mats.len();
        let n = if hot_available {
            hot_mats.len()
        } else {
            engine.presentation_ref().len()
        };
        let pres_rev = engine.presentation_revision();
        let topo_key = (
            world.world_instance_id(),
            world.world_swap_epoch(),
            world.topology_epoch(),
            world.presentation_reset_epoch(),
        );

        if !self.has_valid_bracket(engine, alpha) {
            self.last_sample_interpolated = false;
            self.telemetry.exact_frames = self.telemetry.exact_frames.saturating_add(1);
            self.last_dirty_indices.clear();
            let same_topo =
                self.last_sample_topo_key == Some(topo_key) && !self.pending_emitted_full_sync;
            if same_topo {
                let src_dirty_ok = if self.last_sample_pres_rev == pres_rev {
                    true
                } else if self.last_sample_pres_rev.wrapping_add(1) == pres_rev {
                    if let Some(d) = engine.last_presentation_dirty_indices() {
                        self.pending_emitted_src_dirty.extend_from_slice(d);
                        true
                    } else {
                        false
                    }
                } else {
                    !self.pending_emitted_src_dirty.is_empty()
                };
                if src_dirty_ok {
                    if self.last_sample_modified_slots.is_empty()
                        && self.pending_emitted_src_dirty.is_empty()
                    {
                        self.last_dirty_exact = true;
                    } else {
                        let stamp = self.next_stamp(n);
                        for &slot in self
                            .last_sample_modified_slots
                            .iter()
                            .chain(self.pending_emitted_src_dirty.iter())
                        {
                            if slot < n && self.slot_stamp[slot] != stamp {
                                self.slot_stamp[slot] = stamp;
                                self.last_dirty_indices.push(slot);
                            }
                        }
                        self.last_dirty_exact = true;
                    }
                } else {
                    self.last_dirty_exact = false;
                }
            } else {
                self.last_dirty_exact = false;
            }
            self.last_sample_topo_key = Some(topo_key);
            self.last_sample_pres_rev = pres_rev;
            self.last_sample_modified_slots.clear();
            self.pending_emitted_src_dirty.clear();
            self.pending_emitted_full_sync = false;

            let matrices = if include_matrices {
                let mut cols = Vec::with_capacity(world.entity_count());
                for &handle in world.handles() {
                    if let Some(id) = world.entity_id(handle) {
                        let mat = world.world_matrix(id)?;
                        cols.push((id.to_owned(), mat.to_cols_array_2d()));
                    }
                }
                Some(presentation_matrices_from_cols(cols))
            } else {
                None
            };
            return Ok((engine.presentation_ref(), matrices));
        }

        // Sync `reusable_entities` with `engine` in O(K):
        // - ZERO clones on same-tick 120–240 Hz sub-frames
        // - ZERO cold ~600B `RenderEntity` clones on transform-only ticks via Hot SoA arrays!
        if !self.reusable_valid || self.pending_src_full_sync || self.reusable_entities.len() != n {
            let src = engine.presentation_ref();
            let overlap = self.reusable_entities.len().min(n);
            for (slot, item) in self
                .reusable_entities
                .iter_mut()
                .zip(src.iter())
                .take(overlap)
            {
                slot.clone_from(item);
            }
            if n < self.reusable_entities.len() {
                self.reusable_entities.truncate(n);
            } else if n > self.reusable_entities.len() {
                self.reusable_entities.extend_from_slice(&src[overlap..]);
            }
            #[cfg(test)]
            {
                self.render_entity_clones = self.render_entity_clones.saturating_add(n as u64);
            }
            self.reusable_valid = true;
            self.reusable_tick = self.curr_tick;
            self.reusable_pres_rev = pres_rev;
            self.reusable_modified_slots.clear();
            self.pending_src_dirty_slots.clear();
            self.pending_src_full_sync = false;
            self.pending_src_transform_only = true;
        } else if self.reusable_tick != self.curr_tick || self.reusable_pres_rev != pres_rev {
            let sync_stamp = self.next_stamp(n);
            #[cfg(test)]
            let mut clones = 0u64;
            #[cfg(test)]
            let mut hot_updates = 0u64;
            for &slot in self
                .reusable_modified_slots
                .iter()
                .chain(self.pending_src_dirty_slots.iter())
            {
                if slot < n && self.slot_stamp[slot] != sync_stamp {
                    self.slot_stamp[slot] = sync_stamp;
                    let can_hot_slot = self.pending_src_transform_only
                        && hot_available
                        && self.reusable_entities[slot].skin.is_none()
                        && self.reusable_entities[slot].sprite_skin.is_none();
                    if can_hot_slot {
                        let trs = hot_trs[slot];
                        let entity = &mut self.reusable_entities[slot];
                        entity.world_matrix = Some(unflatten_mat4(hot_mats[slot]));
                        entity.translation = trs.translation;
                        entity.rotation = trs.rotation;
                        entity.scale = trs.scale;
                        entity.active = hot_active[slot];
                        #[cfg(test)]
                        {
                            hot_updates += 1;
                        }
                    } else {
                        let src = engine.presentation_ref();
                        self.reusable_entities[slot].clone_from(&src[slot]);
                        #[cfg(test)]
                        {
                            clones += 1;
                        }
                    }
                }
            }
            #[cfg(test)]
            {
                self.render_entity_clones = self.render_entity_clones.saturating_add(clones);
                self.hot_soa_sync_updates = self.hot_soa_sync_updates.saturating_add(hot_updates);
            }
            self.reusable_tick = self.curr_tick;
            self.reusable_pres_rev = pres_rev;
            self.reusable_modified_slots.clear();
            self.pending_src_dirty_slots.clear();
            self.pending_src_transform_only = true;
        }

        // Interpolate ONLY the K active continuous slots (never touching static entities -> 0 ULP drift!).
        let threshold = self.config.teleport_distance_threshold;
        let k = self.active_interp_slots.len();
        self.scratch_local_poses.clear();
        self.scratch_world_mats.clear();
        self.reusable_modified_slots.clear();

        if k > 0 {
            let mat_stamp = self.next_stamp(n);
            self.scratch_local_poses.reserve(k);
            self.scratch_world_mats.reserve(k);
            for idx in 0..k {
                let slot = self.active_interp_slots[idx];
                let ok = self.active_interp_continuous[idx];
                if !ok {
                    // Snapped entity already holds exact current-tick pose in `reusable_entities[slot]`.
                    continue;
                }
                let prev_t = self.prev_transforms[slot];
                let curr_t = self.curr_transforms[slot];
                let (pose, did_interp) =
                    DenseVisualTransform::interpolate_pair(prev_t, curr_t, alpha, threshold);
                if !did_interp {
                    continue;
                }
                if pose.parent_slot == Some(MISSING_SLOT) {
                    return Err("Missing interpolation parent".into());
                }
                let local_m = mat4_from_trs(pose.scale, pose.rotation, pose.translation);
                let world_m = if let Some(parent_slot) = pose.parent_slot {
                    let parent_m = if self.slot_stamp[parent_slot] == mat_stamp {
                        self.scratch_world_mats[self.slot_local_idx[parent_slot]]
                    } else if hot_available {
                        unflatten_mat4(hot_mats[parent_slot])
                    } else {
                        entity_world_mat(&engine.presentation_ref()[parent_slot])
                    };
                    mat4_mul(parent_m, local_m)
                } else {
                    local_m
                };

                let mat_pos = self.scratch_world_mats.len();
                self.scratch_local_poses.push(pose);
                self.scratch_world_mats.push(world_m);
                self.slot_stamp[slot] = mat_stamp;
                self.slot_local_idx[slot] = mat_pos;

                let entity = &mut self.reusable_entities[slot];
                entity.world_matrix = Some(world_m);
                if pose.parent_slot.is_none() {
                    entity.translation = pose.translation;
                    entity.rotation = pose.rotation;
                    entity.scale = pose.scale;
                } else {
                    let (t, r, s) = mat4_to_trs(world_m);
                    entity.translation = t;
                    entity.rotation = r;
                    entity.scale = s;
                }
                if self.topology.has_sprite_skins
                    && let Some(skin) = &mut entity.sprite_skin
                {
                    let skin_idx = self.topology.sprite_skin_by_slot[slot]
                        .ok_or("Missing interpolated sprite skin")?;
                    let (_, bone_slots) = &self.topology.sprite_skins[skin_idx];
                    skin.bone_world.clear();
                    for &bs in bone_slots {
                        if bs == MISSING_SLOT || bs >= n {
                            return Err("Missing interpolated sprite bone".into());
                        }
                        let mat = if self.slot_stamp[bs] == mat_stamp {
                            self.scratch_world_mats[self.slot_local_idx[bs]]
                        } else if hot_available {
                            unflatten_mat4(hot_mats[bs])
                        } else {
                            entity_world_mat(&engine.presentation_ref()[bs])
                        };
                        skin.bone_world.push(planar_matrix_from_mat4(mat)?);
                    }
                }
                if self.topology.has_skins
                    && let Some(skin) = &mut entity.skin
                {
                    let skin_idx = self.topology.skin_by_slot[slot]
                        .ok_or("Missing interpolated skin binding")?;
                    let (_, joint_slots) = &self.topology.skins[skin_idx];
                    skin.joint_world_matrices.clear();
                    for &js in joint_slots {
                        if js == MISSING_SLOT || js >= n {
                            return Err("Missing interpolated joint".into());
                        }
                        let mat = if self.slot_stamp[js] == mat_stamp {
                            self.scratch_world_mats[self.slot_local_idx[js]]
                        } else if hot_available {
                            unflatten_mat4(hot_mats[js])
                        } else {
                            entity_world_mat(&engine.presentation_ref()[js])
                        };
                        skin.joint_world_matrices.push(mat);
                    }
                }
                self.reusable_modified_slots.push(slot);
                #[cfg(test)]
                {
                    self.interpolated_entity_updates =
                        self.interpolated_entity_updates.saturating_add(1);
                }
            }
        }

        // Build exact O(K) dirty index list relative to the previous `sample_entities*` call.
        self.last_dirty_indices.clear();
        let same_topo =
            self.last_sample_topo_key == Some(topo_key) && !self.pending_emitted_full_sync;
        if same_topo {
            let dirty_stamp = self.next_stamp(n);
            for &slot in self
                .last_sample_modified_slots
                .iter()
                .chain(self.pending_emitted_src_dirty.iter())
                .chain(self.reusable_modified_slots.iter())
            {
                if slot < n && self.slot_stamp[slot] != dirty_stamp {
                    self.slot_stamp[slot] = dirty_stamp;
                    self.last_dirty_indices.push(slot);
                }
            }
            self.last_dirty_exact = true;
        } else {
            self.last_dirty_exact = false;
        }

        self.last_sample_topo_key = Some(topo_key);
        self.last_sample_pres_rev = pres_rev;
        self.last_sample_modified_slots
            .clone_from(&self.reusable_modified_slots);
        self.pending_emitted_src_dirty.clear();
        self.pending_emitted_full_sync = false;
        self.last_sample_interpolated = true;

        self.telemetry.interpolated_frames = self.telemetry.interpolated_frames.saturating_add(1);
        self.telemetry.snapped_entities = self
            .telemetry
            .snapped_entities
            .saturating_add(self.snapped_entities_per_tick);

        let matrices = include_matrices.then(|| {
            presentation_matrices_from_cols(
                self.reusable_entities
                    .iter()
                    .map(|e| (e.id.clone(), entity_world_mat(e))),
            )
        });
        Ok((&self.reusable_entities, matrices))
    }

    /// Sample the presentation camera at `alpha` (`0.0..=1.0`). Never mutates `engine`.
    pub fn sample_camera(
        &mut self,
        engine: &Engine,
        alpha: f32,
    ) -> Result<Option<FollowCameraView>, String> {
        if !alpha.is_finite() || !(0.0..=1.0).contains(&alpha) {
            return Err("Render interpolation alpha must be finite and within 0..=1".into());
        }
        if engine_features::camera_composition_obstruction_active(engine.world()) {
            return follow_camera_view(engine.world());
        }
        if !self.has_valid_bracket(engine, alpha) {
            return follow_camera_view(engine.world());
        }
        let (Some(a), Some(b)) = (&self.prev_camera, &self.curr_camera) else {
            return follow_camera_view(engine.world());
        };
        // Non-override cameras also verify their camera & target entities did not teleport/respawn.
        if !a.override_active && !b.override_active {
            let threshold = self.config.teleport_distance_threshold;
            let cam_ok = b
                .camera_id
                .as_deref()
                .and_then(|id| self.topology.id_to_slot.get(id).copied())
                .is_some_and(|slot| self.slot_continuous(slot, threshold));
            let target_ok = b
                .camera_target
                .as_deref()
                .and_then(|id| self.topology.id_to_slot.get(id).copied())
                .is_some_and(|slot| self.slot_continuous(slot, threshold));
            if !cam_ok || !target_ok {
                self.telemetry.camera_snaps = self.telemetry.camera_snaps.saturating_add(1);
                return Ok(Some(b.view.clone()));
            }
        }
        let (view, interpolated) =
            interpolate_camera_view(a, b, alpha, self.config.camera_teleport_threshold);
        if !interpolated {
            self.telemetry.camera_snaps = self.telemetry.camera_snaps.saturating_add(1);
        }
        Ok(Some(view))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{EngineBuilder, InputState, SystemDescriptor};
    use serde_json::json;

    const BODY_ID: &str = "a1000000-0000-4000-8000-000000000001";
    const TELEPORT_ID: &str = "a1000000-0000-4000-8000-000000000002";
    const CAM_ID: &str = "a1000000-0000-4000-8000-000000000003";
    const SPAWN_ID: &str = "a1000000-0000-4000-8000-000000000004";

    fn quat_from_axis_y(radians: f32) -> [f32; 4] {
        let half = radians * 0.5;
        [0.0, half.sin(), 0.0, half.cos()]
    }

    fn quat_angle_between(a: [f32; 4], b: [f32; 4]) -> f32 {
        let qa = normalize_quat(a);
        let qb = normalize_quat(b);
        let dot = (qa[0] * qb[0] + qa[1] * qb[1] + qa[2] * qb[2] + qa[3] * qb[3])
            .abs()
            .clamp(0.0, 1.0);
        2.0 * dot.acos()
    }

    fn approx_vec3(a: [f32; 3], b: [f32; 3], eps: f32) {
        for i in 0..3 {
            assert!(
                (a[i] - b[i]).abs() <= eps,
                "vec3 mismatch at axis {i}: {a:?} vs {b:?} (eps={eps})"
            );
        }
    }

    #[test]
    fn compute_alpha_clamps_accumulator_and_locks_to_one_in_fixed_step_or_paused() {
        let fixed_dt = 1.0 / 60.0;
        assert_eq!(compute_alpha(Duration::ZERO, fixed_dt, false, false), 0.0);
        let half = compute_alpha(
            Duration::from_secs_f64(fixed_dt * 0.5),
            fixed_dt,
            false,
            false,
        );
        assert!((half - 0.5).abs() < 1e-5, "expected 0.5, got {half}");
        let quarter = compute_alpha(
            Duration::from_secs_f64(fixed_dt * 0.25),
            fixed_dt,
            false,
            false,
        );
        assert!(
            (quarter - 0.25).abs() < 1e-5,
            "expected 0.25, got {quarter}"
        );
        // Clamped above 1.0 when backlog exceeds a single tick.
        assert_eq!(
            compute_alpha(
                Duration::from_secs_f64(fixed_dt * 2.5),
                fixed_dt,
                false,
                false
            ),
            1.0
        );
        // Locked to 1.0 in fixed_step_only or paused mode.
        assert_eq!(
            compute_alpha(
                Duration::from_secs_f64(fixed_dt * 0.5),
                fixed_dt,
                true,
                false
            ),
            1.0
        );
        assert_eq!(
            compute_alpha(
                Duration::from_secs_f64(fixed_dt * 0.5),
                fixed_dt,
                false,
                true
            ),
            1.0
        );
    }

    #[test]
    fn slerp_takes_shortest_arc_across_antipodal_hemisphere_with_constant_angular_velocity() {
        let q0 = quat_from_axis_y(0.0);
        let q1 = quat_from_axis_y(std::f32::consts::FRAC_PI_2); // +90 deg
        // Negated target quaternion represents the exact same rotation on the opposite hemisphere (dot < 0).
        let q1_neg = [-q1[0], -q1[1], -q1[2], -q1[3]];

        // alpha = 0.0 -> q0, alpha = 1.0 -> q1
        assert!(quat_angle_between(slerp_quat(q0, q1, 0.0), q0) < 1e-5);
        assert!(quat_angle_between(slerp_quat(q0, q1, 1.0), q1) < 1e-5);

        // alpha = 0.5 -> +45 deg regardless of hemisphere sign!
        let expected_mid = quat_from_axis_y(std::f32::consts::FRAC_PI_4);
        let mid_pos = slerp_quat(q0, q1, 0.5);
        let mid_neg = slerp_quat(q0, q1_neg, 0.5);
        assert!(
            quat_angle_between(mid_pos, expected_mid) < 1e-5,
            "expected +45 deg midpoint, got {mid_pos:?}"
        );
        assert!(
            quat_angle_between(mid_neg, expected_mid) < 1e-5,
            "shortest-arc slerp failed on negated hemisphere: {mid_neg:?}"
        );

        // True spherical angular velocity check at alpha = 0.25 on a 120 deg arc:
        // exact slerp gives 30 deg (pi/6), whereas nlerp noticeably lags behind.
        let q120 = quat_from_axis_y(2.0 * std::f32::consts::FRAC_PI_3);
        let q_quarter = slerp_quat(q0, q120, 0.25);
        let expected_30 = quat_from_axis_y(std::f32::consts::FRAC_PI_6);
        assert!(
            quat_angle_between(q_quarter, expected_30) < 1e-5,
            "expected exact 30 deg slerp at alpha=0.25, err={}",
            quat_angle_between(q_quarter, expected_30)
        );
    }

    #[test]
    fn visual_interpolator_matches_endpoints_midpoint_snaps_spawn_and_teleport_and_preserves_state_hash()
     {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin).unwrap();
        builder
            .add_system(
                SystemDescriptor::new("test.interp_motion")
                    .writes(engine_model::TRANSFORM)
                    .writes(engine_features::FOLLOW_CAMERA),
                |world, ctx| {
                    // Continuous entity: moves +2 on X, scales up by +0.5, rotates +90 deg on Y.
                    if let Some(t) = world.get_mut::<Transform>(BODY_ID) {
                        t.translation[0] += 2.0;
                        t.scale[0] += 0.5;
                        t.rotation =
                            quat_from_axis_y((ctx.tick + 1) as f32 * std::f32::consts::FRAC_PI_2);
                    }
                    // Teleported entity: jumps +50 units (> DEFAULT_TELEPORT_DISTANCE_THRESHOLD = 16).
                    if let Some(t) = world.get_mut::<Transform>(TELEPORT_ID) {
                        t.translation[0] += 50.0;
                    }
                    // Spawn a brand-new entity on tick 1.
                    if ctx.tick == 1 {
                        world.spawn(
                            SPAWN_ID,
                            engine_model::EntityDef {
                                label: "Spawned".into(),
                                parent: None,
                                components: BTreeMap::new(),
                            },
                        )?;
                        world.insert(
                            SPAWN_ID,
                            Transform {
                                translation: [10.0, 5.0, 0.0],
                                rotation: [0.0, 0.0, 0.0, 1.0],
                                scale: [1.0, 1.0, 1.0],
                            },
                        )?;
                    }
                    Ok(())
                },
            )
            .unwrap();

        let scene: engine_model::Scene = serde_json::from_value(json!({
            "schema_version": 1,
            "id": "a1000000-0000-4000-8000-000000000000",
            "label": "Desktop Visual Interpolation Test",
            "entities": {
                BODY_ID: {
                    "label": "Mover",
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [0.0, 1.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        }
                    }
                },
                TELEPORT_ID: {
                    "label": "Teleporter",
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [0.0, 0.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        }
                    }
                },
                CAM_ID: {
                    "label": "FollowCam",
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [0.0, 5.0, 10.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        "engine.follow_camera@1": {
                            "enabled": true,
                            "target": BODY_ID,
                            "distance": 8.0,
                            "yaw": 0.0,
                            "pitch": 0.3,
                            "follow_factor": 1.0
                        }
                    }
                }
            }
        }))
        .unwrap();

        let mut engine = builder.build(scene, 7).unwrap();
        let mut interp = DesktopVisualInterpolator::new(InterpolationConfig::default());
        interp.snap(&engine);

        // Tick 0 -> Tick 1
        engine.step(InputState::default()).unwrap();
        interp.observe(&engine);
        // Tick 1 -> Tick 2 (spawns SPAWN_ID at tick 1 -> tick 2, BODY moves x=2->4, rot=90->180, TELEPORT jumps x=50->100)
        engine.step(InputState::default()).unwrap();
        interp.observe(&engine);

        let hash_before = engine_core::canonical_hash(&engine.checkpoint().unwrap()).unwrap();
        let snap_before = engine_core::canonical_hash(&engine.snapshot().unwrap()).unwrap();

        // 1) alpha = 0.0 matches previous tick for continuous BODY, snaps TELEPORT & SPAWN to current tick.
        let at_0 = interp.sample_entities(&engine, 0.0).unwrap().to_vec();
        let body_0 = at_0.iter().find(|e| e.id == BODY_ID).unwrap();
        let tele_0 = at_0.iter().find(|e| e.id == TELEPORT_ID).unwrap();
        let spawn_0 = at_0.iter().find(|e| e.id == SPAWN_ID).unwrap();
        approx_vec3(body_0.translation, [2.0, 1.0, 0.0], 1e-5);
        approx_vec3(body_0.scale, [1.5, 1.0, 1.0], 1e-5);
        assert!(
            quat_angle_between(
                body_0.rotation,
                quat_from_axis_y(std::f32::consts::FRAC_PI_2)
            ) < 1e-5
        );
        // Teleported entity snaps cleanly to tick 2 position (x = 100.0), NOT x = 50.0!
        approx_vec3(tele_0.translation, [100.0, 0.0, 0.0], 1e-5);
        // Newly spawned entity snaps cleanly to its current position!
        approx_vec3(spawn_0.translation, [10.0, 5.0, 0.0], 1e-5);

        // 2) alpha = 0.5 produces exact midpoint + shortest-arc slerp (135 deg) for BODY, snaps TELEPORT & SPAWN.
        let at_half = interp.sample_entities(&engine, 0.5).unwrap().to_vec();
        let body_half = at_half.iter().find(|e| e.id == BODY_ID).unwrap();
        let tele_half = at_half.iter().find(|e| e.id == TELEPORT_ID).unwrap();
        let spawn_half = at_half.iter().find(|e| e.id == SPAWN_ID).unwrap();
        approx_vec3(body_half.translation, [3.0, 1.0, 0.0], 1e-5);
        approx_vec3(body_half.scale, [1.75, 1.0, 1.0], 1e-5);
        let expected_135 = quat_from_axis_y(3.0 * std::f32::consts::FRAC_PI_4);
        assert!(
            quat_angle_between(body_half.rotation, expected_135) < 1e-5,
            "expected 135 deg slerp midpoint, got {:?}",
            body_half.rotation
        );
        approx_vec3(tele_half.translation, [100.0, 0.0, 0.0], 1e-5);
        approx_vec3(spawn_half.translation, [10.0, 5.0, 0.0], 1e-5);

        // 3) alpha = 1.0 matches current tick identically.
        let at_1 = interp.sample_entities(&engine, 1.0).unwrap().to_vec();
        assert_eq!(at_1.as_slice(), engine.presentation_ref());
        let body_1 = at_1.iter().find(|e| e.id == BODY_ID).unwrap();
        approx_vec3(body_1.translation, [4.0, 1.0, 0.0], 1e-5);
        approx_vec3(body_1.scale, [2.0, 1.0, 1.0], 1e-5);

        // 4) Camera interpolates smoothly between prev_camera and curr_camera.
        let cam_0 = interp.sample_camera(&engine, 0.0).unwrap().unwrap();
        let cam_half = interp.sample_camera(&engine, 0.5).unwrap().unwrap();
        let cam_1 = interp.sample_camera(&engine, 1.0).unwrap().unwrap();
        let expected_cam_mid = lerp_vec3(cam_0.target, cam_1.target, 0.5);
        approx_vec3(cam_half.target, expected_cam_mid, 1e-4);

        // 5) fixed_step_only skips interpolation even for alpha = 0.5.
        let mut locked = DesktopVisualInterpolator::new(InterpolationConfig {
            fixed_step_only: true,
            ..Default::default()
        });
        locked.snap(&engine);
        let locked_sample = locked.sample_entities(&engine, 0.5).unwrap();
        assert_eq!(locked_sample, engine.presentation_ref());

        // 6) Scene reset / snap cleanly discards previous tick so alpha = 0.5 snaps to current.
        interp.snap(&engine);
        let after_snap = interp.sample_entities(&engine, 0.5).unwrap();
        assert_eq!(after_snap, engine.presentation_ref());

        // 7) Simulation state_hash / checkpoint & snapshot are 100% untouched!
        let hash_after = engine_core::canonical_hash(&engine.checkpoint().unwrap()).unwrap();
        let snap_after = engine_core::canonical_hash(&engine.snapshot().unwrap()).unwrap();
        assert_eq!(hash_before, hash_after);
        assert_eq!(snap_before, snap_after);
    }

    #[test]
    fn camera_interpolation_handles_yaw_wraparound_and_cut_or_teleport_snaps() {
        let base_view = FollowCameraView {
            target: [0.0, 1.0, 0.0],
            yaw: 3.0, // ~171.9 deg
            pitch: 0.2,
            distance: 10.0,
            fov_y: 1.0,
            projection: engine_features::FollowCameraProjection::Perspective,
            ortho_height: 10.0,
            near: 0.1,
            far: 500.0,
        };
        let prev = VisualCamera {
            view: base_view.clone(),
            camera_id: Some(CAM_ID.into()),
            camera_target: Some(BODY_ID.into()),
            cut_epoch: 1,
            override_active: false,
            protected: false,
        };
        // Yaw wraps across +PI to -3.0 (~-171.9 deg); shortest delta is +0.283185 rad, NOT -6.0 rad!
        let curr = VisualCamera {
            view: FollowCameraView {
                target: [2.0, 1.0, 0.0],
                yaw: -3.0,
                pitch: 0.4,
                distance: 8.0,
                ..base_view.clone()
            },
            ..prev.clone()
        };
        let (mid, did_interp) = interpolate_camera_view(&prev, &curr, 0.5, 16.0);
        assert!(did_interp);
        approx_vec3(mid.target, [1.0, 1.0, 0.0], 1e-5);
        assert!(
            (mid.yaw - std::f32::consts::PI).abs() < 1e-4,
            "expected yaw wraparound midpoint near +PI, got {}",
            mid.yaw
        );
        assert!((mid.pitch - 0.3).abs() < 1e-5);
        // Base follow camera never interpolates beyond admitted curr distance.
        assert!((mid.distance - 8.0).abs() < 1e-5);

        // Camera cut snaps cleanly.
        let cut_curr = VisualCamera {
            cut_epoch: 2,
            ..curr.clone()
        };
        let (cut_view, cut_interp) = interpolate_camera_view(&prev, &cut_curr, 0.5, 16.0);
        assert!(!cut_interp);
        assert_eq!(cut_view, cut_curr.view);

        // Camera teleport beyond threshold snaps cleanly.
        let tele_curr = VisualCamera {
            view: FollowCameraView {
                target: [100.0, 1.0, 0.0],
                ..curr.view.clone()
            },
            ..curr.clone()
        };
        let (tele_view, tele_interp) = interpolate_camera_view(&prev, &tele_curr, 0.5, 16.0);
        assert!(!tele_interp);
        assert_eq!(tele_view, tele_curr.view);
    }

    #[test]
    fn hierarchy_interpolation_composes_parent_child_and_snaps_child_when_parent_teleports() {
        const PARENT_ID: &str = "a2000000-0000-4000-8000-000000000001";
        const CHILD_ID: &str = "a2000000-0000-4000-8000-000000000002";

        let mut builder = EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin).unwrap();
        builder
            .add_system(
                SystemDescriptor::new("test.hierarchy_motion").writes(engine_model::TRANSFORM),
                |world, ctx| {
                    if let Some(p) = world.get_mut::<Transform>(PARENT_ID) {
                        if ctx.tick == 0 {
                            p.translation = [4.0, 0.0, 0.0];
                        } else {
                            // Teleport parent by +100 units on tick 1 -> tick 2.
                            p.translation = [104.0, 0.0, 0.0];
                        }
                    }
                    if let Some(c) = world.get_mut::<Transform>(CHILD_ID) {
                        c.translation[1] += 2.0;
                    }
                    Ok(())
                },
            )
            .unwrap();

        let scene: engine_model::Scene = serde_json::from_value(json!({
            "schema_version": 1,
            "id": "a2000000-0000-4000-8000-000000000000",
            "label": "Hierarchy Interpolation Test",
            "entities": {
                PARENT_ID: {
                    "label": "Parent",
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [0.0, 0.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        }
                    }
                },
                CHILD_ID: {
                    "label": "Child",
                    "parent": PARENT_ID,
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [0.0, 1.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        }
                    }
                }
            }
        }))
        .unwrap();

        let mut engine = builder.build(scene, 3).unwrap();
        let mut interp = DesktopVisualInterpolator::new(InterpolationConfig::default());
        interp.snap(&engine);

        // Tick 0 -> 1: smooth parent motion (x: 0 -> 4) + child local motion (y: 1 -> 3).
        engine.step(InputState::default()).unwrap();
        interp.observe(&engine);
        let mid1 = interp.sample_entities(&engine, 0.5).unwrap().to_vec();
        let child_mid1 = mid1.iter().find(|e| e.id == CHILD_ID).unwrap();
        approx_vec3(child_mid1.translation, [2.0, 2.0, 0.0], 1e-5);

        // Tick 1 -> 2: parent teleports x: 4 -> 104, so BOTH parent and child snap cleanly!
        engine.step(InputState::default()).unwrap();
        interp.observe(&engine);
        let mid2 = interp.sample_entities(&engine, 0.5).unwrap().to_vec();
        let parent_mid2 = mid2.iter().find(|e| e.id == PARENT_ID).unwrap();
        let child_mid2 = mid2.iter().find(|e| e.id == CHILD_ID).unwrap();
        approx_vec3(parent_mid2.translation, [104.0, 0.0, 0.0], 1e-5);
        approx_vec3(child_mid2.translation, [104.0, 5.0, 0.0], 1e-5);
    }

    #[test]
    fn high_refresh_steady_state_is_ok_with_zero_static_ulp_drift_and_zero_clones() {
        const MOVING_IDS: [&str; 4] = [
            "b1000000-0000-4000-8000-000000000000",
            "b1000000-0000-4000-8000-000000000001",
            "b1000000-0000-4000-8000-000000000002",
            "b1000000-0000-4000-8000-000000000003",
        ];
        let entity_id = |i: usize| format!("b1000000-0000-4000-8000-{i:012x}");
        let static_count = 200usize;
        let moving_count = MOVING_IDS.len();
        let moving_ids: Vec<String> = MOVING_IDS.iter().map(|s| (*s).to_owned()).collect();

        let mut entities = serde_json::Map::new();
        for i in 0..moving_count {
            entities.insert(
                entity_id(i),
                json!({
                    "label": format!("Mover{i}"),
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [i as f32, 0.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        }
                    }
                }),
            );
        }
        for i in moving_count..(moving_count + static_count) {
            // Non-trivial arbitrary rotation + scale to catch any 1-ULP mat4_from_trs drift!
            let angle = (i as f32) * 0.137;
            let q = quat_from_axis_y(angle);
            entities.insert(
                entity_id(i),
                json!({
                    "label": format!("Static{i}"),
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [(i as f32) * 1.33, (i as f32) * -0.71, 2.5],
                            "rotation": q,
                            "scale": [1.25, 0.85, 1.1]
                        }
                    }
                }),
            );
        }

        let mut builder = EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin).unwrap();
        builder
            .add_system(
                SystemDescriptor::new("test.move_k").writes(engine_model::TRANSFORM),
                |world, ctx| {
                    // Move all K entities on ticks 0..3, then stop mover 0 on tick 3.
                    let active = if ctx.tick < 3 {
                        MOVING_IDS.as_slice()
                    } else {
                        &MOVING_IDS[1..]
                    };
                    for &id in active {
                        if let Some(t) = world.get_mut::<Transform>(id) {
                            t.translation[0] += 1.0;
                        }
                    }
                    Ok(())
                },
            )
            .unwrap();

        let scene: engine_model::Scene = serde_json::from_value(json!({
            "schema_version": 1,
            "id": "b1000000-0000-4000-8000-ffffffffffff",
            "label": "High-Refresh O(K) Interpolation Test",
            "entities": entities
        }))
        .unwrap();

        let mut engine = builder.build(scene, 11).unwrap();
        let mut interp = DesktopVisualInterpolator::new(InterpolationConfig::default());
        interp.snap(&engine);

        // Tick 0 -> Tick 1 (initializes reusable_entities once on first interpolated sample).
        engine.step(InputState::default()).unwrap();
        interp.observe(&engine);
        let (_, _, used, _) = interp
            .sample_entities_with_matrices_and_dirty(&engine, 0.25, false)
            .unwrap();
        assert!(used);

        // Steady-state 240 Hz sub-frames on the SAME tick: ZERO RenderEntity clones, exact K updates,
        // exact K dirty indices, and bit-for-bit identical static entities!
        let clones_before = interp.render_entity_clones;
        let updates_before = interp.interpolated_entity_updates;
        for alpha in [0.5_f32, 0.75, 0.9] {
            let (sampled, _, used, dirty) = interp
                .sample_entities_with_matrices_and_dirty(&engine, alpha, false)
                .unwrap();
            assert!(used);
            assert_eq!(dirty.map(<[usize]>::len), Some(moving_count));
            let live = engine.presentation_ref();
            for (a, b) in sampled.iter().zip(live.iter()) {
                if !moving_ids.contains(&a.id) {
                    assert_eq!(
                        a.world_matrix, b.world_matrix,
                        "static entity {} drifted in world_matrix",
                        a.id
                    );
                    assert_eq!(a.translation, b.translation);
                    assert_eq!(a.rotation, b.rotation);
                    assert_eq!(a.scale, b.scale);
                }
            }
        }
        assert_eq!(
            interp.render_entity_clones, clones_before,
            "120-240 Hz sub-tick frames must perform ZERO RenderEntity clones"
        );
        assert_eq!(
            interp.interpolated_entity_updates - updates_before,
            (moving_count * 3) as u64,
            "only the K moving entities may be interpolated per frame"
        );

        // Crossing tick boundary via exact frame (alpha = 1.0) -> next tick interpolated (alpha = 0.25):
        // dirty hints stay exact (Some(dirty), NEVER None full rebuild) and clones stay O(K)!
        let (_, _, used_exact, dirty_exact) = interp
            .sample_entities_with_matrices_and_dirty(&engine, 1.0, false)
            .unwrap();
        assert!(!used_exact);
        assert_eq!(
            dirty_exact.map(<[usize]>::len),
            Some(moving_count),
            "interpolated -> exact transition must keep exact O(K) dirty hints"
        );

        engine.step(InputState::default()).unwrap();
        interp.observe(&engine);
        let clones_before_tick = interp.render_entity_clones;
        let hot_updates_before_tick = interp.hot_soa_sync_updates;
        let (_, _, used_next, dirty_next) = interp
            .sample_entities_with_matrices_and_dirty(&engine, 0.25, false)
            .unwrap();
        assert!(used_next);
        assert_eq!(
            dirty_next.map(<[usize]>::len),
            Some(moving_count),
            "exact -> interpolated transition on next tick must keep exact O(K) dirty hints"
        );
        assert_eq!(
            interp.render_entity_clones - clones_before_tick,
            0,
            "transform-only tick must sync via Hot SoA arrays with ZERO cold RenderEntity clones"
        );
        assert_eq!(
            interp.hot_soa_sync_updates - hot_updates_before_tick,
            moving_count as u64,
            "transform-only tick must sync the K dirty slots from Hot SoA arrays"
        );

        // Tick 2 -> 3 -> 4: mover 0 stops moving on tick 3, so it restores to exact tick pose cleanly!
        engine.step(InputState::default()).unwrap();
        interp.observe(&engine);
        let _ = interp
            .sample_entities_with_matrices_and_dirty(&engine, 0.5, false)
            .unwrap();
        engine.step(InputState::default()).unwrap();
        interp.observe(&engine);
        let (sampled, _, _, dirty_stop) = interp
            .sample_entities_with_matrices_and_dirty(&engine, 0.5, false)
            .unwrap();
        // Dirty set includes the 3 still-moving entities + mover 0 which returned to exact pose!
        assert_eq!(dirty_stop.map(<[usize]>::len), Some(moving_count));
        let mover0_sampled = sampled.iter().find(|e| e.id == moving_ids[0]).unwrap();
        let mover0_live = engine
            .presentation_ref()
            .iter()
            .find(|e| e.id == moving_ids[0])
            .unwrap();
        assert_eq!(mover0_sampled.world_matrix, mover0_live.world_matrix);
        assert_eq!(mover0_sampled.translation, mover0_live.translation);
    }
}
