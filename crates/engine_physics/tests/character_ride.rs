//! Deck-relative riders: heading, foot position and jump momentum.
use super::tilting_platforms::{
    DECK, RADIUS, build, deck_parts, drive_to, entity, packed, rider, sail, sail_and_walk,
    sail_pose, scene, spread, tilting, turn,
};
use engine_core::{Engine, EngineWorld, InputState, TickContext, Transform};
use engine_model::Scene;
use engine_physics::*;
use glam::{Quat, Vec3};
use serde_json::json;

fn riding(riders: &[[f32; 2]]) -> Scene {
    let mut scene = scene(riders);
    for index in 0..riders.len() {
        let actor = scene.entities.get_mut(&rider(index)).unwrap();
        actor
            .components
            .insert(CHARACTER_RIDE.into(), json!(CharacterRide::default()));
    }
    scene
}

fn set_ride(scene: &mut Scene, field: &str, value: serde_json::Value) {
    let actor = scene.entities.get_mut(&rider(0)).unwrap();
    actor.components.get_mut(CHARACTER_RIDE).unwrap()[field] = value;
}

fn get(engine: &Engine, index: usize) -> (&Transform, &CharacterMotor, &CharacterRide) {
    let (id, world) = (rider(index), engine.world());
    (
        world.get(&id).unwrap(),
        world.get(&id).unwrap(),
        world.get(&id).unwrap(),
    )
}

/// The lower cap center in the deck frame, measured from world transforms alone.
fn foot(engine: &Engine, index: usize) -> Vec3 {
    let deck = engine.world().get::<Transform>(DECK).unwrap();
    let actor = get(engine, index).0;
    Quat::from_array(deck.rotation).inverse()
        * (Vec3::from_array(actor.translation)
            - Vec3::Y * (0.9 - RADIUS)
            - Vec3::from_array(deck.translation))
}

/// Angle between the rider's facing and the bow, both flattened onto the horizon.
fn bow_angle(engine: &Engine, index: usize) -> f32 {
    let flat = |rotation: [f32; 4]| {
        let axis = Quat::from_array(rotation) * Vec3::X;
        glam::Vec2::new(axis.x, axis.z).normalize()
    };
    let deck = engine.world().get::<Transform>(DECK).unwrap();
    flat(deck.rotation).angle_to(flat(get(engine, index).0.rotation))
}

fn step(engine: &mut Engine, ticks: u32) {
    for _ in 0..ticks {
        engine.step(InputState::default()).unwrap();
    }
}

fn jump(engine: &Engine, indices: impl IntoIterator<Item = usize>) -> Engine {
    let ids: Vec<_> = indices.into_iter().map(rider).collect();
    engine
        .edited_candidate(|world| {
            for id in &ids {
                world.get_mut::<CharacterMotor>(id).unwrap().jump = true;
            }
            Ok(())
        })
        .unwrap()
}

#[test]
fn idle_riders_keep_their_deck_position_and_facing() {
    let riders = spread();
    let mut engine = build(riding(&riders), sail);
    step(&mut engine, 2);
    let start: Vec<_> = (0..riders.len())
        .map(|i| {
            (
                foot(&engine, i),
                get(&engine, i).2.attachment.clone().unwrap(),
            )
        })
        .collect();
    for _ in 0..1200 {
        step(&mut engine, 1);
        for (index, (at, saved)) in start.iter().enumerate() {
            let (_, motor, ride) = get(&engine, index);
            let now = ride.attachment.as_ref().unwrap();
            assert!(motor.grounded && !motor.carry_blocked);
            assert!((foot(&engine, index) - *at).length() < 0.005);
            assert!((foot(&engine, index) - Vec3::from_array(now.foot)).length() < 1e-4);
            assert_eq!(now.platform, saved.platform);
            assert!(
                (now.yaw - saved.yaw).abs() < 1e-3,
                "{} {}",
                now.yaw,
                saved.yaw
            );
            assert!(bow_angle(&engine, index).abs() < 0.02);
        }
    }
    // The deck turned three radians beneath them.
    let turned = Quat::from_array(get(&engine, 0).0.rotation);
    assert!(turned.y.abs() > 0.9, "{turned:?}");
}

/// 6 m/s in a straight line with a steady 1 m/s climb.
fn straight(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let time = (context.tick + 1) as f32 / 60.;
    drive_to(world, DECK, Vec3::new(6., 1., 2.) * time, Quat::IDENTITY)
}

