//! Decoupled presentation-side visual interpolation (`alpha` in `0.0..=1.0`) for
//! high-refresh native desktop displays (120–240 Hz) driven by a fixed 60 Hz simulation loop.
//!
//! Strictly presentation-only: captures previous-tick and current-tick visual transforms
//! and camera poses without ever mutating `Engine` / `EngineWorld` or affecting
//! deterministic `state_hash()` / checkpoints.

use engine_core::{Engine, RenderEntity, Skin, SpriteBatches2d, SpriteSkin2d, Transform};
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

const MAT4_IDENTITY: [[f32; 4]; 4] = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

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

#[derive(Clone, Default)]
struct TickVisualSnapshot {
    tick: u64,
    epoch: u64,
    reset_epoch: u64,
    scene_id: String,
    transforms: BTreeMap<String, VisualTransform>,
    camera: Option<VisualCamera>,
    joints: BTreeMap<String, Vec<String>>,
    joint_owners: BTreeMap<String, Joint>,
    sprite_skins: BTreeMap<String, SpriteSkin2d>,
    sprite_batches: Option<Arc<SpriteBatches2d>>,
}

impl TickVisualSnapshot {
    fn capture_into(&mut self, engine: &Engine, previous_batches: Option<&Arc<SpriteBatches2d>>) {
        let world = engine.world();
        self.tick = engine.tick();
        self.epoch = world.presentation_epoch();
        self.reset_epoch = world.presentation_reset_epoch();
        self.scene_id.clear();
        self.scene_id.push_str(world.scene_id());

        self.transforms.clear();
        for id in world.ids() {
            let vt = if let Some(view) = world.entity_view(&id) {
                let transform = view.get::<Transform>();
                let t = transform.cloned().unwrap_or_default();
                VisualTransform {
                    translation: t.translation,
                    rotation: t.rotation,
                    scale: t.scale,
                    generation: view.generation(),
                    version: world.presentation_entity_version(&id).unwrap_or(0),
                    parent: view.parent().map(str::to_owned),
                    transform_present: transform.is_some(),
                }
            } else {
                VisualTransform::default()
            };
            self.transforms.insert(id, vt);
        }

        self.joints.clear();
        if world.has_component_type::<Skin>() {
            for (id, skin) in world.iter::<Skin>() {
                self.joints.insert(id.to_owned(), skin.joints.clone());
            }
        }
        self.joint_owners.clear();
        if world.has_component_type::<Joint>() {
            for (id, joint) in world.iter::<Joint>() {
                self.joint_owners.insert(id.to_owned(), joint.clone());
            }
        }
        self.sprite_skins.clear();
        if world.has_component_type::<SpriteSkin2d>() {
            for (id, skin) in world.iter::<SpriteSkin2d>() {
                self.sprite_skins.insert(id.to_owned(), skin.clone());
            }
        }
        self.sprite_batches = world.sprite_batches().map(|live| {
            if let Some(prev) = previous_batches
                && prev.as_ref() == live
            {
                Arc::clone(prev)
            } else {
                Arc::new(live.clone())
            }
        });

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
        self.camera = follow_camera_view(world)
            .ok()
            .flatten()
            .map(|view| VisualCamera {
                view,
                camera_id,
                camera_target,
                cut_epoch,
                override_active,
                protected,
            });
    }

    fn compatible_with(&self, next: &Self) -> bool {
        self.scene_id == next.scene_id
            && self.reset_epoch == next.reset_epoch
            && self.tick.checked_add(1) == Some(next.tick)
    }

    fn entity_continuous(&self, next: &Self, id: &str, teleport_threshold: f32) -> bool {
        let mut cursor = Some(id);
        for _ in 0..=next.transforms.len() {
            let Some(cur_id) = cursor else {
                return true;
            };
            let (Some(a), Some(b)) = (self.transforms.get(cur_id), next.transforms.get(cur_id))
            else {
                return false;
            };
            if a.transform_present != b.transform_present
                || a.generation != b.generation
                || a.version != b.version
                || a.parent != b.parent
                || self.joint_owners.get(cur_id) != next.joint_owners.get(cur_id)
                || !within_teleport_threshold(a.translation, b.translation, teleport_threshold)
            {
                return false;
            }
            if let Some(joint) = next.joint_owners.get(cur_id) {
                let (Some(ra), Some(rb)) = (
                    self.transforms.get(&joint.rig),
                    next.transforms.get(&joint.rig),
                ) else {
                    return false;
                };
                if ra.generation != rb.generation
                    || ra.version != rb.version
                    || !within_teleport_threshold(
                        ra.translation,
                        rb.translation,
                        teleport_threshold,
                    )
                {
                    return false;
                }
            }
            cursor = b.parent.as_deref();
        }
        false
    }
}

