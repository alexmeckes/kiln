use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_model::{EntityDef, Scene};
use engine_physics::*;
use serde_json::json;
use std::collections::BTreeMap;

pub const PLAYER: &str = "43000000-0000-4000-8000-000000000001";
pub const FLOOR: &str = "43000000-0000-4000-8000-000000000002";
pub const WALL: &str = "43000000-0000-4000-8000-000000000003";
pub const ANCHOR: &str = "43000000-0000-4000-8000-000000000004";

pub fn body(position: [f32; 3], scale: [f32; 3], kind: &str, shape: &str) -> EntityDef {
    EntityDef {
        label: "Character displacement fixture".into(),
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
                    gravity_scale: 0.,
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

pub fn scene() -> Scene {
    let mut player = body([-2., 1., 0.], [0.8, 1.8, 0.8], "kinematic", "capsule");
    player.components.insert(
        CHARACTER_CONTROLLER.into(),
        json!(CharacterController::default()),
    );
    player
        .components
        .insert(CHARACTER_MOTOR.into(), json!(CharacterMotor::default()));
    player.components.insert(CHARACTER_MOTION.into(), json!({}));
    Scene {
        schema_version: 1,
        id: "43000000-0000-4000-8000-000000000000".into(),
        label: "Swept planar character requests with yaw and exact receipts".into(),
        entities: BTreeMap::from([
            (PLAYER.into(), player),
            (
                FLOOR.into(),
                body([0., -0.5, 0.], [40., 1., 40.], "fixed", "box"),
            ),
            (
                WALL.into(),
                body([0., 1., 0.], [0.05, 2., 3.], "fixed", "box"),
            ),
        ]),
    }
}

pub fn input(x: f32, z: f32, turn: f32, jump: bool) -> InputState {
    InputState {
        actions: BTreeMap::from([
            ("motion.x".into(), x),
            ("motion.z".into(), z),
            ("motion.turn".into(), turn),
            ("motion.jump".into(), if jump { 1. } else { 0. }),
        ]),
        messages: Vec::new(),
    }
}

pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(PhysicsPlugin)?;
    for action in [
        "motion.x",
        "motion.z",
        "motion.turn",
        "motion.jump",
        "motion.skip",
    ] {
        builder.register_action(action, "Character motion conformance input", -1., 1.)?;
    }
    builder.add_system(
        SystemDescriptor::new("motion_demo.submit")
            .before("physics.step")
            .writes(CHARACTER_MOTION)
            .writes(CHARACTER_MOTOR),
        |world, context| {
            world.get_mut::<CharacterMotor>(PLAYER).unwrap().jump =
                context.input.action("motion.jump") > 0.;
            if context.input.action("motion.skip") > 0. {
                return Ok(());
            }
            submit_character_motion(
                world,
                PLAYER,
                CharacterMotionRequest {
                    tick: context.tick,
                    displacement: [
                        context.input.action("motion.x") * 0.1,
                        0.,
                        context.input.action("motion.z") * 0.1,
                    ],
                    delta_yaw: context.input.action("motion.turn") * 0.025,
                },
            )
        },
    )?;
    Ok(builder)
}
