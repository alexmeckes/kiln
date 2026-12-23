//! Which solids may stop a commanded platform move.
use engine_core::{
    Engine, EngineBuilder, InputState, SystemDescriptor, Transform, kinematic_commands::*,
    rotation_move::RotationMove,
};
use engine_model::{EntityDef, Scene};
use engine_physics::*;
use serde_json::json;
use std::collections::BTreeMap;

const SHIP: &str = "51000000-0000-4000-8000-000000000001";
const OTHER: &str = "51000000-0000-4000-8000-000000000002";
const HULLS: u32 = 2;
const SHOT: u32 = 4;
const ROCK: u32 = 8;

fn body(position: [f32; 3], scale: [f32; 3], kind: &str, shape: &str, group: u32) -> EntityDef {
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
                    gravity_scale: 0.,
                    ..Default::default()
                }),
            ),
            (COLLIDER.into(), json!({"shape": shape, "sensor": false})),
            (
                COLLISION_GROUPS.into(),
                json!({"memberships": group, "filter": u32::MAX}),
            ),
        ]),
    }
}

/// Sixteen planks in a row: 8 m long, 2 m wide.
fn hull(position: [f32; 3]) -> EntityDef {
    let mut hull = body(position, [1.; 3], "kinematic", "compound", HULLS);
    let parts: Vec<_> = (0..16)
        .map(|i| {
            json!({
                "translation": [i as f32 * 0.5 - 3.75, 0, 0],
                "rotation": [0, 0, 0, 1],
                "shape": {"kind": "box", "size": [0.5, 1, 2]}
            })
        })
        .collect();
    hull.components
        .insert(COMPOUND_COLLIDER.into(), json!({ "parts": parts }));
    hull.components.insert(
        CHARACTER_PLATFORM.into(),
        json!({"rotating": true, "tilting": true}),
    );
    hull
}

