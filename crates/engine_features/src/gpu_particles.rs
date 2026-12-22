//! Saved clocks, finite birth queues and shared controls for compute-only effects.
use engine_core::{EngineBuilder, EngineWorld, TickContext};
pub use engine_core::{GpuParticleEmitter, GpuParticleState};
pub use engine_model::gpu_particles::*;
use engine_model::{AssetKind, AssetPathSegment, AssetReferenceDeclaration, Diagnostic, Scene};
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

pub fn gpu_particle_source_hash(
    source: &engine_model::gpu_particles::GpuParticleEmitter,
) -> Result<String, String> {
    source.validate()?;
    // Playback control does not change the analytical source or require restart.
    let mut source = source.clone();
    source.playing = true;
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
    serde_json::to_writer(&mut writer, &source).map_err(|e| e.to_string())?;
    Ok(format!("{:x}", writer.0.finalize()))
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
    if state.source_hash != gpu_particle_source_hash(source)? {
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
        if state.source_hash != gpu_particle_source_hash(source)?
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
    if state.source_hash != gpu_particle_source_hash(source)? {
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
    let ids = if has_emitters {
        world.query::<GpuParticleEmitter>()?
    } else {
        Vec::new()
    };
    if ids.len() > MAX_GPU_PARTICLE_EMITTERS {
        return Err("GPU particle emitter budget exceeded".into());
    }
    let mut initialized: std::collections::BTreeMap<
        String,
        engine_model::gpu_particles::GpuParticleState,
    > = std::collections::BTreeMap::new();
    let mut count = 0u64;
    for id in &ids {
        let source = &world.get::<GpuParticleEmitter>(id)?.unwrap().0;
        source.validate()?;
        count += u64::from(source.count);
        let state = match world.get::<GpuParticleState>(id)? {
            Some(existing) => &existing.0,
            None => {
                let init = initial_state(source)?;
                initialized.insert(id.clone(), init);
                &initialized[id]
            }
        };
        state.validate_for(source)?;
        if state.source_hash != gpu_particle_source_hash(source)?
            || state.phase_tick >= source.lifetime_ticks
        {
            return Err(
                "GPU particle source changed without restart or invalid saved phase".into(),
            );
        }
    }
    if has_states {
        for id in world.query::<GpuParticleState>()? {
            if world.get::<GpuParticleEmitter>(&id)?.is_none() {
                return Err("Orphan GPU particle state".into());
            }
        }
    }
    if count > u64::from(MAX_GPU_PARTICLES) {
        return Err("GPU particle population exceeds 65536".into());
    }
    if context.dt == 0. || !has_emitters {
        for (id, init) in initialized {
            out.set_component(id, GpuParticleState(init))?;
        }
        return Ok(());
    }
    for id in ids {
        let source = &world
            .get::<GpuParticleEmitter>(&id)?
            .ok_or("GPU emitter missing")?
            .0;
        let (mut state, was_missing) = match initialized.remove(&id) {
            Some(init) => (init, true),
            None => (
                world
                    .get::<GpuParticleState>(&id)?
                    .ok_or("GPU particle state missing")?
                    .0
                    .clone(),
                false,
            ),
        };
        if !source.playing || !world.is_entity_active(&id)? {
            if was_missing {
                out.set_component(&id, GpuParticleState(state))?;
            }
            continue;
        }
        if let Some(stream) = &mut state.stream {
            advance_stream(source, stream, world.world_matrix(&id)?.to_cols_array_2d())?;
        }
        state.phase_tick = (state.phase_tick + 1) % source.lifetime_ticks;
        state.validate_for(source)?;
        out.set_component(&id, GpuParticleState(state))?;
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
