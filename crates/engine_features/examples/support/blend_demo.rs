use engine_core::{
    EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext, Transform,
};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;

pub const ROOT: &str = "72000000-0000-4000-8000-000000000001";
pub const HIP: &str = "72000000-0000-4000-8000-000000000002";
pub const HAND: &str = "72000000-0000-4000-8000-000000000003";
pub fn input(values: &[(&str, f32)]) -> InputState {
    InputState {
        actions: values.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
    }
}
fn controls(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let params = world.get_mut::<AnimationParameters>(ROOT).unwrap();
    params.values.insert(
        "speed".into(),
        AnimationParameter::Number(context.input.action("speed") as f64),
    );
    params.values.insert(
        "upper".into(),
        AnimationParameter::Number(context.input.action("upper") as f64),
    );
    if context.input.action("pause") > 0. {
        pause_blend_graph(world, ROOT)?;
    }
    if context.input.action("resume") > 0. {
        resume_blend_graph(world, ROOT)?;
    }
    if context.input.action("seek") > 0. {
        seek_blend_graph(world, ROOT, 7)?;
    }
    if context.input.action("restart") > 0. {
        restart_blend_clip(world, ROOT, "action")?;
    }
    if context.input.action("sample") > 0. {
        sample_blend_graph(world, ROOT)?;
    }
    Ok(())
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    for name in [
        "speed", "upper", "pause", "resume", "seek", "restart", "sample",
    ] {
        builder.register_action(name, "Animation graph conformance input", -1., 1.)?;
    }
    builder.add_plugin(FeaturesPlugin)?;
    builder.add_system(
        SystemDescriptor::new("blend_demo.controls").before("features.animation_blend"),
        controls,
    )?;
    Ok(builder)
}
pub fn scene() -> Scene {
    let joint = |name: &str, parent: &str, rest: Transform| EntityDef {
        label: name.into(),
        parent: Some(parent.into()),
        components: BTreeMap::from([
            ("engine.transform3d@1".into(), json!(rest)),
            (
                JOINT.into(),
                json!(Joint {
                    rig: ROOT.into(),
                    name: name.into(),
                    rest
                }),
            ),
            (
                "engine.shape@1".into(),
                json!({"kind":"box","color":[0.1,0.8,0.9]}),
            ),
        ]),
    };
    Scene {
        schema_version: 1,
        id: "72000000-0000-4000-8000-000000000000".into(),
        label: "Masked locomotion blend graph".into(),
        entities: BTreeMap::from([
            (
                ROOT.into(),
                EntityDef {
                    label: "Rig".into(),
                    parent: None,
                    components: BTreeMap::from([
                        ("engine.transform3d@1".into(), json!(Transform::default())),
                        (
                            RIG.into(),
                            json!({
                                "clips": {
                                    "idle": {
                                        "duration_ticks": 4,
                                        "looped": true,
                                        "tracks": [
                                            {
                                                "joint": "hip",
                                                "property": "translation",
                                                "keys": [
                                                    {
                                                        "tick": 0,
                                                        "value": [
                                                            0,
                                                            1,
                                                            0
                                                        ]
                                                    }
                                                ]
                                            }
                                        ]
                                    },
                                    "run": {
                                        "duration_ticks": 4,
                                        "looped": true,
                                        "tracks": [
                                            {
                                                "joint": "hip",
                                                "property": "translation",
                                                "keys": [
                                                    {
                                                        "tick": 0,
                                                        "value": [
                                                            0,
                                                            1,
                                                            0
                                                        ]
                                                    },
                                                    {
                                                        "tick": 4,
                                                        "value": [
                                                            0,
                                                            5,
                                                            0
                                                        ]
                                                    }
                                                ]
                                            },
                                            {
                                                "joint": "hand",
                                                "property": "rotation",
                                                "keys": [
                                                    {
                                                        "tick": 0,
                                                        "value": [
                                                            0,
                                                            0,
                                                            0,
                                                            1
                                                        ]
                                                    },
                                                    {
                                                        "tick": 4,
                                                        "value": [
                                                            0,
                                                            1,
                                                            0,
                                                            0
                                                        ]
                                                    }
                                                ]
                                            },
                                            {
                                                "joint": "hand",
                                                "property": "scale",
                                                "keys": [
                                                    {
                                                        "tick": 0,
                                                        "value": [
                                                            1,
                                                            1,
                                                            1
                                                        ]
                                                    },
                                                    {
                                                        "tick": 4,
                                                        "value": [
                                                            2,
                                                            2,
                                                            2
                                                        ]
                                                    }
                                                ]
                                            }
                                        ],
                                        "markers": [
                                            {
                                                "tick": 2,
                                                "name": "footstep"
                                            }
                                        ]
                                    },
                                    "strike": {
                                        "duration_ticks": 3,
                                        "tracks": [
                                            {
                                                "joint": "hip",
                                                "property": "translation",
                                                "keys": [
                                                    {
                                                        "tick": 0,
                                                        "value": [
                                                            100,
                                                            100,
                                                            100
                                                        ]
                                                    }
                                                ]
                                            },
                                            {
                                                "joint": "hand",
                                                "property": "translation",
                                                "keys": [
                                                    {
                                                        "tick": 0,
                                                        "value": [
                                                            1,
                                                            0,
                                                            0
                                                        ]
                                                    },
                                                    {
                                                        "tick": 3,
                                                        "value": [
                                                            7,
                                                            0,
                                                            0
                                                        ]
                                                    }
                                                ]
                                            }
                                        ],
                                        "markers": [
                                            {
                                                "tick": 3,
                                                "name": "impact"
                                            }
                                        ]
                                    }
                                }
                            }),
                        ),
                        (
                            ANIMATION_PARAMETERS.into(),
                            json!({"values":{"speed":0,"upper":0}}),
                        ),
                        (
                            ANIMATION_BLEND_GRAPH.into(),
                            json!({
                                "root": "output",
                                "nodes": {
                                    "idle": {
                                        "kind": "clip",
                                        "clip": "idle"
                                    },
                                    "run": {
                                        "kind": "clip",
                                        "clip": "run"
                                    },
                                    "move": {
                                        "kind": "blend_1d",
                                        "parameter": "speed",
                                        "samples": [
                                            {
                                                "position": 0,
                                                "node": "idle"
                                            },
                                            {
                                                "position": 1,
                                                "node": "run"
                                            }
                                        ]
                                    },
                                    "action": {
                                        "kind": "clip",
                                        "clip": "strike"
                                    },
                                    "output": {
                                        "kind": "layer",
                                        "base": "move",
                                        "overlay": "action",
                                        "mask": [
                                            "hand"
                                        ],
                                        "mode": "override",
                                        "weight": {
                                            "kind": "parameter",
                                            "parameter": "upper"
                                        }
                                    }
                                }
                            }),
                        ),
                    ]),
                },
            ),
            (
                HIP.into(),
                joint(
                    "hip",
                    ROOT,
                    Transform {
                        translation: [0., 1., 0.],
                        ..Default::default()
                    },
                ),
            ),
            (
                HAND.into(),
                joint(
                    "hand",
                    HIP,
                    Transform {
                        translation: [1., 0., 0.],
                        ..Default::default()
                    },
                ),
            ),
        ]),
    }
}