fn build(entities: impl IntoIterator<Item = (&'static str, EntityDef)>) -> Engine {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(PhysicsPlugin).unwrap();
    let scene = Scene {
        schema_version: 1,
        id: "51000000-0000-4000-8000-000000000000".into(),
        label: "Platform obstacles".into(),
        entities: entities
            .into_iter()
            .map(|(id, def)| (id.to_string(), def))
            .collect(),
    };
    builder.build(scene, 1).unwrap()
}

/// Queue 10 cm of +X travel per ship, step once and return the ships' receipts.
fn sail(
    engine: &Engine,
    ships: &[(&str, f32)],
    obstacles: PlatformObstacles,
    pairs: u32,
) -> (Engine, Vec<KinematicRecord>) {
    let mut ids = Vec::new();
    let mut engine = engine
        .edited_candidate(|world| {
            for (id, travel) in ships {
                let target = world.entity_lifetime(id).unwrap();
                ids.push(queue_platform_move_with(
                    world,
                    &target,
                    RotationMove {
                        displacement: [*travel, 0., 0.],
                        pivot: [0.; 3],
                        axis: [0., 0., 1.],
                        angle: 0.002,
                        max_pair_tests: pairs,
                        max_samples: 65536,
                    },
                    obstacles,
                )?);
            }
            Ok(())
        })
        .unwrap();
    engine.step(InputState::default()).unwrap();
    let records = ids
        .into_iter()
        .map(|id| {
            kinematic_command_record::<3>(engine.world(), id)
                .unwrap()
                .clone()
        })
        .collect();
    (engine, records)
}

fn moved(record: &KinematicRecord) -> f32 {
    assert_eq!(record.outcome, Some(KinematicOutcome::Applied));
    let path = record.motion.as_ref().unwrap().rotation.as_ref().unwrap();
    path.completed_fraction()
}

fn pair_tests(record: &KinematicRecord) -> u32 {
    record
        .motion
        .as_ref()
        .unwrap()
        .rotation
        .as_ref()
        .unwrap()
        .pair_tests
}

const ONLY_ROCKS: PlatformObstacles = PlatformObstacles::Groups { memberships: ROCK };

#[test]
fn a_projectile_stops_a_ship_only_by_default() {
    // A ball 2 cm ahead of the bow.
    let engine = build([
        (SHIP, hull([0.; 3])),
        (
            OTHER,
            body([4.12, 0., 0.], [0.2; 3], "dynamic", "sphere", SHOT),
        ),
    ]);
    let (_, stopped) = sail(&engine, &[(SHIP, 0.1)], PlatformObstacles::All, 65536);
    assert!(moved(&stopped[0]) < 0.5);
    for obstacles in [ONLY_ROCKS, PlatformObstacles::Ignore] {
        let (engine, records) = sail(&engine, &[(SHIP, 0.1)], obstacles, 65536);
        assert_eq!(moved(&records[0]), 1.);
        // The solver still knocks the ball away instead of leaving it inside.
        let mut engine = engine;
        for _ in 0..30 {
            engine.step(InputState::default()).unwrap();
        }
        let ball = engine.world().get::<Transform>(OTHER).unwrap();
        assert!(ball.translation[0] > 4.15, "{:?}", ball.translation);
    }
}

#[test]
fn chosen_groups_still_stop_a_ship() {
    let engine = build([
        (SHIP, hull([0.; 3])),
        (OTHER, body([4.52, 0., 0.], [1.; 3], "fixed", "box", ROCK)),
    ]);
    let (_, records) = sail(&engine, &[(SHIP, 0.1)], ONLY_ROCKS, 65536);
    assert!(moved(&records[0]) < 0.5);
    let (_, records) = sail(&engine, &[(SHIP, 0.1)], PlatformObstacles::Ignore, 65536);
    assert_eq!(moved(&records[0]), 1.);
}

#[test]
fn ordinary_filters_apply_before_chosen_groups() {
    let mut rock = body([4.52, 0., 0.], [1.; 3], "fixed", "box", ROCK);
    rock.components.insert(
        COLLISION_GROUPS.into(),
        json!({"memberships": ROCK, "filter": SHOT}),
    );
    let engine = build([(SHIP, hull([0.; 3])), (OTHER, rock)]);
    let (_, records) = sail(&engine, &[(SHIP, 0.1)], ONLY_ROCKS, 65536);
    assert_eq!(moved(&records[0]), 1.);
}

#[test]
fn closing_ships_meet_overlap_and_part_without_sticking() {
    // Two hulls broadside, 5 cm apart, then driven through contact and back.
    let mut engine = build([(SHIP, hull([0.; 3])), (OTHER, hull([8.05, 0., 0.]))]);
    for (step, travel) in [0.1, 0.1, 0.1, -0.1, -0.1, -0.1, -0.1]
        .into_iter()
        .enumerate()
    {
        let ships = [(SHIP, travel), (OTHER, -travel)];
        let (next, records) = sail(&engine, &ships, PlatformObstacles::Ignore, 65536);
        for record in &records {
            assert_eq!(moved(record), 1.);
        }
        engine = next;
        if step == 2 {
            // Overlapped here, a planned retreat could not leave at all.
            let (_, stuck) = sail(&engine, &[(SHIP, -0.1)], PlatformObstacles::All, 65536);
            assert_eq!(moved(&stuck[0]), 0.);
        }
    }
}

#[test]
fn nearby_large_hulls_do_not_exhaust_the_pair_budget() {
    // Sixteen by sixteen parts need 256 tests; the budget admits 64.
    let near = build([(SHIP, hull([0.; 3])), (OTHER, hull([0., 0., 2.05]))]);
    let (_, records) = sail(&near, &[(SHIP, 0.1)], PlatformObstacles::All, 64);
    assert_eq!(records[0].outcome, Some(KinematicOutcome::QueryFailed));
    let (_, records) = sail(&near, &[(SHIP, 0.1)], PlatformObstacles::Ignore, 64);
    assert_eq!((moved(&records[0]), pair_tests(&records[0])), (1., 0));
    // Chosen groups skip a distant hull entirely but never a close one.
    let hulls = PlatformObstacles::Groups { memberships: HULLS };
    let (_, records) = sail(&near, &[(SHIP, 0.1)], hulls, 65536);
    assert!(pair_tests(&records[0]) >= 256);
    let far = build([(SHIP, hull([0.; 3])), (OTHER, hull([0., 0., 40.]))]);
    let (_, records) = sail(&far, &[(SHIP, 0.1)], hulls, 64);
    assert_eq!((moved(&records[0]), pair_tests(&records[0])), (1., 0));
}

#[test]
fn obstacle_choices_are_bounded_and_saved_compatibly() {
    let engine = build([(SHIP, hull([0.; 3]))]);
    let request = RotationMove {
        displacement: [0.1, 0., 0.],
        pivot: [0.; 3],
        axis: [0., 1., 0.],
        angle: 0.,
        max_pair_tests: 64,
        max_samples: 64,
    };
    assert!(
        engine
            .edited_candidate(|world| {
                let target = world.entity_lifetime(SHIP).unwrap();
                let none = PlatformObstacles::Groups { memberships: 0 };
                queue_platform_move_with(world, &target, request.clone(), none).map(|_| ())
            })
            .is_err()
    );
    // The default is absent from saves, so earlier pending commands still load.
    let command = |obstacles| KinematicCommand::MovePlatform {
        request: request.clone(),
        obstacles,
    };
    let saved = serde_json::to_value(command(PlatformObstacles::All)).unwrap();
    assert!(saved.get("obstacles").is_none());
    assert_eq!(
        serde_json::from_value::<KinematicCommand>(saved).unwrap(),
        command(PlatformObstacles::All)
    );
    for kind in ["all", "ignore"] {
        let misplaced = json!({"kind": kind, "memberships": 8});
        assert!(serde_json::from_value::<PlatformObstacles>(misplaced).is_err());
    }
    // A pending choice survives a restore.
    let pending = engine
        .edited_candidate(|world| {
            let target = world.entity_lifetime(SHIP).unwrap();
            queue_platform_move_with(world, &target, request.clone(), ONLY_ROCKS).map(|_| ())
        })
        .unwrap();
    let mut live = pending
        .restored_candidate(pending.checkpoint().unwrap())
        .unwrap();
    let mut pending = pending;
    pending.step(InputState::default()).unwrap();
    live.step(InputState::default()).unwrap();
    assert_eq!(pending.checkpoint().unwrap(), live.checkpoint().unwrap());
}

#[test]
fn a_rock_moved_on_the_same_tick_stops_every_planned_move_equally() {
    let stopped = |obstacles| {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        builder
            .add_system(
                SystemDescriptor::new("test.move_rock").before("physics.step"),
                |world, _| {
                    world.get_mut::<Transform>(OTHER).unwrap().translation = [4.52, 0., 0.];
                    Ok(())
                },
            )
            .unwrap();
        let scene = Scene {
            schema_version: 1,
            id: "51000000-0000-4000-8000-000000000000".into(),
            label: "Moved rock".into(),
            entities: BTreeMap::from([
                (SHIP.into(), hull([0.; 3])),
                (
                    OTHER.into(),
                    body([200., 0., 0.], [1.; 3], "fixed", "box", ROCK),
                ),
            ]),
        };
        let engine = builder.build(scene, 1).unwrap();
        moved(&sail(&engine, &[(SHIP, 0.1)], obstacles, 65536).1[0])
    };
    let all = stopped(PlatformObstacles::All);
    assert!(all < 0.5);
    assert_eq!(stopped(ONLY_ROCKS), all);
}

#[test]
fn altered_obstacle_records_are_rejected() {
    let engine = build([(SHIP, hull([0.; 3]))]);
    let (engine, _) = sail(&engine, &[(SHIP, 0.1)], PlatformObstacles::Ignore, 64);
    let saved = engine
        .world()
        .resource::<KinematicCommands<3>>()
        .unwrap()
        .clone();
    validate(&saved).unwrap();
    let mut worked = saved.clone();
    let motion = worked.records[0].motion.as_mut().unwrap();
    motion.rotation.as_mut().unwrap().pair_tests = 1;
    assert!(validate(&worked).is_err());
    let mut masked = saved;
    if let KinematicCommand::MovePlatform { obstacles, .. } = &mut masked.records[0].command {
        *obstacles = PlatformObstacles::Groups { memberships: 0 };
    }
    assert!(validate(&masked).is_err());
}
