#![allow(dead_code)]
use engine_core::{
    EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext, Transform,
};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;
pub const RIG_ID: &str = "79000000-0000-4000-8000-000000000001";
pub const UPPER: &str = "79000000-0000-4000-8000-000000000002";
pub const MIDDLE: &str = "79000000-0000-4000-8000-000000000003";
pub const TIP: &str = "79000000-0000-4000-8000-000000000004";
pub const TARGET: &str = "79000000-0000-4000-8000-000000000005";
pub const POLE: &str = "79000000-0000-4000-8000-000000000006";
pub const IK: &str = "79000000-0000-4000-8000-000000000007";
fn entity(position: [f32; 3]) -> EntityDef {
    EntityDef {
        label: "IK fixture".into(),
        parent: None,
        components: BTreeMap::from([(
            "engine.transform3d@1".into(),
            json!(Transform {
                translation: position,
                ..Default::default()
            }),
        )]),
    }
}
pub fn scene(graph: bool) -> Scene {
    let mut owner = entity([2., 1., 0.]);
    owner.components.insert(RIG.into(),json!({"autoplay":if graph {None}else{Some("idle")},"clips":{
        "idle":{"duration_ticks":60,"looped":true,"tracks":[{"joint":"upper","property":"rotation","keys":[{"tick":0,"value":[0,0,0,1]},{"tick":60,"value":[0,0,0,1]}]}]},
        "sway":{"duration_ticks":60,"looped":true,"tracks":[{"joint":"upper","property":"rotation","keys":[{"tick":0,"value":[0,0,0,1]},{"tick":30,"value":glam::Quat::from_rotation_z(0.5).to_array()},{"tick":60,"value":[0,0,0,1]}]}]}
    }}));
    if graph {
        owner.components.insert(
            ANIMATION_PARAMETERS.into(),
            json!(AnimationParameters::default()),
        );
        owner.components.insert(
            ANIMATION_BLEND_GRAPH.into(),
            json!({"root":"sway","autoplay":true,"nodes":{"sway":{"kind":"clip","clip":"sway"}}}),
        );
    }
    let mut entities = BTreeMap::from([
        (RIG_ID.into(), owner),
        (TARGET.into(), entity([3., 2., 0.])),
        (POLE.into(), entity([2., 2., 0.])),
    ]);
    for (id, parent, name, position) in [
        (UPPER, RIG_ID, "upper", [0., 0., 0.]),
        (MIDDLE, UPPER, "middle", [1., 0., 0.]),
        (TIP, MIDDLE, "tip", [1., 0., 0.]),
    ] {
        let mut joint = entity(position);
        joint.parent = Some(parent.into());
        joint.components.insert(
            JOINT.into(),
            json!(Joint {
                rig: RIG_ID.into(),
                name: name.into(),
                rest: Transform {
                    translation: position,
                    ..Default::default()
                }
            }),
        );
        entities.insert(id.into(), joint);
    }
    let mut modifier = entity([0.; 3]);
    modifier.components.insert(
        TWO_BONE_IK.into(),
        json!(TwoBoneIk {
            rig: RIG_ID.into(),
            root_joint: UPPER.into(),
            middle_joint: MIDDLE.into(),
            tip_joint: TIP.into(),
            target: TARGET.into(),
            pole: POLE.into(),
            weight: 1.,
            enabled: true
        }),
    );
    entities.insert(IK.into(), modifier);
    Scene {
        schema_version: 1,
        id: "79000000-0000-4000-8000-000000000000".into(),
        label: "Two-bone IK fixture".into(),
        entities,
    }
}
fn controls(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if context.input.action("target") != 0. {
        world.get_mut::<Transform>(TARGET).unwrap().translation =
            [2. + context.input.action("target"), 2., 0.3];
    }
    if context.input.action("weight") != 0. {
        world.get_mut::<TwoBoneIk>(IK).unwrap().weight = context.input.action("weight");
    }
    if context.input.action("move_owner") != 0. {
        world.get_mut::<Transform>(RIG_ID).unwrap().translation[0] +=
            context.input.action("move_owner");
    }
    let graph = world.get::<AnimationBlendGraph>(RIG_ID).is_some();
    if context.input.action("pause") > 0. {
        if graph {
            pause_blend_graph(world, RIG_ID)?;
        } else {
            pause_rig(world, RIG_ID)?;
        }
    }
    if context.input.action("resume") > 0. {
        if graph {
            resume_blend_graph(world, RIG_ID)?;
        } else {
            resume_rig(world, RIG_ID)?;
        }
    }
    if context.input.action("sample") > 0. {
        sample_two_bone_ik(world, RIG_ID)?;
    }
    if context.input.action("fade") > 0. {
        play_rig(world, RIG_ID, "sway", 12)?;
    }
    if context.input.action("restart") > 0. {
        restart_rig(world, RIG_ID, "idle", 8)?;
    }
    Ok(())
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin)?;
    for name in [
        "target",
        "weight",
        "move_owner",
        "pause",
        "resume",
        "sample",
        "fade",
        "restart",
    ] {
        b.register_action(name, "IK fixture control", -1., 1.)?;
    }
    b.add_system(
        SystemDescriptor::new("ik.controls")
            .before("features.rig")
            .before("features.animation_blend"),
        controls,
    )?;
    Ok(b)
}
pub fn input(values: &[(&str, f32)]) -> InputState {
    InputState {
        actions: values.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
        messages: Vec::new(),
    }
}
