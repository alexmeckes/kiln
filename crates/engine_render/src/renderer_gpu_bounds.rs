//! Conservative per-view rejection only. No particle simulation or saved state lives here.
use engine_model::gpu_particles::{GpuParticleEmitter, GpuParticleState};
use engine_model::{ParticleShape, ParticleVelocityShape};
use glam::{DMat4, DVec3, DVec4, Mat4};

#[derive(Clone, Copy)]
struct Bounds {
    center: DVec3,
    half: DVec3,
}

#[derive(Clone, Copy)]
struct SourceEnvelope {
    extent: DVec3,
    lo: DVec3,
    hi: DVec3,
    lo_hi_max_abs: DVec3,
    acceleration: DVec3,
    acceleration_abs: DVec3,
    size: f64,
}

impl SourceEnvelope {
    fn new(source: &GpuParticleEmitter) -> Self {
        let extent = match source.shape {
            ParticleShape::Box => DVec3::from_array(source.position_extent.map(f64::from)),
            ParticleShape::Disk { outer_radius, .. } => {
                DVec3::new(f64::from(outer_radius), f64::from(outer_radius), 0.)
            }
            ParticleShape::Sphere { outer_radius, .. } => DVec3::splat(f64::from(outer_radius)),
        };
        let (lo, hi) = match source.velocity_shape {
            ParticleVelocityShape::Box => (
                DVec3::from_array(source.velocity_min.map(f64::from)),
                DVec3::from_array(source.velocity_max.map(f64::from)),
            ),
            // A speed cube encloses every cone orientation, including a full sphere.
            ParticleVelocityShape::Cone { speed, .. } => (
                -DVec3::splat(f64::from(speed[1])),
                DVec3::splat(f64::from(speed[1])),
            ),
        };
        let acceleration = DVec3::from_array(source.acceleration.map(f64::from));
        // Billboard size is in world units, independent of emitter scale. A full
        // size radius encloses every rotated square, including curve extrema.
        let size = source
            .size_curve
            .iter()
            .fold(f64::from(source.size), |size, key| {
                size.max(f64::from(key.value))
            });
        let size = source
            .billboard
            .as_ref()
            .map_or(size, |style| f64::from(style.radius(size as f32)));
        Self {
            extent,
            lo,
            hi,
            lo_hi_max_abs: lo.abs().max(hi.abs()),
            acceleration,
            acceleration_abs: acceleration.abs(),
            size,
        }
    }

    fn bounds(&self, lifetime_ticks: u32, model: Mat4, age: Option<u32>) -> Bounds {
        let (center, half) = if let Some(ticks) = age {
            let t = f64::from(ticks) / 60.;
            (
                (self.lo + self.hi) * (0.5 * t) + self.acceleration * (0.5 * t * t),
                self.extent + (self.hi - self.lo) * (0.5 * t),
            )
        } else {
            // Legacy seeded ages span the lifetime. Absolute envelopes include
            // interior ballistic extrema, not merely the two endpoint positions.
            let t = f64::from(lifetime_ticks) / 60.;
            (
                DVec3::ZERO,
                self.extent + self.lo_hi_max_abs * t + self.acceleration_abs * (0.5 * t * t),
            )
        };
        let m = DMat4::from_cols_array(&model.to_cols_array().map(f64::from));
        let axes = [
            m.x_axis.truncate().abs(),
            m.y_axis.truncate().abs(),
            m.z_axis.truncate().abs(),
        ];
        let world_center = (m * center.extend(1.)).truncate();
        let world_half = axes[0] * half.x + axes[1] * half.y + axes[2] * half.z;
        // GPU arithmetic may fuse operations or flush subnormals. Retain a generous
        // roundoff envelope from absolute operands, including cancelled motion terms.
        let t = f64::from(age.unwrap_or(lifetime_ticks)) / 60.;
        let magnitude =
            self.extent + self.lo_hi_max_abs * t + self.acceleration_abs * (0.5 * t * t);
        let scale = axes[0] * magnitude.x
            + axes[1] * magnitude.y
            + axes[2] * magnitude.z
            + m.w_axis.truncate().abs();
        let roundoff = (scale + DVec3::splat(self.size + 1.)) * (64. * f64::from(f32::EPSILON));
        Bounds {
            center: world_center,
            half: world_half + DVec3::splat(self.size) + roundoff,
        }
    }
}

