#[path = "../../examples/support/fixture.rs"]
mod fixture;

#[path = "../../examples/support/movement.rs"]
mod movement;

use super::*;
use crate::types::*;
use engine_core::{Checkpoint, InputState};
use std::collections::BTreeMap;

fn resign(cp: &mut Checkpoint) {
    cp.checksum = engine_core::canonical_hash(&(
        cp.format,
        &cp.engine,
        &cp.catalog_hash,
        &cp.scene_revision,
        cp.tick,
        cp.seed,
        &cp.scene,
        &cp.resources,
        &cp.events,
    ))
    .unwrap();
}
#[test]
fn backend_tampering_is_rejected_before_replacing_live_state() {
    let mutations: [fn(&mut PhysicsState); 14] = [
        |s| {
            let link = s.links[fixture::BALL].clone();
            s.links.insert(fixture::FLOOR.into(), link);
        },
        |s| {
            let handle = s.links[fixture::BALL].body;
            s.world.bodies[handle].set_translation(Vector::new(99., 0.), true);
        },
        |s| {
            let handle = s.links[fixture::BALL].collider;
            s.world.colliders[handle].set_translation_wrt_parent(Vector::new(2., 0.));
        },
        |s| {
            let handle = s.links[fixture::BALL].collider;
            s.world.colliders[handle].set_friction(9.);
        },
        |s| {
            let handle = s.links[fixture::BALL].body;
            s.world.bodies[handle].set_angvel(f32::NAN, true);
        },
        |s| {
            s.world.insert_body(RigidBodyBuilder::fixed());
        },
        |s| {
            s.contacts.clear();
        },
        |s| {
            let handle = s.links[fixture::BALL].body;
            s.world.bodies[handle].set_additional_mass(40., true);
        },
        |s| {
            s.world.insert_impulse_joint(
                s.links[fixture::FLOOR].body,
                s.links[fixture::BALL].body,
                FixedJointBuilder::new(),
            );
        },
        |s| {
            s.world.integration_parameters.dt = 0.02;
        },
        |s| {
            let handle = s.links[fixture::BALL].collider;
            s.world.colliders[handle].set_contact_skin(2.);
        },
        |s| {
            let handle = s.links[fixture::BALL].collider;
            s.world.colliders[handle].set_friction_combine_rule(CoefficientCombineRule::Max);
        },
        |s| {
            let handle = s.links[fixture::BALL].collider;
            s.world.colliders[handle].set_restitution_combine_rule(CoefficientCombineRule::Min);
        },
        |s| {
            let handle = s.links[fixture::BALL].body;
            s.world.bodies[handle].set_dominance_group(10);
        },
    ];
    for mutate in mutations {
        let mut run = fixture::builder()
            .unwrap()
            .build(fixture::scene(), 17)
            .unwrap();
        run.advance(180, InputState::default()).unwrap();
        let before = run.snapshot().unwrap();
        let mut cp = run.checkpoint().unwrap();
        let mut state: PhysicsState =
            serde_json::from_value(cp.resources[PHYSICS2D_STATE].clone()).unwrap();
        mutate(&mut state);
        cp.resources
            .insert(PHYSICS2D_STATE.into(), serde_json::to_value(state).unwrap());
        resign(&mut cp);
        assert!(run.restore(cp).is_err());
        assert_eq!(run.snapshot().unwrap(), before);
    }
}
#[test]
fn character_and_tile_tampering_rejects_without_replacing_live_world() {
    let mutations: [fn(&mut PhysicsState); 6] = [
        |s| {
            s.links
                .get_mut(movement::PLAYER)
                .unwrap()
                .motor
                .as_mut()
                .unwrap()
                .vertical_velocity = 5.;
        },
        |s| {
            s.links
                .get_mut(movement::PLAYER)
                .unwrap()
                .character
                .as_mut()
                .unwrap()
                .skin_width = 0.03;
        },
        |s| {
            s.links
                .get_mut(movement::TILES)
                .unwrap()
                .tiles
                .as_mut()
                .unwrap()
                .cells[0] = false;
        },
        |s| {
            let h = s.links[movement::TILES].collider;
            s.world.colliders[h].set_shape(SharedShape::cuboid(50., 50.));
        },
        |s| {
            let h = s.links[movement::PLAYER].body;
            s.world.bodies[h].set_body_type(RigidBodyType::KinematicVelocityBased, false);
        },
        |s| {
            s.links.get_mut(movement::PLAYER).unwrap().motor = None;
        },
    ];
    for mutate in mutations {
        let mut run = movement::builder()
            .unwrap()
            .build(movement::scene(), 17)
            .unwrap();
        run.advance(60, InputState::default()).unwrap();
        let before = run.checkpoint().unwrap();
        let mut cp = before.clone();
        let mut backend: PhysicsState =
            serde_json::from_value(cp.resources[PHYSICS2D_STATE].clone()).unwrap();
        mutate(&mut backend);
        cp.resources.insert(
            PHYSICS2D_STATE.into(),
            serde_json::to_value(backend).unwrap(),
        );
        resign(&mut cp);
        assert!(run.restore(cp).is_err());
        assert_eq!(run.checkpoint().unwrap(), before);
    }
    let mut run = movement::builder()
        .unwrap()
        .build(movement::scene(), 17)
        .unwrap();
    run.advance(20, InputState::default()).unwrap();
    let before = run.checkpoint().unwrap();
    let mut cp = before.clone();
    cp.scene
        .entities
        .get_mut(movement::PLAYER)
        .unwrap()
        .components
        .get_mut(crate::CHARACTER_MOTOR2D)
        .unwrap()["desired_velocity"] = serde_json::json!(19.);
    resign(&mut cp);
    assert!(run.restore(cp).is_err());
    assert_eq!(run.checkpoint().unwrap(), before);
}