/// Presentation-side visual interpolator for native desktop high-refresh rendering.
///
/// Captures `prev` vs `curr` tick snapshots strictly outside simulation state, interpolates
/// entity transforms (`lerp` translation/scale + shortest-arc `slerp` rotation) and camera
/// poses for fractional `alpha` in `0.0..=1.0`, and snaps cleanly on entity spawn, teleport
/// discontinuities, scene load/reset, or `fixed_step_only` mode.
#[derive(Default)]
pub struct DesktopVisualInterpolator {
    prev: Option<TickVisualSnapshot>,
    curr: Option<TickVisualSnapshot>,
    config: InterpolationConfig,
    reusable_entities: Vec<RenderEntity>,
    last_dirty_indices: Vec<usize>,
    last_dirty_exact: bool,
    last_sample_interpolated: bool,
    telemetry: InterpolationTelemetry,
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

    /// Exact entity indices whose transforms changed during the most recent interpolated
    /// sample (`None` when topology changed or the last sample was non-interpolated).
    pub fn last_dirty_indices(&self) -> Option<&[usize]> {
        self.last_dirty_exact
            .then_some(self.last_dirty_indices.as_slice())
    }

    pub fn prev_transforms(&self) -> Option<&BTreeMap<String, VisualTransform>> {
        self.prev.as_ref().map(|s| &s.transforms)
    }

    pub fn curr_transforms(&self) -> Option<&BTreeMap<String, VisualTransform>> {
        self.curr.as_ref().map(|s| &s.transforms)
    }

    pub fn prev_camera(&self) -> Option<&VisualCamera> {
        self.prev.as_ref().and_then(|s| s.camera.as_ref())
    }

    pub fn curr_camera(&self) -> Option<&VisualCamera> {
        self.curr.as_ref().and_then(|s| s.camera.as_ref())
    }

    /// Snap cleanly to `engine`'s current state (discarding `prev`), e.g. on initial boot,
    /// scene load, world travel, hot-reload, or chunk-page swap. Never mutates `engine`.
    pub fn snap(&mut self, engine: &Engine) {
        let mut recycled = self.prev.take().unwrap_or_default();
        recycled.capture_into(engine, None);
        self.curr = Some(recycled);
    }

    /// Record a completed fixed simulation tick boundary, shifting previous `curr` into `prev`
    /// only when tick/scene/reset_epoch are contiguous. Never mutates `engine`.
    pub fn observe(&mut self, engine: &Engine) {
        let mut next = self.prev.take().unwrap_or_default();
        let prev_batches = self.curr.as_ref().and_then(|c| c.sprite_batches.as_ref());
        next.capture_into(engine, prev_batches);
        self.prev = self
            .curr
            .take()
            .filter(|prior| prior.compatible_with(&next));
        self.curr = Some(next);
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
        if let Some((prev, curr)) = Self::valid_bracket(
            &self.prev,
            &self.curr,
            self.config.fixed_step_only,
            engine,
            alpha,
        ) && let (Some(prev_batches), Some(curr_batches)) =
            (&prev.sprite_batches, &curr.sprite_batches)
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
        if let Some(curr) = self.curr.as_ref()
            && curr.tick == engine.tick()
            && let Some(curr_batches) = &curr.sprite_batches
            && curr_batches.as_ref() == live
        {
            curr_batches.validate()?;
            return Ok(Some(SpriteBatchesBracket::Shared(Arc::clone(curr_batches))));
        }
        live.validate()?;
        Ok(Some(SpriteBatchesBracket::Shared(Arc::new(live.clone()))))
    }

