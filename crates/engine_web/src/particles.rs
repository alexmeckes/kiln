//! Bounded device-facing effects observation, independent of render frequency.
//! Complete pools and birth frames remain available through authoritative state.
use engine_core::Engine;
use engine_features::{MAX_PARTICLE_EMITTERS, MAX_WORLD_PARTICLES, ParticleEmitter, ParticleState};
use serde::Serialize;

#[derive(Serialize)]
struct ParticleLimits {
    emitters: usize,
    particles: u32,
}

#[derive(Serialize)]
struct ParticleTotals {
    active: u64,
    capacity: u64,
    pending: u64,
    emitted: u64,
    dropped: u64,
    expired: u64,
}

#[derive(Serialize)]
struct ParticleEmitterSummary<'a> {
    id: &'a str,
    initialized: bool,
    capacity: u32,
    playing: bool,
    emitting: bool,
    generation: u32,
    elapsed_ticks: u64,
    active: usize,
    pending: u64,
    emitted: u64,
    dropped: u64,
    expired: u64,
    dimension: engine_features::particles::ParticleDimension,
    blend: engine_features::particles::ParticleBlend,
    texture: &'a Option<engine_features::particles::ParticleTexture>,
    mesh: &'a Option<String>,
    soft_distance: f32,
    sub_emitted: u64,
    sub_dropped: u64,
}

#[derive(Serialize)]
pub(crate) struct ParticlesObservation<'a> {
    tick: u64,
    scope: &'static str,
    limits: ParticleLimits,
    totals: ParticleTotals,
    emitters: Vec<ParticleEmitterSummary<'a>>,
}

pub(crate) fn observe(engine: &Engine) -> Result<ParticlesObservation<'_>, String> {
    let world = engine.world();
    let mut emitters = Vec::new();
    let (mut capacity, mut active, mut pending) = (0u64, 0u64, 0u64);
    let (mut emitted, mut dropped, mut expired) = (0u64, 0u64, 0u64);
    if world.has_component_type::<ParticleEmitter>() {
        for (id, emitter) in world.iter::<ParticleEmitter>() {
            if emitters.len() >= MAX_PARTICLE_EMITTERS {
                return Err("Particle observation exceeds the emitter budget".into());
            }
            let state = world.get::<ParticleState>(id);
            capacity += u64::from(emitter.capacity);
            let Some(state) = state else {
                emitters.push(ParticleEmitterSummary {
                    id,
                    initialized: false,
                    capacity: emitter.capacity,
                    playing: false,
                    emitting: false,
                    generation: 0,
                    elapsed_ticks: 0,
                    active: 0,
                    pending: 0,
                    emitted: 0,
                    dropped: 0,
                    expired: 0,
                    dimension: emitter.dimension,
                    blend: emitter.blend,
                    texture: &emitter.texture,
                    mesh: &emitter.mesh,
                    soft_distance: emitter.soft_distance,
                    sub_emitted: 0,
                    sub_dropped: 0,
                });
                continue;
            };
            let emitter_pending: u64 = state
                .pending
                .iter()
                .map(|burst| u64::from(burst.count))
                .sum();
            active += state.particles.len() as u64;
            pending += emitter_pending;
            emitted = emitted.saturating_add(state.emitted);
            dropped = dropped.saturating_add(state.dropped);
            expired = expired.saturating_add(state.expired);
            emitters.push(ParticleEmitterSummary {
                id,
                initialized: true,
                capacity: emitter.capacity,
                playing: state.playing,
                emitting: state.emitting,
                generation: state.generation,
                elapsed_ticks: state.elapsed_ticks,
                active: state.particles.len(),
                pending: emitter_pending,
                emitted: state.emitted,
                dropped: state.dropped,
                expired: state.expired,
                dimension: emitter.dimension,
                blend: emitter.blend,
                texture: &emitter.texture,
                mesh: &emitter.mesh,
                soft_distance: emitter.soft_distance,
                sub_emitted: state.sub_emitted,
                sub_dropped: state.sub_dropped,
            });
        }
    }
    Ok(ParticlesObservation {
        tick: engine.tick(),
        scope: "particle_emitters",
        limits: ParticleLimits {
            emitters: MAX_PARTICLE_EMITTERS,
            particles: MAX_WORLD_PARTICLES,
        },
        totals: ParticleTotals {
            active,
            capacity,
            pending,
            emitted,
            dropped,
            expired,
        },
        emitters,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{EngineBuilder, InputState};
    use engine_features::FeaturesPlugin;
    use engine_model::Scene;
    use serde_json::json;

    #[test]
    fn effect_summary_matches_live_pool_without_mutating_checkpoint() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        let scene = Scene::from_json_with_registry(
            &json!({
                "schema_version":1,"id":"90000000-0000-4000-8000-000000000000",
                "label":"Effects observation","entities":{
                    "90000000-0000-4000-8000-000000000001":{
                        "label":"Budgeted burst","parent":null,"components":{
                            "engine.transform3d@1":{"translation":[0,0,0],"scale":[1,1,1],"rotation":[0,0,0,1]},
                            "engine.particle_emitter@1":{
                                "capacity":3,"autoplay":true,"burst":5,
                                "lifetime_ticks":[5,5]
                            }
                        }
                    }
                }
            })
            .to_string(),
            builder.model_registry(),
        )
        .unwrap();
        let mut engine = builder.build(scene, 19).unwrap();
        engine.step(InputState::default()).unwrap();
        let checkpoint = serde_json::to_value(engine.checkpoint().unwrap()).unwrap();
        let first = serde_json::to_value(observe(&engine).unwrap()).unwrap();
        assert_eq!(first["totals"]["active"], 3);
        assert_eq!(first["totals"]["capacity"], 3);
        assert_eq!(first["totals"]["emitted"], 3);
        assert_eq!(first["totals"]["dropped"], 2);
        assert_eq!(first["emitters"].as_array().unwrap().len(), 1);
        assert!(first["emitters"][0].get("particles").is_none());
        assert_eq!(
            first,
            serde_json::to_value(observe(&engine).unwrap()).unwrap()
        );
        assert_eq!(
            checkpoint,
            serde_json::to_value(engine.checkpoint().unwrap()).unwrap()
        );
    }
}
