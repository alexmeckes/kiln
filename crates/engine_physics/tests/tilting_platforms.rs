//! Riders on commanded platforms that yaw, pitch, roll and heave.
use engine_core::{
    Engine, EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext, Transform,
    kinematic_commands::*, rotation_move::RotationMove,
};
use engine_model::{EntityDef, Scene};
use engine_physics::*;
use glam::{Quat, Vec3};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const DECK: &str = "50000000-0000-4000-8000-000000000001";
const HULL: &str = "50000000-0000-4000-8000-000000000002";
const WALL: &str = "50000000-0000-4000-8000-000000000003";
pub const RADIUS: f32 = 0.4;
const STANDING: f32 = 0.92;
const TICKS: u32 = 1200;

/// Portable sine and cosine through glam's scalar libm backend.
pub fn turn(angle: f32) -> glam::Vec2 {
    glam::Vec2::from_angle(angle)
}

pub type System = fn(&mut EngineWorld, &TickContext) -> Result<(), String>;

pub fn rider(index: usize) -> String {
    format!("20000000-0000-4000-8000-{:012}", index + 1)
}

pub fn entity(position: [f32; 3], scale: [f32; 3], kind: &str, shape: &str) -> EntityDef {
    EntityDef {
        label: shape.into(),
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
            (COLLIDER.into(), json!({"shape": shape, "sensor": false})),
        ]),
    }
}

pub fn part(center: [f32; 3], size: [f32; 3]) -> Value {
    json!({"translation": center, "rotation": [0, 0, 0, 1], "shape": {"kind": "box", "size": size}})
}

/// A 24 x 8 m deck with its walking surface at local zero and a 1 m rail.
pub fn deck_parts() -> Vec<Value> {
    let mut parts: Vec<_> = (0..11)
        .map(|i| {
            part(
                [-12. + (i as f32 + 0.5) * 24. / 11., -0.2, 0.],
                [24. / 11., 0.4, 8.],
            )
        })
        .collect();
    parts.push(part([0., 0.5, 4.1], [24., 1., 0.2]));
    parts.push(part([0., 0.5, -4.1], [24., 1., 0.2]));
    parts.push(part([12.1, 0.5, 0.], [0.2, 1., 8.4]));
    parts.push(part([-12.1, 0.5, 0.], [0.2, 1., 8.4]));
    parts
}

pub fn tilting(position: [f32; 3], parts: Vec<Value>) -> EntityDef {
    let mut deck = entity(position, [1.; 3], "kinematic", "compound");
    deck.components
        .insert(COMPOUND_COLLIDER.into(), json!({ "parts": parts }));
    deck.components.insert(
        CHARACTER_PLATFORM.into(),
        json!({"rotating": true, "tilting": true}),
    );
    deck
}

pub fn scene(riders: &[[f32; 2]]) -> Scene {
    let mut entities = BTreeMap::from([(DECK.to_string(), tilting([0.; 3], deck_parts()))]);
    for (index, at) in riders.iter().enumerate() {
        let mut actor = entity(
            [at[0], STANDING, at[1]],
            [RADIUS * 2., 1.8, RADIUS * 2.],
            "kinematic",
            "capsule",
        );
        actor.components.insert(
            CHARACTER_CONTROLLER.into(),
            json!(CharacterController::default()),
        );
        actor
            .components
            .insert(CHARACTER_MOTOR.into(), json!(CharacterMotor::default()));
        entities.insert(rider(index), actor);
    }
    Scene {
        schema_version: 1,
        id: "20000000-0000-4000-8000-000000000000".into(),
        label: "Tilting deck".into(),
        entities,
    }
}

pub fn build(scene: Scene, drive: System) -> Engine {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(PhysicsPlugin).unwrap();
    builder
        .add_system(
            SystemDescriptor::new("test.drive")
                .before("physics.step")
                .writes(CHARACTER_MOTOR)
                .writes("engine.physics.kinematic_commands@1"),
            drive,
        )
        .unwrap();
    builder.build(scene, 1).unwrap()
}