    fn valid_bracket<'a>(
        prev: &'a Option<TickVisualSnapshot>,
        curr: &'a Option<TickVisualSnapshot>,
        fixed_step_only: bool,
        engine: &Engine,
        alpha: f32,
    ) -> Option<(&'a TickVisualSnapshot, &'a TickVisualSnapshot)> {
        if fixed_step_only || !alpha.is_finite() || alpha >= 1.0 {
            return None;
        }
        let prev = prev.as_ref()?;
        let curr = curr.as_ref()?;
        if curr.tick == engine.tick()
            && curr.epoch == engine.world().presentation_epoch()
            && curr.reset_epoch == engine.world().presentation_reset_epoch()
            && curr.scene_id == engine.world().scene_id()
            && prev.compatible_with(curr)
        {
            Some((prev, curr))
        } else {
            None
        }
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
        let Some((prev, curr)) = Self::valid_bracket(
            &self.prev,
            &self.curr,
            self.config.fixed_step_only,
            engine,
            alpha,
        ) else {
            self.last_sample_interpolated = false;
            self.last_dirty_exact = false;
            self.last_dirty_indices.clear();
            self.telemetry.exact_frames = self.telemetry.exact_frames.saturating_add(1);
            let matrices = if include_matrices {
                let world = engine.world();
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
        };

        let threshold = self.config.teleport_distance_threshold;
        // Build per-entity continuity mask, also blocking skinned meshes if any bound joint/bone is discontinuous.
        let mut continuous: BTreeMap<&str, bool> = BTreeMap::new();
        for id in curr.transforms.keys() {
            let ok = prev.entity_continuous(curr, id, threshold);
            continuous.insert(id.as_str(), ok);
        }
        if !curr.joints.is_empty() || !prev.joints.is_empty() {
            for id in prev.joints.keys().chain(curr.joints.keys()) {
                let old = prev.joints.get(id);
                let new = curr.joints.get(id);
                let ok = old == new
                    && continuous.get(id.as_str()).copied().unwrap_or(false)
                    && new.is_some_and(|js| {
                        js.iter()
                            .all(|j| continuous.get(j.as_str()).copied().unwrap_or(false))
                    });
                if !ok {
                    if let Some(entry) = continuous.get_mut(id.as_str()) {
                        *entry = false;
                    }
                    for j in old.into_iter().chain(new).flatten() {
                        if let Some(entry) = continuous.get_mut(j.as_str()) {
                            *entry = false;
                        }
                    }
                }
            }
        }
        if !curr.sprite_skins.is_empty() || !prev.sprite_skins.is_empty() {
            for id in prev.sprite_skins.keys().chain(curr.sprite_skins.keys()) {
                let old = prev.sprite_skins.get(id);
                let new = curr.sprite_skins.get(id);
                let ok = old == new
                    && continuous.get(id.as_str()).copied().unwrap_or(false)
                    && new.is_some_and(|skin| {
                        skin.bones
                            .iter()
                            .all(|b| continuous.get(b.entity.as_str()).copied().unwrap_or(false))
                    });
                if !ok {
                    if let Some(entry) = continuous.get_mut(id.as_str()) {
                        *entry = false;
                    }
                    for skin in old.into_iter().chain(new) {
                        for bone in &skin.bones {
                            if let Some(entry) = continuous.get_mut(bone.entity.as_str()) {
                                *entry = false;
                            }
                        }
                    }
                }
            }
        }

        // Compose world matrices (handling arbitrary parent->child chains without shear loss).
        let mut local_poses: BTreeMap<&str, (VisualTransform, bool)> = BTreeMap::new();
        let mut snapped_count = 0u64;
        for (id, curr_t) in &curr.transforms {
            let ok = continuous.get(id.as_str()).copied().unwrap_or(false);
            if ok && let Some(prev_t) = prev.transforms.get(id) {
                let (pose, did_interp) = interpolate_transform(prev_t, curr_t, alpha, threshold);
                if !did_interp {
                    snapped_count += 1;
                }
                local_poses.insert(id.as_str(), (pose, did_interp));
            } else {
                snapped_count += 1;
                local_poses.insert(id.as_str(), (curr_t.clone(), false));
            }
        }

        let mut world_mats: BTreeMap<&str, [[f32; 4]; 4]> = BTreeMap::new();
        let mut chain: Vec<&str> = Vec::new();
        let entity_count = curr.transforms.len();
        for id in curr.transforms.keys() {
            if world_mats.contains_key(id.as_str()) {
                continue;
            }
            let (pose, _) = &local_poses[id.as_str()];
            if pose.parent.is_none() {
                world_mats.insert(
                    id.as_str(),
                    mat4_from_trs(pose.scale, pose.rotation, pose.translation),
                );
                continue;
            }
            chain.clear();
            let mut cursor: Option<&str> = Some(id.as_str());
            while let Some(cur) = cursor {
                if world_mats.contains_key(cur) {
                    break;
                }
                chain.push(cur);
                if chain.len() > entity_count {
                    return Err("Cyclic interpolation hierarchy".into());
                }
                let parent = curr.transforms.get(cur).and_then(|t| t.parent.as_deref());
                if let Some(p) = parent
                    && !curr.transforms.contains_key(p)
                {
                    return Err("Missing interpolation parent".into());
                }
                cursor = parent;
            }
            while let Some(cur) = chain.pop() {
                let (cur_pose, _) = &local_poses[cur];
                let local_m =
                    mat4_from_trs(cur_pose.scale, cur_pose.rotation, cur_pose.translation);
                let parent_m = cur_pose
                    .parent
                    .as_deref()
                    .and_then(|p| world_mats.get(p).copied())
                    .unwrap_or(MAT4_IDENTITY);
                world_mats.insert(cur, mat4_mul(parent_m, local_m));
            }
        }

        // Populate reusable entity buffer in place (preserving inner String/Vec capacities).
        let src = engine.presentation_ref();
        let same_len_before = self.reusable_entities.len() == src.len()
            && self
                .reusable_entities
                .iter()
                .zip(src.iter())
                .all(|(a, b)| a.id == b.id);
        self.last_dirty_indices.clear();
        let overlap = self.reusable_entities.len().min(src.len());
        for (idx, (slot, item)) in self
            .reusable_entities
            .iter_mut()
            .zip(src.iter())
            .take(overlap)
            .enumerate()
        {
            let prev_world = slot.world_matrix;
            let prev_trs = (slot.translation, slot.rotation, slot.scale);
            let prev_active = slot.active;
            slot.clone_from(item);
            if same_len_before
                && (slot.active != prev_active
                    || slot.world_matrix != prev_world
                    || (slot.translation, slot.rotation, slot.scale) != prev_trs)
            {
                self.last_dirty_indices.push(idx);
            }
        }
        if src.len() < self.reusable_entities.len() {
            self.reusable_entities.truncate(src.len());
        } else if src.len() > self.reusable_entities.len() {
            self.reusable_entities.extend_from_slice(&src[overlap..]);
        }
        for (idx, entity) in self.reusable_entities.iter_mut().enumerate() {
            if let Some(&matrix) = world_mats.get(entity.id.as_str()) {
                let changed = entity.world_matrix != Some(matrix);
                entity.world_matrix = Some(matrix);
                if let Some((local_pose, did_interp)) = local_poses.get(entity.id.as_str()) {
                    if local_pose.parent.is_none() {
                        entity.translation = local_pose.translation;
                        entity.rotation = local_pose.rotation;
                        entity.scale = local_pose.scale;
                    } else {
                        let (t, r, s) = mat4_to_trs(matrix);
                        entity.translation = t;
                        entity.rotation = r;
                        entity.scale = s;
                    }
                    if same_len_before && (*did_interp || changed) {
                        self.last_dirty_indices.push(idx);
                    }
                } else {
                    let (t, r, s) = mat4_to_trs(matrix);
                    entity.translation = t;
                    entity.rotation = r;
                    entity.scale = s;
                    if same_len_before && changed {
                        self.last_dirty_indices.push(idx);
                    }
                }
            }
            if let Some(skin) = &mut entity.sprite_skin {
                let source = curr
                    .sprite_skins
                    .get(&entity.id)
                    .ok_or("Missing interpolated sprite skin")?;
                skin.bone_world = source
                    .bones
                    .iter()
                    .map(|bone| {
                        let mat = world_mats
                            .get(bone.entity.as_str())
                            .copied()
                            .ok_or("Missing interpolated sprite bone")?;
                        planar_matrix_from_mat4(mat)
                    })
                    .collect::<Result<_, String>>()?;
            }
            if let Some(skin) = &mut entity.skin {
                let joints = curr
                    .joints
                    .get(&entity.id)
                    .ok_or("Missing interpolated skin binding")?;
                skin.joint_world_matrices = joints
                    .iter()
                    .map(|jid| {
                        world_mats
                            .get(jid.as_str())
                            .copied()
                            .ok_or_else(|| format!("Missing interpolated joint {jid}"))
                    })
                    .collect::<Result<_, _>>()?;
            }
        }
        if same_len_before && self.last_dirty_indices.len() > 1 {
            self.last_dirty_indices.sort_unstable();
            self.last_dirty_indices.dedup();
        }
        self.last_sample_interpolated = true;
        self.last_dirty_exact = same_len_before;

        self.telemetry.interpolated_frames = self.telemetry.interpolated_frames.saturating_add(1);
        self.telemetry.snapped_entities = self
            .telemetry
            .snapped_entities
            .saturating_add(snapped_count);
        let matrices = include_matrices.then(|| {
            presentation_matrices_from_cols(
                world_mats.into_iter().map(|(id, m)| (id.to_owned(), m)),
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
        let Some((prev, curr)) = Self::valid_bracket(
            &self.prev,
            &self.curr,
            self.config.fixed_step_only,
            engine,
            alpha,
        ) else {
            return follow_camera_view(engine.world());
        };
        let (Some(a), Some(b)) = (&prev.camera, &curr.camera) else {
            return follow_camera_view(engine.world());
        };
        // Non-override cameras also verify their camera & target entities did not teleport/respawn.
        if !a.override_active && !b.override_active {
            let threshold = self.config.teleport_distance_threshold;
            let cam_ok = b
                .camera_id
                .as_deref()
                .is_some_and(|id| prev.entity_continuous(curr, id, threshold));
            let target_ok = b
                .camera_target
                .as_deref()
                .is_some_and(|id| prev.entity_continuous(curr, id, threshold));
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
}
