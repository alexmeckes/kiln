//! Direct 48-byte compact GPU instance emission and GPU compute auto-offload
//! partitioning for CPU-authored `ParticleEmitter`s.
//!
//! - Non-colliding standard billboard `ParticleEmitter`s (`collision.is_none() &&
//!   mesh.is_none() && trail.is_none()`) are partitioned into compact cohort
//!   descriptors (`AutoOffloadGpuEmitter`, ~6 KiB uniform input/emitter) for direct
//!   GPU compute simulation on native/WebGPU renderers.
//! - CPU-simulated particles (colliding, XY, WebGL2 fallback, >8 curve keys, or >64
//!   cohorts) emit 48-byte `CompactParticleInstance` records straight from
//!   `ParticlePool::cohorts` with zero per-particle `String` clones and zero
//!   intermediate 176B `ParticleRenderInstance` / 160B `sprites::Instance` Vecs.
use super::*;
use engine_core::EngineWorld;
use engine_model::gpu_particles::{
    MAX_GPU_PARTICLE_BATCHES, MAX_GPU_PARTICLE_CURVE_KEYS, MAX_GPU_PARTICLE_EMITTERS,
    MAX_GPU_PARTICLES, MAX_GPU_PARTICLES_PER_EMITTER,
};
use glam::{Mat4, Vec3};

/// 48-byte compact GPU particle instance emitted directly from `ParticlePool`.
///
/// Layout matches both the native/WebGPU auto-offload compute output buffer and
/// the WebGL2-compatible compact billboard/XY vertex buffer (`stride = 48`):
/// - `@location(0)` `position_width: vec4<f32>` (16 B)
/// - `@location(1)` `color: vec4<f32>` (16 B, linear HDR RGB 0..64 + A 0..1)
/// - `@location(2)` `height_angle: vec2<f32>` (8 B)
/// - `@location(3)` `uv_rect: Unorm16x4` (8 B, normalized `[u0, v0, u1, v1]`)
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompactParticleInstance {
    /// World-space center XYZ and quad width W in world metres.
    pub position_width: [f32; 4],
    /// Linear HDR RGBA color (RGB 0..64, alpha 0..1).
    pub color: [f32; 4],
    /// Quad height in world metres (x) and effective in-plane rotation in radians (y).
    pub height_angle: [f32; 2],
    /// Normalized atlas UV rectangle `[u_min, v_min, u_max, v_max]` packed as `u16` UNORM.
    pub uv_rect_packed: [u16; 4],
}

const _: () = assert!(std::mem::size_of::<CompactParticleInstance>() == 48);

#[inline]
pub fn pack_unorm16(value: f32) -> u16 {
    (value.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16
}

/// Camera basis passed by the renderer when emitting camera-aligned 48-byte
/// compact instances directly from `ParticlePool`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompactCameraBasis {
    pub eye: [f32; 3],
    pub forward: [f32; 3],
    pub right: [f32; 3],
    pub up: [f32; 3],
}

/// Draw batch metadata referencing a contiguous range in `Vec<CompactParticleInstance>`
/// without repeating emitter/texture `String`s per particle.
#[derive(Clone, Debug, PartialEq)]
pub struct CompactParticleBatch {
    pub emitter: String,
    pub texture: Option<String>,
    pub soft_distance: f32,
    pub dimension: ParticleDimension,
    pub blend: ParticleBlend,
    pub layer: i32,
    pub start: u32,
    pub end: u32,
}

/// Sort metadata kept alongside compact CPU instances for stable far-to-near
/// billboard sorting or 2D XY painter ordering without allocating per-particle Strings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompactParticleSortKey {
    pub depth: f32,
    pub emitter_index: u32,
    pub serial: u32,
    pub layer: i32,
    pub particle_index: u32,
}

/// Single contiguous birth-cohort range for GPU compute auto-offload.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutoOffloadGpuBatch {
    pub birth_frame: [[f32; 4]; 4],
    pub first_serial: u32,
    pub count: u32,
    pub age_ticks: u32,
}

/// Compact per-emitter descriptor (~6 KiB GPU uniform input) for auto-offloading
/// a non-colliding standard billboard `ParticleEmitter` straight to GPU compute.
#[derive(Clone, Debug, PartialEq)]
pub struct AutoOffloadGpuEmitter {
    pub emitter: String,
    pub world_matrix: [[f32; 4]; 4],
    pub source: ParticleEmitter,
    pub batches: Vec<AutoOffloadGpuBatch>,
    pub total_span: u32,
    pub live_count: u32,
}

