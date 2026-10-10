//! Independent animation-to-capsule fixture shared by behavior and target-parity checks.
//! Capsule dimensions never scale stride: the nonphysical child compensates them.
use engine_core::{
    EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext, Transform,
};
use engine_features::{
    ANIMATION_BLEND_GRAPH, ANIMATION_PARAMETERS, AnimationParameter, AnimationParameters,
    FeaturesPlugin, JOINT, Joint, RIG, ROOT_MOTION, pause_blend_graph, resume_blend_graph,
};
use engine_model::{EntityDef, Scene};
use engine_physics::{
    CHARACTER_CONTROLLER, CHARACTER_MOTION, CHARACTER_MOTOR, CHARACTER_ROOT_MOTION, COLLIDER,
    CharacterController, CharacterMotion, CharacterMotor, Collider, PhysicsPlugin,
    PhysicsRootMotionPlugin, RIGID_BODY, RigidBody,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const BODY: &str = "89000000-0000-4000-8000-000000000001";
pub const RIG_OWNER: &str = "89000000-0000-4000-8000-000000000002";
pub const HIP: &str = "89000000-0000-4000-8000-000000000003";
pub const FLOOR: &str = "89000000-0000-4000-8000-000000000004";
pub const WALL: &str = "89000000-0000-4000-8000-000000000005";

pub fn input(x: f32, forward: f32, turn: f32) -> InputState {
    InputState {
        actions: BTreeMap::from([
            ("fixture.x".into(), x),
            ("fixture.forward".into(), forward),
            ("fixture.turn".into(), turn),
        ]),
        messages: Vec::new(),
    }
}

pub fn rig_transform() -> Transform {
    Transform {
        translation: [0., -0.5, 0.],
        scale: [1. / 0.8, 1. / 1.8, 1. / 0.8],
        ..Default::default()
    }
}

fn controls(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let parameters = world.get_mut::<AnimationParameters>(RIG_OWNER).unwrap();
    for (parameter, action) in [
        ("x", "fixture.x"),
        ("forward", "fixture.forward"),
        ("turn", "fixture.turn"),
    ] {
        parameters.values.insert(
            parameter.into(),
            AnimationParameter::Number(context.input.action(action) as f64),
        );
    }
    if context.input.action("fixture.pause") > 0. {
        pause_blend_graph(world, RIG_OWNER)?;
    }
    if context.input.action("fixture.resume") > 0. {
        resume_blend_graph(world, RIG_OWNER)?;
    }
    world.get_mut::<CharacterMotor>(BODY).unwrap().jump = context.input.action("fixture.jump") > 0.;
    Ok(())
}

pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    builder.add_plugin(PhysicsPlugin)?;
    builder.add_plugin(PhysicsRootMotionPlugin)?;
    for action in [
        "fixture.x",
        "fixture.forward",
        "fixture.turn",
        "fixture.pause",
        "fixture.resume",
        "fixture.jump",
    ] {
        builder.register_action(action, "Independent root-motion character fixture", -1., 1.)?;
    }
    builder.add_system(
        SystemDescriptor::new("fixture.controls")
            .before("features.animation_blend")
            .before("physics.root_motion")
            .writes(ANIMATION_PARAMETERS)
            .writes(CHARACTER_MOTOR),
        controls,
    )?;
    Ok(builder)
}

fn physical(position: [f32; 3], scale: [f32; 3], kind: &str, shape: &str) -> EntityDef {
    EntityDef {
        label: "Independent physical fixture".into(),
        parent: None,
        components: BTreeMap::from([
            (
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation: position,
                    scale,
                    ..Default::default()
                }),
            ),
            (
                RIGID_BODY.into(),
                json!(RigidBody {
                    kind: kind.into(),
                    ..Default::default()
                }),
            ),
            (
                COLLIDER.into(),
                json!(Collider {
                    shape: shape.into(),
                    sensor: false
                }),
            ),
        ]),
    }
}

fn travel_clip(delta: [f32; 3]) -> Value {
    json!({
        "duration_ticks": 60, "looped": true,
        "tracks": [{"joint": "hip", "property": "translation", "keys": [
            {"tick": 0, "value": [0, 0.8, 0]},
            {"tick": 60, "value": [delta[0], 0.8, delta[2]]}
        ]}]
    })
}