/// Fly until every jumper lands, returning airborne ticks.
fn land(engine: &mut Engine, jumpers: &[usize]) -> u32 {
    step(engine, 1);
    assert!(jumpers.iter().all(|i| !get(engine, *i).1.grounded));
    for ticks in 1..120 {
        if jumpers.iter().all(|i| get(engine, *i).1.grounded) {
            return ticks;
        }
        step(engine, 1);
    }
    panic!("jumpers never landed");
}

#[test]
fn a_straight_up_jump_lands_on_the_same_deck_spot() {
    // The second rider stands 5 cm behind the bow rail.
    let riders = [[0., 0.], [11.55, 1.]];
    let mut engine = build(riding(&riders), straight);
    step(&mut engine, 30);
    let start = [foot(&engine, 0), foot(&engine, 1)];
    let mut engine = jump(&engine, [0, 1]);
    let ticks = land(&mut engine, &[0, 1]);
    // The same 7 m/s jump under 20 m/s2 as on still ground.
    assert!((40..=43).contains(&ticks), "{ticks}");
    step(&mut engine, 2);
    for (index, at) in start.iter().enumerate() {
        let drift = foot(&engine, index) - *at;
        // Landing settles anywhere within the 2 cm controller skin.
        assert!(
            glam::Vec2::new(drift.x, drift.z).length() < 0.005 && drift.y.abs() < 0.02,
            "rider {index} drifted {drift:?}"
        );
    }
}

#[test]
fn jumping_without_inherited_velocity_leaves_the_deck_behind() {
    let mut scene = riding(&[[0., 0.]]);
    set_ride(&mut scene, "inherit_velocity", json!(false));
    let mut engine = build(scene, straight);
    step(&mut engine, 30);
    let start = foot(&engine, 0);
    let mut engine = jump(&engine, [0]);
    step(&mut engine, 30);
    assert_eq!(get(&engine, 0).2.velocity, [0.; 3]);
    assert!(foot(&engine, 0).x < start.x - 2.5);
}

#[test]
fn packed_riders_jump_together_and_apart_on_a_rolling_deck() {
    let riders = packed(0.05);
    let mut engine = build(riding(&riders), sail);
    step(&mut engine, 30);
    for jumpers in [vec![0, 4, 7], (0..10).collect()] {
        let start: Vec<_> = (0..10).map(|i| foot(&engine, i)).collect();
        engine = jump(&engine, jumpers.iter().copied());
        land(&mut engine, &jumpers);
        step(&mut engine, 2);
        for (index, at) in start.iter().enumerate() {
            // A turning deck curves away from straight flight by a few centimeters.
            let limit = if jumpers.contains(&index) { 0.3 } else { 0.05 };
            let drift = (foot(&engine, index) - *at).length();
            assert!(drift < limit, "rider {index} drifted {drift}");
        }
    }
}

#[test]
fn deck_momentum_ends_at_a_wall_and_on_still_ground() {
    let mut scene = riding(&[[0., 0.]]);
    scene.entities.insert(
        "50000000-0000-4000-8000-000000000009".into(),
        entity([6.5, 4., 0.], [0.4, 4., 7.], "fixed", "box"),
    );
    // Only the rider meets the wall; the deck passes beneath it.
    let wall = scene
        .entities
        .get_mut("50000000-0000-4000-8000-000000000009")
        .unwrap();
    wall.components.insert(
        COLLISION_GROUPS.into(),
        json!({"memberships": 1, "filter": 4}),
    );
    scene
        .entities
        .get_mut(&rider(0))
        .unwrap()
        .components
        .insert(
            COLLISION_GROUPS.into(),
            json!({"memberships": 4, "filter": 7}),
        );
    let level = |world: &mut EngineWorld, context: &TickContext| {
        let time = (context.tick + 1) as f32 / 60.;
        drive_to(world, DECK, Vec3::new(6. * time, 0., 0.), Quat::IDENTITY)
    };
    let mut engine = build(scene, level);
    step(&mut engine, 45);
    let mut engine = jump(&engine, [0]);
    let mut stopped = false;
    for _ in 0..60 {
        step(&mut engine, 1);
        let (at, motor, ride) = get(&engine, 0);
        // Below 1.5 m the head passes under the wall.
        assert!(
            at.translation[1] < 1.5 || at.translation[0] < 5.9,
            "{:?}",
            at.translation
        );
        stopped |= !motor.grounded && ride.velocity[0].abs() < 0.01;
    }
    assert!(stopped);
}

fn walk_off(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let time = (context.tick + 1) as f32 / 60.;
    drive_to(world, DECK, Vec3::new(5. * time, 0., 0.), Quat::IDENTITY)?;
    let motor = world.get_mut::<CharacterMotor>(&rider(0)).unwrap();
    motor.desired_velocity = if motor.grounded { [0., 3.] } else { [0.; 2] };
    Ok(())
}