/// Reusable scratch container for zero-realloc steady-state partitioned extraction
/// into GPU auto-offload descriptors, direct 48-byte compact CPU instances, and
/// legacy mesh/surface fallback records.
#[derive(Default)]
pub struct ParticleFrameScratch {
    pub gpu_auto_emitters: Vec<AutoOffloadGpuEmitter>,
    pub compact_billboards: Vec<CompactParticleInstance>,
    pub compact_billboard_keys: Vec<CompactParticleSortKey>,
    pub compact_billboard_emitters: Vec<CompactParticleBatch>,
    pub compact_xy: Vec<CompactParticleInstance>,
    pub compact_xy_keys: Vec<CompactParticleSortKey>,
    pub compact_xy_emitters: Vec<CompactParticleBatch>,
    pub legacy_fallback: Vec<ParticleRenderInstance>,
    pub hidden_particles: usize,
    pub culled_particles: usize,
    pub fallback_emitter_count: usize,
    pub total_active_particles: usize,
}

impl ParticleFrameScratch {
    pub fn clear(&mut self) {
        self.gpu_auto_emitters.clear();
        self.compact_billboards.clear();
        self.compact_billboard_keys.clear();
        self.compact_billboard_emitters.clear();
        self.compact_xy.clear();
        self.compact_xy_keys.clear();
        self.compact_xy_emitters.clear();
        self.legacy_fallback.clear();
        self.hidden_particles = 0;
        self.culled_particles = 0;
        self.fallback_emitter_count = 0;
        self.total_active_particles = 0;
    }

    pub fn any_soft_distance(&self) -> bool {
        self.gpu_auto_emitters
            .iter()
            .any(|e| e.source.soft_distance > 0.0)
            || self
                .compact_billboard_emitters
                .iter()
                .any(|b| b.soft_distance > 0.0)
    }
}

/// Returns `true` when a CPU `ParticleEmitter` is eligible for automatic GPU compute
/// offload on native/WebGPU renderers.
///
/// Eligible emitters must be non-colliding, non-mesh, non-trail, standard billboard
/// emitters without custom fragment surface programs, with curves fitting the 8-key
/// GPU uniform table and capacity within GPU emitter limits.
#[inline]
pub fn is_gpu_auto_offload_eligible(source: &ParticleEmitter, has_surface_program: bool) -> bool {
    source.collision.is_none()
        && source.mesh.is_none()
        && source.trail.is_none()
        && source.dimension == ParticleDimension::Billboard
        && !has_surface_program
        && source.size.len() <= MAX_GPU_PARTICLE_CURVE_KEYS
        && source.color.len() <= MAX_GPU_PARTICLE_CURVE_KEYS
        && source.capacity <= MAX_GPU_PARTICLES_PER_EMITTER
}

/// Extract contiguous cohort birth runs directly from `ParticlePool` in O(N) u32 scans
/// (with zero kinematics, trig, or per-particle allocations) for GPU compute simulation.
///
/// Returns `Ok(None)` if the pool requires more than `MAX_GPU_PARTICLE_BATCHES` (64) runs
/// or exceeds `max_span` particles, signalling a clean fallback to the 48-byte CPU path.
pub fn try_extract_auto_offload_emitter(
    id: &str,
    source: &ParticleEmitter,
    state: &ParticleState,
    world_matrix: [[f32; 4]; 4],
    max_span: u32,
) -> Result<Option<AutoOffloadGpuEmitter>, String> {
    if !is_gpu_auto_offload_eligible(source, false) || state.particles.is_empty() {
        return Ok(None);
    }
    let pool = &state.particles;
    let len = pool.len();
    let mut batches: Vec<AutoOffloadGpuBatch> =
        Vec::with_capacity(pool.cohorts.len().min(MAX_GPU_PARTICLE_BATCHES));
    let mut total_span = 0u32;

    let mut idx = 0usize;
    while idx < len {
        if batches.len() >= MAX_GPU_PARTICLE_BATCHES {
            return Ok(None);
        }
        let c_idx = pool.cohort_idx[idx];
        let cohort = &pool.cohorts[c_idx as usize];
        let first_serial = pool.serial[idx];
        let mut last_serial = first_serial;
        let age_ticks = pool.age_ticks[idx];
        idx += 1;
        while idx < len && pool.cohort_idx[idx] == c_idx && pool.age_ticks[idx] == age_ticks {
            let s = pool.serial[idx];
            if s < last_serial {
                return Ok(None);
            }
            last_serial = s;
            idx += 1;
        }
        let Some(span) = last_serial
            .checked_sub(first_serial)
            .and_then(|d| d.checked_add(1))
        else {
            return Ok(None);
        };
        let Some(next_total) = total_span.checked_add(span) else {
            return Ok(None);
        };
        if next_total > max_span || next_total > MAX_GPU_PARTICLES_PER_EMITTER {
            return Ok(None);
        }
        total_span = next_total;
        batches.push(AutoOffloadGpuBatch {
            birth_frame: cohort.birth_frame,
            first_serial,
            count: span,
            age_ticks,
        });
    }

    Ok(Some(AutoOffloadGpuEmitter {
        emitter: id.to_owned(),
        world_matrix,
        source: source.clone(),
        batches,
        total_span,
        live_count: len as u32,
    }))
}

