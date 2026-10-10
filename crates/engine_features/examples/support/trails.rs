use engine_core::{
    EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext, Transform,
};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use std::collections::BTreeMap;

pub const EMITTER: &str = "99000000-0000-4000-8000-000000000001";
pub const TARGET: &str = "99000000-0000-4000-8000-000000000002";
pub const ANCHOR: &str = "99000000-0000-4000-8000-000000000003";
pub fn input(actions: &[&str]) -> InputState {
    InputState {
        actions: actions
            .iter()
            .map(|action| (String::from(*action), 1.))
            .collect(),
        messages: Vec::new(),
    }
}
fn controls(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    for (action, control) in [
        (
            "play",
            play_trail as fn(&mut EngineWorld, &str) -> Result<(), String>,
        ),
        ("pause", pause_trail),
        ("stop", stop_trail),
        ("restart", restart_trail),
        ("break", break_trail),
    ] {
        if context.input.action(action) > 0. {
            control(world, EMITTER)?;
        }
    }
    if context.input.action("move") > 0. || context.input.action("teleport") > 0. {
        let mut transform = world.get::<Transform>(TARGET).unwrap().clone();
        transform.translation[0] += if context.input.action("teleport") > 0. {
            20.
        } else {
            0.25
        };
        transform.translation[1] = (world.tick() % 8) as f32 * 0.125;
        world.insert(TARGET, transform)?;
    }
    if context.input.action("owner") > 0. {
        let mut transform = world.get::<Transform>(ANCHOR).unwrap().clone();
        transform.translation[0] += 2.;
        world.insert(ANCHOR, transform)?;
    }
    Ok(())
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    for action in [
        "play", "pause", "stop", "restart", "break", "move", "teleport", "owner",
    ] {
        builder.register_action(action, "Trail fixture control", 0., 1.)?;
    }
    builder.add_system(
        SystemDescriptor::new("trail_fixture.controls@1").before("features.trails"),
        controls,
    )?;
    Ok(builder)
}
pub fn scene(mut source: TrailEmitter) -> Scene {
    source.sample_target = Some(TARGET.into());
    let transform = || {
        BTreeMap::from([(
            "engine.transform3d@1".into(),
            serde_json::to_value(Transform::default()).unwrap(),
        )])
    };
    let mut emitter = transform();
    emitter.insert(TRAIL_EMITTER.into(), serde_json::to_value(source).unwrap());
    Scene {
        schema_version: 1,
        id: "99000000-0000-4000-8000-000000000000".into(),
        label: "Trail fixture".into(),
        entities: BTreeMap::from([
            (
                ANCHOR.into(),
                EntityDef {
                    label: "Owner anchor".into(),
                    parent: None,
                    components: transform(),
                },
            ),
            (
                EMITTER.into(),
                EntityDef {
                    label: "Trail".into(),
                    parent: Some(ANCHOR.into()),
                    components: emitter,
                },
            ),
            (
                TARGET.into(),
                EntityDef {
                    label: "Moving tip".into(),
                    parent: Some(EMITTER.into()),
                    components: transform(),
                },
            ),
        ]),
    }
}