#[test]
fn walking_off_keeps_the_platform_velocity_until_landing() {
    let mut scene = riding(&[[0., 3.]]);
    // No rails, above still ground.
    scene.entities.insert(
        DECK.into(),
        tilting([0.; 3], deck_parts().into_iter().take(11).collect()),
    );
    scene.entities.insert(
        "50000000-0000-4000-8000-000000000009".into(),
        entity([0., -4., 0.], [200., 1., 200.], "fixed", "box"),
    );
    let mut engine = build(scene, walk_off);
    let mut airborne = 0;
    for _ in 0..180 {
        step(&mut engine, 1);
        let (_, motor, ride) = get(&engine, 0);
        if !motor.grounded {
            airborne += 1;
            assert!((ride.velocity[0] - 5.).abs() < 0.01, "{ride:?}");
            assert!(ride.attachment.is_some());
        }
    }
    let (_, motor, ride) = get(&engine, 0);
    assert!(airborne > 20 && motor.grounded);
    assert_eq!((ride.velocity, &ride.attachment), ([0.; 3], &None));
    assert_eq!(motor.applied_velocity[0], 0.);
}

#[test]
fn games_may_own_heading_and_read_the_carry() {
    let mut scene = riding(&[[2., 1.]]);
    set_ride(&mut scene, "turn", json!(false));
    let mut engine = build(scene, sail);
    let mut carried = 0.;
    for _ in 0..120 {
        step(&mut engine, 1);
        carried += get(&engine, 0).2.carry_yaw;
    }
    assert_eq!(get(&engine, 0).0.rotation, [0., 0., 0., 1.]);
    assert!((carried - 0.3).abs() < 0.01, "{carried}");
}

fn sail_and_hop(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let (position, rotation) = sail_pose(context.tick + 1);
    drive_to(world, DECK, position, rotation)?;
    for index in 0..10 {
        let motor = world.get_mut::<CharacterMotor>(&rider(index)).unwrap();
        motor.jump = (context.tick + index as u64 * 7).is_multiple_of(50);
        let heading = context.tick as f32 / 240. + index as f32;
        motor.desired_velocity = (turn(heading) * 3.).to_array();
    }
    Ok(())
}

#[test]
fn hopping_crowds_stay_aboard_and_restore_exactly() {
    let mut scene = riding(&packed(0.05));
    // Rails taller than a jump keep the crowd aboard.
    let mut parts = deck_parts();
    for rail in &mut parts[11..] {
        rail["translation"][1] = json!(1.5);
        rail["shape"]["size"][1] = json!(3);
    }
    scene.entities.insert(DECK.into(), tilting([0.; 3], parts));
    let mut engine = build(scene, sail_and_hop);
    step(&mut engine, 157);
    let mut restored = engine
        .restored_candidate(engine.checkpoint().unwrap())
        .unwrap();
    for tick in 0..600 {
        step(&mut engine, 1);
        if tick < 120 {
            step(&mut restored, 1);
            assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
        }
        for index in 0..10 {
            let at = foot(&engine, index);
            assert!(at.y > RADIUS - 0.05, "rider {index} sank at {tick}: {at:?}");
        }
    }
}

#[test]
fn a_removed_platform_leaves_momentum_but_no_attachment() {
    let mut engine = build(riding(&[[0., 0.]]), |world, context| {
        if world.get::<Transform>(DECK).is_some() {
            sail(world, context)?;
        }
        Ok(())
    });
    step(&mut engine, 30);
    let mut engine = jump(&engine, [0]);
    step(&mut engine, 5);
    let kept = get(&engine, 0).2.velocity;
    assert!(Vec3::from_array(kept).length() > 4.);
    let mut engine = engine
        .edited_candidate(|world| world.despawn(DECK).map(|_| ()))
        .unwrap();
    step(&mut engine, 5);
    let ride = get(&engine, 0).2;
    assert_eq!((ride.velocity, &ride.attachment), (kept, &None));
}