#[test]
fn platform_and_support_tampering_rejects_before_replacing_live_world() {
    let platform_id = fixture::PLATFORM;
    let mut source = movement::scene();
    let mut platform = fixture::entity(
        [0., 3., 0.],
        [4., 0.5, 1.],
        BodyKind2d::Kinematic,
        crate::ColliderShape2d::Box,
    );
    platform.components.get_mut(RIGID_BODY2D).unwrap()["lock_rotation"] = serde_json::json!(true);
    platform.components.insert(
        crate::CHARACTER_PLATFORM2D.into(),
        serde_json::json!({"one_way":true}),
    );
    source.entities.insert(platform_id.into(), platform);
    let mut run = movement::builder().unwrap().build(source, 17).unwrap();
    let before = run.checkpoint().unwrap();
    let mutations: [fn(&mut PhysicsState); 12] = [
        |state| {
            state
                .links
                .get_mut(movement::PLAYER)
                .unwrap()
                .motor
                .as_mut()
                .unwrap()
                .blocked_platform = Some(movement::PLAYER.into())
        },
        |state| {
            state
                .links
                .get_mut(movement::PLAYER)
                .unwrap()
                .motor
                .as_mut()
                .unwrap()
                .blocked_platform = Some(movement::TILES.into())
        },
        |state| {
            state
                .links
                .get_mut(movement::PLAYER)
                .unwrap()
                .motor
                .as_mut()
                .unwrap()
                .blocked_platform = Some("a2d00000-0000-4000-8000-000000000099".into())
        },
        |state| {
            let motor = state
                .links
                .get_mut(movement::PLAYER)
                .unwrap()
                .motor
                .as_mut()
                .unwrap();
            motor.support = Some(fixture::PLATFORM.into());
            motor.blocked_platform = Some(fixture::PLATFORM.into());
            motor.grounded = true;
            motor.ground_normal = [0., 1.];
        },
        |state| {
            let motor = state
                .links
                .get_mut(movement::PLAYER)
                .unwrap()
                .motor
                .as_mut()
                .unwrap();
            motor.support = Some(fixture::PLATFORM.into());
            motor.ignored_platform = Some(fixture::PLATFORM.into());
            motor.grounded = true;
            motor.ground_normal = [0., 1.];
        },
        |state| state.links.get_mut(fixture::PLATFORM).unwrap().platform = None,
        |state| {
            state
                .links
                .get_mut(fixture::PLATFORM)
                .unwrap()
                .platform
                .as_mut()
                .unwrap()
                .one_way = false
        },
        |state| {
            state
                .links
                .get_mut(movement::PLAYER)
                .unwrap()
                .motor
                .as_mut()
                .unwrap()
                .support = Some(movement::PLAYER.into())
        },
        |state| {
            state
                .links
                .get_mut(movement::PLAYER)
                .unwrap()
                .motor
                .as_mut()
                .unwrap()
                .support = Some("a2d00000-0000-4000-8000-000000000099".into())
        },
        |state| {
            state
                .links
                .get_mut(movement::PLAYER)
                .unwrap()
                .motor
                .as_mut()
                .unwrap()
                .ignored_platform = Some(movement::TILES.into())
        },
        |state| {
            state
                .links
                .get_mut(movement::PLAYER)
                .unwrap()
                .motor
                .as_mut()
                .unwrap()
                .ignored_platform = Some(movement::PLAYER.into())
        },
        |state| {
            let link = &state.links[fixture::PLATFORM];
            state.world.bodies[link.body].set_rotation(Rotation::from_angle(0.2), true);
        },
    ];
    for mutate in mutations {
        let mut checkpoint = before.clone();
        let mut state: PhysicsState =
            serde_json::from_value(checkpoint.resources[PHYSICS2D_STATE].clone()).unwrap();
        mutate(&mut state);
        // Match component and cached motor values so reference failures do
        // not pass merely because the two checkpoint representations differ.
        checkpoint
            .scene
            .entities
            .get_mut(movement::PLAYER)
            .unwrap()
            .components
            .insert(
                crate::CHARACTER_MOTOR2D.into(),
                serde_json::to_value(state.links[movement::PLAYER].motor.as_ref().unwrap())
                    .unwrap(),
            );
        checkpoint
            .resources
            .insert(PHYSICS2D_STATE.into(), serde_json::to_value(state).unwrap());
        resign(&mut checkpoint);
        assert!(run.restore(checkpoint).is_err());
        assert_eq!(run.checkpoint().unwrap(), before);
    }
}

#[test]
fn shape_proof_clears_on_clone_and_deserialize_and_primitive_matches_cover_all_types() {
    let cuboid = SharedShape::cuboid(1.5, 2.5);
    let ball = SharedShape::ball(0.75);
    let capsule = SharedShape::capsule_y(0.5, 0.25);
    let zero_capsule = SharedShape::capsule_y(0., 0.5);
    let segment = SharedShape::segment(Vector::new(0., -1.), Vector::new(2., 3.));

    assert_eq!(shape_matches(cuboid.as_ref(), cuboid.as_ref()), Some(true));
    assert_eq!(shape_matches(cuboid.as_ref(), ball.as_ref()), Some(false));
    assert_eq!(shape_matches(ball.as_ref(), ball.as_ref()), Some(true));
    assert_eq!(
        shape_matches(capsule.as_ref(), capsule.as_ref()),
        Some(true)
    );
    assert_eq!(
        shape_matches(zero_capsule.as_ref(), zero_capsule.as_ref()),
        Some(true)
    );
    assert_eq!(
        shape_matches(segment.as_ref(), segment.as_ref()),
        Some(true)
    );
    assert_eq!(
        shape_matches(
            segment.as_ref(),
            SharedShape::segment(Vector::new(0., -1.), Vector::new(2., 4.)).as_ref(),
        ),
        Some(false)
    );

    let mut run = movement::builder()
        .unwrap()
        .build(movement::scene(), 17)
        .unwrap();
    run.advance(5, InputState::default()).unwrap();
    let live = run.world().resource::<PhysicsState>().unwrap();
    let tiles_link = &live.links[movement::TILES];
    let tiles_collider = &live.world.colliders[tiles_link.collider];
    assert!(
        tiles_link
            .shape_proof
            .verify(tiles_collider, tiles_link)
            .is_some()
    );

    // Cloning clears transient proof so cloned states always run full verification.
    let cloned = live.clone();
    assert!(
        cloned.links[movement::TILES]
            .shape_proof
            .verify(
                &cloned.world.colliders[cloned.links[movement::TILES].collider],
                &cloned.links[movement::TILES],
            )
            .is_none()
    );
    validate(&cloned).unwrap();

    // Deserializing clears transient proof and rejects tampered shapes.
    let serialized = serde_json::to_value(live).unwrap();
    let mut deserialized: PhysicsState = serde_json::from_value(serialized).unwrap();
    assert!(
        deserialized.links[movement::TILES]
            .shape_proof
            .verify(
                &deserialized.world.colliders[deserialized.links[movement::TILES].collider],
                &deserialized.links[movement::TILES],
            )
            .is_none()
    );
    validate(&deserialized).unwrap();
    let handle = deserialized.links[movement::TILES].collider;
    deserialized.world.colliders[handle].set_shape(SharedShape::cuboid(1., 1.));
    assert!(validate(&deserialized).is_err());
}