#[cfg(test)]
fn bounds(source: &GpuParticleEmitter, model: Mat4, age: Option<u32>) -> Bounds {
    SourceEnvelope::new(source).bounds(source.lifetime_ticks, model, age)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FrustumContainment {
    Outside,
    Intersecting,
    Inside,
}

/// Packed `f32` frustum plane tuple `(plane, abs_plane_xyz, abs_sum)` for GPU compute culling.
pub(super) type RawGpuPlane = ([f32; 4], [f32; 3], [f32; 4]);

#[derive(Clone, Copy)]
struct PackedPlane {
    xyz: DVec3,
    w: f64,
    abs_xyz: DVec3,
    abs_sum_xyz: DVec3,
    abs_sum_w: f64,
}

impl PackedPlane {
    const ZERO: Self = Self {
        xyz: DVec3::ZERO,
        w: 0.0,
        abs_xyz: DVec3::ZERO,
        abs_sum_xyz: DVec3::ZERO,
        abs_sum_w: 0.0,
    };
}

#[derive(Clone, Copy)]
pub(super) struct FrustumPlanes {
    finite: bool,
    /// Precomputed `(plane = a + b, plane.xyz.abs(), a.abs() + b.abs())` per frustum face
    /// stored as flat `(xyz, w)` components so every `classify_aabb` avoids recomputing
    /// `DVec4` additions, `abs()`, and homogeneous `.extend(1.0)` padding.
    planes: [PackedPlane; 6],
}

impl FrustumPlanes {
    pub(super) fn new(projection: Mat4) -> Self {
        if !projection.is_finite() {
            return Self {
                finite: false,
                planes: [PackedPlane::ZERO; 6],
            };
        }
        let m = DMat4::from_cols_array(&projection.to_cols_array().map(f64::from)).transpose();
        let rows = [m.x_axis, m.y_axis, m.z_axis, m.w_axis];
        let pack = |a: DVec4, b: DVec4| {
            let plane = a + b;
            let abs_sum = a.abs() + b.abs();
            PackedPlane {
                xyz: plane.truncate(),
                w: plane.w,
                abs_xyz: plane.truncate().abs(),
                abs_sum_xyz: abs_sum.truncate(),
                abs_sum_w: abs_sum.w,
            }
        };
        // WebGPU homogeneous clipping: -w<=x,y<=w and 0<=z<=w.
        Self {
            finite: true,
            planes: [
                pack(rows[3], rows[0]),
                pack(rows[3], -rows[0]),
                pack(rows[3], rows[1]),
                pack(rows[3], -rows[1]),
                pack(rows[2], DVec4::ZERO),
                pack(rows[3], -rows[2]),
            ],
        }
    }

    /// Conservative AABB-vs-frustum classification. Non-finite bounds or frusta
    /// fail open to `Intersecting` so uncertain math never drops a caster or skips
    /// per-instance culling erroneously.
    #[inline]
    pub(super) fn classify_aabb(&self, min: glam::Vec3, max: glam::Vec3) -> FrustumContainment {
        if !self.finite || !min.is_finite() || !max.is_finite() {
            return FrustumContainment::Intersecting;
        }
        let min_d = min.as_dvec3();
        let max_d = max.as_dvec3();
        self.classify_finite_bounds((min_d + max_d) * 0.5, (max_d - min_d).abs() * 0.5)
    }

    #[inline]
    fn classify_finite_bounds(&self, center: DVec3, half: DVec3) -> FrustumContainment {
        let abs_extent = center.abs() + half;
        let mut all_inside = true;
        for plane in &self.planes {
            let center_dot = plane.xyz.dot(center) + plane.w;
            let extent = plane.abs_xyz.dot(half);
            let magnitude = plane.abs_sum_xyz.dot(abs_extent) + plane.abs_sum_w;
            let margin = 64. * f64::from(f32::EPSILON) * magnitude.max(1.);
            if center_dot + extent < -margin {
                return FrustumContainment::Outside;
            }
            if center_dot - extent < margin {
                all_inside = false;
            }
        }
        if all_inside {
            FrustumContainment::Inside
        } else {
            FrustumContainment::Intersecting
        }
    }

    /// Conservative AABB-vs-frustum intersection test. Non-finite bounds or
    /// frusta always return `true` so uncertain math can never drop a caster.
    #[inline]
    pub(super) fn intersects_aabb(&self, min: glam::Vec3, max: glam::Vec3) -> bool {
        self.classify_aabb(min, max) != FrustumContainment::Outside
    }

    /// Export the 6 frustum planes in `f32` for GPU compute frustum culling.
    pub(super) fn gpu_planes(&self) -> (bool, [RawGpuPlane; 6]) {
        let planes = std::array::from_fn(|i| {
            let p = &self.planes[i];
            (
                p.xyz.extend(p.w).as_vec4().to_array(),
                p.abs_xyz.as_vec3().to_array(),
                p.abs_sum_xyz.extend(p.abs_sum_w).as_vec4().to_array(),
            )
        });
        (self.finite, planes)
    }
}

/// Exact Arvo transform of a local-space AABB with precomputed `(center, half)`
/// by an arbitrary 3x4 row-major affine matrix.
#[inline]
pub(super) fn transform_aabb_center_half(
    center: glam::Vec3,
    half: glam::Vec3,
    model_rows: &[[f32; 4]; 3],
) -> (glam::Vec3, glam::Vec3) {
    let x = glam::Vec3::new(model_rows[0][0], model_rows[1][0], model_rows[2][0]);
    let y = glam::Vec3::new(model_rows[0][1], model_rows[1][1], model_rows[2][1]);
    let z = glam::Vec3::new(model_rows[0][2], model_rows[1][2], model_rows[2][2]);
    let w = glam::Vec3::new(model_rows[0][3], model_rows[1][3], model_rows[2][3]);
    let world_center = x * center.x + y * center.y + z * center.z + w;
    let world_half = x.abs() * half.x + y.abs() * half.y + z.abs() * half.z;
    (world_center - world_half, world_center + world_half)
}

/// Exact Arvo transform of a local-space AABB by an arbitrary affine 4x4 matrix.
#[inline]
pub(super) fn transform_aabb(
    local_min: glam::Vec3,
    local_max: glam::Vec3,
    model: Mat4,
) -> (glam::Vec3, glam::Vec3) {
    let center = (local_min + local_max) * 0.5;
    let half = (local_max - local_min).abs() * 0.5;
    let world_center = model.transform_point3(center);
    let world_half = model.x_axis.truncate().abs() * half.x
        + model.y_axis.truncate().abs() * half.y
        + model.z_axis.truncate().abs() * half.z;
    (world_center - world_half, world_center + world_half)
}

impl Bounds {
    #[inline]
    fn classify_in(self, frustum: &FrustumPlanes) -> FrustumContainment {
        if !self.center.is_finite() || !self.half.is_finite() || !frustum.finite {
            return FrustumContainment::Intersecting; // Uncertain math must never hide an effect.
        }
        frustum.classify_finite_bounds(self.center, self.half)
    }

    #[inline]
    fn visible_in(self, frustum: &FrustumPlanes) -> bool {
        self.classify_in(frustum) != FrustumContainment::Outside
    }
}

/// Finite cohorts use their saved age and birth frame. One visible cohort keeps
/// the whole owner; no per-particle readback, reordering or partial dispatch.
pub(super) fn visible(
    source: &GpuParticleEmitter,
    state: &GpuParticleState,
    model: Mat4,
    projection: Mat4,
) -> bool {
    let envelope = SourceEnvelope::new(source);
    let frustum = FrustumPlanes::new(projection);
    if let Some(stream) = &state.stream {
        stream.batches.iter().any(|batch| {
            envelope
                .bounds(
                    source.lifetime_ticks,
                    batch
                        .birth_frame
                        .as_ref()
                        .map_or(model, Mat4::from_cols_array_2d),
                    Some(batch.age_ticks),
                )
                .visible_in(&frustum)
        })
    } else {
        envelope
            .bounds(source.lifetime_ticks, model, None)
            .visible_in(&frustum)
    }
}

/// Conservative frustum visibility for an auto-offloaded CPU `ParticleEmitter`.
/// Non-finite transforms/projections conservatively fail open (`true`).
pub(super) fn auto_offload_visible(
    emitter: &engine_features::AutoOffloadGpuEmitter,
    projection: Mat4,
) -> bool {
    if emitter.batches.is_empty() || emitter.total_span == 0 {
        return false;
    }
    let frustum = FrustumPlanes::new(projection);
    if !frustum.finite {
        return true;
    }
    let source = &emitter.source;
    let (pos_center, pos_extent) = match source.shape {
        ParticleShape::Box => {
            let pmin = DVec3::from_array(source.position_min.map(f64::from));
            let pmax = DVec3::from_array(source.position_max.map(f64::from));
            ((pmin + pmax) * 0.5, (pmax - pmin).abs() * 0.5)
        }
        ParticleShape::Disk { outer_radius, .. } => (
            DVec3::ZERO,
            DVec3::new(f64::from(outer_radius), f64::from(outer_radius), 0.0),
        ),
        ParticleShape::Sphere { outer_radius, .. } => {
            (DVec3::ZERO, DVec3::splat(f64::from(outer_radius)))
        }
    };
    let (vel_lo, vel_hi) = match source.velocity_shape {
        ParticleVelocityShape::Box => (
            DVec3::from_array(source.velocity_min.map(f64::from)),
            DVec3::from_array(source.velocity_max.map(f64::from)),
        ),
        ParticleVelocityShape::Cone { speed, .. } => (
            -DVec3::splat(f64::from(speed[1])),
            DVec3::splat(f64::from(speed[1])),
        ),
    };
    let vel_center = (vel_lo + vel_hi) * 0.5;
    let vel_half = (vel_hi - vel_lo).abs() * 0.5;
    let vel_max_abs = vel_lo.abs().max(vel_hi.abs());
    let accel = DVec3::from_array(source.acceleration.map(f64::from));
    let accel_abs = accel.abs();
    let peak_size = source
        .size
        .iter()
        .fold(0.0_f64, |acc, key| acc.max(f64::from(key.value)));
    let size_radius = source
        .billboard
        .as_ref()
        .map_or(peak_size, |style| f64::from(style.radius(peak_size as f32)));
    let is_local = source.space == engine_features::ParticleSpace::Local;
    let local_model = DMat4::from_cols_array(
        &Mat4::from_cols_array_2d(&emitter.world_matrix)
            .to_cols_array()
            .map(f64::from),
    );

    emitter.batches.iter().any(|batch| {
        let t = f64::from(batch.age_ticks) / 60.0;
        let birth = DMat4::from_cols_array(
            &Mat4::from_cols_array_2d(&batch.birth_frame)
                .to_cols_array()
                .map(f64::from),
        );
        let b_axes = [
            birth.x_axis.truncate().abs(),
            birth.y_axis.truncate().abs(),
            birth.z_axis.truncate().abs(),
        ];
        // Start + vel*t in simulation space (world for World space, emitter-local for Local space).
        let sim_center =
            (birth * (pos_center + vel_center * t).extend(1.0)).truncate() + accel * (0.5 * t * t);
        let local_half = pos_extent + vel_half * t;
        let sim_half =
            b_axes[0] * local_half.x + b_axes[1] * local_half.y + b_axes[2] * local_half.z;
        let (world_center, world_half, scale_ref) = if is_local {
            let l_axes = [
                local_model.x_axis.truncate().abs(),
                local_model.y_axis.truncate().abs(),
                local_model.z_axis.truncate().abs(),
            ];
            let wc = (local_model * sim_center.extend(1.0)).truncate();
            let wh = l_axes[0] * sim_half.x + l_axes[1] * sim_half.y + l_axes[2] * sim_half.z;
            let mag = pos_extent + vel_max_abs * t + accel_abs * (0.5 * t * t);
            let s = l_axes[0] * mag.x
                + l_axes[1] * mag.y
                + l_axes[2] * mag.z
                + local_model.w_axis.truncate().abs();
            (wc, wh, s)
        } else {
            let mag = pos_extent + vel_max_abs * t;
            let s = b_axes[0] * mag.x
                + b_axes[1] * mag.y
                + b_axes[2] * mag.z
                + birth.w_axis.truncate().abs()
                + accel_abs * (0.5 * t * t);
            (sim_center, sim_half, s)
        };
        let roundoff =
            (scale_ref + DVec3::splat(size_radius + 1.0)) * (64.0 * f64::from(f32::EPSILON));
        Bounds {
            center: world_center,
            half: world_half + DVec3::splat(size_radius) + roundoff,
        }
        .visible_in(&frustum)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_model::gpu_particles::{GpuParticleBatch, GpuParticleStream};
    fn source() -> GpuParticleEmitter {
        serde_json::from_value(serde_json::json!({"count":64,"lifetime_ticks":120,"seed":1,"position_extent":[0,0,0],"velocity_min":[0,0,0],"velocity_max":[0,0,0],"acceleration":[0,0,0],"size":0.1,"color":[1,1,1,1]})).unwrap()
    }
    fn state() -> GpuParticleState {
        GpuParticleState {
            source_hash: String::new(),
            phase_tick: 0,
            stream: None,
        }
    }
    fn pose(x: f32, y: f32, z: f32) -> Mat4 {
        Mat4::from_translation(glam::Vec3::new(x, y, z))
    }
    #[test]
    fn stretched_and_wide_billboards_keep_offscreen_centers_visible() {
        let mut s = source();
        assert!(!visible(&s, &state(), pose(2., 0., 0.5), Mat4::IDENTITY));
        s.billboard = Some(engine_model::ParticleBillboard {
            aspect_ratio: 16.,
            ..Default::default()
        });
        assert!(visible(&s, &state(), pose(2., 0., 0.5), Mat4::IDENTITY));
        s.billboard = Some(engine_model::ParticleBillboard {
            stretch_seconds: 0.5,
            max_length: 3.,
            ..Default::default()
        });
        assert!(visible(&s, &state(), pose(2., 0., 0.5), Mat4::IDENTITY));
        assert!(!visible(&s, &state(), pose(8., 0., 0.5), Mat4::IDENTITY));
    }
    #[test]
    fn shaped_radius_and_cone_motion_keep_visible_edges() {
        let mut s = source();
        let state = state();
        assert!(!visible(&s, &state, pose(2., 0., 0.5), Mat4::IDENTITY));
        s.shape = ParticleShape::Disk {
            inner_radius: 1.,
            outer_radius: 1.,
        };
        assert!(visible(&s, &state, pose(2., 0., 0.5), Mat4::IDENTITY));
        s.shape = ParticleShape::Sphere {
            inner_radius: 0.,
            outer_radius: 1.,
        };
        assert!(visible(&s, &state, pose(0., 0., 2.), Mat4::IDENTITY));
        s.shape = ParticleShape::Box;
        s.velocity_shape = ParticleVelocityShape::Cone {
            axis: [-1., 0., 0.],
            half_angle_radians: 0.,
            speed: [1., 1.],
        };
        assert!(visible(&s, &state, pose(2., 0., 0.5), Mat4::IDENTITY));
        assert!(!visible(&s, &state, pose(5., 0., 0.5), Mat4::IDENTITY));
    }
    #[test]
    fn all_six_planes_and_grazing_squares() {
        let source = source();
        let state = state();
        assert!(visible(&source, &state, pose(0., 0., 0.5), Mat4::IDENTITY));
        for p in [
            pose(-2., 0., 0.5),
            pose(2., 0., 0.5),
            pose(0., -2., 0.5),
            pose(0., 2., 0.5),
            pose(0., 0., -1.),
            pose(0., 0., 2.),
        ] {
            assert!(!visible(&source, &state, p, Mat4::IDENTITY));
        }
        assert!(visible(
            &source,
            &state,
            pose(1.05, 0., 0.5),
            Mat4::IDENTITY
        ));
    }
    #[test]
    fn finite_birth_frames_override_offscreen_owner_and_empty_is_culled() {
        let source = source();
        let mut state = state();
        state.stream = Some(GpuParticleStream::default());
        assert!(!visible(&source, &state, pose(0., 0., 0.5), Mat4::IDENTITY));
        state
            .stream
            .as_mut()
            .unwrap()
            .batches
            .push(GpuParticleBatch {
                first_serial: 0,
                count: 1,
                age_ticks: 20,
                birth_frame: Some(pose(0., 0., 0.5).to_cols_array_2d()),
            });
        assert!(visible(
            &source,
            &state,
            pose(100., 0., 0.5),
            Mat4::IDENTITY
        ));
        state.stream.as_mut().unwrap().batches[0].birth_frame = None;
        assert!(!visible(
            &source,
            &state,
            pose(100., 0., 0.5),
            Mat4::IDENTITY
        ));
    }
    #[test]
    fn lifetime_motion_includes_turnaround_and_peak_size() {
        let mut source = source();
        let state = state();
        source.velocity_min = [-4., 0., 0.];
        source.velocity_max = source.velocity_min;
        source.acceleration = [4., 0., 0.];
        // At t=1 the particle is in view; at both t=0 and t=2 it is outside.
        assert!(visible(&source, &state, pose(2.5, 0., 0.5), Mat4::IDENTITY));
        source.velocity_min = [0.; 3];
        source.velocity_max = [0.; 3];
        source.acceleration = [0.; 3];
        assert!(!visible(&source, &state, pose(2., 0., 0.5), Mat4::IDENTITY));
        source.size_curve = serde_json::from_value(
            serde_json::json!([{"time":0,"value":0},{"time":0.5,"value":4},{"time":1,"value":0}]),
        )
        .unwrap();
        assert!(visible(&source, &state, pose(2., 0., 0.5), Mat4::IDENTITY));
    }
    #[test]
    fn affine_bounds_enclose_sampled_motion_and_billboards() {
        let mut source = source();
        source.position_extent = [2., 3., 1.];
        source.velocity_min = [-3., -1., 0.];
        source.velocity_max = [2., 4., 1.];
        source.acceleration = [1., -9., 2.];
        let model = Mat4::from_cols_array(&[
            -2., 1., 0., 0., 0.5, 3., 1., 0., 1., 0., 0.2, 0., 4., -8., 2., 1.,
        ]);
        for ticks in 0..120 {
            let envelope = bounds(&source, model, Some(ticks));
            let legacy = bounds(&source, model, None);
            let t = ticks as f32 / 60.;
            for bits in 0..64 {
                let p = glam::Vec3::from_array(std::array::from_fn(|i| {
                    source.position_extent[i] * if bits & (1 << i) == 0 { -1. } else { 1. }
                }));
                let v = glam::Vec3::from_array(std::array::from_fn(|i| {
                    if bits & (8 << i) == 0 {
                        source.velocity_min[i]
                    } else {
                        source.velocity_max[i]
                    }
                }));
                let world = model.transform_point3(
                    p + v * t + glam::Vec3::from_array(source.acceleration) * (0.5 * t * t),
                );
                for bound in [envelope, legacy] {
                    let distance = (DVec3::from_array(world.to_array().map(f64::from))
                        - bound.center)
                        .abs()
                        + DVec3::splat(f64::from(source.size) * std::f64::consts::FRAC_1_SQRT_2);
                    assert!(distance.cmple(bound.half).all());
                }
            }
        }
    }
    #[test]
    fn perspective_behind_camera_and_large_uncertain_values() {
        let projection = Mat4::perspective_rh(1., 1., 0.1, 100.);
        assert!(visible(&source(), &state(), pose(0., 0., -2.), projection));
        assert!(!visible(&source(), &state(), pose(0., 0., 2.), projection));
        let mut invalid = Mat4::IDENTITY;
        invalid.x_axis.x = f32::NAN;
        assert!(visible(&source(), &state(), invalid, projection));
    }

    #[test]
    fn wave26_shadow_frustum_aabb_culling_and_transform_aabb() {
        let ortho = Mat4::orthographic_rh(-10., 10., -10., 10., 0.1, 50.)
            * Mat4::look_at_rh(
                glam::Vec3::new(0., 25., 0.),
                glam::Vec3::ZERO,
                glam::Vec3::Z,
            );
        let frustum = FrustumPlanes::new(ortho);
        assert!(frustum.intersects_aabb(glam::Vec3::splat(-1.), glam::Vec3::splat(1.)));
        assert!(frustum.intersects_aabb(
            glam::Vec3::new(9.5, -1., -1.),
            glam::Vec3::new(11.5, 1., 1.)
        ));
        assert!(
            !frustum.intersects_aabb(glam::Vec3::new(15., -1., -1.), glam::Vec3::new(17., 1., 1.))
        );
        // Non-finite inputs must conservatively remain visible.
        assert!(frustum.intersects_aabb(glam::Vec3::splat(f32::NAN), glam::Vec3::ONE));
        assert!(
            FrustumPlanes::new(Mat4::from_scale(glam::Vec3::splat(f32::NAN)))
                .intersects_aabb(glam::Vec3::new(500., 0., 0.), glam::Vec3::new(501., 1., 1.))
        );
        // Exact Arvo transform of a 45-degree rotated unit cube expands X/Z half-extents to sqrt(2).
        let rot = Mat4::from_rotation_y(std::f32::consts::FRAC_PI_4);
        let (wmin, wmax) = transform_aabb(glam::Vec3::splat(-1.), glam::Vec3::splat(1.), rot);
        assert!((wmax.x - std::f32::consts::SQRT_2).abs() < 1e-5);
        assert!((wmin.x + std::f32::consts::SQRT_2).abs() < 1e-5);
        assert!((wmax.y - 1.).abs() < 1e-5);
    }

    #[test]
    fn wave27_perspective_spot_and_point_frustum_culling_accepts_inside_and_rejects_outside() {
        // Perspective spot light at [0, 6, 0] pointing down -Y with outer_cone = 0.6 rad, range = 20.
        let spot_proj = Mat4::perspective_rh(1.2, 1.0, 0.02, 20.0)
            * Mat4::look_at_rh(
                glam::Vec3::new(0.0, 6.0, 0.0),
                glam::Vec3::new(0.0, 5.0, 0.0),
                glam::Vec3::Z,
            );
        let spot_frustum = FrustumPlanes::new(spot_proj);
        // Inside cone.
        assert!(spot_frustum.intersects_aabb(
            glam::Vec3::new(-0.5, 1.5, -0.5),
            glam::Vec3::new(0.5, 2.5, 0.5),
        ));
        // Behind the spot light (+Y above light eye).
        assert!(!spot_frustum.intersects_aabb(
            glam::Vec3::new(-0.5, 7.0, -0.5),
            glam::Vec3::new(0.5, 8.0, 0.5),
        ));
        // Laterally outside the cone.
        assert!(!spot_frustum.intersects_aabb(
            glam::Vec3::new(11.0, 1.0, -0.5),
            glam::Vec3::new(12.0, 2.0, 0.5),
        ));
        // Beyond the far plane (range = 20 -> far at y = -14).
        assert!(!spot_frustum.intersects_aabb(
            glam::Vec3::new(-0.5, -20.0, -0.5),
            glam::Vec3::new(0.5, -18.0, 0.5),
        ));

        // 6-face point light at origin (range = 10): caster at [+4, 0, 0] intersects ONLY +X face.
        let cube_faces = [
            (glam::Vec3::X, glam::Vec3::NEG_Y),
            (glam::Vec3::NEG_X, glam::Vec3::NEG_Y),
            (glam::Vec3::Y, glam::Vec3::Z),
            (glam::Vec3::NEG_Y, glam::Vec3::NEG_Z),
            (glam::Vec3::Z, glam::Vec3::NEG_Y),
            (glam::Vec3::NEG_Z, glam::Vec3::NEG_Y),
        ];
        let caster_min = glam::Vec3::new(3.5, -0.5, -0.5);
        let caster_max = glam::Vec3::new(4.5, 0.5, 0.5);
        let visible_faces: Vec<usize> = cube_faces
            .iter()
            .enumerate()
            .filter_map(|(face, &(dir, up))| {
                let proj = Mat4::perspective_rh(std::f32::consts::FRAC_PI_2, 1.0, 0.01, 10.0)
                    * Mat4::look_at_rh(glam::Vec3::ZERO, dir, up);
                FrustumPlanes::new(proj)
                    .intersects_aabb(caster_min, caster_max)
                    .then_some(face)
            })
            .collect();
        assert_eq!(visible_faces, vec![0]);
    }

    #[test]
    fn wave42_classify_aabb_inside_intersecting_outside_and_non_finite_parity() {
        // Identity WebGPU clip volume: x,y in [-1, 1], z in [0, 1].
        let id = FrustumPlanes::new(Mat4::IDENTITY);
        assert_eq!(
            id.classify_aabb(
                glam::Vec3::new(-0.5, -0.5, 0.2),
                glam::Vec3::new(0.5, 0.5, 0.8)
            ),
            FrustumContainment::Inside
        );
        // Straddling +X plane.
        assert_eq!(
            id.classify_aabb(
                glam::Vec3::new(0.5, -0.5, 0.2),
                glam::Vec3::new(1.5, 0.5, 0.8)
            ),
            FrustumContainment::Intersecting
        );
        // Straddling near plane z=0.
        assert_eq!(
            id.classify_aabb(
                glam::Vec3::new(-0.2, -0.2, -0.1),
                glam::Vec3::new(0.2, 0.2, 0.3)
            ),
            FrustumContainment::Intersecting
        );
        // Strictly outside each of the 6 planes.
        for (min, max) in [
            (
                glam::Vec3::new(-3.0, -0.2, 0.2),
                glam::Vec3::new(-1.5, 0.2, 0.8),
            ),
            (
                glam::Vec3::new(1.5, -0.2, 0.2),
                glam::Vec3::new(3.0, 0.2, 0.8),
            ),
            (
                glam::Vec3::new(-0.2, -3.0, 0.2),
                glam::Vec3::new(0.2, -1.5, 0.8),
            ),
            (
                glam::Vec3::new(-0.2, 1.5, 0.2),
                glam::Vec3::new(0.2, 3.0, 0.8),
            ),
            (
                glam::Vec3::new(-0.2, -0.2, -1.0),
                glam::Vec3::new(0.2, 0.2, -0.2),
            ),
            (
                glam::Vec3::new(-0.2, -0.2, 1.2),
                glam::Vec3::new(0.2, 0.2, 2.0),
            ),
        ] {
            assert_eq!(id.classify_aabb(min, max), FrustumContainment::Outside);
            assert!(!id.intersects_aabb(min, max));
        }
        // Non-finite bounds or frustum always fail open to Intersecting.
        assert_eq!(
            id.classify_aabb(glam::Vec3::splat(f32::NAN), glam::Vec3::ONE),
            FrustumContainment::Intersecting
        );
        assert_eq!(
            FrustumPlanes::new(Mat4::from_scale(glam::Vec3::splat(f32::INFINITY))).classify_aabb(
                glam::Vec3::new(-0.1, -0.1, 0.2),
                glam::Vec3::new(0.1, 0.1, 0.8)
            ),
            FrustumContainment::Intersecting
        );

        // Perspective frustum: inside batch guarantees every contained child AABB intersects.
        let proj = Mat4::perspective_rh(1.0, 1.0, 0.1, 100.0)
            * Mat4::look_at_rh(
                glam::Vec3::new(0.0, 0.0, 10.0),
                glam::Vec3::ZERO,
                glam::Vec3::Y,
            );
        let persp = FrustumPlanes::new(proj);
        let batch_min = glam::Vec3::new(-1.0, -1.0, -1.0);
        let batch_max = glam::Vec3::new(1.0, 1.0, 1.0);
        assert_eq!(
            persp.classify_aabb(batch_min, batch_max),
            FrustumContainment::Inside
        );
        for &x in &[-0.9f32, 0.0, 0.9] {
            for &y in &[-0.9f32, 0.0, 0.9] {
                for &z in &[-0.9f32, 0.0, 0.9] {
                    let p = glam::Vec3::new(x, y, z);
                    assert!(
                        persp.intersects_aabb(
                            p - glam::Vec3::splat(0.1),
                            p + glam::Vec3::splat(0.1)
                        )
                    );
                }
            }
        }
    }
}
