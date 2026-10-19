use engine_core::{InputState, Transform};
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
#[path = "../../../engine_physics/examples/support/particle_collisions.rs"]
#[allow(dead_code)]
mod collision;
pub fn id(n: u32) -> String {
    format!("d5000000-0000-4000-8000-{n:012}")
}
pub fn scene(texture: &str, audio: &str, density: u32) -> Scene {
    let mut scene = collision::scene();
    scene.label = "Combined effects preview fixture".into();
    scene
        .entities
        .get_mut(collision::FLOOR)
        .unwrap()
        .components
        .insert(
            "engine.shape@1".into(),
            json!({"kind":"box","color":[0.15,0.2,0.3]}),
        );
    let mut add = |n, components: Value| {
        scene.entities.insert(
            id(n),
            EntityDef {
                label: format!("Effect {n}"),
                parent: None,
                components: serde_json::from_value(components).unwrap(),
            },
        );
    };
    add(
        1,
        json!({"engine.transform3d@1":Transform{translation:[-2.,1.,0.],..Default::default()},"engine.trail_emitter@1":{"capacity":64,"lifetime_ticks":45,"min_distance":0,"width":[{"time":0,"value":0.3},{"time":1,"value":0.02}]}}),
    );
    add(
        2,
        json!({"engine.sequence@1":{"duration_ticks":60,"looped":true,"tracks":[{"target":{"entity_id":id(1),"property":"transform.translation"},"keys":[{"tick":0,"value":{"type":"vec3","value":[-2,1,0]}},{"tick":30,"value":{"type":"vec3","value":[2,1,0]}},{"tick":60,"value":{"type":"vec3","value":[-2,1,0]}}]}],"cues":[{"tick":0,"action":{"kind":"trail","entity_id":id(1),"control":"play"}},{"tick":1,"action":{"kind":"audio","entity_id":id(3),"cue":"ping"}},{"tick":10,"action":{"kind":"particles","entity_id":collision::CHILD,"count":4}}]}}),
    );
    add(
        3,
        json!({"engine.audio_mixer@1":{"buses":{"master":{}},"cues":{"ping":{"bus":"master","variants":[{"asset":audio,"duration_ticks":30}]}}}}),
    );
    add(
        4,
        json!({"engine.transform3d@1":Transform{translation:[0.,0.002,0.],rotation:[-std::f32::consts::FRAC_1_SQRT_2,0.,0.,std::f32::consts::FRAC_1_SQRT_2],..Default::default()},"engine.decal@1":{"receiver":collision::FLOOR,"texture":texture,"size":[2,2,0.2],"color":[1,1,1,1],"normal_cos":0.1,"offset":0.002}}),
    );
    add(
        5,
        json!({"engine.transform3d@1":Transform{translation:[0.,0.5,0.],..Default::default()},"engine.particle_emitter@1":{"capacity":density,"autoplay":true,"burst":density,"lifetime_ticks":[600,600],"velocity_min":[0,0,0],"velocity_max":[0,0,0],"acceleration":[0,0,0],"position_min":[-1,0,-1],"position_max":[1,1,1],"soft_distance":0.3,"size":[{"time":0,"value":0.6},{"time":1,"value":0.6}],"color":[{"time":0,"value":[0.1,0.6,1,0.1]},{"time":1,"value":[0.1,0.6,1,0.1]}]}}),
    );
    scene
}
pub fn run(scene: Scene) -> Result<Value, String> {
    let mut simulation = engine_runtime::effects_preview(scene.clone(), 0, 17)?;
    let mut frames = Vec::new();
    for ticks in [0, 9, 21, 15] {
        simulation
            .engine_mut()
            .advance(ticks, InputState::default())?;
        // Match state_json's direct typed serialization. Converting f32 fields
        // through Value first would widen them before JSON transport.
        let snapshot: Value = serde_json::from_str(
            &serde_json::to_string(&simulation.engine().snapshot()?).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        frames.push(json!({"ticks":ticks,"checkpoint":simulation.engine().checkpoint()?,"snapshot":snapshot}));
    }
    let saved = simulation.engine().checkpoint()?;
    let mut restored = engine_runtime::effects_preview(scene, 0, 17)?;
    restored.restore(saved)?;
    for _ in 0..8 {
        simulation.engine_mut().step(InputState::default())?;
        restored.engine_mut().step(InputState::default())?;
        if serde_json::to_value(simulation.engine().checkpoint()?).unwrap()
            != serde_json::to_value(restored.engine().checkpoint()?).unwrap()
        {
            return Err("Combined effect save continuation differs".into());
        }
    }
    let collisions = simulation
        .engine()
        .world()
        .get::<engine_features::ParticleState>(collision::EMITTER)
        .unwrap();
    if collisions.sub_emitted == 0 {
        return Err("Combined fixture never exercised collision sub-emitters".into());
    }
    Ok(
        json!({"passed":true,"frames":frames,"continued":simulation.engine().checkpoint()?,"collision_children":collisions.sub_emitted}),
    )
}
