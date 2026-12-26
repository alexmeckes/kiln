//! Saved clocks, finite birth queues and shared controls for compute-only effects.
use engine_core::{EngineBuilder, EngineWorld, TickContext};
pub use engine_core::{GpuParticleEmitter, GpuParticleState};
pub use engine_model::gpu_particles::*;
use engine_model::{
    AssetKind, AssetPathSegment, AssetReferenceDeclaration, Diagnostic, ParticleBillboard,
    ParticleShape, ParticleVelocityShape, Scene,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

/// One typed intent shared by Rust, behavior capabilities and scene cues.
/// Births are sampled only by the later fixed-tick particle consumer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GpuParticleControl {
    Burst { count: u32 },
    Drain,
    Stop,
    Restart,
}
// Serde's internally tagged unit variants ignore additional fields. Decode
// empty struct variants so malformed authored controls fail closed as well.
impl<'de> Deserialize<'de> for GpuParticleControl {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
        enum Wire {
            Burst { count: u32 },
            Drain {},
            Stop {},
            Restart {},
        }
        Ok(match Wire::deserialize(deserializer)? {
            Wire::Burst { count } => Self::Burst { count },
            Wire::Drain {} => Self::Drain,
            Wire::Stop {} => Self::Stop,
            Wire::Restart {} => Self::Restart,
        })
    }
}
impl GpuParticleControl {
    pub fn validate(self) -> Result<(), String> {
        if let Self::Burst { count } = self
            && !(1..=MAX_GPU_PARTICLES_PER_EMITTER).contains(&count)
        {
            return Err("GPU burst count must be 1..8192".into());
        }
        Ok(())
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Burst { .. } => "burst",
            Self::Drain => "drain",
            Self::Stop => "stop",
            Self::Restart => "restart",
        }
    }
}

static GPU_SOURCE_HASH_CACHE: crate::SourceHashCache<(
    u64,
    engine_model::gpu_particles::GpuParticleEmitter,
)> = crate::SourceHashCache::new();

#[cfg(test)]
static GPU_SOURCE_HASH_COMPUTATIONS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

