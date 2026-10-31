//! Saved bounded clocks for compute-only looping visual effects.
use engine_core::{EngineBuilder, EngineWorld, TickContext};
pub use engine_core::{GpuParticleEmitter, GpuParticleState};
pub use engine_model::gpu_particles::*;
use engine_model::{AssetKind, AssetPathSegment, AssetReferenceDeclaration, Diagnostic, Scene};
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
    Ok(())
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
    builder.register_component::<GpuParticleEmitter>(GPU_PARTICLE_EMITTER,json!({"requires":["engine.transform3d@1"],"description":"Compute-only local-space looping ballistic particles. Explicit compute/storage support required; no WebGL fallback.","fields":{"count":{"type":"integer","minimum":1,"maximum":8192},"lifetime_ticks":{"type":"integer","minimum":1,"maximum":3600},"seed":{"type":"integer"},"position_extent":{"type":"vec3"},"velocity_min":{"type":"vec3"},"velocity_max":{"type":"vec3"},"acceleration":{"type":"vec3"},"size":{"type":"number"},"color":{"type":"vec4"},"playing":{"type":"boolean"},"additive":{"type":"boolean"},"texture":{"type":"object_or_null","fields":{"asset":"lowercase SHA256 PNG/JPEG","columns":"1..64","rows":"1..64","frame_ticks":"1..3600","looped":"boolean"}},"size_curve":{"type":"array","max_length":8,"description":"Empty or 2..8 keys {time,value}; strictly increasing times with endpoints 0,1. Absolute world metres 0..100."},"color_curve":{"type":"array","max_length":8,"description":"Empty or 2..8 keys {time,value}; strictly increasing times with endpoints 0,1. Absolute linear RGBA 0..1; replaces legacy fade."},"rotation_curve":{"type":"array","max_length":8,"description":"Empty or 2..8 keys {time,value}; strictly increasing times with endpoints 0,1. Absolute billboard radians -1000..1000."}}}),|v|v.0.validate())?;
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
    builder.register_component::<GpuParticleState>(GPU_PARTICLE_STATE,json!({"requires":[GPU_PARTICLE_EMITTER],"description":"Saved source pin and bounded fixed-tick phase for compute-only visual particles","fields":{"source_hash":{"type":"string"},"phase_tick":{"type":"integer","minimum":0,"maximum":3599}}}),validate_state)?;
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
    });
    world.insert(id, state)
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
        let lifetime = source.lifetime_ticks;
        let state = world.get_mut::<GpuParticleState>(&id).unwrap();
        state.0.phase_tick = (state.0.phase_tick + 1) % lifetime;
    }
    Ok(())
}
