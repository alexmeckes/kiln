//! Engine-only carrier fixture; no game project or asset build.
use engine_core::{EngineBuilder, InputState, Transform};
use engine_model::{EntityDef, Scene};
use engine_physics2d::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub const PLAYER: &str = "e7000000-0000-4000-8000-000000000001";
pub const PLATFORM: &str = "e7000000-0000-4000-8000-000000000002";
pub const CEILING: &str = "e7000000-0000-4000-8000-000000000003";
fn body(
    position: [f32; 3],
    scale: [f32; 3],
    kind: BodyKind2d,
    shape: ColliderShape2d,
) -> EntityDef {
    EntityDef {
        label: "Fixture body".into(),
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
                RIGID_BODY2D.into(),
                json!(RigidBody2d {
                    kind,
                    lock_rotation: true,
                    ..Default::default()
                }),
            ),
            (
                COLLIDER2D.into(),
                json!(Collider2d {
                    shape,
                    ..Default::default()
                }),
            ),
        ]),
    }
}
pub fn scene(case: &str) -> Scene {
    let mut player = body(
        [if case == "rotate" { 2. } else { 0. }, 1.03, 0.],
        [0.8, 1.8, 1.],
        BodyKind2d::Kinematic,
        ColliderShape2d::Capsule,
    );
    player.components.insert(
        CHARACTER_CONTROLLER2D.into(),
        json!(CharacterController2d::default()),
    );
    player
        .components
        .insert(CHARACTER_MOTOR2D.into(), json!(CharacterMotor2d::default()));
    let mut platform = body(
        [0., 0., 0.],
        [6., 0.2, 1.],
        BodyKind2d::Kinematic,
        ColliderShape2d::Box,
    );
    platform.components.insert(
        CHARACTER_PLATFORM2D.into(),
        json!({"rotating":case=="rotate"}),
    );
    if case == "rotate" {
        platform.components.get_mut(RIGID_BODY2D).unwrap()["lock_rotation"] = json!(false);
        platform.components.get_mut(RIGID_BODY2D).unwrap()["angular_velocity"] = json!(0.5);
    } else {
        platform.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
            json!([0., -1., 0.]);
        platform.components.get_mut("engine.transform3d@1").unwrap()["scale"] =
            json!([6., 0.1, 1.]);
        platform.components.get_mut(RIGID_BODY2D).unwrap()["velocity"] = json!([0., 100.]);
    }
    if case == "horizontal" {
        platform.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
            json!([-1.2, 1., 0.]);
        platform.components.get_mut("engine.transform3d@1").unwrap()["scale"] =
            json!([0.1, 3., 1.]);
        platform.components.get_mut(RIGID_BODY2D).unwrap()["velocity"] = json!([100., 0.]);
    }
    let mut entities = BTreeMap::from([(PLAYER.into(), player), (PLATFORM.into(), platform)]);
    if case == "ceiling" {
        entities.insert(
            CEILING.into(),
            body(
                [0., 2.1, 0.],
                [8., 0.2, 1.],
                BodyKind2d::Fixed,
                ColliderShape2d::Box,
            ),
        );
    }
    Scene {
        schema_version: 1,
        id: "e7000000-0000-4000-8000-000000000000".into(),
        label: case.into(),
        entities,
    }
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.add_plugin(Physics2dPlugin)?;
    Ok(b)
}
pub fn run() -> Result<Value, String> {
    let mut cases = Vec::new();
    for case in ["rotate", "vertical", "horizontal", "ceiling"] {
        let source = scene(case);
        let mut e = builder()?.build(source.clone(), 19)?;
        e.step(InputState::default())?;
        let motor = e.world().get::<CharacterMotor2d>(PLAYER).unwrap();
        let pos = e.world().get::<Transform>(PLAYER).unwrap().translation;
        let good = match case {
            "rotate" => motor.requested_carry[1] > 0.01 && motor.grounded,
            "vertical" => {
                motor.pushed_by.as_deref() == Some(PLATFORM) && pos[1] > 1.6 && motor.grounded
            }
            "horizontal" => motor.pushed_by.as_deref() == Some(PLATFORM) && pos[0] > 0.85,
            "ceiling" => {
                motor.pushed_by.as_deref() == Some(PLATFORM)
                    && motor.carry_blocked
                    && motor.blocked_platform.as_deref() == Some(PLATFORM)
                    && pos[1] < 1.11
            }
            _ => false,
        };
        if !good {
            return Err(format!("{case}: {motor:?}, {pos:?}"));
        }
        let checkpoint = e.checkpoint()?;
        let mut restored = builder()?.build(source, 19)?;
        restored.restore(checkpoint.clone())?;
        let mut states = Vec::new();
        for _ in 0..24 {
            e.step(InputState::default())?;
            restored.step(InputState::default())?;
            if e.checkpoint()? != restored.checkpoint()? {
                return Err("Carrier continuation mismatch".into());
            }
            states.push(e.snapshot()?);
        }
        cases.push(json!({"case":case,"checkpoint":checkpoint,"states":states}));
    }
    Ok(json!(cases))
}