#[inline]
fn fnv1a_bytes(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

#[inline]
fn fnv1a_u32(h: u64, v: u32) -> u64 {
    fnv1a_bytes(h, &v.to_le_bytes())
}

#[inline]
fn fnv1a_f32(h: u64, v: f32) -> u64 {
    fnv1a_u32(h, v.to_bits())
}

#[inline]
fn fnv1a_f32_slice(mut h: u64, slice: &[f32]) -> u64 {
    for &v in slice {
        h = fnv1a_f32(h, v);
    }
    h
}

/// Bit-exact structural fingerprint of every analytical field in `GpuParticleEmitter`
/// (excluding `playing`, which does not affect `gpu_particle_source_hash`).
fn emitter_source_fingerprint(source: &engine_model::gpu_particles::GpuParticleEmitter) -> u64 {
    let engine_model::gpu_particles::GpuParticleEmitter {
        count,
        lifetime_ticks,
        seed,
        shape,
        velocity_shape,
        position_extent,
        velocity_min,
        velocity_max,
        acceleration,
        size,
        billboard,
        color,
        additive,
        playing: _,
        texture,
        size_curve,
        color_curve,
        rotation_curve,
        emission,
        soft_distance,
    } = source;
    let mut h = 0xcbf29ce484222325u64;
    h = fnv1a_u32(h, *count);
    h = fnv1a_u32(h, *lifetime_ticks);
    h = fnv1a_u32(h, *seed);
    match shape {
        ParticleShape::Box => h = fnv1a_u32(h, 0),
        ParticleShape::Disk {
            inner_radius,
            outer_radius,
        } => {
            h = fnv1a_u32(h, 1);
            h = fnv1a_f32(h, *inner_radius);
            h = fnv1a_f32(h, *outer_radius);
        }
        ParticleShape::Sphere {
            inner_radius,
            outer_radius,
        } => {
            h = fnv1a_u32(h, 2);
            h = fnv1a_f32(h, *inner_radius);
            h = fnv1a_f32(h, *outer_radius);
        }
    }
    match velocity_shape {
        ParticleVelocityShape::Box => h = fnv1a_u32(h, 0),
        ParticleVelocityShape::Cone {
            axis,
            half_angle_radians,
            speed,
        } => {
            h = fnv1a_u32(h, 1);
            h = fnv1a_f32_slice(h, axis);
            h = fnv1a_f32(h, *half_angle_radians);
            h = fnv1a_f32_slice(h, speed);
        }
    }
    h = fnv1a_f32_slice(h, position_extent);
    h = fnv1a_f32_slice(h, velocity_min);
    h = fnv1a_f32_slice(h, velocity_max);
    h = fnv1a_f32_slice(h, acceleration);
    h = fnv1a_f32(h, *size);
    match billboard {
        None => h = fnv1a_u32(h, 0),
        Some(ParticleBillboard {
            aspect_ratio,
            velocity_aligned,
            stretch_seconds,
            max_length,
        }) => {
            h = fnv1a_u32(h, 1);
            h = fnv1a_f32(h, *aspect_ratio);
            h = fnv1a_u32(h, u32::from(*velocity_aligned));
            h = fnv1a_f32(h, *stretch_seconds);
            h = fnv1a_f32(h, *max_length);
        }
    }
    h = fnv1a_f32_slice(h, color);
    h = fnv1a_u32(h, u32::from(*additive));
    match texture {
        None => h = fnv1a_u32(h, 0),
        Some(GpuParticleTexture {
            asset,
            columns,
            rows,
            frame_ticks,
            looped,
        }) => {
            h = fnv1a_u32(h, 1);
            h = fnv1a_u32(h, asset.len() as u32);
            h = fnv1a_bytes(h, asset.as_bytes());
            h = fnv1a_u32(h, *columns);
            h = fnv1a_u32(h, *rows);
            h = fnv1a_u32(h, *frame_ticks);
            h = fnv1a_u32(h, u32::from(*looped));
        }
    }
    h = fnv1a_u32(h, size_curve.len() as u32);
    for GpuParticleScalarKey { time, value } in size_curve {
        h = fnv1a_f32(h, *time);
        h = fnv1a_f32(h, *value);
    }
    h = fnv1a_u32(h, color_curve.len() as u32);
    for GpuParticleColorKey { time, value } in color_curve {
        h = fnv1a_f32(h, *time);
        h = fnv1a_f32_slice(h, value);
    }
    h = fnv1a_u32(h, rotation_curve.len() as u32);
    for GpuParticleScalarKey { time, value } in rotation_curve {
        h = fnv1a_f32(h, *time);
        h = fnv1a_f32(h, *value);
    }
    match emission {
        None => h = fnv1a_u32(h, 0),
        Some(GpuParticleEmission {
            space,
            burst,
            rate_per_second,
            autoplay,
        }) => {
            h = fnv1a_u32(h, 1);
            h = fnv1a_u32(
                h,
                match space {
                    GpuParticleSpace::Local => 0,
                    GpuParticleSpace::World => 1,
                },
            );
            h = fnv1a_u32(h, *burst);
            h = fnv1a_u32(h, *rate_per_second);
            h = fnv1a_u32(h, u32::from(*autoplay));
        }
    }
    fnv1a_f32(h, *soft_distance)
}

#[inline]
fn f32_bits_eq(a: f32, b: f32) -> bool {
    a.to_bits() == b.to_bits()
}

#[inline]
fn f32_slice_bits_eq(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(&x, &y)| f32_bits_eq(x, y))
}

