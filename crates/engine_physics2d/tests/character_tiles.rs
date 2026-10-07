#[allow(dead_code)]
#[path = "../examples/support/fixture.rs"]
mod fixture;
#[path = "../examples/support/movement.rs"]
mod movement;
use engine_core::{InputState, Transform};
use engine_physics2d::*;
use movement::*;
use serde_json::json;

fn position(run: &engine_core::Engine) -> [f32; 3] {
    run.world().world_transform(PLAYER).unwrap().translation
}
fn make(scene: engine_model::Scene) -> engine_core::Engine {
    builder().unwrap().build(scene, 17).unwrap()
}
#[test]
fn capsule_walks_on_tile_floor_jumps_lands_and_stops_at_wall() {
    let mut source = scene();
    source.entities.insert(
        WALL.into(),
        fixture::entity(
            [3., 2., 0.],
            [0.15, 4., 1.],
            BodyKind2d::Fixed,
            ColliderShape2d::Box,
        ),
    );
    let mut run = make(source);
    run.advance(60, InputState::default()).unwrap();
    assert!(
        run.world()
            .get::<CharacterMotor2d>(PLAYER)
            .unwrap()
            .grounded
    );
    let start = position(&run);
    run.advance(30, input(1., false)).unwrap();
    assert!(position(&run)[0] > start[0] + 2.9);
    run.step(input(0., true)).unwrap();
    assert!(!run.world().get::<CharacterMotor2d>(PLAYER).unwrap().jump);
    run.advance(12, input(0., false)).unwrap();
    assert!(position(&run)[1] > start[1] + 0.7);
    run.advance(120, input(1., false)).unwrap();
    assert!(
        position(&run)[0] < 2.55 && position(&run)[0] > 2.4,
        "{:?}",
        position(&run)
    );
    assert!(
        run.world()
            .get::<CharacterMotor2d>(PLAYER)
            .unwrap()
            .grounded
    );
    assert_eq!(position(&run)[2], 2.);
}
#[test]
fn mirrored_steep_slopes_block_equally() {
    for direction in [-1., 1.] {
        let mut source = scene();
        source
            .entities
            .get_mut(PLAYER)
            .unwrap()
            .components
            .get_mut("engine.transform3d@1")
            .unwrap()["translation"] = json!([-direction * 3., 1., 2.]);
        let mut slope = fixture::entity(
            [0., 1.5, 0.],
            [5., 0.4, 1.],
            BodyKind2d::Fixed,
            ColliderShape2d::Box,
        );
        slope.components.get_mut("engine.transform3d@1").unwrap()["rotation"] =
            json!(glam::Quat::from_rotation_z(direction * 1.05).to_array());
        source.entities.insert(SLOPE.into(), slope);
        let mut run = make(source);
        run.advance(60, InputState::default()).unwrap();
        run.advance(100, input(direction, false)).unwrap();
        let p = position(&run);
        assert!(p[1] < 1.4, "steep {direction}: {p:?}");
        assert!(p[0] * direction < -0.6, "crossed steep {direction}: {p:?}");
    }
}
#[test]
fn low_steps_and_walkable_slopes_work_in_both_directions() {
    for direction in [-1., 1.] {
        let mut source = scene();
        source
            .entities
            .get_mut(PLAYER)
            .unwrap()
            .components
            .get_mut("engine.transform3d@1")
            .unwrap()["translation"] = json!([-direction * 3., 1., 2.]);
        let mut slope = fixture::entity(
            [0., 0.7, 0.],
            [5., 0.25, 1.],
            BodyKind2d::Fixed,
            ColliderShape2d::Box,
        );
        slope.components.get_mut("engine.transform3d@1").unwrap()["rotation"] =
            json!(glam::Quat::from_rotation_z(direction * 0.23).to_array());
        source.entities.insert(SLOPE.into(), slope);
        let mut run = make(source);
        run.advance(30, InputState::default()).unwrap();
        run.advance(45, input(direction, false)).unwrap();
        let p = position(&run);
        assert!(
            p[0] * direction > 0.8 && p[1] > 1.4,
            "slope {direction}: {p:?}"
        );
    }
}
#[test]
fn character_checkpoint_continuation_and_tile_queries_are_exact() {
    let source = scene();
    let mut a = make(source.clone());
    a.advance(43, input(0.4, false)).unwrap();
    a.step(input(0.7, true)).unwrap();
    let cp =
        serde_json::from_str(&serde_json::to_string(&a.checkpoint().unwrap()).unwrap()).unwrap();
    let mut b = builder().unwrap().restore_checkpoint(source, cp).unwrap();
    for tick in 0..120 {
        let actions = input(if tick < 50 { 0.8 } else { -0.3 }, tick == 99);
        a.step(actions.clone()).unwrap();
        b.step(actions).unwrap();
        assert_eq!(a.checkpoint().unwrap(), b.checkpoint().unwrap());
    }
    let hit = ray_cast(
        a.world(),
        &RayQuery2d {
            origin: [-15., 3.],
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(hit.entity_id, TILES);
    assert_eq!(hit.distance, 3.);
}
#[test]
fn malformed_tile_and_character_authority_are_rejected() {
    for mutate in [
        |s: &mut engine_model::Scene| {
            s.entities
                .get_mut(TILES)
                .unwrap()
                .components
                .get_mut(TILE_COLLIDER2D)
                .unwrap()["cells"] = json!([true]);
        },
        |s: &mut engine_model::Scene| {
            s.entities
                .get_mut(PLAYER)
                .unwrap()
                .components
                .get_mut(RIGID_BODY2D)
                .unwrap()["kind"] = json!("dynamic");
        },
        |s: &mut engine_model::Scene| {
            s.entities
                .get_mut(PLAYER)
                .unwrap()
                .components
                .get_mut(COLLIDER2D)
                .unwrap()["sensor"] = json!(true);
        },
        |s: &mut engine_model::Scene| {
            s.entities
                .get_mut(PLAYER)
                .unwrap()
                .components
                .get_mut("engine.transform3d@1")
                .unwrap()["rotation"] = json!(glam::Quat::from_rotation_z(0.1).to_array());
        },
    ] {
        let mut s = scene();
        mutate(&mut s);
        assert!(builder().unwrap().build(s, 17).is_err());
    }
}
#[test]
fn masks_and_sensors_do_not_block_characters() {
    let mut s = scene();
    let mut obstacle = fixture::entity(
        [-1., 2., 0.],
        [0.1, 4., 1.],
        BodyKind2d::Fixed,
        ColliderShape2d::Box,
    );
    obstacle.components.get_mut(COLLIDER2D).unwrap()["sensor"] = json!(true);
    s.entities.insert(SLOPE.into(), obstacle.clone());
    obstacle.components.get_mut(COLLIDER2D).unwrap()["sensor"] = json!(false);
    obstacle.components.get_mut(COLLIDER2D).unwrap()["filter"] = json!(0);
    obstacle.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
        json!([1., 2., 0.]);
    s.entities.insert(WALL.into(), obstacle);
    let mut run = make(s);
    run.advance(90, input(1., false)).unwrap();
    assert!(position(&run)[0] > 4.5);
    assert!(
        run.snapshot()
            .unwrap()
            .events
            .iter()
            .any(|e| e.kind == "physics2d.sensor.entered")
    );
}

#[test]
fn ceiling_cancels_upward_motion_and_cannot_refresh_jump() {
    let mut s = scene();
    s.entities.insert(
        WALL.into(),
        fixture::entity(
            [-4., 2.6, 0.],
            [6., 0.2, 1.],
            BodyKind2d::Fixed,
            ColliderShape2d::Box,
        ),
    );
    let mut run = make(s);
    run.advance(60, InputState::default()).unwrap();
    run.step(input(0., true)).unwrap();
    let mut maximum = 0f32;
    for _ in 0..45 {
        run.step(InputState::default()).unwrap();
        maximum = maximum.max(position(&run)[1]);
    }
    assert!(maximum < 1.61, "ceiling penetration: {maximum}");
    assert!(
        run.world()
            .get::<CharacterMotor2d>(PLAYER)
            .unwrap()
            .grounded
    );
    assert_eq!(
        run.snapshot()
            .unwrap()
            .events
            .iter()
            .filter(|e| e.kind == "physics2d.character.jumped")
            .count(),
        1
    );
}

#[test]
fn small_steps_are_climbed_but_large_steps_are_not() {
    for (height, passes, direction) in [
        (0.2, true, 1.),
        (0.2, true, -1.),
        (0.7, false, 1.),
        (0.7, false, -1.),
    ] {
        let mut s = scene();
        s.entities
            .get_mut(PLAYER)
            .unwrap()
            .components
            .get_mut("engine.transform3d@1")
            .unwrap()["translation"] = json!([-direction * 4., 1., 2.]);
        s.entities.insert(
            WALL.into(),
            fixture::entity(
                [0., height * 0.5, 0.],
                [3., height, 1.],
                BodyKind2d::Fixed,
                ColliderShape2d::Box,
            ),
        );
        let mut run = make(s);
        run.advance(60, InputState::default()).unwrap();
        run.advance(65, input(direction, false)).unwrap();
        assert_eq!(
            position(&run)[0] * direction > 0.,
            passes,
            "step{height} direction{direction}: {:?}",
            position(&run)
        );
    }
}

#[test]
fn tile_edits_rebuild_and_sensor_rays_share_grid_identity() {
    let mut s = scene();
    s.entities
        .get_mut(TILES)
        .unwrap()
        .components
        .get_mut(COLLIDER2D)
        .unwrap()["sensor"] = json!(true);
    let mut b = builder().unwrap();
    b.add_system(
        engine_core::SystemDescriptor::new("test.tiles").before("physics2d.step"),
        |world, context| {
            if context.tick == 1 {
                let mut tile = world.get::<TileCollider2d>(TILES).unwrap().clone();
                tile.cells[5] = false;
                world.insert(TILES, tile)?;
            }
            Ok(())
        },
    )
    .unwrap();
    let mut run = b.build(s, 17).unwrap();
    let query = RayQuery2d {
        origin: [-14.5, 3.],
        include_sensors: true,
        ..Default::default()
    };
    assert_eq!(
        ray_cast(run.world(), &query).unwrap().unwrap().entity_id,
        TILES
    );
    assert!(
        ray_cast(
            run.world(),
            &RayQuery2d {
                include_sensors: false,
                ..query.clone()
            }
        )
        .unwrap()
        .is_none()
    );
    run.advance(2, InputState::default()).unwrap();
    assert!(ray_cast(run.world(), &query).unwrap().is_none());
    let before = run.checkpoint().unwrap();
    run.restore(before.clone()).unwrap();
    assert_eq!(run.checkpoint().unwrap(), before);
}

#[test]
fn multiple_characters_sweep_in_stable_order_without_crossing() {
    const OTHER: &str = "b2d00000-0000-4000-8000-000000000005";
    let mut s = scene();
    let mut other = s.entities[PLAYER].clone();
    other.components.get_mut("engine.transform3d@1").unwrap()["translation"] = json!([0., 1., 0.]);
    s.entities.insert(OTHER.into(), other);
    let mut b = builder().unwrap();
    b.add_system(
        engine_core::SystemDescriptor::new("test.other").before("physics2d.step"),
        |world, _| {
            let mut motor = world.get::<CharacterMotor2d>(OTHER).unwrap().clone();
            motor.desired_velocity = -6.;
            world.insert(OTHER, motor)
        },
    )
    .unwrap();
    let mut run = b.build(s, 17).unwrap();
    for _ in 0..90 {
        run.step(input(1., false)).unwrap();
        let a = position(&run);
        let b = run.world().get::<Transform>(OTHER).unwrap().translation;
        assert!(b[0] - a[0] > 0.79, "characters crossed: {a:?} {b:?}");
    }
}

#[test]
fn steep_slopes_slide_down_on_both_faces_without_input() {
    for direction in [-1., 1.] {
        let mut source = scene();
        source
            .entities
            .get_mut(PLAYER)
            .unwrap()
            .components
            .get_mut("engine.transform3d@1")
            .unwrap()["translation"] = json!([0., 6., 2.]);
        let mut slope = fixture::entity(
            [0., 3.5, 0.],
            [8., 0.4, 1.],
            BodyKind2d::Fixed,
            ColliderShape2d::Box,
        );
        slope.components.get_mut("engine.transform3d@1").unwrap()["rotation"] =
            json!(glam::Quat::from_rotation_z(direction * 1.05).to_array());
        source.entities.insert(SLOPE.into(), slope);
        let mut run = make(source);
        run.advance(180, InputState::default()).unwrap();
        assert!(
            position(&run)[1] < 1.1,
            "steep slope failed to slide direction{direction}: {:?}",
            position(&run)
        );
    }
}

#[test]
fn parent_scale_is_world_space_and_late_tile_mutation_is_rejected() {
    const PARENT: &str = "b2d00000-0000-4000-8000-000000000009";
    let mut source = scene();
    source.entities.insert(
        PARENT.into(),
        engine_model::EntityDef {
            label: "nonphysical anchor".into(),
            parent: None,
            components: std::collections::BTreeMap::from([(
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation: [2., 0., 0.],
                    scale: [2., 2., 1.],
                    ..Default::default()
                }),
            )]),
        },
    );
    source.entities.get_mut(PLAYER).unwrap().parent = Some(PARENT.into());
    let mut run = make(source);
    run.advance(60, InputState::default()).unwrap();
    let start = position(&run);
    run.advance(30, input(1., false)).unwrap();
    assert!((position(&run)[0] - start[0] - 3.).abs() < 0.01);
    assert_eq!(
        run.world().get::<Transform>(PLAYER).unwrap().scale,
        [0.8, 1.8, 1.]
    );
    let mut b = builder().unwrap();
    b.add_system(
        engine_core::SystemDescriptor::new("late.tile").after("physics2d.step"),
        |world, _| {
            let mut tile = world.get::<TileCollider2d>(TILES).unwrap().clone();
            tile.cells[0] = false;
            world.insert(TILES, tile)
        },
    )
    .unwrap();
    let mut run = b.build(scene(), 17).unwrap();
    assert!(run.step(InputState::default()).is_err());
}