/// 5 m/s around a curve with 8 degrees of pitch, 5 of roll and 0.4 m of heave.
pub fn sail_pose(tick: u64) -> (Vec3, Quat) {
    let time = tick as f32 / 60.;
    let wave = |period: f32| turn(time * std::f32::consts::TAU / period).y;
    let yaw = 0.15 * time;
    let radius = 5. / 0.15;
    (
        Vec3::new(
            radius * turn(yaw).y,
            0.4 * wave(7.),
            radius * (turn(yaw).x - 1.),
        ),
        Quat::from_rotation_y(yaw)
            * Quat::from_rotation_z(8_f32.to_radians() * wave(6.))
            * Quat::from_rotation_x(5_f32.to_radians() * wave(8.)),
    )
}

pub fn drive_to(
    world: &mut EngineWorld,
    id: &str,
    position: Vec3,
    rotation: Quat,
) -> Result<(), String> {
    let done: Vec<_> = world
        .resource::<KinematicCommands<3>>()
        .unwrap()
        .records
        .iter()
        .filter(|record| record.outcome.is_some() && record.target.entity_id == id)
        .map(|record| (record.id, record.outcome))
        .collect();
    for (record, outcome) in done {
        assert_eq!(outcome, Some(KinematicOutcome::Applied));
        acknowledge_kinematic_command::<3>(world, record)?;
    }
    let from = world.get::<Transform>(id).unwrap().clone();
    let mut delta = (rotation * Quat::from_array(from.rotation).inverse()).normalize();
    if delta.w < 0. {
        delta = -delta;
    }
    let (axis, angle) = delta.to_axis_angle();
    let target = world.entity_lifetime(id).unwrap();
    queue_platform_move(
        world,
        &target,
        RotationMove {
            displacement: (position - Vec3::from_array(from.translation)).to_array(),
            pivot: [0.; 3],
            axis: axis.normalize().to_array(),
            angle,
            max_pair_tests: 65536,
            max_samples: 65536,
        },
    )?;
    Ok(())
}

pub fn sail(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let (position, rotation) = sail_pose(context.tick + 1);
    drive_to(world, DECK, position, rotation)
}

pub fn sail_and_walk(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    sail(world, context)?;
    for index in 0.. {
        let id = rider(index);
        let Some(motor) = world.get_mut::<CharacterMotor>(&id) else {
            break;
        };
        // Slow circles walk riders into rails and into each other.
        let heading = context.tick as f32 / 240. + index as f32;
        motor.desired_velocity = (turn(heading) * 3.).to_array();
    }
    Ok(())
}

/// Position in the deck frame, measured at the capsule center.
fn local(engine: &Engine, index: usize) -> Vec3 {
    let deck = engine.world().get::<Transform>(DECK).unwrap();
    let actor = engine.world().get::<Transform>(&rider(index)).unwrap();
    Quat::from_array(deck.rotation).inverse()
        * (Vec3::from_array(actor.translation) - Vec3::from_array(deck.translation))
}

struct Ride {
    drift: f32,
    blocked: u32,
    airborne: u32,
}

/// Step the scene, asserting that every rider stays above the deck throughout.
fn ride(engine: &mut Engine, riders: &[[f32; 2]], ticks: u32) -> Ride {
    let mut result = Ride {
        drift: 0.,
        blocked: 0,
        airborne: 0,
    };
    for tick in 0..ticks {
        engine.step(InputState::default()).unwrap();
        for (index, start) in riders.iter().enumerate() {
            let at = local(engine, index);
            assert!(at.y > 0.7, "rider {index} sank at tick {tick}: {at:?}");
            assert!(
                at.x.abs() < 12. && at.z.abs() < 4.,
                "rider {index} left the deck at tick {tick}: {at:?}"
            );
            let motor = engine.world().get::<CharacterMotor>(&rider(index)).unwrap();
            result.blocked += u32::from(motor.carry_blocked);
            result.airborne += u32::from(!motor.grounded);
            assert_eq!(motor.blocked_platform, None);
            result.drift = result
                .drift
                .max(glam::Vec2::new(at.x - start[0], at.z - start[1]).length());
        }
    }
    result
}