#[test]
fn wave44_physics2d_sync_determinism_checkpoint_sleeping_removed_and_scratch_caps() {
    use crate::{BodyKind2d, Collider2d, ColliderShape2d, Physics2dPlugin, RigidBody2d};
    use engine_core::{EngineBuilder, Transform};
    use engine_model::{EntityDef, Scene};
    use serde_json::json;

    const FLOOR: &str = "20440000-0000-4000-8000-000000000001";
    const SENSOR: &str = "20440000-0000-4000-8000-000000000002";
    const KINEMATIC: &str = "20440000-0000-4000-8000-000000000003";
    const REMOVABLE: &str = "20440000-0000-4000-8000-000000000004";
    const TOGGLEABLE: &str = "20440000-0000-4000-8000-000000000005";

    let make_body = |label: &str,
                     pos: [f32; 2],
                     scale: [f32; 2],
                     kind: BodyKind2d,
                     shape: ColliderShape2d,
                     sensor: bool| EntityDef {
        label: label.into(),
        parent: None,
        components: BTreeMap::from([
            (
                engine_model::TRANSFORM.into(),
                json!(Transform {
                    translation: [pos[0], pos[1], 0.0],
                    scale: [scale[0], scale[1], 1.0],
                    ..Default::default()
                }),
            ),
            (
                crate::RIGID_BODY2D.into(),
                json!(RigidBody2d {
                    kind,
                    ..Default::default()
                }),
            ),
            (
                crate::COLLIDER2D.into(),
                json!(Collider2d {
                    shape,
                    sensor,
                    ..Default::default()
                }),
            ),
        ]),
    };

    let mut entities = BTreeMap::from([
        (
            FLOOR.into(),
            make_body(
                "Floor2D",
                [0.0, -0.5],
                [20.0, 1.0],
                BodyKind2d::Fixed,
                ColliderShape2d::Box,
                false,
            ),
        ),
        (
            SENSOR.into(),
            make_body(
                "Sensor2D",
                [0.0, 1.0],
                [3.0, 2.0],
                BodyKind2d::Fixed,
                ColliderShape2d::Box,
                true,
            ),
        ),
        (
            KINEMATIC.into(),
            make_body(
                "Kinematic2D",
                [-4.0, 1.0],
                [1.0, 1.0],
                BodyKind2d::Kinematic,
                ColliderShape2d::Box,
                false,
            ),
        ),
        (
            REMOVABLE.into(),
            make_body(
                "Removable2D",
                [-2.0, 3.0],
                [1.0, 1.0],
                BodyKind2d::Dynamic,
                ColliderShape2d::Circle,
                false,
            ),
        ),
        (
            TOGGLEABLE.into(),
            make_body(
                "Toggleable2D",
                [2.0, 3.0],
                [1.0, 1.0],
                BodyKind2d::Dynamic,
                ColliderShape2d::Circle,
                false,
            ),
        ),
    ]);
    for i in 0..4_u32 {
        let id = format!("20440000-0000-4000-8000-00000000001{i}");
        entities.insert(
            id,
            make_body(
                &format!("Stack2D_{i}"),
                [0.0, 1.0 + i as f32 * 1.15],
                [1.0, 1.0],
                BodyKind2d::Dynamic,
                ColliderShape2d::Box,
                false,
            ),
        );
    }

    let scene = Scene {
        schema_version: 1,
        id: "20440000-0000-4000-8000-000000000000".into(),
        label: "Wave 44 Physics 2D Sync Determinism".into(),
        entities,
    };
    let make = || {
        let mut builder = EngineBuilder::new();
        builder
            .add_plugin(engine_core::activation::ActivationPlugin)
            .unwrap();
        builder.add_plugin(Physics2dPlugin).unwrap();
        builder.build(scene.clone(), 44).unwrap()
    };

    let mut run_a = make();
    let mut run_b = make();
    for tick in 0..45_u32 {
        if tick == 10 {
            let edit_kin = |w: &mut EngineWorld| {
                let mut t = w.get::<Transform>(KINEMATIC).unwrap().clone();
                t.translation[0] += 0.25;
                w.insert(KINEMATIC, t)
            };
            run_a = run_a.edited_candidate(edit_kin).unwrap();
            run_b = run_b.edited_candidate(edit_kin).unwrap();
        }
        if tick == 20 {
            let deactivate = |w: &mut EngineWorld| w.set_entity_active(TOGGLEABLE, false);
            run_a = run_a.edited_candidate(deactivate).unwrap();
            run_b = run_b.edited_candidate(deactivate).unwrap();
        }
        if tick == 30 {
            let despawn_and_wake = |w: &mut EngineWorld| {
                w.despawn(REMOVABLE)?;
                w.set_entity_active(TOGGLEABLE, true)
            };
            run_a = run_a.edited_candidate(despawn_and_wake).unwrap();
            run_b = run_b.edited_candidate(despawn_and_wake).unwrap();
        }
        run_a.step(InputState::default()).unwrap();
        run_b.step(InputState::default()).unwrap();
    }
    assert_eq!(
        run_a.snapshot().unwrap().state_hash,
        run_b.snapshot().unwrap().state_hash
    );

    let cp = run_a.checkpoint().unwrap();
    let mut restored = make();
    restored
        .restore(serde_json::from_str(&serde_json::to_string(&cp).unwrap()).unwrap())
        .unwrap();
    run_a.advance(60, InputState::default()).unwrap();
    restored.advance(60, InputState::default()).unwrap();
    assert_eq!(
        run_a.checkpoint().unwrap().checksum,
        restored.checkpoint().unwrap().checksum
    );
    assert!(
        !restored
            .world()
            .resource::<PhysicsState>()
            .unwrap()
            .links
            .contains_key(REMOVABLE)
    );

    // Verify bounded capacity caps on PairDiffScratch2d and SimulationScratch2d.
    PAIR_DIFF_SCRATCH_2D.with(|cell| {
        let mut s = cell.borrow_mut();
        s.current_indices.reserve(MAX_PAIR_SCRATCH_CAP_2D * 2);
        s.to_add.reserve(MAX_PAIR_SCRATCH_CAP_2D * 2);
    });
    restored.step(InputState::default()).unwrap();
    PAIR_DIFF_SCRATCH_2D.with(|cell| {
        let s = cell.borrow();
        assert!(s.current_indices.capacity() <= MAX_PAIR_SCRATCH_CAP_2D);
        assert!(s.to_add.capacity() <= MAX_PAIR_SCRATCH_CAP_2D);
    });
    for cap in crate::simulation::simulation_scratch_2d_capacities() {
        assert!(cap <= MAX_BODIES2D * 2);
    }
}

