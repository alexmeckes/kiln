use super::*;
use engine_core::{EngineBuilder, InputState};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ParticlePreview {
    /// Exact detached scene used for this preview; no game components or startup.
    pub scene: Scene,
    pub emitter: String,
    pub ticks: u32,
    pub state: ParticleState,
    pub instances: Vec<ParticleRenderInstance>,
    pub peak_live: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trails: Vec<crate::TrailRenderStrip>,
}
/// Preview one emitter with its original transform ancestry and isolated seed.
/// The selected emitter always starts; `burst:Some(0)` suppresses its startup burst.
pub fn preview_particles(
    scene: &Scene,
    emitter: &str,
    seed: Option<u32>,
    ticks: u32,
    burst: Option<u32>,
) -> Result<ParticlePreview, String> {
    if scene.entities.len() > engine_model::MAX_ENTITIES {
        return Err("Particle preview source exceeds the scene entity bound".into());
    }
    if ticks > 600 {
        return Err("Particle preview is bounded to 600 ticks".into());
    }
    let entity = scene
        .entities
        .get(emitter)
        .ok_or("Particle preview emitter does not exist")?;
    if entity.components.contains_key("engine.surface@1") {
        return Err("Detached particle preview cannot render an owner surface program; use complete-scene effects preview".into());
    }
    let mut source: ParticleEmitter = serde_json::from_value(
        entity
            .components
            .get(PARTICLE_EMITTER)
            .ok_or("Preview target has no particle emitter")?
            .clone(),
    )
    .map_err(|e| e.to_string())?;
    validate_particle_emitter(&source)?;
    if source.collision.is_some() || !source.sub_emitters.is_empty() {
        return Err("Detached single-emitter preview cannot execute collision or linked sub-emitters; use a complete scene runtime fixture".into());
    }
    if let Some(seed) = seed {
        source.seed = seed;
    }
    if let Some(burst) = burst {
        source.burst = burst;
    }
    source.autoplay = true;
    validate_particle_emitter(&source)?;
    let mut entities = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut cursor = Some(emitter.to_owned());
    while let Some(id) = cursor {
        if !seen.insert(id.clone()) {
            return Err("Particle preview transform ancestry contains a cycle".into());
        }
        let original = scene
            .entities
            .get(&id)
            .ok_or("Particle preview ancestor is missing")?;
        let mut components = BTreeMap::new();
        if let Some(transform) = original.components.get("engine.transform3d@1") {
            components.insert("engine.transform3d@1".into(), transform.clone());
        }
        if id == emitter {
            components.insert(
                PARTICLE_EMITTER.into(),
                serde_json::to_value(&source).map_err(|e| e.to_string())?,
            );
        }
        entities.insert(
            id,
            EntityDef {
                label: original.label.clone(),
                parent: original.parent.clone(),
                components,
            },
        );
        cursor = original.parent.clone();
    }
    let isolated = Scene {
        schema_version: scene.schema_version,
        id: scene.id.clone(),
        label: "Particle preview".into(),
        entities,
    };
    let mut builder = EngineBuilder::new();
    builder.add_plugin(crate::ParticlesPlugin)?;
    let mut run = builder.build(isolated.clone(), 0)?;
    let mut peak_live = 0;
    for _ in 0..ticks {
        run.step(InputState::default())?;
        peak_live = peak_live.max(
            run.world()
                .get::<ParticleState>(emitter)
                .unwrap()
                .particles
                .len() as u32,
        );
    }
    Ok(ParticlePreview {
        scene: isolated,
        emitter: emitter.into(),
        ticks,
        state: run.world().get::<ParticleState>(emitter).unwrap().clone(),
        instances: extract_particles(run.world())?,
        peak_live,
        trails: crate::extract_trails(run.world())?,
    })
}
