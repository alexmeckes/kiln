//! Independent controller fixture: unequal gait clocks, interrupted pose fades,
//! explicitly selected events, extracted motion and a separate IK arm.
use engine_core::{
    EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext, Transform,
};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const OWNER: &str = "91000000-0000-4000-8000-000000000001";
pub const HIP: &str = "91000000-0000-4000-8000-000000000002";
pub const UPPER: &str = "91000000-0000-4000-8000-000000000003";
pub const MIDDLE: &str = "91000000-0000-4000-8000-000000000004";
pub const TIP: &str = "91000000-0000-4000-8000-000000000005";
pub const TARGET: &str = "91000000-0000-4000-8000-000000000006";
pub const POLE: &str = "91000000-0000-4000-8000-000000000007";
pub const MODIFIER: &str = "91000000-0000-4000-8000-000000000008";
pub const CONTROLLER: &str = "engine.animation_controller@1";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Consumption {
    pub last_tick: Option<u64>,
    pub samples: u64,
}

pub fn input(actions: &[(&str, f32)]) -> InputState {
    InputState {
        actions: actions
            .iter()
            .map(|(key, value)| ((*key).into(), *value))
            .collect(),
        messages: Vec::new(),
    }
}

fn controls(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let parameters = world.get_mut::<AnimationParameters>(OWNER).unwrap();
    for name in ["mode", "speed"] {
        parameters.values.insert(
            name.into(),
            AnimationParameter::Number(context.input.action(name) as f64),
        );
    }
    if context.input.action("target") != 0. {
        world.get_mut::<Transform>(TARGET).unwrap().translation[2] = context.input.action("target");
    }
    if context.input.action("pause") > 0. {
        pause_animation_controller(world, OWNER)?;
    }
    if context.input.action("resume") > 0. {
        resume_animation_controller(world, OWNER)?;
    }
    if context.input.action("sample") > 0. {
        sample_animation_controller(world, OWNER)?;
    }
    if context.input.action("sample_ik") > 0. {
        sample_two_bone_ik(world, OWNER)?;
    }
    if context.input.action("seek") > 0. {
        seek_animation_controller(world, OWNER, 11)?;
    }
    if context.input.action("reset") > 0. {
        reset_animation_controller(world, OWNER)?;
    }
    Ok(())
}

pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    for name in [
        "mode",
        "speed",
        "target",
        "pause",
        "resume",
        "sample",
        "sample_ik",
        "seek",
        "reset",
    ] {
        builder.register_action(name, "Independent animation-controller fixture", -1., 1.)?;
    }
    builder.register_resource(
        "controller_probe.consumption@1",
        Consumption {
            last_tick: None,
            samples: 0,
        },
        |value| {
            if value
                .last_tick
                .is_none_or(|tick| tick <= engine_core::MAX_TICK)
                && value.samples <= engine_core::MAX_TICK
            {
                Ok(())
            } else {
                Err("Controller fixture consumption exceeds tick bounds".into())
            }
        },
    )?;
    builder.add_system(
        SystemDescriptor::new("controller_probe.controls").before("features.animation_blend"),
        controls,
    )?;
    builder.add_system(
        SystemDescriptor::new("controller_probe.consume")
            .after("features.animation_blend")
            .before("features.rig")
            .reads(ROOT_MOTION_STATE)
            .writes("engine.transform3d@1")
            .writes("controller_probe.consumption@1"),
        |world, context| {
            let last = world.resource::<Consumption>().unwrap().last_tick;
            let candidate = root_motion_parent_transform(world, OWNER, last)?;
            world.insert(OWNER, candidate)?;
            let consumed = world.resource_mut::<Consumption>().unwrap();
            consumed.last_tick = Some(context.tick);
            consumed.samples += 1;
            Ok(())
        },
    )?;
    Ok(builder)
}

fn entity(label: &str, parent: Option<&str>, pose: Transform) -> EntityDef {
    EntityDef {
        label: label.into(),
        parent: parent.map(str::to_owned),
        components: BTreeMap::from([("engine.transform3d@1".into(), json!(pose))]),
    }
}

fn joint(label: &str, parent: &str, translation: [f32; 3]) -> EntityDef {
    let rest = Transform {
        translation,
        ..Default::default()
    };
    let mut entity = entity(label, Some(parent), rest.clone());
    entity.components.insert(
        JOINT.into(),
        json!(Joint {
            rig: OWNER.into(),
            name: label.into(),
            rest,
        }),
    );
    entity
}