#[test]
fn awake_physics2d_wake_on_impulse_teleport_collision_and_restore_parity() {
    use crate::{COLLIDER2D, Physics2dPlugin, RIGID_BODY2D};
    use engine_core::{
        EngineBuilder, InputState, Transform, body_controls::BodyCommand,
        deferred_commands::EntityLifetime,
    };
    use engine_model::{EntityDef, Scene};
    use serde_json::json;

    const SLEEP_IMPULSE: &str = "55510000-0000-4000-8000-000000000001";
    const SLEEP_TELEPORT: &str = "55510000-0000-4000-8000-000000000002";
    const SLEEP_COLLIDE: &str = "55510000-0000-4000-8000-000000000003";
    const PROJECTILE: &str = "55510000-0000-4000-8000-000000000004";

    let mut entities = BTreeMap::new();
    for i in 0..128usize {
        let id = format!("55520000-0000-4000-8000-{i:012}");
        entities.insert(
            id,
            EntityDef {
                label: format!("Fixed2d {i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [
                                (i % 16) as f32 * 4.0,
                                -10.0 - (i / 16) as f32 * 4.0,
                                0.0,
                            ],
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY2D.into(),
                        json!(RigidBody2d {
                            kind: BodyKind2d::Fixed,
                            ..Default::default()
                        }),
                    ),
                    (COLLIDER2D.into(), json!(Collider2d::default())),
                ]),
            },
        );
    }
    for i in 0..64usize {
        let id = format!("55530000-0000-4000-8000-{i:012}");
        entities.insert(
            id,
            EntityDef {
                label: format!("Sleeper2d {i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [
                                (i % 8) as f32 * 4.0 + 40.0,
                                (i / 8) as f32 * 4.0 + 40.0,
                                0.0,
                            ],
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY2D.into(),
                        json!(RigidBody2d {
                            kind: BodyKind2d::Dynamic,
                            gravity_scale: 0.0,
                            ..Default::default()
                        }),
                    ),
                    (COLLIDER2D.into(), json!(Collider2d::default())),
                ]),
            },
        );
    }
    for (id, pos) in [
        (SLEEP_IMPULSE, [0.0, 20.0, 0.0]),
        (SLEEP_TELEPORT, [10.0, 20.0, 0.0]),
        (SLEEP_COLLIDE, [20.0, 20.0, 0.0]),
        (PROJECTILE, [20.0, 0.0, 0.0]),
    ] {
        entities.insert(
            id.into(),
            EntityDef {
                label: id.into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: pos,
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY2D.into(),
                        json!(RigidBody2d {
                            kind: BodyKind2d::Dynamic,
                            gravity_scale: 0.0,
                            ..Default::default()
                        }),
                    ),
                    (COLLIDER2D.into(), json!(Collider2d::default())),
                ]),
            },
        );
    }
    for i in 0..4usize {
        let id = format!("55540000-0000-4000-8000-{i:012}");
        entities.insert(
            id,
            EntityDef {
                label: format!("Awake2d {i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [-25.0 - i as f32 * 5.0, 25.0, 0.0],
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY2D.into(),
                        json!(RigidBody2d {
                            kind: BodyKind2d::Dynamic,
                            gravity_scale: 0.0,
                            velocity: [0.0, 3.0],
                            ..Default::default()
                        }),
                    ),
                    (COLLIDER2D.into(), json!(Collider2d::default())),
                ]),
            },
        );
    }

    let scene = Scene {
        schema_version: 1,
        id: "55500000-0000-4000-8000-000000000000".into(),
        label: "Awake 2D physics wake and restore parity".into(),
        entities,
    };
    let make = || {
        let mut b = EngineBuilder::new();
        b.add_plugin(Physics2dPlugin).unwrap();
        b.build(scene.clone(), 55).unwrap()
    };

    let mut engine = make();
    engine.advance(160, InputState::default()).unwrap();
    for id in [SLEEP_IMPULSE, SLEEP_TELEPORT, SLEEP_COLLIDE] {
        assert!(
            crate::body_motion(engine.world(), id).unwrap().sleeping,
            "expected 2D {id} to be sleeping before wake stimulus"
        );
    }

    // 1. Wake-on-impulse
    let imp_gen = crate::body_motion(engine.world(), SLEEP_IMPULSE)
        .unwrap()
        .target
        .generation;
    engine = engine
        .edited_candidate(|w| {
            crate::queue_body_command(
                w,
                &EntityLifetime {
                    entity_id: SLEEP_IMPULSE.into(),
                    generation: imp_gen,
                },
                BodyCommand::Impulse {
                    impulse: [6.0, 0.0, 0.0],
                    point: None,
                },
            )?;
            Ok(())
        })
        .unwrap();
    engine.step(InputState::default()).unwrap();
    assert!(
        !crate::body_motion(engine.world(), SLEEP_IMPULSE)
            .unwrap()
            .sleeping
    );
    assert!(
        engine
            .world()
            .get::<Transform>(SLEEP_IMPULSE)
            .unwrap()
            .translation[0]
            > 0.01
    );
    assert!(
        engine
            .world()
            .get::<RigidBody2d>(SLEEP_IMPULSE)
            .unwrap()
            .velocity[0]
            > 1.0
    );

    // 2. Wake-on-teleport
    engine = engine
        .edited_candidate(|w| {
            let mut t = w.get::<Transform>(SLEEP_TELEPORT).unwrap().clone();
            t.translation = [14.5, 22.0, 0.0];
            w.insert(SLEEP_TELEPORT, t)
        })
        .unwrap();
    engine.step(InputState::default()).unwrap();
    assert_eq!(
        engine
            .world()
            .get::<Transform>(SLEEP_TELEPORT)
            .unwrap()
            .translation,
        [14.5, 22.0, 0.0]
    );
    let state = engine.world().resource::<PhysicsState>().unwrap();
    let link = state.links.get(SLEEP_TELEPORT).unwrap();
    let pos = state.world.bodies[link.body].translation();
    assert!((pos.x - 14.5).abs() < 1e-4);
    assert!((pos.y - 22.0).abs() < 1e-4);

    // 3. Wake-on-collision
    let proj_gen = crate::body_motion(engine.world(), PROJECTILE)
        .unwrap()
        .target
        .generation;
    engine = engine
        .edited_candidate(|w| {
            let mut t = w.get::<Transform>(PROJECTILE).unwrap().clone();
            t.translation = [20.0, 17.0, 0.0];
            w.insert(PROJECTILE, t)?;
            crate::queue_body_command(
                w,
                &EntityLifetime {
                    entity_id: PROJECTILE.into(),
                    generation: proj_gen,
                },
                BodyCommand::SetVelocity {
                    linear: [0.0, 15.0, 0.0],
                    angular: [0.0; 3],
                },
            )?;
            Ok(())
        })
        .unwrap();
    engine.advance(20, InputState::default()).unwrap();
    assert!(
        !crate::body_motion(engine.world(), SLEEP_COLLIDE)
            .unwrap()
            .sleeping
    );
    assert!(
        engine
            .world()
            .get::<Transform>(SLEEP_COLLIDE)
            .unwrap()
            .translation[1]
            > 20.1
    );

    // 4. fast_restore + JSON restore parity
    let fast_snap = engine.fast_snapshot().unwrap();
    let json_cp: engine_core::Checkpoint =
        serde_json::from_str(&serde_json::to_string(&engine.checkpoint().unwrap()).unwrap())
            .unwrap();
    let mut json_engine = make();
    json_engine.restore(json_cp).unwrap();
    let mut live_hashes = Vec::with_capacity(30);
    for _ in 0..30 {
        engine.step(InputState::default()).unwrap();
        json_engine.step(InputState::default()).unwrap();
        let h_live = engine.state_hash().unwrap();
        assert_eq!(h_live, json_engine.state_hash().unwrap());
        live_hashes.push(h_live);
    }
    let cp_live = engine.checkpoint().unwrap();
    assert_eq!(cp_live.checksum, json_engine.checkpoint().unwrap().checksum);

    engine.fast_restore(&fast_snap).unwrap();
    for expected_hash in &live_hashes {
        engine.step(InputState::default()).unwrap();
        assert_eq!(&engine.state_hash().unwrap(), expected_hash);
    }
    assert_eq!(cp_live.checksum, engine.checkpoint().unwrap().checksum);
}

