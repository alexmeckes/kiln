#![allow(dead_code)]
use super::fixture;
use engine_core::{EngineBuilder, InputState, SystemDescriptor};
use engine_model::Scene;
use engine_physics2d::*;
use serde_json::json;
use std::collections::BTreeMap;
pub const PLAYER: &str = "b2d00000-0000-4000-8000-000000000001";
pub const TILES: &str = "b2d00000-0000-4000-8000-000000000002";
pub const SLOPE: &str = "b2d00000-0000-4000-8000-000000000003";
pub const WALL: &str = "b2d00000-0000-4000-8000-000000000004";
pub fn scene() -> Scene {
    let mut player = fixture::entity(
        [-4., 2., 2.],
        [0.8, 1.8, 1.],
        BodyKind2d::Kinematic,
        ColliderShape2d::Capsule,
    );
    player.components.get_mut(RIGID_BODY2D).unwrap()["lock_rotation"] = json!(true);
    player.components.insert(
        CHARACTER_CONTROLLER2D.into(),
        json!(CharacterController2d::default()),
    );
    player
        .components
        .insert(CHARACTER_MOTOR2D.into(), json!(CharacterMotor2d::default()));
    let mut tiles = fixture::entity(
        [-20., 0., 0.],
        [1., 1., 1.],
        BodyKind2d::Fixed,
        ColliderShape2d::Box,
    );
    tiles.components.insert(
        TILE_COLLIDER2D.into(),
        json!(TileCollider2d {
            shapes: None,
            size: [40, 1],
            cell_size: [1., 1.],
            cells: vec![true; 40]
        }),
    );
    Scene {
        schema_version: 1,
        id: "b2d00000-0000-4000-8000-000000000000".into(),
        label: "2D movement and authored tile collision".into(),
        entities: BTreeMap::from([(PLAYER.into(), player), (TILES.into(), tiles)]),
    }
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = fixture::builder()?;
    builder.register_action("move", "World X movement", -1., 1.)?;
    builder.register_action("jump", "One-tick jump request", 0., 1.)?;
    builder.add_system(
        SystemDescriptor::new("movement.controls")
            .before("physics2d.step")
            .writes(CHARACTER_MOTOR2D),
        |world, context| {
            let mut motor = world
                .get::<CharacterMotor2d>(PLAYER)
                .ok_or("Missing movement fixture player")?
                .clone();
            motor.desired_velocity = context.input.action("move") * 6.;
            motor.jump = context.input.action("jump") > 0.;
            world.insert(PLAYER, motor)
        },
    )?;
    Ok(builder)
}
pub fn input(movement: f32, jump: bool) -> InputState {
    InputState {
        actions: BTreeMap::from([
            ("move".into(), movement),
            ("jump".into(), if jump { 1. } else { 0. }),
        ]),
        messages: Vec::new(),
    }
}