pub fn spread() -> Vec<[f32; 2]> {
    (0..10)
        .map(|i| [-9. + (i % 5) as f32 * 4.5, if i < 5 { -2. } else { 2. }])
        .collect()
}

pub fn packed(gap: f32) -> Vec<[f32; 2]> {
    let step = RADIUS * 2. + gap;
    (0..10)
        .map(|i| {
            [
                -2. + (i % 5) as f32 * step,
                (i / 5) as f32 * step - step / 2.,
            ]
        })
        .collect()
}

#[test]
fn standing_riders_hold_their_deck_position() {
    let riders = spread();
    let result = ride(&mut build(scene(&riders), sail), &riders, TICKS);
    assert!(result.drift < 0.01, "drift {}", result.drift);
    assert_eq!((result.blocked, result.airborne), (0, 0));
}

#[test]
fn packed_riders_move_together_in_either_uuid_order() {
    for reversed in [false, true] {
        let mut riders = packed(0.05);
        if reversed {
            riders.reverse();
        }
        let mut engine = build(scene(&riders), sail);
        // Riders join the shared frame once a completed tick records support, so
        // the landing tick can still close a small gap. It never repeats.
        ride(&mut engine, &riders, 1);
        let settled: Vec<_> = (0..riders.len())
            .map(|index| {
                let at = local(&engine, index);
                [at.x, at.z]
            })
            .collect();
        let result = ride(&mut engine, &settled, TICKS);
        assert!(
            result.drift < 0.005,
            "reversed {reversed} drift {}",
            result.drift
        );
        assert_eq!((result.blocked, result.airborne), (0, 0));
    }
}

#[test]
fn walking_riders_stay_aboard_against_rails_and_each_other() {
    for riders in [spread(), packed(0.05)] {
        ride(&mut build(scene(&riders), sail_and_walk), &riders, TICKS);
    }
}

fn sail_beneath_wall(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let time = (context.tick + 1) as f32 / 60.;
    let roll = 5_f32.to_radians() * turn(time * std::f32::consts::TAU / 4.).y;
    drive_to(
        world,
        DECK,
        Vec3::new(2. * time, 0., 0.),
        Quat::from_rotation_x(roll),
    )
}

fn walled_scene(riders: &[[f32; 2]]) -> Scene {
    let mut scene = scene(riders);
    // Far above the rails, but across the rider's chest.
    scene.entities.insert(
        WALL.into(),
        entity([5., 1.9, 0.], [0.4, 0.8, 7.], "fixed", "box"),
    );
    // The wall is outside the platform's own obstacle search.
    for (id, member, mask) in [(DECK, 2, 1), (WALL, 1, 4)] {
        scene.entities.get_mut(id).unwrap().components.insert(
            COLLISION_GROUPS.into(),
            json!({"memberships": member, "filter": mask | 4}),
        );
    }
    for index in 0..riders.len() {
        scene
            .entities
            .get_mut(&rider(index))
            .unwrap()
            .components
            .insert(
                COLLISION_GROUPS.into(),
                json!({"memberships": 4, "filter": 7}),
            );
    }
    scene
}

#[test]
fn an_external_obstacle_slides_a_rider_without_removing_the_deck() {
    let riders = [[4., 0.]];
    let mut engine = build(walled_scene(&riders), sail_beneath_wall);
    let result = ride(&mut engine, &riders, 300);
    assert!(result.blocked > 100, "blocked {}", result.blocked);
    assert!(result.drift > 4., "drift {}", result.drift);
}