fn locomotion_clip(duration: u32, distance: f32) -> Value {
    json!({
        "duration_ticks": duration,
        "looped": true,
        "tracks": [{
            "joint": "hip", "property": "translation",
            "keys": [
                {"tick":0,"value":[0,0,0]},
                {"tick":duration,"value":[0,0,-distance]}
            ]
        }],
        "markers": [
            {"tick":0,"name":"cycle_start"},
            {"tick":duration/2,"name":"footstep"},
            {"tick":duration,"name":"cycle_end"}
        ]
    })
}

/// The explicitly selected event leaf is `long`, even at speed=0. This probes
/// the documented event policy independently of visual contribution heuristics.
pub fn scene() -> Scene {
    let mut owner = entity("Controller probe", None, Transform::default());
    owner.components.insert(RIG.into(), json!({
        "autoplay": null,
        "clips": {
            "short": locomotion_clip(4, 0.4),
            "long": locomotion_clip(12, 1.2),
            "action": {
                "duration_ticks":3,"looped":false,
                "tracks":[
                    {"joint":"hip","property":"translation","keys":[
                        {"tick":0,"value":[100,0,0]},{"tick":3,"value":[100,0,0]}
                    ]},
                    {"joint":"upper","property":"rotation","keys":[
                        {"tick":0,"value":[0,0,0,1]},
                        {"tick":3,"value":glam::Quat::from_rotation_z(0.8).to_array()}
                    ]}
                ],
                "markers":[{"tick":0,"name":"not_on_entry"},{"tick":1,"name":"hit"},{"tick":3,"name":"done"}]
            }
        }
    }));
    owner.components.insert(
        ANIMATION_PARAMETERS.into(),
        json!({"values":{"mode":0,"speed":0}}),
    );
    owner.components.insert(CONTROLLER.into(), json!({
        "initial":"move","autoplay":true,
        "graphs":{
            "gait":{"root":"mix","autoplay":true,"nodes":{
                "short":{"kind":"clip","clip":"short"},
                "long":{"kind":"clip","clip":"long"},
                "mix":{"kind":"blend_1d","parameter":"speed","samples":[
                    {"position":0,"node":"short"},{"position":1,"node":"long"}
                ]}
            }},
            "action":{"root":"action","autoplay":true,"nodes":{
                "action":{"kind":"clip","clip":"action"}
            }}
        },
        "states":{
            "move":{"graph":"gait","sync_groups":[{"leader":"short","followers":["long"]}],"events":{"kind":"leaf","leaf":"long"}},
            "action":{"graph":"action","sync_groups":[],"events":{"kind":"leaf","leaf":"action"}},
            "recover":{"graph":"gait","sync_groups":[{"leader":"short","followers":["long"]}],"events":{"kind":"none"}}
        },
        "transitions":[
            {"from":"*","to":"action","priority":20,"conditions":[{"parameter":"mode","op":"eq","value":1}],"blend_ticks":6,"interruptible":true,"sync":{"kind":"restart"}},
            {"from":"*","to":"recover","priority":10,"conditions":[{"parameter":"mode","op":"eq","value":-1}],"blend_ticks":4,"interruptible":true,"sync":{"kind":"restart"}},
            {"from":"recover","to":"move","priority":0,"conditions":[{"parameter":"mode","op":"eq","value":0}],"blend_ticks":3,"interruptible":true,"sync":{"kind":"phase","source_leaf":"short","target_leaf":"short"}}
        ]
    }));
    owner.components.insert(
        ROOT_MOTION.into(),
        json!({"source_joint":HIP,"axes":[true,false,true],"yaw":true}),
    );
    let mut modifier = entity("Arm IK", None, Transform::default());
    modifier.components.insert(
        TWO_BONE_IK.into(),
        json!(TwoBoneIk {
            rig: OWNER.into(),
            root_joint: UPPER.into(),
            middle_joint: MIDDLE.into(),
            tip_joint: TIP.into(),
            target: TARGET.into(),
            pole: POLE.into(),
            weight: 0.65,
            enabled: true,
        }),
    );
    Scene {
        schema_version: 1,
        id: "91000000-0000-4000-8000-000000000000".into(),
        label: "Independent synchronized animation-controller conformance".into(),
        entities: BTreeMap::from([
            (OWNER.into(), owner),
            (HIP.into(), joint("hip", OWNER, [0., 0., 0.])),
            (UPPER.into(), joint("upper", HIP, [0., 1., 0.])),
            (MIDDLE.into(), joint("middle", UPPER, [1., 0., 0.])),
            (TIP.into(), joint("tip", MIDDLE, [1., 0., 0.])),
            (
                TARGET.into(),
                entity(
                    "External target",
                    None,
                    Transform {
                        translation: [1., 2., 0.2],
                        ..Default::default()
                    },
                ),
            ),
            (
                POLE.into(),
                entity(
                    "External pole",
                    None,
                    Transform {
                        translation: [0., 3., 2.],
                        ..Default::default()
                    },
                ),
            ),
            (MODIFIER.into(), modifier),
        ]),
    }
}