#[test]
fn invalid_in_tick_motor_edits_fault_before_entering_rapier() {
    for missing_motor in [false, true] {
        let mut source = scene();
        if missing_motor {
            source
                .entities
                .get_mut(PLAYER)
                .unwrap()
                .components
                .remove(CHARACTER_CONTROLLER2D);
            source
                .entities
                .get_mut(PLAYER)
                .unwrap()
                .components
                .remove(CHARACTER_MOTOR2D);
        }
        let mut b = fixture::builder().unwrap();
        b.add_system(
            engine_core::SystemDescriptor::new("invalid.motor").before("physics2d.step"),
            |world, _| {
                if world.get::<CharacterMotor2d>(PLAYER).is_none() {
                    world.insert(PLAYER, CharacterController2d::default())?;
                } else {
                    world
                        .get_mut::<CharacterMotor2d>(PLAYER)
                        .unwrap()
                        .desired_velocity = f32::NAN;
                }
                Ok(())
            },
        )
        .unwrap();
        let mut run = b.build(source, 17).unwrap();
        // A panic would fail this test; returned errors retain core quarantine behavior.
        let error = run.step(InputState::default()).unwrap_err();
        assert!(
            error.contains("motor") || error.contains("Motor"),
            "{error}"
        );
        assert!(run.step(InputState::default()).is_err());
    }
}

#[test]
fn invalid_in_tick_settings_fault_before_moving_any_body() {
    for invalid_gravity in [0u8, 1] {
        let mut b = builder().unwrap();
        // Resource is changed through an unchecked mutable borrow in a game system.
        b.register_resource("test.bad_gravity@1", invalid_gravity, |_| Ok(()))
            .unwrap();
        b.add_system(
            engine_core::SystemDescriptor::new("invalid.gravity").before("physics2d.step"),
            |world, _| {
                let value = if *world.resource::<u8>().unwrap() == 0 {
                    f32::NAN
                } else {
                    101.
                };
                world.resource_mut::<Physics2dSettings>().unwrap().gravity[1] = value;
                Ok(())
            },
        )
        .unwrap();
        let mut run = b.build(scene(), 17).unwrap();
        let before = position(&run);
        assert!(run.step(input(1., false)).unwrap_err().contains("gravity"));
        assert_eq!(position(&run), before);
    }
}