#[test]
fn conflicting_authority_and_bad_values_are_rejected() {
    let build = |edit: fn(&mut serde_json::Map<String, serde_json::Value>)| {
        let mut scene = riding(&[[0., 0.]]);
        let actor = scene.entities.get_mut(&rider(0)).unwrap();
        let mut components = actor.components.clone().into_iter().collect();
        edit(&mut components);
        actor.components = components.into_iter().collect();
        let mut builder = engine_core::EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        builder.build(scene, 1).is_ok()
    };
    assert!(build(|_| {}));
    assert!(!build(|c| {
        c.insert(CHARACTER_MOTION.into(), json!({}));
    }));
    assert!(build(|c| {
        c.insert(CHARACTER_MOTION.into(), json!({}));
        c[CHARACTER_RIDE]["turn"] = json!(false);
    }));
    assert!(!build(|c| {
        c.insert(CHARACTER_FRAME.into(), json!({"rotation": [0, 0, 0, 1]}));
    }));
    assert!(!build(
        |c| c[CHARACTER_RIDE]["velocity"] = json!([101, 0, 0])
    ));
    assert!(!build(|c| c[CHARACTER_RIDE]["carry_yaw"] = json!(4)));
}

#[test]
fn walking_riders_stay_inside_the_rails() {
    for riders in [spread(), packed(0.05)] {
        let mut engine = build(riding(&riders), sail_and_walk);
        for tick in 0..1200 {
            step(&mut engine, 1);
            for index in 0..riders.len() {
                let at = foot(&engine, index);
                assert!(
                    at.x.abs() < 12. && at.z.abs() < 4. && at.y > RADIUS - 0.05,
                    "rider {index} left the deck at tick {tick}: {at:?}"
                );
            }
        }
    }
}

const HULL: &str = "50000000-0000-4000-8000-000000000002";

/// Drive the deck, and a second hull when present, straight along X and Y.
fn cruise(world: &mut EngineWorld, x: f32, y: f32) -> Result<(), String> {
    for (id, at) in [(DECK, 0.), (HULL, 1.05)] {
        if world.get::<Transform>(id).is_some() {
            let hull = if id == HULL { 1.4 } else { 0. };
            drive_to(world, id, Vec3::new(x + at, y + hull, 0.), Quat::IDENTITY)?;
        }
    }
    Ok(())
}
fn seconds(context: &TickContext) -> f32 {
    (context.tick + 1) as f32 / 60.
}
fn at_six(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    cruise(world, 6. * seconds(context), 0.)
}

#[test]
fn a_hull_moving_alongside_never_ends_a_jump() {
    let mut scene = riding(&[[0., 0.]]);
    // A separate hull whose face is 5 cm ahead of the rider at the deck's speed.
    scene.entities.insert(
        HULL.into(),
        tilting(
            [1.05, 1.4, 0.],
            vec![super::tilting_platforms::part([0.; 3], [1.2, 2.6, 4.])],
        ),
    );
    for id in [DECK, HULL] {
        // The hulls ignore each other, not the rider.
        scene.entities.get_mut(id).unwrap().components.insert(
            COLLISION_GROUPS.into(),
            json!({"memberships": 2, "filter": 1}),
        );
    }
    let mut engine = build(scene, at_six);
    step(&mut engine, 30);
    let start = foot(&engine, 0);
    let mut engine = jump(&engine, [0]);
    land(&mut engine, &[0]);
    step(&mut engine, 2);
    let drift = foot(&engine, 0) - start;
    assert!(drift.x.abs() < 0.01 && drift.z.abs() < 0.01, "{drift:?}");
}

#[test]
fn a_deck_that_brakes_mid_jump_takes_the_momentum_at_its_rail() {
    type Drive = fn(&mut EngineWorld, &TickContext) -> Result<(), String>;
    let stop: Drive = |world, context| cruise(world, 6. * seconds(context).min(0.55), 0.);
    let slow: Drive = |world, context| {
        let time = seconds(context);
        cruise(world, 6. * time.min(0.55) + 2. * (time - 0.55).max(0.), 0.)
    };
    for (drive, speed) in [(stop, 0.), (slow, 2.)] {
        let mut scene = riding(&[[11.5, 0.]]);
        let mut parts = deck_parts();
        parts[13]["translation"][1] = json!(1.5);
        parts[13]["shape"]["size"][1] = json!(3);
        scene.entities.insert(DECK.into(), tilting([0.; 3], parts));
        let mut engine = build(scene, drive);
        step(&mut engine, 30);
        let mut engine = jump(&engine, [0]);
        step(&mut engine, 15);
        let (_, motor, ride) = get(&engine, 0);
        assert!(!motor.grounded);
        assert!((ride.velocity[0] - speed).abs() < 0.1, "{ride:?}");
        assert!(foot(&engine, 0).x < 11.65, "{:?}", foot(&engine, 0));
    }
}

