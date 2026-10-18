//! Bounded device-facing effects observation, independent of render frequency.
//! Complete pools and birth frames remain available through authoritative state.
use engine_core::Engine;
use engine_features::{MAX_PARTICLE_EMITTERS, MAX_WORLD_PARTICLES, ParticleEmitter, ParticleState};
use serde_json::{Value, json};

pub(crate) fn observe(engine: &Engine) -> Result<Value, String> {
    let world = engine.world();
    let mut ids = world.query::<ParticleEmitter>();
    ids.sort();
    if ids.len() > MAX_PARTICLE_EMITTERS {
        return Err("Particle observation exceeds the emitter budget".into());
    }
    let mut emitters = Vec::with_capacity(ids.len());
    let (mut capacity, mut active, mut pending) = (0u64, 0u64, 0u64);
    let (mut emitted, mut dropped, mut expired) = (0u64, 0u64, 0u64);
    for id in ids {
        let emitter = world
            .get::<ParticleEmitter>(&id)
            .ok_or("Particle emitter disappeared during observation")?;
        let state = world.get::<ParticleState>(&id);
        let Some(state) = state else {
            capacity += u64::from(emitter.capacity);
            emitters.push(json!({
                "id":id, "initialized":false, "capacity":emitter.capacity,
                "playing":false, "emitting":false, "generation":0, "elapsed_ticks":0,
                "active":0, "pending":0, "emitted":0, "dropped":0, "expired":0,
                "dimension":emitter.dimension, "blend":emitter.blend, "texture":emitter.texture,
            "mesh":emitter.mesh,"soft_distance":emitter.soft_distance,"sub_emitted":0,"sub_dropped":0
            }));
            continue;
        };
        capacity += u64::from(emitter.capacity);
        active += state.particles.len() as u64;
        pending += state
            .pending
            .iter()
            .map(|burst| u64::from(burst.count))
            .sum::<u64>();
        emitted = emitted.saturating_add(state.emitted);
        dropped = dropped.saturating_add(state.dropped);
        expired = expired.saturating_add(state.expired);
        emitters.push(json!({
            "id":id, "initialized":true, "capacity":emitter.capacity,
            "playing":state.playing, "emitting":state.emitting,
            "generation":state.generation, "elapsed_ticks":state.elapsed_ticks,
            "active":state.particles.len(),
            "pending":state.pending.iter().map(|burst| u64::from(burst.count)).sum::<u64>(),
            "emitted":state.emitted, "dropped":state.dropped, "expired":state.expired,
            "dimension":emitter.dimension, "blend":emitter.blend, "texture":emitter.texture,
            "mesh":emitter.mesh,"soft_distance":emitter.soft_distance,"sub_emitted":state.sub_emitted,"sub_dropped":state.sub_dropped
        }));
    }
    Ok(json!({
        "tick":engine.tick(), "scope":"particle_emitters",
        "limits":{"emitters":MAX_PARTICLE_EMITTERS,"particles":MAX_WORLD_PARTICLES},
        "totals":{"active":active,"capacity":capacity,"pending":pending,"emitted":emitted,"dropped":dropped,"expired":expired},
        "emitters":emitters
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{EngineBuilder, InputState};
    use engine_features::FeaturesPlugin;
    use engine_model::Scene;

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
        let first = observe(&engine).unwrap();
        assert_eq!(first["totals"]["active"], 3);
        assert_eq!(first["totals"]["capacity"], 3);
        assert_eq!(first["totals"]["emitted"], 3);
        assert_eq!(first["totals"]["dropped"], 2);
        assert_eq!(first["emitters"].as_array().unwrap().len(), 1);
        assert!(first["emitters"][0].get("particles").is_none());
        assert_eq!(first, observe(&engine).unwrap());
        assert_eq!(
            checkpoint,
            serde_json::to_value(engine.checkpoint().unwrap()).unwrap()
        );
    }
}