#[test]
fn parallel_2d_character_and_top_down_exact_1t_mt_determinism() {
    use crate::{COLLIDER2D, Physics2dPlugin, RIGID_BODY2D};
    use engine_core::{EngineBuilder, InputState, Transform};
    use engine_model::{EntityDef, Scene};
    use serde_json::json;

    // Part A: 16 2D platformer characters (>= PARALLEL_CHARACTER_THRESHOLD2D = 8)
    let mut char_entities = BTreeMap::new();
    char_entities.insert(
        "55600000-0000-4000-8000-000000000000".into(),
        EntityDef {
            label: "Floor2d".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: [0.0, -1.0, 0.0],
                        scale: [200.0, 2.0, 1.0],
                        ..Default::default()
                    }),
                ),
                (
                    RIGID_BODY2D.into(),
                    json!(RigidBody2d {
                        kind: BodyKind2d::Fixed,
                        ..Default::default()
                    }),
                ),
                (COLLIDER2D.into(), json!(Collider2d::default())),
            ]),
        },
    );
    for i in 0..16usize {
        let id = format!("55610000-0000-4000-8000-{i:012}");
        let (x, vx, jump) = if i < 8 {
            let pair = i / 2;
            let side = if i % 2 == 0 { -0.65 } else { 0.65 };
            let v = if i % 2 == 0 { 4.0 } else { -4.0 };
            (side + pair as f32 * 6.0 - 15.0, v, false)
        } else {
            let k = i - 8;
            (
                15.0 + k as f32 * 4.0,
                if k % 2 == 0 { 3.0 } else { -2.5 },
                k % 3 == 0,
            )
        };
        char_entities.insert(
            id,
            EntityDef {
                label: format!("Char2d {i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [x, 1.0, 0.0],
                            scale: [0.8, 1.8, 1.0],
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY2D.into(),
                        json!(RigidBody2d {
                            kind: BodyKind2d::Kinematic,
                            lock_rotation: true,
                            ..Default::default()
                        }),
                    ),
                    (
                        COLLIDER2D.into(),
                        json!(Collider2d {
                            shape: ColliderShape2d::Capsule,
                            ..Default::default()
                        }),
                    ),
                    (
                        crate::CHARACTER_CONTROLLER2D.into(),
                        json!(crate::CharacterController2d::default()),
                    ),
                    (
                        crate::CHARACTER_MOTOR2D.into(),
                        json!(crate::CharacterMotor2d {
                            desired_velocity: vx,
                            jump,
                            ..Default::default()
                        }),
                    ),
                ]),
            },
        );
    }
    let char_scene = Scene {
        schema_version: 1,
        id: "55600000-0000-4000-8000-0000000000ff".into(),
        label: "Parallel 2D characters 1T vs MT".into(),
        entities: char_entities,
    };
    let make_char = || {
        let mut b = EngineBuilder::new();
        b.add_plugin(Physics2dPlugin).unwrap();
        b.build(char_scene.clone(), 201).unwrap()
    };
    let mut seq_char = make_char();
    let mut par_char = make_char();
    for _ in 0..25 {
        crate::character::set_force_sequential_character_sweeps(true);
        seq_char.step(InputState::default()).unwrap();
        crate::character::set_force_sequential_character_sweeps(false);
        par_char.step(InputState::default()).unwrap();
        assert_eq!(
            seq_char.state_hash().unwrap(),
            par_char.state_hash().unwrap()
        );
    }
    assert_eq!(
        seq_char.checkpoint().unwrap().checksum,
        par_char.checkpoint().unwrap().checksum
    );

    // Part B: 16 2D top-down actors (>= PARALLEL_TOP_DOWN_THRESHOLD2D = 8)
    let mut td_entities = BTreeMap::new();
    td_entities.insert(
        "55700000-0000-4000-8000-000000000000".into(),
        EntityDef {
            label: "Wall2d".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: [0.0, 4.0, 0.0],
                        scale: [40.0, 1.0, 1.0],
                        ..Default::default()
                    }),
                ),
                (
                    RIGID_BODY2D.into(),
                    json!(RigidBody2d {
                        kind: BodyKind2d::Fixed,
                        ..Default::default()
                    }),
                ),
                (COLLIDER2D.into(), json!(Collider2d::default())),
            ]),
        },
    );
    for i in 0..16usize {
        let id = format!("55710000-0000-4000-8000-{i:012}");
        let (pos, vel) = if i < 8 {
            let pair = i / 2;
            let side = if i % 2 == 0 { -0.7 } else { 0.7 };
            let vx = if i % 2 == 0 { 4.0 } else { -4.0 };
            ([side + pair as f32 * 5.0 - 7.5, 0.0, 0.0], [vx, 1.0])
        } else {
            let k = i - 8;
            (
                [(k % 4) as f32 * 5.0 - 7.5, -5.0 - (k / 4) as f32 * 4.0, 0.0],
                [2.0, 3.0],
            )
        };
        td_entities.insert(
            id,
            EntityDef {
                label: format!("TopDown {i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: pos,
                            scale: [0.8, 0.8, 1.0],
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY2D.into(),
                        json!(RigidBody2d {
                            kind: BodyKind2d::Kinematic,
                            lock_rotation: true,
                            ..Default::default()
                        }),
                    ),
                    (
                        COLLIDER2D.into(),
                        json!(Collider2d {
                            shape: ColliderShape2d::Circle,
                            ..Default::default()
                        }),
                    ),
                    (
                        crate::TOP_DOWN_CONTROLLER2D.into(),
                        json!(crate::TopDownController2d::default()),
                    ),
                    (
                        crate::TOP_DOWN_MOTOR2D.into(),
                        json!(crate::TopDownMotor2d {
                            desired_velocity: vel,
                            ..Default::default()
                        }),
                    ),
                ]),
            },
        );
    }
    let td_scene = Scene {
        schema_version: 1,
        id: "55700000-0000-4000-8000-0000000000ff".into(),
        label: "Parallel 2D top-down 1T vs MT".into(),
        entities: td_entities,
    };
    let make_td = || {
        let mut b = EngineBuilder::new();
        b.add_plugin(Physics2dPlugin).unwrap();
        b.build(td_scene.clone(), 202).unwrap()
    };
    let mut seq_td = make_td();
    let mut par_td = make_td();
    for _ in 0..25 {
        crate::top_down::set_force_sequential_top_down_sweeps(true);
        seq_td.step(InputState::default()).unwrap();
        crate::top_down::set_force_sequential_top_down_sweeps(false);
        par_td.step(InputState::default()).unwrap();
        assert_eq!(seq_td.state_hash().unwrap(), par_td.state_hash().unwrap());
    }
    assert_eq!(
        seq_td.checkpoint().unwrap().checksum,
        par_td.checkpoint().unwrap().checksum
    );
}