#[test]
fn landing_on_another_rider_keeps_moving_with_the_deck() {
    // The second rider drops from above onto the first one's head.
    let mut scene = riding(&[[0., 0.], [0., 0.]]);
    scene
        .entities
        .get_mut(&rider(1))
        .unwrap()
        .components
        .insert(CHARACTER_RIDE.into(), json!({"velocity": [6, 0, 0]}));
    let place = scene.entities.get_mut(&rider(1)).unwrap();
    place.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
        json!([0.02, 3.5, 0.]);
    let mut engine = build(scene, at_six);
    let mut stood = 0;
    for _ in 0..90 {
        step(&mut engine, 1);
        let (_, motor, ride) = get(&engine, 1);
        if motor.support.as_deref() == Some(rider(0).as_str()) {
            stood += 1;
            assert!((ride.velocity[0] - 6.).abs() < 0.2, "{ride:?}");
        }
    }
    assert!(stood > 30, "{stood}");
    assert!(foot(&engine, 1).x.abs() < 0.8, "{:?}", foot(&engine, 1));
}

#[test]
fn jumps_and_landings_are_relative_to_a_rising_or_sinking_deck() {
    type Drive = fn(&mut EngineWorld, &TickContext) -> Result<(), String>;
    let rising: Drive = |world, context| cruise(world, 0., 8. * seconds(context));
    let sinking: Drive = |world, context| cruise(world, 0., -3. * seconds(context));
    let still: Drive = |_, _| Ok(());
    let mut flights = Vec::new();
    for drive in [still, rising, sinking] {
        let mut scene = riding(&[[0., 0.]]);
        let actor = scene.entities.get_mut(&rider(0)).unwrap();
        actor.components.get_mut(CHARACTER_CONTROLLER).unwrap()["jump_speed"] = json!(2.5);
        let mut engine = build(scene, drive);
        step(&mut engine, 20);
        let mut engine = jump(&engine, [0]);
        flights.push(land(&mut engine, &[0]) as i32);
    }
    assert!(flights[0] > 8, "{flights:?}");
    assert!(
        flights.iter().all(|ticks| (ticks - flights[0]).abs() <= 2),
        "{flights:?}"
    );
}

#[test]
fn a_lift_that_vanishes_throws_its_rider() {
    let mut engine = build(riding(&[[0., 0.]]), |world, context| {
        cruise(world, 0., 5. * seconds(context))
    });
    step(&mut engine, 20);
    let mut engine = engine
        .edited_candidate(|world| {
            world.get_mut::<CharacterMotor>(&rider(0)).unwrap().support = None;
            world.despawn(DECK).map(|_| ())
        })
        .unwrap();
    step(&mut engine, 1);
    let velocity = get(&engine, 0).1.vertical_velocity;
    assert!((velocity - (5. - 20. / 60.)).abs() < 0.01, "{velocity}");
}

#[test]
fn a_replaced_platform_is_not_the_old_one() {
    let mut engine = build(riding(&[[0., 0.]]), at_six);
    step(&mut engine, 30);
    let mut engine = jump(&engine, [0]);
    step(&mut engine, 5);
    let before = get(&engine, 0).2.attachment.clone().unwrap();
    let mut engine = engine
        .edited_candidate(|world| {
            world.despawn(DECK)?;
            let far = tilting([0., -50., 0.], deck_parts());
            world.spawn(DECK, far)?;
            Ok(())
        })
        .unwrap();
    assert_ne!(
        engine.world().entity_lifetime(DECK).unwrap(),
        before.platform
    );
    step(&mut engine, 1);
    assert_eq!(get(&engine, 0).2.attachment, None);
}

#[test]
fn extreme_edits_stay_bounded_and_live_conflicts_are_rejected() {
    let mut scene = riding(&[[0., 0.]]);
    let mut wall = entity([3., 4., 0.], [0.4, 8., 60.], "fixed", "box");
    let turned = Quat::from_rotation_y(1.18);
    wall.components.get_mut("engine.transform3d@1").unwrap()["rotation"] = json!(turned.to_array());
    scene
        .entities
        .insert("50000000-0000-4000-8000-000000000009".into(), wall);
    let mut engine = build(scene, |_, _| Ok(()));
    step(&mut engine, 2);
    let mut engine = jump(&engine, [0]);
    step(&mut engine, 2);
    let mut engine = engine
        .edited_candidate(|world| {
            world.get_mut::<CharacterRide>(&rider(0)).unwrap().velocity = [100., 0., 100.];
            Ok(())
        })
        .unwrap();
    step(&mut engine, 5);
    let framed = engine.edited_candidate(|world| {
        let frame = CharacterFrame {
            rotation: [0., 0., 0., 1.],
        };
        world.insert(&rider(0), frame)
    });
    assert!(framed.is_err());
}