/// Exact bit-for-bit equality of all analytical fields (excluding `playing`),
/// distinguishing `-0.0` from `+0.0` so JSON serialization is always bit-identical.
fn emitter_source_bits_eq(
    a: &engine_model::gpu_particles::GpuParticleEmitter,
    b: &engine_model::gpu_particles::GpuParticleEmitter,
) -> bool {
    let engine_model::gpu_particles::GpuParticleEmitter {
        count: a_count,
        lifetime_ticks: a_lifetime_ticks,
        seed: a_seed,
        shape: a_shape,
        velocity_shape: a_velocity_shape,
        position_extent: a_position_extent,
        velocity_min: a_velocity_min,
        velocity_max: a_velocity_max,
        acceleration: a_acceleration,
        size: a_size,
        billboard: a_billboard,
        color: a_color,
        additive: a_additive,
        playing: _,
        texture: a_texture,
        size_curve: a_size_curve,
        color_curve: a_color_curve,
        rotation_curve: a_rotation_curve,
        emission: a_emission,
        soft_distance: a_soft_distance,
    } = a;
    let engine_model::gpu_particles::GpuParticleEmitter {
        count: b_count,
        lifetime_ticks: b_lifetime_ticks,
        seed: b_seed,
        shape: b_shape,
        velocity_shape: b_velocity_shape,
        position_extent: b_position_extent,
        velocity_min: b_velocity_min,
        velocity_max: b_velocity_max,
        acceleration: b_acceleration,
        size: b_size,
        billboard: b_billboard,
        color: b_color,
        additive: b_additive,
        playing: _,
        texture: b_texture,
        size_curve: b_size_curve,
        color_curve: b_color_curve,
        rotation_curve: b_rotation_curve,
        emission: b_emission,
        soft_distance: b_soft_distance,
    } = b;
    let shape_eq = match (a_shape, b_shape) {
        (ParticleShape::Box, ParticleShape::Box) => true,
        (
            ParticleShape::Disk {
                inner_radius: ai,
                outer_radius: ao,
            },
            ParticleShape::Disk {
                inner_radius: bi,
                outer_radius: bo,
            },
        )
        | (
            ParticleShape::Sphere {
                inner_radius: ai,
                outer_radius: ao,
            },
            ParticleShape::Sphere {
                inner_radius: bi,
                outer_radius: bo,
            },
        ) => f32_bits_eq(*ai, *bi) && f32_bits_eq(*ao, *bo),
        _ => false,
    };
    let velocity_shape_eq = match (a_velocity_shape, b_velocity_shape) {
        (ParticleVelocityShape::Box, ParticleVelocityShape::Box) => true,
        (
            ParticleVelocityShape::Cone {
                axis: aa,
                half_angle_radians: ah,
                speed: as_,
            },
            ParticleVelocityShape::Cone {
                axis: ba,
                half_angle_radians: bh,
                speed: bs,
            },
        ) => f32_slice_bits_eq(aa, ba) && f32_bits_eq(*ah, *bh) && f32_slice_bits_eq(as_, bs),
        _ => false,
    };
    let billboard_eq = match (a_billboard, b_billboard) {
        (None, None) => true,
        (Some(ab), Some(bb)) => {
            f32_bits_eq(ab.aspect_ratio, bb.aspect_ratio)
                && ab.velocity_aligned == bb.velocity_aligned
                && f32_bits_eq(ab.stretch_seconds, bb.stretch_seconds)
                && f32_bits_eq(ab.max_length, bb.max_length)
        }
        _ => false,
    };
    let scalar_curve_eq = |x: &[GpuParticleScalarKey], y: &[GpuParticleScalarKey]| {
        x.len() == y.len()
            && x.iter()
                .zip(y)
                .all(|(ak, bk)| f32_bits_eq(ak.time, bk.time) && f32_bits_eq(ak.value, bk.value))
    };
    let color_curve_eq = |x: &[GpuParticleColorKey], y: &[GpuParticleColorKey]| {
        x.len() == y.len()
            && x.iter().zip(y).all(|(ak, bk)| {
                f32_bits_eq(ak.time, bk.time) && f32_slice_bits_eq(&ak.value, &bk.value)
            })
    };
    a_count == b_count
        && a_lifetime_ticks == b_lifetime_ticks
        && a_seed == b_seed
        && shape_eq
        && velocity_shape_eq
        && f32_slice_bits_eq(a_position_extent, b_position_extent)
        && f32_slice_bits_eq(a_velocity_min, b_velocity_min)
        && f32_slice_bits_eq(a_velocity_max, b_velocity_max)
        && f32_slice_bits_eq(a_acceleration, b_acceleration)
        && f32_bits_eq(*a_size, *b_size)
        && billboard_eq
        && f32_slice_bits_eq(a_color, b_color)
        && a_additive == b_additive
        && a_texture == b_texture
        && scalar_curve_eq(a_size_curve, b_size_curve)
        && color_curve_eq(a_color_curve, b_color_curve)
        && scalar_curve_eq(a_rotation_curve, b_rotation_curve)
        && a_emission == b_emission
        && f32_bits_eq(*a_soft_distance, *b_soft_distance)
}