#[test]
fn persistent_2d_character_cache_and_bvh_top_down_match_cold_rebuild_bit_exact() {
    use crate::{
        BodyKind2d, CHARACTER_CONTROLLER2D, CHARACTER_MOTOR2D, CHARACTER_PLATFORM2D, COLLIDER2D,
        CharacterController2d, CharacterMotor2d, CharacterPlatform2d, Collider2d, ColliderShape2d,
        Physics2dPlugin, RIGID_BODY2D, RigidBody2d, TOP_DOWN_CONTROLLER2D, TOP_DOWN_MOTOR2D,
        TopDownController2d, TopDownMotor2d,
    };
    use engine_core::{EngineBuilder, SystemDescriptor, Transform};
    use engine_model::{EntityDef, Scene};
    use serde_json::json;

    // 1. Platformer scene with fixed floor, moving one-way & solid platforms, and 8 characters.
    let mut char_entities = BTreeMap::new();
    char_entities.insert(
        "61000000-0000-4000-8000-000000000001".into(),
        fixture::entity(
            [0., -0.5, 0.],
            [40., 1., 1.],
            BodyKind2d::Fixed,
            ColliderShape2d::Box,
        ),
    );
    let mut plat_solid = fixture::entity(
        [0., 1.2, 0.],
        [6., 0.4, 1.],
        BodyKind2d::Kinematic,
        ColliderShape2d::Box,
    );
    plat_solid.components.insert(
        RIGID_BODY2D.into(),
        json!(RigidBody2d {
            kind: BodyKind2d::Kinematic,
            velocity: [1.5, 0.3],
            lock_rotation: true,
            ..Default::default()
        }),
    );
    plat_solid.components.insert(
        CHARACTER_PLATFORM2D.into(),
        json!(CharacterPlatform2d {
            one_way: false,
            rotating: false,
        }),
    );
    char_entities.insert("61000000-0000-4000-8000-000000000002".into(), plat_solid);

    let mut plat_one_way = fixture::entity(
        [10., 1.5, 0.],
        [6., 0.3, 1.],
        BodyKind2d::Kinematic,
        ColliderShape2d::Box,
    );
    plat_one_way.components.insert(
        RIGID_BODY2D.into(),
        json!(RigidBody2d {
            kind: BodyKind2d::Kinematic,
            velocity: [-0.8, 0.2],
            lock_rotation: true,
            ..Default::default()
        }),
    );
    plat_one_way.components.insert(
        CHARACTER_PLATFORM2D.into(),
        json!(CharacterPlatform2d {
            one_way: true,
            rotating: false,
        }),
    );
    char_entities.insert("61000000-0000-4000-8000-000000000003".into(), plat_one_way);

    for i in 0..8usize {
        let pos = if i < 3 {
            [(i as f32 - 1.0) * 1.4, 2.5, 0.0]
        } else if i < 6 {
            [10.0 + ((i - 3) as f32 - 1.0) * 1.4, 2.8, 0.0]
        } else {
            [-10.0 + (i - 6) as f32 * 2.0, 1.1, 0.0]
        };
        let mut actor = fixture::entity(
            pos,
            [0.8, 1.6, 1.],
            BodyKind2d::Kinematic,
            ColliderShape2d::Capsule,
        );
        actor.components.insert(
            RIGID_BODY2D.into(),
            json!(RigidBody2d {
                kind: BodyKind2d::Kinematic,
                lock_rotation: true,
                ..Default::default()
            }),
        );
        actor.components.insert(
            CHARACTER_CONTROLLER2D.into(),
            json!(CharacterController2d::default()),
        );
        actor.components.insert(
            CHARACTER_MOTOR2D.into(),
            json!(CharacterMotor2d {
                desired_velocity: if i % 2 == 0 { 1.4 } else { -1.1 },
                ..Default::default()
            }),
        );
        char_entities.insert(format!("61000000-0000-4000-8000-0000000001{i:02}"), actor);
    }
    let char_scene = Scene {
        schema_version: 1,
        id: "61000000-0000-4000-9000-000000000000".into(),
        label: "2D Persistent CharacterQueryCache2d Parity".into(),
        entities: char_entities,
    };
    let make_char = |force_cold: bool| {
        fn clear_char(w: &mut EngineWorld, _: &engine_core::TickContext) -> Result<(), String> {
            if let Some(s) = w.resource_mut::<PhysicsState>() {
                s.invalidate_character_cache();
            }
            Ok(())
        }
        fn noop(_: &mut EngineWorld, _: &engine_core::TickContext) -> Result<(), String> {
            Ok(())
        }
        let mut b = EngineBuilder::new();
        b.add_plugin(Physics2dPlugin).unwrap();
        b.add_system(
            SystemDescriptor::new("test.char_cache_mode_2d")
                .before("physics2d.step")
                .writes(PHYSICS2D_STATE),
            if force_cold { clear_char } else { noop },
        )
        .unwrap();
        b.build(char_scene.clone(), 61).unwrap()
    };
    let mut warm_c = make_char(false);
    let mut cold_c = make_char(true);
    for tick in 0..35 {
        warm_c.step(InputState::default()).unwrap();
        cold_c.step(InputState::default()).unwrap();
        assert!(
            warm_c
                .world()
                .resource::<PhysicsState>()
                .unwrap()
                .character_cache
                .is_some()
        );
        assert_eq!(
            warm_c.state_hash().unwrap(),
            cold_c.state_hash().unwrap(),
            "2D persistent CharacterQueryCache2d diverged at tick {tick}"
        );
    }
    assert_eq!(
        warm_c.checkpoint().unwrap().checksum,
        cold_c.checkpoint().unwrap().checksum
    );

    // 2. Top-down BVH scene with coincident equal-distance ties, initial overlap, and 8 agents.
    let mut td_entities = BTreeMap::new();
    let tie_a = "62000000-0000-4000-8000-000000000001";
    let tie_b = "62000000-0000-4000-8000-000000000002";
    td_entities.insert(
        tie_a.into(),
        fixture::entity(
            [4., 0., 0.],
            [1., 4., 1.],
            BodyKind2d::Fixed,
            ColliderShape2d::Box,
        ),
    );
    td_entities.insert(
        tie_b.into(),
        fixture::entity(
            [4., 0., 0.],
            [1., 4., 1.],
            BodyKind2d::Fixed,
            ColliderShape2d::Box,
        ),
    );
    // Scattered obstacles so BVH has multiple levels.
    for i in 0..24usize {
        let id = format!("62000000-0000-4000-8000-0000000002{i:02}");
        let x = (i % 6) as f32 * 4.0 - 10.0;
        let y = (i / 6) as f32 * 4.0 + 4.0;
        td_entities.insert(
            id,
            fixture::entity(
                [x, y, 0.],
                [1., 1., 1.],
                BodyKind2d::Fixed,
                ColliderShape2d::Box,
            ),
        );
    }
    for i in 0..8usize {
        let id = format!("62000000-0000-4000-8000-0000000003{i:02}");
        let (pos, vel) = if i == 0 {
            ([2.0, 0.0, 0.0], [5.0, 0.0]) // hits coincident tie_a / tie_b -> must pick tie_a!
        } else {
            ([-8.0 + i as f32 * 2.5, 6.0, 0.0], [2.0, 1.5])
        };
        td_entities.insert(
            id,
            EntityDef {
                label: format!("TD {i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: pos,
                            scale: [0.8, 0.8, 1.0],
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY2D.into(),
                        json!(RigidBody2d {
                            kind: BodyKind2d::Kinematic,
                            lock_rotation: true,
                            ..Default::default()
                        }),
                    ),
                    (
                        COLLIDER2D.into(),
                        json!(Collider2d {
                            shape: ColliderShape2d::Circle,
                            ..Default::default()
                        }),
                    ),
                    (
                        TOP_DOWN_CONTROLLER2D.into(),
                        json!(TopDownController2d::default()),
                    ),
                    (
                        TOP_DOWN_MOTOR2D.into(),
                        json!(TopDownMotor2d {
                            desired_velocity: vel,
                            ..Default::default()
                        }),
                    ),
                ]),
            },
        );
    }
    let td_scene = Scene {
        schema_version: 1,
        id: "62000000-0000-4000-9000-000000000000".into(),
        label: "2D Persistent BVH TopDown Parity".into(),
        entities: td_entities,
    };
    let make_td = |force_cold: bool| {
        fn clear_td(w: &mut EngineWorld, _: &engine_core::TickContext) -> Result<(), String> {
            if let Some(s) = w.resource_mut::<PhysicsState>() {
                s.invalidate_top_down_cache();
            }
            Ok(())
        }
        fn noop(_: &mut EngineWorld, _: &engine_core::TickContext) -> Result<(), String> {
            Ok(())
        }
        let mut b = EngineBuilder::new();
        b.add_plugin(Physics2dPlugin).unwrap();
        b.add_system(
            SystemDescriptor::new("test.td_cache_mode_2d")
                .before("physics2d.step")
                .writes(PHYSICS2D_STATE),
            if force_cold { clear_td } else { noop },
        )
        .unwrap();
        b.build(td_scene.clone(), 62).unwrap()
    };
    let mut warm_td = make_td(false);
    let mut cold_td = make_td(true);
    let mut saw_tie_hit = false;
    for tick in 0..35 {
        warm_td.step(InputState::default()).unwrap();
        cold_td.step(InputState::default()).unwrap();
        assert!(
            warm_td
                .world()
                .resource::<PhysicsState>()
                .unwrap()
                .top_down_cache
                .is_some()
        );
        let receipt = warm_td
            .world()
            .get::<TopDownMotor2d>("62000000-0000-4000-8000-000000000300")
            .unwrap()
            .receipt
            .as_ref()
            .unwrap();
        if !receipt.hits.is_empty() {
            assert_eq!(
                receipt.hits[0], tie_a,
                "equal-distance tie must resolve to ascending UUID tie_a"
            );
            saw_tie_hit = true;
        }
        assert_eq!(
            warm_td.state_hash().unwrap(),
            cold_td.state_hash().unwrap(),
            "2D persistent TopDownQueryCache2d diverged at tick {tick}"
        );
    }
    assert!(saw_tie_hit, "expected agent 0 to hit coincident wall tie");
    assert_eq!(
        warm_td.checkpoint().unwrap().checksum,
        cold_td.checkpoint().unwrap().checksum
    );
}