pub fn scene() -> Scene {
    let mut body = physical([0., 1.3, 0.], [0.8, 1.8, 0.8], "kinematic", "capsule");
    body.components.extend([
        (
            CHARACTER_CONTROLLER.into(),
            json!(CharacterController {
                max_speed: 6.,
                ..Default::default()
            }),
        ),
        (CHARACTER_MOTOR.into(), json!(CharacterMotor::default())),
        (CHARACTER_MOTION.into(), json!(CharacterMotion::default())),
        (CHARACTER_ROOT_MOTION.into(), json!({"rig": RIG_OWNER})),
    ]);
    let mut clips = BTreeMap::from([
        ("idle", travel_clip([0.; 3])),
        ("right", travel_clip([3., 0., 0.])),
        ("forward", travel_clip([0., 0., -3.])),
        ("left", travel_clip([-3., 0., 0.])),
        ("back", travel_clip([0., 0., 3.])),
    ]);
    for (name, sign) in [("turn_left", 1.), ("turn_right", -1.)] {
        clips.insert(name, json!({
            "duration_ticks": 120, "looped": true,
            "tracks": [{"joint": "hip", "property": "rotation", "keys": [
                {"tick": 0, "value": [0, 0, 0, 1]},
                {"tick": 120, "value": [0, sign * std::f32::consts::FRAC_1_SQRT_2, 0, std::f32::consts::FRAC_1_SQRT_2]}
            ]}]
        }));
    }
    let mut nodes: BTreeMap<&str, Value> = clips
        .keys()
        .map(|name| (*name, json!({"kind":"clip", "clip":name})))
        .collect();
    nodes.insert(
        "direction",
        json!({
            "kind": "blend_2d", "parameters": ["x", "forward"],
            "samples": [
                {"position":[0,0],"node":"idle"}, {"position":[1,0],"node":"right"},
                {"position":[0,1],"node":"forward"}, {"position":[-1,0],"node":"left"},
                {"position":[0,-1],"node":"back"}
            ],
            "triangles": [[0,1,2],[0,2,3],[0,3,4],[0,4,1]]
        }),
    );
    nodes.insert(
        "turn",
        json!({
            "kind":"blend_1d", "parameter":"turn", "samples":[
                {"position":-1,"node":"turn_right"}, {"position":0,"node":"idle"},
                {"position":1,"node":"turn_left"}
            ]
        }),
    );
    nodes.insert(
        "output",
        json!({
            "kind":"layer", "base":"direction", "overlay":"turn", "mask":["hip"],
            "mode":"additive", "weight":{"kind":"constant","value":1}
        }),
    );
    let rest = Transform {
        translation: [0., 0.8, 0.],
        ..Default::default()
    };
    Scene {
        schema_version: 1,
        id: "89000000-0000-4000-8000-000000000000".into(),
        label: "Animation intent through a swept capsule".into(),
        entities: BTreeMap::from([
            (BODY.into(), body),
            (
                RIG_OWNER.into(),
                EntityDef {
                    label: "Compensated nonphysical visual rig".into(),
                    parent: Some(BODY.into()),
                    components: BTreeMap::from([
                        ("engine.transform3d@1".into(), json!(rig_transform())),
                        (RIG.into(), json!({"clips":clips})),
                        (
                            ANIMATION_PARAMETERS.into(),
                            json!({"values":{"x":0,"forward":0,"turn":0}}),
                        ),
                        (
                            ANIMATION_BLEND_GRAPH.into(),
                            json!({"root":"output","nodes":nodes}),
                        ),
                        (
                            ROOT_MOTION.into(),
                            json!({"source_joint":HIP,"axes":[true,false,true],"yaw":true}),
                        ),
                    ]),
                },
            ),
            (
                HIP.into(),
                EntityDef {
                    label: "Extracted visual root".into(),
                    parent: Some(RIG_OWNER.into()),
                    components: BTreeMap::from([
                        ("engine.transform3d@1".into(), json!(rest)),
                        (
                            JOINT.into(),
                            json!(Joint {
                                rig: RIG_OWNER.into(),
                                name: "hip".into(),
                                rest
                            }),
                        ),
                    ]),
                },
            ),
            (
                FLOOR.into(),
                physical([0., -0.5, 0.], [80., 1., 80.], "fixed", "box"),
            ),
            (
                WALL.into(),
                physical([0., 2., -2.], [8., 4., 0.1], "fixed", "box"),
            ),
        ]),
    }
}