#[inline]
fn atlas_uv_packed(texture: Option<&ParticleTexture>, age_ticks: u32) -> [u16; 4] {
    match texture {
        None => [0, 0, u16::MAX, u16::MAX],
        Some(tex) => {
            let count = tex.columns * tex.rows;
            let clock = age_ticks / tex.frame_ticks;
            let frame = if tex.looped {
                clock % count
            } else {
                clock.min(count - 1)
            };
            let column = frame % tex.columns;
            let row = frame / tex.columns;
            [
                pack_unorm16(column as f32 / tex.columns as f32),
                pack_unorm16(row as f32 / tex.rows as f32),
                pack_unorm16((column + 1) as f32 / tex.columns as f32),
                pack_unorm16((row + 1) as f32 / tex.rows as f32),
            ]
        }
    }
}

/// Emit 48-byte `CompactParticleInstance` records directly from `ParticlePool::cohorts`
/// for a single emitter without constructing any intermediate `ParticleRenderInstance` or
/// `sprites::Instance` values and without per-particle `String` clones.
#[allow(clippy::too_many_arguments)]
pub fn emit_compact_emitter_particles(
    source: &ParticleEmitter,
    state: &ParticleState,
    local_frame: Option<Mat4>,
    camera: CompactCameraBasis,
    emitter_index: u32,
    instances_out: &mut Vec<CompactParticleInstance>,
    keys_out: &mut Vec<CompactParticleSortKey>,
    culled_out: &mut usize,
) -> Result<(u32, u32), String> {
    let pool = &state.particles;
    let start = instances_out.len() as u32;
    let need_velocity = source.billboard.is_some();
    let const_rotation =
        (source.rotation[0] == source.rotation[1]).then_some(source.rotation[0] + 0.0);
    let const_angular_velocity = (source.angular_velocity[0] == source.angular_velocity[1])
        .then_some(source.angular_velocity[0] + 0.0);
    let eye = Vec3::from_array(camera.eye);
    let forward = Vec3::from_array(camera.forward);
    let (bx, by) = match source.dimension {
        ParticleDimension::Xy => (Vec3::X, Vec3::Y),
        ParticleDimension::Billboard => {
            (Vec3::from_array(camera.right), Vec3::from_array(camera.up))
        }
    };

    instances_out.reserve(pool.len());
    keys_out.reserve(pool.len());

    let mut cached_cohort: Option<(u32, Mat4)> = None;
    for idx in 0..pool.len() {
        let c_idx = pool.cohort_idx[idx];
        let birth_mat = match cached_cohort {
            Some((prev, mat)) if prev == c_idx => mat,
            _ => {
                let mat = Mat4::from_cols_array_2d(&pool.cohorts[c_idx as usize].birth_frame);
                cached_cohort = Some((c_idx, mat));
                mat
            }
        };
        let serial = pool.serial[idx];
        let age_ticks = pool.age_ticks[idx];
        let lifetime_ticks = pool.lifetime_ticks[idx];
        let (position, velocity) = presentation::particle_kinematics_with_frame(
            source,
            serial,
            age_ticks,
            pool.motion(idx),
            birth_mat,
            local_frame,
            need_velocity,
        )?;
        let phase = age_ticks as f32 / lifetime_ticks as f32;
        let size = presentation::size_at_pub(&source.size, phase);
        let color = presentation::color_at_pub(&source.color, phase);
        if size <= 0.0 || color[3] <= 0.0 {
            *culled_out += 1;
            continue;
        }
        let time = age_ticks as f32 / 60.0;
        let base_rot = match const_rotation {
            Some(v) => v,
            None => {
                runtime::sample_range(source, serial, 7, source.rotation[0], source.rotation[1])
            }
        };
        let ang_vel = match const_angular_velocity {
            Some(v) => v,
            None => runtime::sample_range(
                source,
                serial,
                8,
                source.angular_velocity[0],
                source.angular_velocity[1],
            ),
        };
        let rotation = base_rot + ang_vel * time;

        let (width, height, effective_angle) =
            if let (Some(style), Some(vel_arr)) = (&source.billboard, velocity) {
                let vel = Vec3::from_array(vel_arr);
                let speed_sq = vel.length_squared();
                let speed = libm::sqrtf(speed_sq);
                let h = (size + speed * style.stretch_seconds).min(style.max_length);
                let mut angle = rotation;
                if style.velocity_aligned {
                    let px = vel.dot(bx);
                    let py = vel.dot(by);
                    let projected = px * px + py * py;
                    if projected > 1e-12 * speed_sq.max(1.0) {
                        angle = libm::atan2f(-px, py) + rotation;
                    }
                }
                (size * style.aspect_ratio, h, angle)
            } else {
                (size, size, rotation)
            };

        let uv_rect_packed = atlas_uv_packed(source.texture.as_ref(), age_ticks);
        let particle_index = instances_out.len() as u32;
        instances_out.push(CompactParticleInstance {
            position_width: [position.x, position.y, position.z, width],
            color,
            height_angle: [height, effective_angle],
            uv_rect_packed,
        });
        let depth = match source.dimension {
            ParticleDimension::Billboard => (position - eye).dot(forward),
            ParticleDimension::Xy => position.z,
        };
        keys_out.push(CompactParticleSortKey {
            depth,
            emitter_index,
            serial,
            layer: source.layer,
            particle_index,
        });
    }
    let end = instances_out.len() as u32;
    Ok((start, end))
}