fn compute_source_hash_uncached(
    source: &engine_model::gpu_particles::GpuParticleEmitter,
) -> Result<String, String> {
    #[cfg(test)]
    GPU_SOURCE_HASH_COMPUTATIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // Playback control does not change the analytical source or require restart.
    let mut normalized = source.clone();
    normalized.playing = true;
    struct HashWriter(Sha256);
    impl std::io::Write for HashWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.update(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut writer = HashWriter(Sha256::new());
    serde_json::to_writer(&mut writer, &normalized).map_err(|e| e.to_string())?;
    Ok(format!("{:x}", writer.0.finalize()))
}

fn cache_entry_matches(
    entry: &(u64, engine_model::gpu_particles::GpuParticleEmitter),
    query: &(u64, &engine_model::gpu_particles::GpuParticleEmitter),
) -> bool {
    entry.0 == query.0 && emitter_source_bits_eq(&entry.1, query.1)
}

fn cache_entry_owned(
    query: &(u64, &engine_model::gpu_particles::GpuParticleEmitter),
) -> (u64, engine_model::gpu_particles::GpuParticleEmitter) {
    let mut stored = query.1.clone();
    stored.playing = true;
    (query.0, stored)
}

fn gpu_particle_source_hash_matches(
    source: &engine_model::gpu_particles::GpuParticleEmitter,
    expected_hash: &str,
) -> Result<bool, String> {
    source.validate()?;
    let query = (emitter_source_fingerprint(source), source);
    GPU_SOURCE_HASH_CACHE.matches_hash(
        &query,
        expected_hash,
        cache_entry_matches,
        cache_entry_owned,
        |(_, s)| compute_source_hash_uncached(s),
    )
}

pub fn gpu_particle_source_hash(
    source: &engine_model::gpu_particles::GpuParticleEmitter,
) -> Result<String, String> {
    source.validate()?;
    let query = (emitter_source_fingerprint(source), source);
    GPU_SOURCE_HASH_CACHE.get_or_compute(
        &query,
        cache_entry_matches,
        cache_entry_owned,
        |(_, s)| compute_source_hash_uncached(s),
    )
}
fn validate_state(state: &GpuParticleState) -> Result<(), String> {
    state.0.validate()
}
fn validate_scene(scene: &Scene) -> Vec<Diagnostic> {
    let mut count = 0;
    let mut particles = 0u64;
    let mut out = Vec::new();
    for (id, e) in &scene.entities {
        if let Some(value) = e.components.get(GPU_PARTICLE_EMITTER) {
            if let Ok(source) = engine_model::gpu_particles::GpuParticleEmitter::deserialize(value)
            {
                count += 1;
                particles += u64::from(source.count);
            }
        } else if e.components.contains_key(GPU_PARTICLE_STATE) {
            out.push(Diagnostic::new(
                "gpu_particle_owner",
                format!("/entities/{id}/components/{GPU_PARTICLE_STATE}"),
                "GPU particle state requires its emitter",
            ));
        }
    }
    if count > MAX_GPU_PARTICLE_EMITTERS || particles > u64::from(MAX_GPU_PARTICLES) {
        out.push(Diagnostic::new(
            "gpu_particle_budget",
            "/entities",
            "GPU particle scene exceeds 32 emitters or 65536 particles",
        ));
    }
    out
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<GpuParticleEmitter>(GPU_PARTICLE_EMITTER,json!({"requires":["engine.transform3d@1"],"description":"Compute-only ballistic particles; optional bounded finite emission and world-space births. Explicit compute/storage support required; no WebGL fallback.","fields":{"soft_distance":{"type":"number","minimum":0,"maximum":100,"description":"View-space opaque intersection fade in metres; zero disables. Uses each view's shared opaque depth."},"emission":{"type":"object_or_null","description":"Null preserves legacy loops. Finite mode: count is capacity; 64 live batches, 16 queued bursts. Fields: space local/world, burst 0..8192, rate_per_second 0..12000, autoplay default true. Birth frames sample completed movement. Owner destruction cancels the effect. Behavior commands: gpu_particles.burst/drain/stop/restart; condition gpu_particles.finished. Sequence kind gpu_particles uses control {kind:burst,count} or {kind:drain|stop|restart}. Rust controls: emit_gpu_particles, drain_gpu_particles, stop_gpu_particles, restart_gpu_particles, gpu_particles_finished."},"count":{"type":"integer","minimum":1,"maximum":8192},"lifetime_ticks":{"type":"integer","minimum":1,"maximum":3600},"seed":{"type":"integer"},"shape":{"type":"object","description":"Default {kind:box}; disk/sphere {kind,inner_radius,outer_radius} use ordered radii 0..1000, uniform area/volume; equal radii yield ring/shell. Shaped positions require zero position_extent (default). Local XY disk follows emitter transform."},"velocity_shape":{"type":"object","description":"Default {kind:box}; cone {kind,axis,half_angle_radians,speed} uses nonzero axis components -1..1, length >=0.001, angle 0..pi, ordered speed 0..100; uniform solid angle independent of position. Requires zero velocity_min/max (default)."},"position_extent":{"type":"vec3"},"velocity_min":{"type":"vec3"},"velocity_max":{"type":"vec3"},"acceleration":{"type":"vec3"},"billboard":{"type":"object_or_null","description":"Quad-only {aspect_ratio:0.0625..16 (width/base height), velocity_aligned:bool, stretch_seconds:0..10, max_length:0.0001..100 >= every size key}. Defaults 1,false,0,100. Align local +Y with projected instantaneous world velocity, then apply authored rotation. Zero/projected-parallel velocity retains authored rotation. Full world speed stretches height; emitter transform motion is excluded."},"size":{"type":"number"},"color":{"type":"vec4"},"playing":{"type":"boolean"},"additive":{"type":"boolean"},"texture":{"type":"object_or_null","fields":{"asset":"lowercase SHA256 PNG/JPEG","columns":"1..64","rows":"1..64","frame_ticks":"1..3600","looped":"boolean"}},"size_curve":{"type":"array","max_length":8,"description":"Empty or 2..8 keys {time,value}; strictly increasing times with endpoints 0,1. Absolute world metres 0..100."},"color_curve":{"type":"array","max_length":8,"description":"Empty or 2..8 keys {time,value}; strictly increasing times with endpoints 0,1. Absolute linear RGBA 0..1; replaces legacy fade."},"rotation_curve":{"type":"array","max_length":8,"description":"Empty or 2..8 keys {time,value}; strictly increasing times with endpoints 0,1. Absolute billboard radians -1000..1000."}}}),|v|v.0.validate())?;
    builder.register_component_asset_references(
        GPU_PARTICLE_EMITTER,
        vec![AssetReferenceDeclaration::new(
            AssetKind::Texture,
            vec![
                AssetPathSegment::optional_field("texture"),
                AssetPathSegment::field("asset"),
            ],
        )],
    )?;
    builder.register_component::<GpuParticleState>(GPU_PARTICLE_STATE,json!({"requires":[GPU_PARTICLE_EMITTER],"description":"Saved source pin/phase and optional stream: ordered birth batches, pending bursts, emitting flag, rate remainder and exact serial/drop/retirement receipts. Owner-bound; restore never resamples birth frames.","fields":{"source_hash":{"type":"string"},"phase_tick":{"type":"integer","minimum":0,"maximum":3599}}}),validate_state)?;
    builder
        .model_registry_mut()
        .register_scene_validator("engine.gpu_particles.scene@1", validate_scene)
}
pub fn restart_gpu_particles(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let source = &world
        .get::<GpuParticleEmitter>(id)
        .ok_or("No GPU particle emitter")?
        .0;
    world.insert(id, GpuParticleState(initial_state(source)?))
}
pub(crate) fn initial_state(
    source: &engine_model::gpu_particles::GpuParticleEmitter,
) -> Result<engine_model::gpu_particles::GpuParticleState, String> {
    Ok(engine_model::gpu_particles::GpuParticleState {
        source_hash: gpu_particle_source_hash(source)?,
        phase_tick: 0,
        stream: source.emission.as_ref().map(|e| GpuParticleStream {
            emitting: e.autoplay,
            pending: if e.autoplay && e.burst > 0 {
                vec![e.burst]
            } else {
                Vec::new()
            },
            ..Default::default()
        }),
    })
}
/// Pure bounded preflight and execution kernel. Callers publish a candidate only
/// after success; ordered sequence preflight retains one candidate per target.
pub(crate) fn apply_control(
    source: &engine_model::gpu_particles::GpuParticleEmitter,
    state: &mut engine_model::gpu_particles::GpuParticleState,
    control: GpuParticleControl,
) -> Result<(), String> {
    control.validate()?;
    source.validate()?;
    if source.emission.is_none() {
        return Err("GPU control requires finite emission".into());
    }
    if control == GpuParticleControl::Restart {
        *state = initial_state(source)?;
        return Ok(());
    }
    state.validate_for(source)?;
    if !gpu_particle_source_hash_matches(source, &state.source_hash)? {
        return Err("GPU source changed without restart".into());
    }
    let stream = state.stream.as_mut().unwrap();
    match control {
        GpuParticleControl::Burst { count } => {
            if stream.pending.len() >= MAX_GPU_PARTICLE_REQUESTS {
                return Err("GPU burst queue is full".into());
            }
            stream.pending.push(count);
        }
        GpuParticleControl::Drain | GpuParticleControl::Stop => {
            stream.emitting = false;
            stream.pending.clear();
            if control == GpuParticleControl::Stop {
                stream.retired += u64::from(stream.live_count());
                stream.batches.clear();
            }
        }
        GpuParticleControl::Restart => unreachable!("handled above"),
    }
    state.validate_for(source)
}
/// Apply finite intent atomically for this target, lazily admitting a newly
/// spawned emitter. No callbacks, simulation ticks or GPU operations are run.
pub fn control_gpu_particles(
    world: &mut EngineWorld,
    id: &str,
    control: GpuParticleControl,
) -> Result<(), String> {
    let source = &world
        .get::<GpuParticleEmitter>(id)
        .ok_or("No GPU particle emitter")?
        .0;
    let mut candidate = match world.get::<GpuParticleState>(id) {
        Some(state) => state.0.clone(),
        None => initial_state(source)?,
    };
    apply_control(source, &mut candidate, control)?;
    world.insert(id, GpuParticleState(candidate))
}

pub(crate) fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    for id in world.query::<GpuParticleEmitter>() {
        if world.get::<GpuParticleState>(&id).is_none() {
            restart_gpu_particles(world, &id)?;
        }
    }
    validate_world(world)
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    let ids = world.query::<GpuParticleEmitter>();
    if ids.len() > MAX_GPU_PARTICLE_EMITTERS {
        return Err("GPU particle emitter budget exceeded".into());
    }
    let mut count = 0u64;
    for id in ids {
        let source = &world.get::<GpuParticleEmitter>(&id).unwrap().0;
        source.validate()?;
        count += u64::from(source.count);
        let state = &world
            .get::<GpuParticleState>(&id)
            .ok_or("GPU particle state missing")?
            .0;
        state.validate_for(source)?;
        if !gpu_particle_source_hash_matches(source, &state.source_hash)?
            || state.phase_tick >= source.lifetime_ticks
        {
            return Err(
                "GPU particle source changed without restart or invalid saved phase".into(),
            );
        }
    }
    for id in world.query::<GpuParticleState>() {
        if world.get::<GpuParticleEmitter>(&id).is_none() {
            return Err("Orphan GPU particle state".into());
        }
    }
    if count > u64::from(MAX_GPU_PARTICLES) {
        return Err("GPU particle population exceeds 65536".into());
    }
    Ok(())
}
/// Queue a finite burst for the next accepted active tick. Its frame samples after movement.
pub fn emit_gpu_particles(world: &mut EngineWorld, id: &str, count: u32) -> Result<(), String> {
    control_gpu_particles(world, id, GpuParticleControl::Burst { count })
}
/// Cancel pending/automatic births while allowing existing batches to expire.
pub fn drain_gpu_particles(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    control_gpu_particles(world, id, GpuParticleControl::Drain)
}
/// Cancel pending/automatic births and immediately clear existing batches.
pub fn stop_gpu_particles(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    control_gpu_particles(world, id, GpuParticleControl::Stop)
}
pub fn gpu_particles_finished(world: &EngineWorld, id: &str) -> Result<bool, String> {
    let source = &world
        .get::<GpuParticleEmitter>(id)
        .ok_or("No GPU particle emitter")?
        .0;
    let state = &world
        .get::<GpuParticleState>(id)
        .ok_or("GPU particle state missing")?
        .0;
    source.validate()?;
    state.validate_for(source)?;
    if !gpu_particle_source_hash_matches(source, &state.source_hash)? {
        return Err("GPU source changed without restart".into());
    }
    Ok(match (&source.emission, &state.stream) {
        (Some(e), Some(s)) => {
            s.batches.is_empty() && s.pending.is_empty() && (!s.emitting || e.rate_per_second == 0)
        }
        _ => false,
    })
}
/// Construct one bounded cohort per tick. Serial ranges include drops so capacity
/// never perturbs future random samples. No per-particle CPU positions are generated.
fn advance_stream(
    source: &engine_model::gpu_particles::GpuParticleEmitter,
    stream: &mut GpuParticleStream,
    frame: [[f32; 4]; 4],
) -> Result<(), String> {
    for batch in &mut stream.batches {
        batch.age_ticks += 1;
    }
    stream.batches.retain(|batch| {
        if batch.age_ticks >= source.lifetime_ticks {
            stream.retired += u64::from(batch.count);
            false
        } else {
            true
        }
    });
    let emission = source.emission.as_ref().unwrap();
    let mut requested: u64 = stream.pending.iter().map(|n| u64::from(*n)).sum();
    stream.pending.clear();
    if stream.emitting {
        let rate = stream.rate_remainder + emission.rate_per_second;
        requested += u64::from(rate / 60);
        stream.rate_remainder = rate % 60;
    }
    if requested == 0 {
        return Ok(());
    }
    let next = stream
        .next_serial
        .checked_add(requested)
        .filter(|n| *n <= MAX_GPU_PARTICLE_SERIAL)
        .ok_or("GPU serial range exhausted")?;
    let available = source.count - stream.live_count();
    let admitted = if stream.batches.len() == MAX_GPU_PARTICLE_BATCHES {
        0
    } else {
        requested.min(u64::from(available)) as u32
    };
    if admitted > 0 {
        let birth_frame = if emission.space == GpuParticleSpace::World {
            validate_gpu_birth_frame(&frame)?;
            Some(frame)
        } else {
            None
        };
        stream.batches.push(GpuParticleBatch {
            first_serial: stream.next_serial,
            count: admitted,
            age_ticks: 0,
            birth_frame,
        });
    }
    stream.next_serial = next;
    stream.dropped += requested - u64::from(admitted);
    Ok(())
}
pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    context: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    let has_emitters = world.has_component_type::<GpuParticleEmitter>();
    let has_states = world.has_component_type::<GpuParticleState>();
    if !has_emitters && !has_states {
        return Ok(());
    }
    let handles: Vec<engine_core::EntityHandle> = if has_emitters {
        world
            .iter_handles::<GpuParticleEmitter>()?
            .map(|(h, _)| h)
            .collect()
    } else {
        Vec::new()
    };
    if handles.len() > MAX_GPU_PARTICLE_EMITTERS {
        return Err("GPU particle emitter budget exceeded".into());
    }
    let mut initialized: Vec<(
        engine_core::EntityHandle,
        engine_model::gpu_particles::GpuParticleState,
    )> = Vec::new();
    let mut count = 0u64;
    for &handle in &handles {
        let source = &world
            .get_by_handle::<GpuParticleEmitter>(handle)?
            .unwrap()
            .0;
        source.validate()?;
        count += u64::from(source.count);
        let (state, freshly_initialized) = match world.get_by_handle::<GpuParticleState>(handle)? {
            Some(existing) => (&existing.0, false),
            None => {
                let init = initial_state(source)?;
                initialized.push((handle, init));
                (&initialized.last().unwrap().1, true)
            }
        };
        state.validate_for(source)?;
        if (!freshly_initialized && !gpu_particle_source_hash_matches(source, &state.source_hash)?)
            || state.phase_tick >= source.lifetime_ticks
        {
            return Err(
                "GPU particle source changed without restart or invalid saved phase".into(),
            );
        }
    }
    if has_states {
        for (handle, _) in world.iter_handles::<GpuParticleState>()? {
            if world.get_by_handle::<GpuParticleEmitter>(handle)?.is_none() {
                return Err("Orphan GPU particle state".into());
            }
        }
    }
    if count > u64::from(MAX_GPU_PARTICLES) {
        return Err("GPU particle population exceeds 65536".into());
    }
    if context.dt == 0. || !has_emitters {
        if !initialized.is_empty() {
            let updates = initialized
                .into_iter()
                .map(|(h, init)| (h, GpuParticleState(init)))
                .collect();
            out.set_components_by_handle(updates)?;
        }
        return Ok(());
    }
    let mut updates: Vec<(engine_core::EntityHandle, GpuParticleState)> = Vec::new();
    for handle in handles {
        let source = &world
            .get_by_handle::<GpuParticleEmitter>(handle)?
            .ok_or("GPU emitter missing")?
            .0;
        let (mut state, was_missing) =
            if let Some(pos) = initialized.iter().position(|(h, _)| *h == handle) {
                (initialized.swap_remove(pos).1, true)
            } else {
                (
                    world
                        .get_by_handle::<GpuParticleState>(handle)?
                        .ok_or("GPU particle state missing")?
                        .0
                        .clone(),
                    false,
                )
            };
        if !source.playing || !world.is_entity_active_by_handle(handle)? {
            if was_missing {
                updates.push((handle, GpuParticleState(state)));
            }
            continue;
        }
        if let Some(stream) = &mut state.stream {
            let id = world.entity_id(handle)?.ok_or("GPU emitter missing")?;
            advance_stream(source, stream, world.world_matrix(id)?.to_cols_array_2d())?;
        }
        state.phase_tick = (state.phase_tick + 1) % source.lifetime_ticks;
        state.validate_for(source)?;
        updates.push((handle, GpuParticleState(state)));
    }
    if !updates.is_empty() {
        out.set_components_by_handle(updates)?;
    }
    Ok(())
}
/// The isolated sequence preview advances only its declared GPU cue targets.
pub(crate) fn update_owner(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let source = &world
        .get::<GpuParticleEmitter>(id)
        .ok_or("GPU emitter missing")?
        .0;
    if !source.playing || !world.is_entity_active(id) {
        return Ok(());
    }
    let mut state = world
        .get::<GpuParticleState>(id)
        .ok_or("GPU state missing")?
        .0
        .clone();
    if let Some(stream) = &mut state.stream {
        advance_stream(source, stream, world.world_matrix(id)?.to_cols_array_2d())?;
    }
    state.phase_tick = (state.phase_tick + 1) % source.lifetime_ticks;
    state.validate_for(source)?;
    world.get_mut::<GpuParticleState>(id).unwrap().0 = state;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::InputState;
    use engine_model::{EntityDef, Scene};
    use std::collections::BTreeMap;
    use std::sync::atomic::Ordering;

    fn sample_emitter(seed: u32) -> engine_model::gpu_particles::GpuParticleEmitter {
        serde_json::from_value(json!({
            "count": 64,
            "lifetime_ticks": 60,
            "seed": seed,
            "position_extent": [0.5, 0.5, 0.5],
            "velocity_min": [-1.0, 1.0, -1.0],
            "velocity_max": [1.0, 2.0, 1.0],
            "acceleration": [0.0, -9.8, 0.0],
            "size": 0.25,
            "color": [1.0, 0.8, 0.4, 1.0],
            "playing": true
        }))
        .expect("valid sample emitter")
    }

    #[test]
    fn gpu_particle_source_hash_cache_skips_steady_state_ticks_and_rehashes_on_edit() {
        let mut emitter = sample_emitter(98_765_432);
        let expected_initial = compute_source_hash_uncached(&emitter).unwrap();
        let scene = Scene {
            schema_version: 1,
            id: "f1000000-0000-4000-8000-000000000000".into(),
            label: "GpuParticleCacheTest".into(),
            entities: BTreeMap::from([(
                "f1000000-0000-4000-8000-000000000001".into(),
                EntityDef {
                    label: "Emitter".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            engine_model::TRANSFORM.into(),
                            json!({"translation":[0.0,0.0,0.0],"rotation":[0.0,0.0,0.0,1.0],"scale":[1.0,1.0,1.0]}),
                        ),
                        (
                            GPU_PARTICLE_EMITTER.into(),
                            serde_json::to_value(&emitter).unwrap(),
                        ),
                    ]),
                },
            )]),
        };
        let mut builder = EngineBuilder::new();
        builder.add_plugin(crate::ParticlesPlugin).unwrap();
        let mut engine = builder.build(scene, 77).unwrap();
        let after_init = GPU_SOURCE_HASH_COMPUTATIONS.load(Ordering::Relaxed);

        // 50 steady-state ticks must perform 0 additional JSON + SHA-256 computations.
        for _ in 0..50 {
            engine.step(InputState::default()).unwrap();
        }
        assert_eq!(
            GPU_SOURCE_HASH_COMPUTATIONS.load(Ordering::Relaxed),
            after_init,
            "steady-state ticks must hit the source hash cache with 0 SHA-256 computations"
        );
        let state = engine
            .world()
            .get::<GpuParticleState>("f1000000-0000-4000-8000-000000000001")
            .unwrap();
        assert_eq!(state.0.source_hash, expected_initial);
        assert_eq!(state.0.phase_tick, 50);

        // Toggling `playing` does not change analytical source and still hits the cache.
        emitter.playing = false;
        assert_eq!(
            gpu_particle_source_hash(&emitter).unwrap(),
            expected_initial
        );
        assert_eq!(
            GPU_SOURCE_HASH_COMPUTATIONS.load(Ordering::Relaxed),
            after_init
        );

        // Editing an analytical field misses the cache and matches uncached SHA-256 bit-for-bit.
        emitter.size = 0.5;
        let edited_hash = gpu_particle_source_hash(&emitter).unwrap();
        assert_eq!(
            GPU_SOURCE_HASH_COMPUTATIONS.load(Ordering::Relaxed),
            after_init + 1
        );
        let direct_edited = compute_source_hash_uncached(&emitter).unwrap();
        assert_eq!(edited_hash, direct_edited);
        assert_ne!(edited_hash, expected_initial);

        // Signed-zero distinction (-0.0 vs +0.0) also misses the cache and preserves exact JSON hash.
        let before_neg_zero = GPU_SOURCE_HASH_COMPUTATIONS.load(Ordering::Relaxed);
        let mut neg_zero = emitter.clone();
        neg_zero.acceleration[0] = -0.0;
        let neg_zero_hash = gpu_particle_source_hash(&neg_zero).unwrap();
        assert_eq!(
            GPU_SOURCE_HASH_COMPUTATIONS.load(Ordering::Relaxed),
            before_neg_zero + 1
        );
        assert_eq!(
            neg_zero_hash,
            compute_source_hash_uncached(&neg_zero).unwrap()
        );
    }
}