fn close_second_hull(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    sail(world, context)?;
    // Hold the second hull in the deck frame and press it toward the far rail.
    let (position, rotation) = sail_pose(context.tick + 1);
    let press = ((context.tick + 1) as f32 / 60.).min(2.4);
    let phase = context.tick as f32 / 60.;
    let away = (phase - 6.).clamp(0., 2.4);
    let offset = Vec3::new(0., 1.6, press - away);
    drive_to(world, HULL, position + rotation * offset, rotation)
}

#[test]
fn a_second_hull_pinning_a_rider_never_opens_the_deck() {
    let riders = [[0., 3.5], [3., 0.]];
    let mut scene = scene(&riders);
    scene.entities.insert(
        HULL.into(),
        tilting([0., 1.6, 0.], vec![part([0., 0., 0.8], [2., 1., 0.4])]),
    );
    for id in [DECK, HULL] {
        // Hulls ignore each other so only the rider is squeezed.
        scene.entities.get_mut(id).unwrap().components.insert(
            COLLISION_GROUPS.into(),
            json!({"memberships": 2, "filter": 1}),
        );
    }
    let mut engine = build(scene, close_second_hull);
    let (mut pushed, mut squeezed) = (0, 0);
    for tick in 0..720 {
        engine.step(InputState::default()).unwrap();
        for index in 0..riders.len() {
            let at = local(&engine, index);
            assert!(at.y > 0.7, "rider {index} sank at tick {tick}: {at:?}");
            let motor = engine.world().get::<CharacterMotor>(&rider(index)).unwrap();
            assert_eq!(motor.blocked_platform, None);
            if index == 0 && motor.pushed_by.as_deref() == Some(HULL) {
                pushed += 1;
                squeezed += u32::from(motor.carry_blocked);
            }
        }
    }
    assert!(
        pushed > 0 && squeezed > 0,
        "pushed {pushed}, squeezed {squeezed}"
    );
    assert!(
        engine
            .world()
            .get::<CharacterMotor>(&rider(0))
            .unwrap()
            .grounded
    );
}