/// Partition every live `ParticleEmitter` in `world` into:
/// 1. `scratch.gpu_auto_emitters` (when `gpu_compute_supported == true` and eligible)
/// 2. Direct 48-byte `scratch.compact_billboards` / `scratch.compact_xy` (zero String clones!)
/// 3. `scratch.legacy_fallback` (ONLY mesh particles or emitters with custom surface programs)
///
/// `hidden_emitters` and `surface_emitters` must be sorted ascending for binary search.
#[allow(clippy::too_many_arguments)]
pub fn extract_particle_frame_with_scratch(
    world: &EngineWorld,
    gpu_compute_supported: bool,
    remaining_gpu_emitters: usize,
    remaining_gpu_particles: u32,
    camera: CompactCameraBasis,
    hidden_emitters: &[&str],
    surface_emitters: &[&str],
    scratch: &mut ParticleFrameScratch,
) -> Result<(), String> {
    scratch.clear();
    if !world.has_component_type::<ParticleEmitter>()
        || !world.has_component_type::<ParticleState>()
    {
        return Ok(());
    }
    let mut gpu_emitter_budget = remaining_gpu_emitters.min(MAX_GPU_PARTICLE_EMITTERS);
    let mut gpu_particle_budget = remaining_gpu_particles.min(MAX_GPU_PARTICLES);

    for (id, source) in world.iter::<ParticleEmitter>() {
        let Some(state) = world.get::<ParticleState>(id) else {
            continue;
        };
        if state.particles.is_empty() {
            continue;
        }
        scratch.total_active_particles += state.particles.len();
        if hidden_emitters.binary_search(&id).is_ok() {
            scratch.hidden_particles += state.particles.len();
            continue;
        }
        let has_surface = surface_emitters.binary_search(&id).is_ok();
        if source.mesh.is_some() || has_surface {
            scratch.fallback_emitter_count += 1;
            let local_frame = if source.space == ParticleSpace::Local {
                Some(world.world_matrix(id)?)
            } else {
                None
            };
            presentation::append_emitter_legacy_instances(
                id,
                source,
                state,
                local_frame,
                &mut scratch.legacy_fallback,
            )?;
            continue;
        }
        if gpu_compute_supported
            && gpu_emitter_budget > 0
            && gpu_particle_budget > 0
            && is_gpu_auto_offload_eligible(source, false)
        {
            let world_matrix = if source.space == ParticleSpace::Local {
                world.world_matrix(id)?.to_cols_array_2d()
            } else {
                Mat4::IDENTITY.to_cols_array_2d()
            };
            if let Some(offloaded) = try_extract_auto_offload_emitter(
                id,
                source,
                state,
                world_matrix,
                gpu_particle_budget,
            )? {
                gpu_emitter_budget -= 1;
                gpu_particle_budget -= offloaded.total_span;
                scratch.gpu_auto_emitters.push(offloaded);
                continue;
            }
        }
        // Direct 48-byte compact CPU instance emission (WebGL2, colliding, XY, >8 keys, >64 cohorts).
        scratch.fallback_emitter_count += 1;
        let local_frame = if source.space == ParticleSpace::Local {
            Some(world.world_matrix(id)?)
        } else {
            None
        };
        match source.dimension {
            ParticleDimension::Billboard => {
                let emitter_index = scratch.compact_billboard_emitters.len() as u32;
                let (start, end) = emit_compact_emitter_particles(
                    source,
                    state,
                    local_frame,
                    camera,
                    emitter_index,
                    &mut scratch.compact_billboards,
                    &mut scratch.compact_billboard_keys,
                    &mut scratch.culled_particles,
                )?;
                if end > start {
                    scratch
                        .compact_billboard_emitters
                        .push(CompactParticleBatch {
                            emitter: id.to_owned(),
                            texture: source.texture.as_ref().map(|t| t.asset.clone()),
                            soft_distance: source.soft_distance,
                            dimension: ParticleDimension::Billboard,
                            blend: source.blend,
                            layer: source.layer,
                            start,
                            end,
                        });
                }
            }
            ParticleDimension::Xy => {
                let emitter_index = scratch.compact_xy_emitters.len() as u32;
                let (start, end) = emit_compact_emitter_particles(
                    source,
                    state,
                    local_frame,
                    camera,
                    emitter_index,
                    &mut scratch.compact_xy,
                    &mut scratch.compact_xy_keys,
                    &mut scratch.culled_particles,
                )?;
                if end > start {
                    scratch.compact_xy_emitters.push(CompactParticleBatch {
                        emitter: id.to_owned(),
                        texture: source.texture.as_ref().map(|t| t.asset.clone()),
                        soft_distance: 0.0,
                        dimension: ParticleDimension::Xy,
                        blend: source.blend,
                        layer: source.layer,
                        start,
                        end,
                    });
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{EngineBuilder, InputState, Transform};
    use engine_model::{EntityDef, Scene};
    use std::collections::BTreeMap;

    #[test]
    fn compact_instance_is_exactly_48_bytes_and_eligibility_filters_correctly() {
        assert_eq!(std::mem::size_of::<CompactParticleInstance>(), 48);

        let base = ParticleEmitter::default();
        assert!(is_gpu_auto_offload_eligible(&base, false));
        assert!(!is_gpu_auto_offload_eligible(&base, true));

        let mut colliding = base.clone();
        colliding.collision = Some(ParticleCollision {
            dimension: crate::PerceptionDimension::Xyz,
            response: ParticleCollisionResponse::Bounce,
            restitution: 0.5,
            friction: 0.1,
            max_hits: 2,
            memberships: u32::MAX,
            filter: u32::MAX,
        });
        assert!(!is_gpu_auto_offload_eligible(&colliding, false));

        let mut mesh = base.clone();
        mesh.mesh = Some("a".repeat(64));
        assert!(!is_gpu_auto_offload_eligible(&mesh, false));

        let mut trail = base.clone();
        trail.trail = Some(ParticleTrail::default());
        assert!(!is_gpu_auto_offload_eligible(&trail, false));

        let mut xy = base.clone();
        xy.dimension = ParticleDimension::Xy;
        assert!(!is_gpu_auto_offload_eligible(&xy, false));

        let mut huge_curve = base.clone();
        huge_curve.size = (0..10)
            .map(|i| ParticleSizeKey {
                time: i as f32 / 9.0,
                value: 0.2,
            })
            .collect();
        assert!(!is_gpu_auto_offload_eligible(&huge_curve, false));
    }

    #[test]
    fn compact_extraction_matches_legacy_and_partitions_auto_offload_vs_fallback() {
        let mut entities = BTreeMap::new();
        let e1 = ParticleEmitter {
            capacity: 256,
            seed: 7,
            autoplay: true,
            burst: 64,
            lifetime_ticks: [30, 60],
            billboard: Some(ParticleBillboard {
                aspect_ratio: 0.5,
                velocity_aligned: true,
                stretch_seconds: 0.2,
                max_length: 3.0,
            }),
            texture: Some(ParticleTexture {
                asset: "a".repeat(64),
                columns: 4,
                rows: 2,
                frame_ticks: 2,
                looped: true,
            }),
            ..Default::default()
        };
        let e2 = ParticleEmitter {
            capacity: 64,
            seed: 13,
            autoplay: true,
            burst: 32,
            dimension: ParticleDimension::Xy,
            lifetime_ticks: [20, 40],
            ..Default::default()
        };
        entities.insert(
            "e1000000-0000-4000-8000-000000000001".into(),
            EntityDef {
                label: "Billboard".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        serde_json::to_value(Transform::default()).unwrap(),
                    ),
                    (PARTICLE_EMITTER.into(), serde_json::to_value(&e1).unwrap()),
                ]),
            },
        );
        entities.insert(
            "e1000000-0000-4000-8000-000000000002".into(),
            EntityDef {
                label: "Xy".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        serde_json::to_value(Transform::default()).unwrap(),
                    ),
                    (PARTICLE_EMITTER.into(), serde_json::to_value(&e2).unwrap()),
                ]),
            },
        );
        let scene = Scene {
            schema_version: 1,
            id: "e1000000-0000-4000-8000-000000000000".into(),
            label: "Compact Extract Test".into(),
            entities,
        };
        let mut builder = EngineBuilder::new();
        builder.add_plugin(crate::ParticlesPlugin).unwrap();
        let mut engine = builder.build(scene, 0).unwrap();
        for _ in 0..4 {
            engine.step(InputState::default()).unwrap();
        }
        let camera = CompactCameraBasis {
            eye: [0.0, 0.0, 5.0],
            forward: [0.0, 0.0, -1.0],
            right: [1.0, 0.0, 0.0],
            up: [0.0, 1.0, 0.0],
        };
        let mut scratch = ParticleFrameScratch::default();

        // Native GPU compute enabled: e1 auto-offloads, e2 (XY) takes compact 48B CPU path.
        extract_particle_frame_with_scratch(
            engine.world(),
            true,
            MAX_GPU_PARTICLE_EMITTERS,
            MAX_GPU_PARTICLES,
            camera,
            &[],
            &[],
            &mut scratch,
        )
        .unwrap();
        assert_eq!(scratch.gpu_auto_emitters.len(), 1);
        assert_eq!(scratch.gpu_auto_emitters[0].live_count, 64);
        assert_eq!(scratch.gpu_auto_emitters[0].batches.len(), 1);
        assert_eq!(scratch.compact_billboards.len(), 0);
        assert_eq!(scratch.compact_xy.len(), 32);
        assert!(scratch.legacy_fallback.is_empty());

        // WebGL2 mode (gpu_compute_supported = false): BOTH emit 48B compact CPU instances!
        extract_particle_frame_with_scratch(
            engine.world(),
            false,
            0,
            0,
            camera,
            &[],
            &[],
            &mut scratch,
        )
        .unwrap();
        assert_eq!(scratch.gpu_auto_emitters.len(), 0);
        assert_eq!(scratch.compact_billboards.len(), 64);
        assert_eq!(scratch.compact_xy.len(), 32);

        // Verify compact positions & colors match legacy `extract_particles` exactly.
        let legacy = extract_particles(engine.world()).unwrap();
        let legacy_bb: Vec<_> = legacy
            .iter()
            .filter(|p| p.dimension == ParticleDimension::Billboard)
            .collect();
        assert_eq!(legacy_bb.len(), scratch.compact_billboards.len());
        for (l, c) in legacy_bb.iter().zip(scratch.compact_billboards.iter()) {
            assert_eq!(c.position_width[0].to_bits(), l.position[0].to_bits());
            assert_eq!(c.position_width[1].to_bits(), l.position[1].to_bits());
            assert_eq!(c.position_width[2].to_bits(), l.position[2].to_bits());
            assert_eq!(c.color.map(f32::to_bits), l.color.map(f32::to_bits));
            assert!((c.position_width[3] - l.size * 0.5).abs() < 1e-6);
        }
    }
}
