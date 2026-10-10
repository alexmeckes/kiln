use engine_core::{
    EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext, Transform,
};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;

pub const ROOT: &str = "71000000-0000-4000-8000-000000000001";
pub const HIP: &str = "71000000-0000-4000-8000-000000000002";
pub const HAND: &str = "71000000-0000-4000-8000-000000000003";
pub const CAMERA: &str = "71000000-0000-4000-8000-000000000004";
fn controls(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if !world.contains(ROOT) {
        return Ok(());
    }
    if context.input.action("run") > 0. {
        play_rig(world, ROOT, "run", 4)?;
    }
    if context.input.action("idle") > 0. {
        play_rig(world, ROOT, "idle", 4)?;
    }
    if context.input.action("strike") > 0. {
        restart_rig(world, ROOT, "strike", 8)?;
    }
    if context.input.action("pause") > 0. {
        pause_rig(world, ROOT)?;
    }
    if context.input.action("resume") > 0. {
        resume_rig(world, ROOT)?;
    }
    if context.input.action("seek") > 0. {
        seek_rig(world, ROOT, 2)?;
    }
    world.get_mut::<Transform>(ROOT).unwrap().translation[0] += context.input.action("move") * 0.3;
    if context.input.action("remove_target") > 0. {
        world.despawn(ROOT)?;
    }
    Ok(())
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    for action in [
        "run",
        "idle",
        "strike",
        "pause",
        "resume",
        "seek",
        "move",
        "orbit",
        "pitch",
        "remove_target",
    ] {
        builder.register_action(action, "Rig/camera lifecycle conformance control", -1., 1.)?;
    }
    builder.add_plugin(FeaturesPlugin)?;
    builder.add_system(
        SystemDescriptor::new("rig_demo.controls").before("features.rig"),
        controls,
    )?;
    Ok(builder)
}
fn transform(translation: [f32; 3]) -> Transform {
    Transform {
        translation,
        ..Default::default()
    }
}
pub fn scene(builder: &EngineBuilder) -> Result<Scene, String> {
    let scene = Scene {
        schema_version: 1,
        id: "71000000-0000-4000-8000-000000000000".into(),
        label: "Reusable hierarchy rig and follow camera".into(),
        entities: BTreeMap::from([
            (
                ROOT.into(),
                EntityDef {
                    label: "Rig root".into(),
                    parent: None,
                    components: BTreeMap::from([
                        ("engine.transform3d@1".into(), json!(Transform::default())),
                        (
                            RIG.into(),
                            json!({
                                "autoplay":"idle",
                                "clips": {
                                    "idle": {
                                        "duration_ticks":4,"looped":true,
                                        "tracks":[{"joint":"hip","property":"translation","keys":[{"tick":0,"value":[0,1,0]}]}]
                                    },
                                    "run": {
                                        "duration_ticks":4,"looped":true,
                                        "tracks":[
                                            {"joint":"hip","property":"translation","keys":[{"tick":0,"value":[0,1,0]},{"tick":4,"value":[0,5,0]}]},
                                            {"joint":"hand","property":"rotation","keys":[{"tick":0,"value":[0,0,0,1]},{"tick":4,"value":[0,1,0,0]}]},
                                            {"joint":"hand","property":"scale","keys":[{"tick":0,"value":[1,1,1]},{"tick":4,"value":[2,2,2]}]}
                                        ],
                                        "markers":[{"tick":2,"name":"footstep"}]
                                    },
                                    "strike": {
                                        "duration_ticks":3,"looped":false,
                                        "tracks":[{"joint":"hip","property":"translation","keys":[{"tick":0,"value":[0,1,0]},{"tick":3,"value":[0,7,0]}]}],
                                        "markers":[{"tick":3,"name":"impact"}]
                                    }
                                }
                            }),
                        ),
                    ]),
                },
            ),
            (
                HIP.into(),
                EntityDef {
                    label: "Hip joint".into(),
                    parent: Some(ROOT.into()),
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(transform([0., 1., 0.])),
                        ),
                        (
                            JOINT.into(),
                            json!(Joint {
                                rig: ROOT.into(),
                                name: "hip".into(),
                                rest: transform([0., 1., 0.])
                            }),
                        ),
                        (
                            "engine.shape@1".into(),
                            json!({"kind":"box","color":[0.1,0.8,0.9]}),
                        ),
                    ]),
                },
            ),
            (
                HAND.into(),
                EntityDef {
                    label: "Hand joint".into(),
                    parent: Some(HIP.into()),
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(transform([1., 0., 0.])),
                        ),
                        (
                            JOINT.into(),
                            json!(Joint {
                                rig: ROOT.into(),
                                name: "hand".into(),
                                rest: transform([1., 0., 0.])
                            }),
                        ),
                        (
                            "engine.shape@1".into(),
                            json!({"kind":"box","color":[1,0.4,0.1]}),
                        ),
                    ]),
                },
            ),
            (
                CAMERA.into(),
                EntityDef {
                    label: "Follow camera".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        FOLLOW_CAMERA.into(),
                        json!(FollowCamera {
                            target: ROOT.into(),
                            offset: [0., 1., 0.],
                            follow_factor: 0.25,
                            yaw_action: Some("orbit".into()),
                            pitch_action: Some("pitch".into()),
                            ..Default::default()
                        }),
                    )]),
                },
            ),
        ]),
    };
    let diagnostics = scene.validate_with_registry(builder.model_registry());
    if diagnostics.is_empty() {
        Ok(scene)
    } else {
        Err(serde_json::to_string(&diagnostics).unwrap())
    }
}
pub fn input(actions: &[(&str, f32)]) -> InputState {
    InputState {
        actions: actions
            .iter()
            .map(|(name, value)| ((*name).into(), *value))
            .collect(),
        messages: Vec::new(),
    }
}