#[test]
fn integer_event_handler_2d_contacts_and_sensors_match_full_scan_and_serde_wire_format() {
    use crate::{
        BodyKind2d, COLLIDER2D, Collider2d, ColliderShape2d, Physics2dPlugin, RIGID_BODY2D,
        RigidBody2d,
    };
    use engine_core::{EngineBuilder, SystemDescriptor, Transform};
    use engine_model::{EntityDef, Scene};
    use serde_json::json;

    const FLOOR: &str = "63000000-0000-4000-8000-000000000001";
    const SENSOR: &str = "63000000-0000-4000-8000-000000000002";
    const DESPAWN_ME: &str = "63000000-0000-4000-8000-000000000003";
    const SPAWN_ME: &str = "63000000-0000-4000-8000-000000000099";

    let make_box =
        |pos: [f32; 2], scale: [f32; 2], kind: BodyKind2d, sensor: bool, vel: [f32; 2]| EntityDef {
            label: "Box2D".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: [pos[0], pos[1], 0.],
                        scale: [scale[0], scale[1], 1.],
                        ..Default::default()
                    }),
                ),
                (
                    RIGID_BODY2D.into(),
                    json!(RigidBody2d {
                        kind,
                        velocity: vel,
                        ..Default::default()
                    }),
                ),
                (
                    COLLIDER2D.into(),
                    json!(Collider2d {
                        shape: ColliderShape2d::Box,
                        sensor,
                        ..Default::default()
                    }),
                ),
            ]),
        };

    let mut entities = BTreeMap::from([
        (
            FLOOR.into(),
            make_box([0., -0.5], [30., 1.], BodyKind2d::Fixed, false, [0.; 2]),
        ),
        (
            SENSOR.into(),
            make_box([0., 1.5], [5., 2.], BodyKind2d::Fixed, true, [0.; 2]),
        ),
        (
            DESPAWN_ME.into(),
            make_box([-1.5, 0.55], [1., 1.], BodyKind2d::Dynamic, false, [0.; 2]),
        ),
    ]);
    for i in 0..8usize {
        let id = format!("63000000-0000-4000-8000-00000000001{i}");
        entities.insert(
            id,
            make_box(
                [0., 0.55 + i as f32 * 1.02],
                [1., 1.],
                BodyKind2d::Dynamic,
                false,
                [0.; 2],
            ),
        );
    }
    entities.insert(
        "63000000-0000-4000-8000-000000000020".into(),
        make_box([6., 1.5], [1., 1.], BodyKind2d::Dynamic, false, [-6., 0.]),
    );
    let scene = Scene {
        schema_version: 1,
        id: "63000000-0000-4000-9000-000000000000".into(),
        label: "2D EventHandler vs Full Scan Contact Parity".into(),
        entities,
    };

    let make = |force_full_scan: bool| {
        fn force_scan(w: &mut EngineWorld, _: &engine_core::TickContext) -> Result<(), String> {
            if let Some(s) = w.resource_mut::<PhysicsState>() {
                s.contacts_synced_live = false;
            }
            Ok(())
        }
        fn noop(_: &mut EngineWorld, _: &engine_core::TickContext) -> Result<(), String> {
            Ok(())
        }
        let mut b = EngineBuilder::new();
        b.add_plugin(Physics2dPlugin).unwrap();
        b.add_system(
            SystemDescriptor::new("test.contact_scan_mode_2d")
                .before("physics2d.step")
                .writes(PHYSICS2D_STATE),
            if force_full_scan { force_scan } else { noop },
        )
        .unwrap();
        b.build(scene.clone(), 63).unwrap()
    };

    let mut event_driven = make(false);
    let mut full_scan = make(true);
    let mut saw_started = false;
    let mut saw_ended = false;
    let mut saw_sensor_enter = false;

    for tick in 0..100u32 {
        if tick == 45 {
            let mutate = |w: &mut EngineWorld| {
                w.despawn(DESPAWN_ME)?;
                w.spawn_batch(BTreeMap::from([(
                    SPAWN_ME.into(),
                    make_box([0., 3.5], [1., 1.], BodyKind2d::Dynamic, false, [0., -2.]),
                )]))?;
                Ok(())
            };
            event_driven = event_driven.edited_candidate(mutate).unwrap();
            full_scan = full_scan.edited_candidate(mutate).unwrap();
        }
        event_driven.step(InputState::default()).unwrap();
        full_scan.step(InputState::default()).unwrap();
        let ev_a = event_driven.world().events();
        let ev_b = full_scan.world().events();
        assert_eq!(
            ev_a, ev_b,
            "2D contact/sensor events diverged at tick {tick}"
        );
        for ev in ev_a {
            saw_started |= ev.kind == "physics2d.collision.started";
            saw_ended |= ev.kind == "physics2d.collision.ended";
            saw_sensor_enter |= ev.kind == "physics2d.sensor.entered";
        }
        let pa = event_driven.world().resource::<PhysicsState>().unwrap();
        let pb = full_scan.world().resource::<PhysicsState>().unwrap();
        assert_eq!(
            pa.contacts, pb.contacts,
            "2D contacts diverged at tick {tick}"
        );
        assert_eq!(pa.sensors, pb.sensors, "2D sensors diverged at tick {tick}");
        assert_eq!(
            event_driven.state_hash().unwrap(),
            full_scan.state_hash().unwrap(),
            "2D state_hash diverged at tick {tick}"
        );
    }
    assert!(
        saw_started && saw_ended,
        "expected 2D collision.started and ended"
    );
    assert!(saw_sensor_enter, "expected 2D sensor.entered");

    let cp_a = event_driven.checkpoint().unwrap();
    let cp_b = full_scan.checkpoint().unwrap();
    assert_eq!(cp_a, cp_b);
    let contacts_json = &cp_a.resources[PHYSICS2D_STATE]["contacts"];
    let decoded: std::collections::BTreeSet<(String, String)> =
        serde_json::from_value(contacts_json.clone()).unwrap();
    assert_eq!(serde_json::to_value(&decoded).unwrap(), *contacts_json);
    assert!(!decoded.is_empty());

    // Tampered unordered pair must fail restore atomically.
    let mut bad_cp = cp_a.clone();
    bad_cp.resources.get_mut(PHYSICS2D_STATE).unwrap()["contacts"] = json!([[SPAWN_ME, FLOOR]]);
    resign(&mut bad_cp);
    assert!(event_driven.restore(bad_cp).is_err());
}
