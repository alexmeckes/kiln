#![allow(dead_code)]
use engine_core::{EngineBuilder, Transform};
use engine_model::{EntityDef, Scene};
use engine_physics2d::*;
use serde_json::json;
use std::collections::BTreeMap;
pub const FLOOR: &str = "a2d00000-0000-4000-8000-000000000001";
pub const BALL: &str = "a2d00000-0000-4000-8000-000000000002";
pub const BOX: &str = "a2d00000-0000-4000-8000-000000000003";
pub const CAPSULE: &str = "a2d00000-0000-4000-8000-000000000004";
pub const SENSOR: &str = "a2d00000-0000-4000-8000-000000000005";
pub const PLATFORM: &str = "a2d00000-0000-4000-8000-000000000006";
pub fn entity(
    position: [f32; 3],
    scale: [f32; 3],
    kind: BodyKind2d,
    shape: ColliderShape2d,
) -> EntityDef {
    EntityDef {
        label: format!("{kind:?} {shape:?}"),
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
pub fn scene() -> Scene {
    let mut cube = entity(
        [2., 4., 2.],
        [0.9, 1.3, 1.],
        BodyKind2d::Dynamic,
        ColliderShape2d::Box,
    );
    cube.components.get_mut("engine.transform3d@1").unwrap()["rotation"] =
        json!(glam::Quat::from_rotation_z(0.56782).to_array());
    cube.components.get_mut(RIGID_BODY2D).unwrap()["angular_velocity"] = json!(2.314159f32);
    cube.components.get_mut(RIGID_BODY2D).unwrap()["velocity"] = json!([-0.71f32, 0.13f32]);
    let mut sensor = entity(
        [0., 2., 7.],
        [16., 0.5, 1.],
        BodyKind2d::Fixed,
        ColliderShape2d::Box,
    );
    sensor.components.get_mut(COLLIDER2D).unwrap()["sensor"] = json!(true);
    let mut platform = entity(
        [-7., 1., 3.],
        [2., 0.5, 1.],
        BodyKind2d::Kinematic,
        ColliderShape2d::Box,
    );
    platform.components.get_mut(RIGID_BODY2D).unwrap()["velocity"] = json!([0.15f32, 0.]);
    Scene {
        schema_version: 1,
        id: "a2d00000-0000-4000-8000-000000000000".into(),
        label: "Dedicated2D physics conformance".into(),
        entities: BTreeMap::from([
            (
                FLOOR.into(),
                entity(
                    [0., -0.5, 0.],
                    [30., 1., 1.],
                    BodyKind2d::Fixed,
                    ColliderShape2d::Box,
                ),
            ),
            (
                BALL.into(),
                entity(
                    [-2., 5., 1.],
                    [1., 1., 1.],
                    BodyKind2d::Dynamic,
                    ColliderShape2d::Circle,
                ),
            ),
            (BOX.into(), cube),
            (
                CAPSULE.into(),
                entity(
                    [5., 4., 4.],
                    [0.8, 1.8, 1.],
                    BodyKind2d::Dynamic,
                    ColliderShape2d::Capsule,
                ),
            ),
            (SENSOR.into(), sensor),
            (PLATFORM.into(), platform),
        ]),
    }
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(Physics2dPlugin)?;
    Ok(builder)
}
