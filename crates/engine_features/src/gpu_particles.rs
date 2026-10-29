//! Saved bounded clocks and burst records for compute-only visual effects.
use engine_core::{EngineBuilder, EngineWorld, TickContext};
pub use engine_core::{GpuParticleEmitter, GpuParticleState};
pub use engine_model::gpu_particles::*;
use engine_model::{Diagnostic, Scene};
use serde_json::json;
use sha2::{Digest, Sha256};

pub fn gpu_particle_source_hash(
    source: &engine_model::gpu_particles::GpuParticleEmitter,
) -> Result<String, String> {
    source.validate()?;
    // Playback control does not change the analytical source or require restart.
    let mut source = source.clone();
    source.playing = true;
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&source).map_err(|e| e.to_string())?)
    ))
}
fn validate_state(state: &GpuParticleState) -> Result<(), String> {
    if state.0.source_hash.len() != 64
        || !state
            .0
            .source_hash
            .bytes()
            .all(|v| v.is_ascii_hexdigit() && !v.is_ascii_uppercase())
        || state.0.phase_tick >= 3600
    {
        return Err("Invalid GPU particle source pin or phase".into());
    }
    state.0.validate_bursts()
}
fn validate_scene(scene: &Scene) -> Vec<Diagnostic> {
    let mut count = 0;
    let mut particles = 0u64;
    let mut out = Vec::new();
    for (id, e) in &scene.entities {
        if let Some(value) = e.components.get(GPU_PARTICLE_EMITTER) {
            if let Ok(source) = serde_json::from_value::<
                engine_model::gpu_particles::GpuParticleEmitter,
            >(value.clone())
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
    builder.register_component::<GpuParticleEmitter>(GPU_PARTICLE_EMITTER,json!({"requires":["engine.transform3d@1"],"description":"Compute-only ballistic particles: local-space loop (default) or one-shot world-space bursts emitted by game code. Explicit compute/storage support required; no WebGL fallback.","fields":{"mode":{"enum":["loop","burst"],"default":"loop","description":"burst: count is the capacity shared by up to 16 live bursts; lifetime_ticks is each burst's lifetime; motion is in world axes"},"count":{"type":"integer","minimum":1,"maximum":8192},"lifetime_ticks":{"type":"integer","minimum":1,"maximum":3600},"seed":{"type":"integer"},"position_extent":{"type":"vec3"},"velocity_min":{"type":"vec3"},"velocity_max":{"type":"vec3"},"acceleration":{"type":"vec3"},"size":{"type":"number"},"color":{"type":"vec4"},"playing":{"type":"boolean"},"additive":{"type":"boolean"}}}),|v|v.0.validate())?;
    builder.register_component::<GpuParticleState>(GPU_PARTICLE_STATE,json!({"requires":[GPU_PARTICLE_EMITTER],"description":"Saved source pin, bounded fixed-tick phase and live bursts for compute-only visual particles","fields":{"source_hash":{"type":"string"},"phase_tick":{"type":"integer","minimum":0,"maximum":3599},"bursts":{"type":"array","max_length":16,"items":{"age":"0..lifetime_ticks-1","count":"1..capacity","serial":"strictly increasing, below next_serial","origin":"vec3 within 100000 metres"},"description":"Live bursts, oldest first; omitted when empty; always empty in loop mode"},"next_serial":{"type":"integer","minimum":0,"description":"Serial of the next burst; omitted when 0"}}}),validate_state)?;
    builder
        .model_registry_mut()
        .register_scene_validator("engine.gpu_particles.scene@1", validate_scene)
}
pub fn restart_gpu_particles(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let source = &world
        .get::<GpuParticleEmitter>(id)
        .ok_or("No GPU particle emitter")?
        .0;
    let state = GpuParticleState(engine_model::gpu_particles::GpuParticleState {
        source_hash: gpu_particle_source_hash(source)?,
        phase_tick: 0,
        bursts: Vec::new(),
        next_serial: 0,
    });
    world.insert(id, state)
}

/// One burst request for [`emit_gpu_particle_burst`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GpuParticleBurst {
    /// Particles requested, `1..=capacity`. Clipped to the free capacity.
    pub count: u32,
    /// World-space origin. Defaults to the emitter's world translation at the call.
    pub origin: Option<[f32; 3]>,
}

/// Emit a one-shot burst from a burst-mode emitter and return how many
/// particles were accepted: `min(count, capacity - live)`, or 0 when the
/// capacity is full or 16 bursts are already live. Overflow clips and never
/// errors; `Err` means invalid input only. The burst starts at age 0 and is
/// world-space, so later owner motion does not drag it. Call it from a system
/// ordered after `features.gpu_particles` to draw the birth frame (age 0) on the
/// same tick; a system ordered before it first draws age 1.
pub fn emit_gpu_particle_burst(
    world: &mut EngineWorld,
    id: &str,
    burst: GpuParticleBurst,
) -> Result<u32, String> {
    let source = &world
        .get::<GpuParticleEmitter>(id)
        .ok_or("No GPU particle emitter")?
        .0;
    if source.mode != GpuParticleMode::Burst {
        return Err("GPU particle bursts require burst mode".into());
    }
    let capacity = source.count;
    if burst.count == 0 || burst.count > capacity {
        return Err("GPU particle burst count must be 1..capacity".into());
    }
    let origin = match burst.origin {
        Some(origin) => origin,
        None => world.world_transform(id)?.translation,
    };
    if origin
        .iter()
        .any(|v| !v.is_finite() || v.abs() > MAX_GPU_PARTICLE_BURST_ORIGIN)
    {
        return Err("GPU particle burst origin must be finite within 100000 metres".into());
    }
    // An emitter inserted this tick has no state until `features.gpu_particles` runs.
    if world.get::<GpuParticleState>(id).is_none() {
        restart_gpu_particles(world, id)?;
    }
    let state = &mut world
        .get_mut::<GpuParticleState>(id)
        .ok_or("GPU particle state missing")?
        .0;
    if state.next_serial == u32::MAX {
        return Err("GPU particle burst serials exhausted; restart the emitter".into());
    }
    let emitted = burst.count.min(capacity.saturating_sub(state.live()));
    if emitted == 0 || state.bursts.len() >= MAX_GPU_PARTICLE_BURSTS {
        return Ok(0);
    }
    state.bursts.push(GpuParticleBurstRecord {
        age: 0,
        count: emitted,
        serial: state.next_serial,
        origin,
    });
    state.next_serial += 1;
    Ok(emitted)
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
        if state.source_hash != gpu_particle_source_hash(source)? {
            return Err("GPU particle source changed without restart".into());
        }
        state.validate_for(source)?;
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
pub(crate) fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    initialize(world, context)?;
    if context.dt == 0. {
        return Ok(());
    }
    for id in world.query::<GpuParticleEmitter>() {
        let source = &world.get::<GpuParticleEmitter>(&id).unwrap().0;
        if !source.playing || !world.is_entity_active(&id) {
            continue;
        }
        let (lifetime, mode) = (source.lifetime_ticks, source.mode);
        let state = &mut world.get_mut::<GpuParticleState>(&id).unwrap().0;
        match mode {
            GpuParticleMode::Loop => state.phase_tick = (state.phase_tick + 1) % lifetime,
            GpuParticleMode::Burst => {
                for burst in &mut state.bursts {
                    burst.age += 1;
                }
                state.bursts.retain(|burst| burst.age < lifetime);
            }
        }
    }
    Ok(())
}