#[test]
fn restored_rides_continue_exactly() {
    let riders = packed(0.05);
    let mut engine = build(scene(&riders), sail_and_walk);
    engine.advance(150, InputState::default()).unwrap();
    let mut restored = engine
        .restored_candidate(engine.checkpoint().unwrap())
        .unwrap();
    for _ in 0..150 {
        engine.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
}

fn walk_into_blocked_rider(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    sail_beneath_wall(world, context)?;
    // Only the rider farther from the wall walks, straight at its neighbour.
    let at = |world: &EngineWorld, i| world.get::<Transform>(&rider(i)).unwrap().translation[0];
    let trailing = usize::from(at(world, 1) < at(world, 0));
    for index in 0..2 {
        world
            .get_mut::<CharacterMotor>(&rider(index))
            .unwrap()
            .desired_velocity = [if index == trailing { 1. } else { 0. }, 0.];
    }
    Ok(())
}

#[test]
fn a_walker_never_passes_through_an_obstructed_neighbour() {
    for riders in [[[4., 0.], [3., 0.]], [[3., 0.], [4., 0.]]] {
        let mut engine = build(walled_scene(&riders), walk_into_blocked_rider);
        let (mut closest, mut blocked) = (f32::MAX, 0);
        for tick in 0..200 {
            engine.step(InputState::default()).unwrap();
            let at = |i| {
                let id = rider(i);
                Vec3::from_array(engine.world().get::<Transform>(&id).unwrap().translation)
            };
            closest = closest.min((at(0) - at(1)).length());
            for index in 0..2 {
                // The wall's near face is at x = 4.8.
                assert!(at(index).x < 4.45, "tick {tick}: {:?}", at(index));
                assert!(local(&engine, index).y > 0.7);
                let motor = engine.world().get::<CharacterMotor>(&rider(index)).unwrap();
                blocked += u32::from(motor.carry_blocked);
            }
        }
        assert!(blocked > 100, "blocked {blocked}");
        assert!(closest > RADIUS * 2. - 0.05, "closest {closest}");
    }
}

#[test]
fn compound_tip_speed_uses_the_real_collider_extent() {
    let mut engine = build(scene(&[]), idle);
    engine.step(InputState::default()).unwrap();
    let before = engine.world().get::<Transform>(DECK).unwrap().clone();
    let mut id = None;
    // 5 m/s plus 0.9 rad/s at a 13 m corner exceeds the 10 m/s limit.
    let mut engine = engine
        .edited_candidate(|world| {
            let target = world.entity_lifetime(DECK).unwrap();
            id = Some(queue_platform_move(
                world,
                &target,
                RotationMove {
                    displacement: [5. / 60., 0., 0.],
                    pivot: [0.; 3],
                    axis: [1., 0., 0.],
                    angle: 0.9 / 60.,
                    max_pair_tests: 64,
                    max_samples: 64,
                },
            )?);
            Ok(())
        })
        .unwrap();
    engine.step(InputState::default()).unwrap();
    let record = kinematic_command_record::<3>(engine.world(), id.unwrap()).unwrap();
    assert_eq!(record.outcome, Some(KinematicOutcome::VelocityOutOfRange));
    assert_eq!(engine.world().get::<Transform>(DECK), Some(&before));
}

fn idle(_: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    Ok(())
}

#[test]
fn tilting_is_an_explicit_bounded_opt_in() {
    let accepts = |policy: Value, edit: fn(&mut EntityDef)| {
        let mut scene = scene(&[]);
        let deck = scene.entities.get_mut(DECK).unwrap();
        deck.components.insert(CHARACTER_PLATFORM.into(), policy);
        edit(deck);
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        builder.build(scene, 1).is_ok()
    };
    let on = || json!({"rotating": true, "tilting": true});
    assert!(accepts(on(), |_| {}));
    assert!(!accepts(json!({"rotating": true}), |_| {}));
    assert!(!accepts(json!({"tilting": true}), |_| {}));
    assert!(!accepts(
        json!({"rotating": true, "tilting": true, "yaw_speed": 0.2}),
        |_| {}
    ));
    assert!(!accepts(on(), |deck| {
        deck.components.get_mut(RIGID_BODY).unwrap()["velocity"] = json!([1, 0, 0]);
    }));
    assert!(!accepts(on(), |deck| {
        deck.components.get_mut(RIGID_BODY).unwrap()["kind"] = json!("fixed");
    }));
    assert!(!accepts(on(), |deck| {
        deck.components.get_mut(COLLIDER).unwrap()["sensor"] = json!(true);
    }));
    // Existing scenes and checkpoints keep their exact serialized policy.
    assert_eq!(
        serde_json::to_value(CharacterPlatform::default()).unwrap(),
        json!({"rotating": false, "yaw_speed": 0.0})
    );
}

#[test]
fn upright_platforms_still_reject_tilting_moves() {
    let mut scene = scene(&[]);
    let mut lift = entity([0.; 3], [4., 0.4, 4.], "kinematic", "box");
    lift.components
        .insert(CHARACTER_PLATFORM.into(), json!({"rotating": true}));
    scene.entities.insert(DECK.into(), lift);
    let engine = build(scene, idle);
    for (axis, accepted) in [([0., 1., 0.], true), ([1., 0., 0.], false)] {
        let result = engine.edited_candidate(|world| {
            let target = world.entity_lifetime(DECK).unwrap();
            queue_platform_move(
                world,
                &target,
                RotationMove {
                    displacement: [0.; 3],
                    pivot: [0.; 3],
                    axis,
                    angle: 0.01,
                    max_pair_tests: 64,
                    max_samples: 64,
                },
            )
            .map(|_| ())
        });
        assert_eq!(result.is_ok(), accepted);
    }
}