/// A nonzero initial heading and three crossed follower ticks exercise motion
/// composition in the interval's initial body frame, including the loop seam.
pub fn curved_scene() -> Scene {
    let mut scene = scene();
    scene.label = "Synchronized controller with curved body-frame intent".into();
    let long = &mut scene
        .entities
        .get_mut(OWNER)
        .unwrap()
        .components
        .get_mut(RIG)
        .unwrap()["clips"]["long"];
    long["tracks"] = json!([
        {"joint":"hip","property":"translation","keys":[
            {"tick":0,"value":[0,0,0]},{"tick":12,"value":[1.2,0,-1.2]}
        ]},
        {"joint":"hip","property":"rotation","keys":[
            {"tick":0,"value":glam::Quat::from_rotation_y(0.4).to_array()},
            {"tick":12,"value":glam::Quat::from_rotation_y(1.6).to_array()}
        ]}
    ]);
    scene
}

/// Same independent fixture with continuing outgoing graph clocks. Longer
/// blends retain an interrupted source through pause, explicit sample and seek.
#[allow(dead_code)] // Shared fixture is also included by frozen-controller-only tests.
pub fn live_scene() -> Scene {
    let mut scene = scene();
    let clips = &mut scene
        .entities
        .get_mut(OWNER)
        .unwrap()
        .components
        .get_mut(RIG)
        .unwrap()["clips"];
    for (name, duration) in [("short", 4), ("long", 12)] {
        clips[name]["tracks"].as_array_mut().unwrap().push(json!({
            "joint":"upper", "property":"rotation", "keys":[
                {"tick":0,"value":[0,0,0,1]},
                {"tick":duration/2,"value":glam::Quat::from_rotation_z(-0.6).to_array()},
                {"tick":duration,"value":[0,0,0,1]}
            ]
        }));
    }

    let transitions = scene
        .entities
        .get_mut(OWNER)
        .unwrap()
        .components
        .get_mut(CONTROLLER)
        .unwrap()["transitions"]
        .as_array_mut()
        .unwrap();
    for transition in transitions {
        transition["fade_mode"] = json!("live");
        transition["blend_ticks"] = json!(12);
        transition["interruptible"] = json!(true);
    }
    scene
}

/// Each element is one complete fixed update, including intentional interruptions.
pub fn tape() -> Vec<InputState> {
    let mut result = Vec::new();
    for (ticks, actions) in [
        (5, vec![("speed", 0.)]),
        (1, vec![("mode", 1.)]),
        (2, vec![("mode", -1.), ("speed", 0.5)]),
        (1, vec![("mode", -1.), ("pause", 1.), ("target", 0.7)]),
        (2, vec![("mode", -1.), ("speed", 1.)]),
        (1, vec![("mode", -1.), ("speed", 1.), ("sample", 1.)]),
        (
            1,
            vec![
                ("mode", -1.),
                ("speed", 1.),
                ("sample_ik", 1.),
                ("target", 0.2),
            ],
        ),
        (1, vec![("mode", -1.), ("seek", 1.)]),
        (5, vec![("mode", -1.), ("resume", 1.), ("speed", 0.5)]),
        (4, vec![("mode", 0.), ("speed", 1.)]),
        (8, vec![("mode", 1.)]),
    ] {
        result.extend((0..ticks).map(|_| input(&actions)));
    }
    result
}
