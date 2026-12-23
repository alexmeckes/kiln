#![allow(dead_code)]
use engine_core::{
    EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext, Transform,
};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use std::collections::BTreeMap;

pub const EMITTER: &str = "98000000-0000-4000-8000-000000000001";
pub const ANCHOR: &str = "98000000-0000-4000-8000-000000000002";
pub fn input(action: &str) -> InputState {
    InputState {
        actions: BTreeMap::from([(action.into(), 1.)]),
        messages: Vec::new(),
    }
}
fn controls(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if context.input.action("burst") > 0. {
        emit_particles(world, EMITTER, 12, Some([3., 4., 5.]))?;
    }
    if context.input.action("pause") > 0. {
        pause_particles(world, EMITTER)?;
    }
    if context.input.action("play") > 0. {
        play_particles(world, EMITTER)?;
    }
    if context.input.action("stop") > 0. {
        stop_particles(world, EMITTER)?;
    }
    if context.input.action("restart") > 0. {
        restart_particles(world, EMITTER)?;
    }
    if context.input.action("move") > 0. {
        let mut transform = world.get::<Transform>(ANCHOR).unwrap().clone();
        transform.translation[0] += 2.;
        world.insert(ANCHOR, transform)?;
    }
    Ok(())
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    for action in ["burst", "pause", "play", "stop", "restart", "move"] {
        builder.register_action(action, "Particle fixture control", 0., 1.)?;
    }
    builder.add_system(
        SystemDescriptor::new("particle_fixture.controls").before("features.particles"),
        controls,
    )?;
    Ok(builder)
}
pub fn scene(source: ParticleEmitter) -> Scene {
    Scene {
        schema_version: 1,
        id: "98000000-0000-4000-8000-000000000000".into(),
        label: "Particle fixture".into(),
        entities: BTreeMap::from([
            (
                ANCHOR.into(),
                EntityDef {
                    label: "Parent frame".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        "engine.transform3d@1".into(),
                        serde_json::to_value(Transform {
                            translation: [1., 2., 3.],
                            rotation: [0., 0., 0., 1.],
                            scale: [2.; 3],
                        })
                        .unwrap(),
                    )]),
                },
            ),
            (
                EMITTER.into(),
                EntityDef {
                    label: "Pooled emitter".into(),
                    parent: Some(ANCHOR.into()),
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            serde_json::to_value(Transform::default()).unwrap(),
                        ),
                        (
                            PARTICLE_EMITTER.into(),
                            serde_json::to_value(source).unwrap(),
                        ),
                    ]),
                },
            ),
        ]),
    }
}
