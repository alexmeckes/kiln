use super::*;
use crate::checked_encoders::*;
use crate::live_guards::SAFE_WIRE_U64;
use engine_core::EngineBuilder;
use std::collections::BTreeSet;

fn assert_wire_parity<T: serde::Serialize>(
    name: &str,
    value: &T,
    encode: fn(&T, &str) -> Result<serde_json::Value, String>,
) {
    let expected = serde_json::to_value(value).unwrap();
    let actual = encode(value, name).unwrap();
    assert_eq!(actual, expected, "JSON mismatch for {name}");
    assert_eq!(
        engine_core::canonical_hash(&actual).unwrap(),
        engine_core::canonical_hash(value).unwrap(),
        "canonical_hash mismatch for {name}"
    );
}

#[test]
fn physics2d_checked_encoders_match_generic_json_and_canonical_hash() {
    for body in [
        RigidBody2d::default(),
        RigidBody2d {
            kind: BodyKind2d::Kinematic,
            mass: 4.5,
            velocity: [-0.0, 12.25],
            angular_velocity: -3.5,
            gravity_scale: 0.0,
            lock_rotation: true,
        },
        RigidBody2d {
            kind: BodyKind2d::Fixed,
            ..Default::default()
        },
    ] {
        assert_wire_parity(RIGID_BODY2D, &body, encode_rigid_body2d_checked);
    }

    for collider in [
        Collider2d::default(),
        Collider2d {
            shape: ColliderShape2d::Polygon,
            vertices: vec![[0.0, 0.0], [1.0, 0.0], [0.5, 1.0]],
            parts: vec![],
            sensor: true,
            friction: 0.25,
            restitution: 0.8,
            memberships: 3,
            filter: 7,
        },
        Collider2d {
            shape: ColliderShape2d::Compound,
            vertices: vec![],
            parts: vec![
                ColliderPart2d {
                    shape: ConvexShape2d::Box { size: [1.0, 2.0] },
                    translation: [0.5, -0.5],
                    rotation: 0.25,
                },
                ColliderPart2d {
                    shape: ConvexShape2d::Circle { diameter: 1.5 },
                    translation: [0.0, 0.0],
                    rotation: 0.0,
                },
                ColliderPart2d {
                    shape: ConvexShape2d::Capsule { size: [0.5, 1.5] },
                    translation: [-1.0, 1.0],
                    rotation: -0.5,
                },
                ColliderPart2d {
                    shape: ConvexShape2d::Polygon {
                        vertices: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
                    },
                    translation: [0.0, 0.0],
                    rotation: 0.0,
                },
            ],
            sensor: false,
            friction: 0.6,
            restitution: 0.0,
            memberships: u32::MAX,
            filter: u32::MAX,
        },
    ] {
        assert_wire_parity(COLLIDER2D, &collider, encode_collider2d_checked);
    }

    let controller = TopDownController2d {
        max_speed: 8.5,
        skin_width: 0.03,
        max_slide_iterations: 6,
    };
    assert_wire_parity(
        TOP_DOWN_CONTROLLER2D,
        &controller,
        encode_top_down_controller2d_checked,
    );

    let receipt = TopDownReceipt2d {
        tick: 42,
        intent_mode: TopDownIntentMode2d::Once,
        start_position: [1.0, 2.0],
        end_position: [1.5, 2.0],
        requested_translation: [1.0, 0.0],
        applied_translation: [0.5, 0.0],
        blocked: true,
        started_overlapping: false,
        iteration_limit_reached: false,
        hits: vec!["a".into(), "b".into()],
        hits_truncated: false,
    };
    for motor in [
        TopDownMotor2d::default(),
        TopDownMotor2d {
            desired_velocity: [3.0, -4.0],
            intent_mode: TopDownIntentMode2d::Once,
            receipt: Some(receipt.clone()),
        },
    ] {
        assert_wire_parity(TOP_DOWN_MOTOR2D, &motor, encode_top_down_motor2d_checked);
    }

    let agent = NavigationAgent2d {
        grid: "10000000-0000-4000-8000-000000000001".into(),
        destination: Some([4.5, -2.5]),
        speed: 3.5,
        arrival_radius: 0.1,
        enabled: true,
        excluded_cells: BTreeSet::from([[1, 2], [3, 4]]),
        max_cost: 5000,
        blocked_timeout_ticks: 60,
        replan_interval_ticks: 15,
        max_replans: 2,
    };
    assert_wire_parity(
        NAVIGATION_AGENT2D,
        &NavigationAgent2d::default(),
        encode_navigation_agent2d_checked,
    );
    assert_wire_parity(
        NAVIGATION_AGENT2D,
        &agent,
        encode_navigation_agent2d_checked,
    );

    let populated_state = NavigationAgentState2d {
        admitted_tick: 10,
        request: NavigationRequestState2d {
            kind: Some(NavigationRequestKind2d::MoveTo),
            revision: 3,
            sampled_revision: 2,
            submitted_tick: Some(9),
        },
        status: NavigationStatus2d::Following,
        reason: NavigationReason2d::Following,
        route: Some(engine_features::NavigationRouteResult2d {
            source_hash: "abc".into(),
            preparation_hash: "def".into(),
            query: engine_features::NavigationQuery2d {
                start: [0.0, 0.0],
                goal: [4.5, -2.5],
                profile: engine_features::NavigationProfile2d {
                    radius: 0.4,
                    skin_width: 0.02,
                },
                excluded_cells: BTreeSet::from([[1, 2]]),
                max_cost: 5000,
            },
            status: engine_features::NavigationRouteStatus2d::Found,
            reason: "ok".into(),
            route: Some(engine_features::NavigationRoute2d {
                cells: vec![[0, 0], [1, 0]],
                waypoints: vec![[0.0, 0.0], [1.0, 0.0]],
                cost: 10,
            }),
        }),
        waypoint: 1,
        planned_tick: Some(10),
        replan_count: 1,
        blocked_ticks: 0,
        sample: Some(NavigationSample2d {
            tick: 11,
            request_revision: 3,
            source_hash: "abc".into(),
            preparation_hash: "def".into(),
            settings: agent.clone(),
            profile: engine_features::NavigationProfile2d {
                radius: 0.4,
                skin_width: 0.02,
            },
            controller: controller.clone(),
            start: [0.0, 0.0],
            target: Some([1.0, 0.0]),
            velocity: [2.0, 0.0],
            requested_translation: [0.03, 0.0],
            crowd: Some(NavigationCrowdSample2d {
                owner: "owner".into(),
                policy: NavigationCrowd2d {
                    neighbor_distance: 2.5,
                    horizon_ticks: 30,
                    priority: -5,
                },
                neighbors: vec![NavigationNeighbor2d {
                    entity: "nbr".into(),
                    position: [1.0, 1.0],
                    velocity: [0.0, -1.0],
                    radius: 0.4,
                    priority: 2,
                }],
                clear: [true, false, true, true, true, false, true, true, true],
            }),
        }),
        last_motion: Some(receipt),
    };
    assert_wire_parity(
        NAVIGATION_AGENT_STATE2D,
        &NavigationAgentState2d::default(),
        encode_navigation_agent_state2d_checked,
    );
    assert_wire_parity(
        NAVIGATION_AGENT_STATE2D,
        &populated_state,
        encode_navigation_agent_state2d_checked,
    );

    // Non-finite floats serialize to Value::Null (matching serde_json::to_value),
    // while integers exceeding JS SAFE_INTEGER fail with the exact wire error.
    let nan_body = RigidBody2d {
        mass: f32::NAN,
        ..Default::default()
    };
    assert_eq!(
        encode_rigid_body2d_checked(&nan_body, RIGID_BODY2D).unwrap(),
        serde_json::to_value(&nan_body).unwrap()
    );
    let unsafe_state = NavigationAgentState2d {
        admitted_tick: SAFE_WIRE_U64 + 1,
        ..Default::default()
    };
    assert!(
        encode_navigation_agent_state2d_checked(&unsafe_state, NAVIGATION_AGENT_STATE2D).is_err()
    );
}

#[test]
fn live_physics2d_validators_withhold_json_and_still_catch_authority_and_nav_errors() {
    let mut builder = EngineBuilder::new();
    builder
        .add_plugin(engine_features::FeaturesTypesPlugin)
        .unwrap();
    builder.add_plugin(Physics2dTypesPlugin).unwrap();
    let present = BTreeSet::from([
        engine_model::TRANSFORM,
        RIGID_BODY2D,
        COLLIDER2D,
        TOP_DOWN_CONTROLLER2D,
        TOP_DOWN_MOTOR2D,
        NAVIGATION_AGENT2D,
        NAVIGATION_AGENT_STATE2D,
    ]);
    let withheld = builder
        .model_registry()
        .runtime_validation_components(&present);
    for name in present {
        assert!(
            withheld.contains(name),
            "{name} should be withheld from JSON projection during live validation"
        );
    }

    let grid_id = "10000000-0000-4000-8000-000000000001";
    let actor_id = "10000000-0000-4000-8000-000000000002";
    let scene = engine_model::Scene {
        schema_version: 1,
        id: "10000000-0000-4000-8000-000000000000".into(),
        label: "Withheld 2D physics".into(),
        entities: std::collections::BTreeMap::from([
            (
                grid_id.into(),
                engine_model::EntityDef {
                    label: "Grid".into(),
                    parent: None,
                    components: std::collections::BTreeMap::from([
                        (
                            engine_features::GRID_MAP.into(),
                            serde_json::json!(engine_features::GridMap {
                                width: 4,
                                height: 4,
                                costs: vec![1; 16],
                            }),
                        ),
                        (
                            engine_features::NAVIGATION_GRID2D.into(),
                            serde_json::json!(engine_features::NavigationGrid2d {
                                origin: [0.0, 0.0],
                                cell_size: [1.0, 1.0],
                            }),
                        ),
                    ]),
                },
            ),
            (
                actor_id.into(),
                engine_model::EntityDef {
                    label: "Actor".into(),
                    parent: None,
                    components: std::collections::BTreeMap::from([
                        (
                            engine_model::TRANSFORM.into(),
                            serde_json::json!(engine_core::Transform {
                                translation: [1.5, 1.5, 0.0],
                                scale: [0.5, 0.5, 1.0],
                                ..Default::default()
                            }),
                        ),
                        (
                            RIGID_BODY2D.into(),
                            serde_json::json!(RigidBody2d {
                                kind: BodyKind2d::Kinematic,
                                lock_rotation: true,
                                ..Default::default()
                            }),
                        ),
                        (
                            COLLIDER2D.into(),
                            serde_json::json!(Collider2d {
                                shape: ColliderShape2d::Circle,
                                ..Default::default()
                            }),
                        ),
                        (
                            TOP_DOWN_CONTROLLER2D.into(),
                            serde_json::json!(TopDownController2d {
                                max_speed: 6.0,
                                skin_width: 0.02,
                                max_slide_iterations: 4,
                            }),
                        ),
                        (
                            TOP_DOWN_MOTOR2D.into(),
                            serde_json::json!(TopDownMotor2d::default()),
                        ),
                        (
                            NAVIGATION_AGENT2D.into(),
                            serde_json::json!(NavigationAgent2d {
                                grid: grid_id.into(),
                                speed: 3.0,
                                ..Default::default()
                            }),
                        ),
                    ]),
                },
            ),
        ]),
    };
    let engine = builder.build(scene, 0).unwrap();

    // Non-circle top-down collider must still fail physics2d_authority while live-withheld.
    let err = engine
        .edited_candidate(|world| {
            world.insert(
                actor_id,
                Collider2d {
                    shape: ColliderShape2d::Box,
                    ..Default::default()
                },
            )
        })
        .err()
        .expect("box collider with top-down controller must fail physics2d_authority");
    assert!(err.contains("physics2d_authority"), "{err}");

    // Navigation agent speed exceeding controller max_speed must still fail navigation2d_motor.
    let err = engine
        .edited_candidate(|world| {
            let mut agent = world.get::<NavigationAgent2d>(actor_id).unwrap().clone();
            agent.speed = 9.0;
            world.insert(actor_id, agent)
        })
        .err()
        .expect("speed > max_speed must fail navigation2d_motor");
    assert!(err.contains("navigation2d_motor"), "{err}");
    assert_eq!(
        engine.state_hash().unwrap(),
        engine.snapshot().unwrap().state_hash
    );
}

#[test]
fn watched_physics2d_catches_invalid_rotation_scale_character_and_parent_on_exact_tick() {
    use engine_core::{InputState, SystemDescriptor, Transform};
    use engine_model::{EntityDef, Scene};
    use serde_json::json;
    use std::collections::BTreeMap;

    fn uuid(n: u32) -> String {
        format!("c4000000-0000-4000-8000-{n:012}")
    }

    fn legacy_validate(world: &engine_core::EngineWorld) -> Result<(), String> {
        let scene = world.scene()?;
        let diags = scene.validate_with_registry(world.model_registry());
        if diags.is_empty() {
            Ok(())
        } else {
            Err(serde_json::to_string(&diags).unwrap())
        }
    }

    let base_scene = Scene {
        schema_version: 1,
        id: "c4000000-0000-4000-8000-ffffffffffff".into(),
        label: "Watched2DRegression".into(),
        entities: BTreeMap::from([
            (
                uuid(1),
                EntityDef {
                    label: "Floor2d".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [0.0, -3.0, 0.0],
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
            ),
            (
                uuid(2),
                EntityDef {
                    label: "MovingCircle2d".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [0.0, 2.0, 0.0],
                                scale: [1.0, 1.0, 1.0],
                                ..Default::default()
                            }),
                        ),
                        (
                            RIGID_BODY2D.into(),
                            json!(RigidBody2d {
                                kind: BodyKind2d::Dynamic,
                                gravity_scale: 0.0,
                                velocity: [2.0, 0.0],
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
                    ]),
                },
            ),
        ]),
    };

    // 1. Non-Z rotation on tick 3 is caught immediately with bit-identical diagnostic.
    let mut b = EngineBuilder::new();
    b.add_plugin(Physics2dPlugin).unwrap();
    b.add_system(
        SystemDescriptor::new("bad_rot_2d").after("physics2d.step"),
        |world, ctx| {
            if ctx.tick == 3 {
                world.get_mut::<Transform>(&uuid(2)).unwrap().rotation =
                    glam::Quat::from_rotation_x(0.4).to_array();
            }
            Ok(())
        },
    )
    .unwrap();
    let mut engine = b.build(base_scene.clone(), 1).unwrap();
    for _ in 0..3 {
        engine.step(InputState::default()).unwrap();
        assert_eq!(
            engine.state_hash().unwrap(),
            engine.snapshot().unwrap().state_hash
        );
    }
    let err = engine.step(InputState::default()).unwrap_err();
    assert!(
        err.contains("physics2d_authority"),
        "unexpected error: {err}"
    );
    assert_eq!(Err(err), legacy_validate(engine.world()));

    // 2. Non-uniform XY scale on a 2D circle collider is caught immediately on tick 3.
    let mut b = EngineBuilder::new();
    b.add_plugin(Physics2dPlugin).unwrap();
    b.add_system(
        SystemDescriptor::new("bad_circle_scale_2d").after("physics2d.step"),
        |world, ctx| {
            if ctx.tick == 3 {
                world.get_mut::<Transform>(&uuid(2)).unwrap().scale = [1.0, 2.0, 1.0];
            }
            Ok(())
        },
    )
    .unwrap();
    let mut engine = b.build(base_scene.clone(), 2).unwrap();
    for _ in 0..3 {
        engine.step(InputState::default()).unwrap();
    }
    let err = engine.step(InputState::default()).unwrap_err();
    assert!(
        err.contains("physics2d_authority"),
        "unexpected error: {err}"
    );
    assert_eq!(Err(err), legacy_validate(engine.world()));

    // 3. 2D character: unlocking rotation on RigidBody2d on tick 3 is caught immediately.
    let mut char_scene = base_scene.clone();
    char_scene.entities.insert(
        uuid(10),
        EntityDef {
            label: "Char2d".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: [3.0, 1.0, 0.0],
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
                    CHARACTER_CONTROLLER2D.into(),
                    json!(CharacterController2d::default()),
                ),
                (
                    CHARACTER_MOTOR2D.into(),
                    json!(CharacterMotor2d {
                        desired_velocity: 2.0,
                        ..Default::default()
                    }),
                ),
            ]),
        },
    );
    let mut b = EngineBuilder::new();
    b.add_plugin(Physics2dPlugin).unwrap();
    b.add_system(
        SystemDescriptor::new("bad_char_unlock_2d").after("physics2d.step"),
        |world, ctx| {
            if ctx.tick == 3 {
                world
                    .get_mut::<RigidBody2d>(&uuid(10))
                    .unwrap()
                    .lock_rotation = false;
            }
            Ok(())
        },
    )
    .unwrap();
    let mut engine = b.build(char_scene, 3).unwrap();
    for _ in 0..3 {
        engine.step(InputState::default()).unwrap();
    }
    let err = engine.step(InputState::default()).unwrap_err();
    assert!(
        err.contains("physics2d_authority"),
        "unexpected error: {err}"
    );
    assert_eq!(Err(err), legacy_validate(engine.world()));

    // 4. Parent anchor non-uniform XY scale above a RigidBody2d is caught immediately.
    let mut parented_scene = base_scene;
    parented_scene.entities.insert(
        uuid(99),
        EntityDef {
            label: "Anchor2d".into(),
            parent: None,
            components: BTreeMap::from([(
                "engine.transform3d@1".into(),
                json!(Transform::default()),
            )]),
        },
    );
    parented_scene.entities.get_mut(&uuid(2)).unwrap().parent = Some(uuid(99));
    let mut b = EngineBuilder::new();
    b.add_plugin(Physics2dPlugin).unwrap();
    b.add_system(
        SystemDescriptor::new("bad_parent_2d").after("physics2d.step"),
        |world, ctx| {
            if ctx.tick == 3 {
                world.get_mut::<Transform>(&uuid(99)).unwrap().scale = [1.0, 2.0, 1.0];
            }
            Ok(())
        },
    )
    .unwrap();
    let mut engine = b.build(parented_scene, 4).unwrap();
    for _ in 0..3 {
        engine.step(InputState::default()).unwrap();
    }
    let err = engine.step(InputState::default()).unwrap_err();
    assert!(
        err.contains("physics2d_authority"),
        "unexpected error: {err}"
    );
    assert_eq!(Err(err), legacy_validate(engine.world()));
}

#[test]
fn dirty_driven_reconcile_2d_and_motor_publish_match_forced_full_reconcile_bit_exact() {
    use engine_core::InputState;
    use engine_model::{EntityDef, Scene};
    use serde_json::json;
    use std::collections::BTreeMap;

    let uuid = |n: u32| format!("20000000-0000-4000-8000-{n:012}");
    let floor_id = uuid(1);
    let dyn_ball_id = uuid(2);
    let locked_box_id = uuid(3);
    let char_id = uuid(4);
    let top_down_id = uuid(5);

    let scene = Scene {
        schema_version: 1,
        id: uuid(0),
        label: "2D dirty reconcile parity".into(),
        entities: BTreeMap::from([
            (
                floor_id.clone(),
                EntityDef {
                    label: "Floor".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(engine_core::Transform {
                                translation: [0.0, -0.5, 0.0],
                                scale: [30.0, 1.0, 1.0],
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
            ),
            (
                dyn_ball_id.clone(),
                EntityDef {
                    label: "Ball".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(engine_core::Transform {
                                translation: [-2.0, 4.0, 0.0],
                                ..Default::default()
                            }),
                        ),
                        (RIGID_BODY2D.into(), json!(RigidBody2d::default())),
                        (
                            COLLIDER2D.into(),
                            json!(Collider2d {
                                shape: ColliderShape2d::Circle,
                                ..Default::default()
                            }),
                        ),
                        (
                            PHYSICS_MATERIAL.into(),
                            json!(PhysicsMaterial2d {
                                friction: Some(0.5),
                                restitution: Some(0.4),
                                ..Default::default()
                            }),
                        ),
                    ]),
                },
            ),
            (
                locked_box_id.clone(),
                EntityDef {
                    label: "LockedBox".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(engine_core::Transform {
                                translation: [2.0, 3.0, 0.0],
                                ..Default::default()
                            }),
                        ),
                        (RIGID_BODY2D.into(), json!(RigidBody2d::default())),
                        (COLLIDER2D.into(), json!(Collider2d::default())),
                        (
                            BODY_MOTION_SETTINGS.into(),
                            json!(BodyMotionSettings2d {
                                lock_translation: [true, false, false],
                                ..Default::default()
                            }),
                        ),
                    ]),
                },
            ),
            (
                char_id.clone(),
                EntityDef {
                    label: "Character".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(engine_core::Transform {
                                translation: [6.0, 1.5, 0.0],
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
                            CHARACTER_CONTROLLER2D.into(),
                            json!(CharacterController2d::default()),
                        ),
                        (
                            CHARACTER_MOTOR2D.into(),
                            json!(CharacterMotor2d {
                                desired_velocity: 1.5,
                                ..Default::default()
                            }),
                        ),
                    ]),
                },
            ),
            (
                top_down_id.clone(),
                EntityDef {
                    label: "TopDown".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(engine_core::Transform {
                                translation: [-6.0, 2.0, 0.0],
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
                                desired_velocity: [1.0, 0.5],
                                ..Default::default()
                            }),
                        ),
                    ]),
                },
            ),
        ]),
    };

    let make = || {
        let mut b = EngineBuilder::new();
        b.add_plugin(Physics2dPlugin).unwrap();
        b.build(scene.clone(), 99).unwrap()
    };

    simulation::set_force_full_reconcile(false);
    let mut fast = make();
    simulation::set_force_full_reconcile(true);
    let mut full = make();

    // Phase 1: Active motion (gravity + character motor + top-down motor) with zero external edits.
    simulation::reset_reconcile_counters();
    for _ in 0..40 {
        simulation::set_force_full_reconcile(false);
        fast.step(InputState::default()).unwrap();
        simulation::set_force_full_reconcile(true);
        full.step(InputState::default()).unwrap();
    }
    let (full_count, fast_skip_count) = simulation::reconcile_counters();
    assert_eq!(full_count, 40);
    assert_eq!(fast_skip_count, 40);
    assert_eq!(
        fast.snapshot().unwrap().state_hash,
        full.snapshot().unwrap().state_hash
    );
    assert_eq!(fast.checkpoint().unwrap(), full.checkpoint().unwrap());

    // Phase 2: External edits (velocity + material + motor intent + collision exception).
    let apply_edit = |eng: &mut engine_core::Engine| {
        let ball_lt = eng.world().entity_lifetime(&dyn_ball_id).unwrap();
        let box_lt = eng.world().entity_lifetime(&locked_box_id).unwrap();
        let next = eng
            .edited_candidate(|w| {
                w.get_mut::<RigidBody2d>(&dyn_ball_id).unwrap().velocity = [1.2, 3.0];
                w.insert(
                    &dyn_ball_id,
                    PhysicsMaterial2d {
                        friction: Some(0.15),
                        restitution: Some(0.85),
                        ..Default::default()
                    },
                )?;
                w.get_mut::<CharacterMotor2d>(&char_id)
                    .unwrap()
                    .desired_velocity = -2.0;
                w.get_mut::<TopDownMotor2d>(&top_down_id)
                    .unwrap()
                    .desired_velocity = [-0.5, 1.0];
                crate::collision_exceptions::add_collision_exception(w, &ball_lt, &box_lt)?;
                Ok(())
            })
            .unwrap();
        *eng = next;
    };
    simulation::set_force_full_reconcile(false);
    apply_edit(&mut fast);
    simulation::set_force_full_reconcile(true);
    apply_edit(&mut full);
    assert_eq!(fast.checkpoint().unwrap(), full.checkpoint().unwrap());

    // Phase 3: Step + fast_snapshot/fast_restore + full checkpoint restore + remove material/motor.
    for _ in 0..25 {
        simulation::set_force_full_reconcile(false);
        fast.step(InputState::default()).unwrap();
        simulation::set_force_full_reconcile(true);
        full.step(InputState::default()).unwrap();
    }
    let fast_snap = fast.fast_snapshot().unwrap();
    let full_snap = full.fast_snapshot().unwrap();
    for _ in 0..10 {
        simulation::set_force_full_reconcile(false);
        fast.step(InputState::default()).unwrap();
        simulation::set_force_full_reconcile(true);
        full.step(InputState::default()).unwrap();
    }
    simulation::set_force_full_reconcile(false);
    fast.fast_restore(&fast_snap).unwrap();
    simulation::set_force_full_reconcile(true);
    full.fast_restore(&full_snap).unwrap();

    let cp = fast.checkpoint().unwrap();
    let cp_roundtrip: engine_core::Checkpoint =
        serde_json::from_str(&serde_json::to_string(&cp).unwrap()).unwrap();
    simulation::set_force_full_reconcile(false);
    fast.restore(cp_roundtrip.clone()).unwrap();
    simulation::set_force_full_reconcile(true);
    full.restore(cp_roundtrip).unwrap();

    // Remove material and despawn character entity to verify removal bookkeeping.
    let remove_edits = |eng: &mut engine_core::Engine| {
        let next = eng
            .edited_candidate(|w| {
                w.remove_component::<PhysicsMaterial2d>(&dyn_ball_id)?;
                w.despawn(&char_id)?;
                Ok(())
            })
            .unwrap();
        *eng = next;
    };
    simulation::set_force_full_reconcile(false);
    remove_edits(&mut fast);
    simulation::set_force_full_reconcile(true);
    remove_edits(&mut full);

    for _ in 0..45 {
        simulation::set_force_full_reconcile(false);
        fast.step(InputState::default()).unwrap();
        simulation::set_force_full_reconcile(true);
        full.step(InputState::default()).unwrap();
    }
    simulation::set_force_full_reconcile(false);
    assert_eq!(
        fast.snapshot().unwrap().state_hash,
        full.snapshot().unwrap().state_hash
    );
    assert_eq!(fast.checkpoint().unwrap(), full.checkpoint().unwrap());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn rapier2d_parallel_solver_bit_exact_1t_vs_2t_4t_8t_and_shared_pool() {
    use engine_core::{EngineBuilder, InputState, Transform};
    use engine_model::{EntityDef, Scene};
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    let uuid = |group: u16, idx: usize| format!("e2d{group:01}0000-0000-4000-8000-{:012}", idx + 1);
    let mut entities = BTreeMap::new();

    // Enclosure floor and walls so all 128 dynamic 2D bodies stay packed and colliding.
    let static_boxes: [([f32; 3], [f32; 3]); 3] = [
        ([0.0, -0.5, 0.0], [28.0, 1.0, 1.0]),
        ([-13.5, 7.0, 0.0], [1.0, 16.0, 1.0]),
        ([13.5, 7.0, 0.0], [1.0, 16.0, 1.0]),
    ];
    for (idx, (pos, scale)) in static_boxes.into_iter().enumerate() {
        entities.insert(
            uuid(0, idx),
            EntityDef {
                label: format!("Wall2D {idx}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: pos,
                            scale,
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
                    (
                        COLLIDER2D.into(),
                        json!(Collider2d {
                            shape: ColliderShape2d::Box,
                            sensor: false,
                            ..Default::default()
                        }),
                    ),
                ]),
            },
        );
    }

    // 4 sensor trigger zones spanning the falling pile to exercise parallel intersection detection.
    for s in 0..4usize {
        let sx = (s as f32 - 1.5) * 4.5;
        entities.insert(
            uuid(1, s),
            EntityDef {
                label: format!("Sensor2D {s}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [sx, 2.5, 0.0],
                            scale: [4.2, 2.0, 1.0],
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
                    (
                        COLLIDER2D.into(),
                        json!(Collider2d {
                            shape: ColliderShape2d::Box,
                            sensor: true,
                            ..Default::default()
                        }),
                    ),
                ]),
            },
        );
    }

    // 128 colliding dynamic 2D rigid bodies: dense multi-layer stacked pyramid + lateral velocities
    // so broad-phase BVH optimization, narrow-phase contact broadcast (>64 pairs), and the
    // staged colored solver all exercise multi-threaded paths heavily.
    const BODY_COUNT: usize = 128;
    let mut dynamic_ids = Vec::with_capacity(BODY_COUNT);
    for i in 0..BODY_COUNT {
        let id = uuid(2, i);
        let col = i % 16;
        let row = i / 16;
        let stagger = if row % 2 == 0 { 0.0 } else { 0.22 };
        let x = (col as f32 - 7.5) * 1.05 + stagger;
        let y = 0.65 + row as f32 * 1.02;
        let shape = match i % 3 {
            0 => ColliderShape2d::Box,
            1 => ColliderShape2d::Circle,
            _ => ColliderShape2d::Capsule,
        };
        let scale = if shape == ColliderShape2d::Capsule {
            [0.65, 1.05, 1.0]
        } else {
            [0.82, 0.82, 1.0]
        };
        let vx = (((i * 7) % 11) as f32 - 5.0) * 0.28;
        let ang = (((i * 3) % 7) as f32 - 3.0) * 0.2;
        entities.insert(
            id.clone(),
            EntityDef {
                label: format!("Dyn2D {i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [x, y, 0.0],
                            scale,
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY2D.into(),
                        json!(RigidBody2d {
                            kind: BodyKind2d::Dynamic,
                            mass: 0.75 + (i % 5) as f32 * 0.3,
                            velocity: [vx, 0.0],
                            angular_velocity: ang,
                            ..Default::default()
                        }),
                    ),
                    (
                        COLLIDER2D.into(),
                        json!(Collider2d {
                            shape,
                            sensor: false,
                            friction: 0.35 + (i % 3) as f32 * 0.15,
                            restitution: 0.1 + (i % 4) as f32 * 0.08,
                            ..Default::default()
                        }),
                    ),
                ]),
            },
        );
        dynamic_ids.push(id);
    }

    // 16 impulse joints coupling pairs of dynamic bodies across varied 2D joint kinds.
    for j in 0..16usize {
        let a_idx = j * 4;
        let b_idx = a_idx + 1;
        let kind = match j % 4 {
            0 => JointKind2d::Revolute,
            1 => JointKind2d::Fixed,
            2 => JointKind2d::Spring,
            _ => JointKind2d::Prismatic,
        };
        entities.insert(
            uuid(3, j),
            EntityDef {
                label: format!("Joint2D {j}"),
                parent: None,
                components: BTreeMap::from([(
                    PHYSICS_JOINT2D.into(),
                    json!(PhysicsJoint2d {
                        kind,
                        body_a: dynamic_ids[a_idx].clone(),
                        body_b: dynamic_ids[b_idx].clone(),
                        local_frame_a: JointFrame2d {
                            translation: [0.5, 0.0],
                            rotation: 0.0,
                        },
                        local_frame_b: JointFrame2d {
                            translation: [-0.5, 0.0],
                            rotation: 0.0,
                        },
                        enabled: true,
                        contacts_enabled: false,
                        limits: if matches!(kind, JointKind2d::Revolute | JointKind2d::Prismatic) {
                            Some([-0.75, 0.75])
                        } else {
                            None
                        },
                        motor: None,
                        rope: None,
                        break_threshold: None,
                        spring: (kind == JointKind2d::Spring).then_some(JointSpring2d {
                            rest_length: 1.0,
                            stiffness: 18.0,
                            damping: 2.0,
                            max_force: 40.0,
                        }),
                    }),
                )]),
            },
        );
    }

    let scene = Scene {
        schema_version: 1,
        id: "e2d00000-0000-4000-8000-000000000000".into(),
        label: "Rapier2D parallel determinism pile".into(),
        entities,
    };

    let build_with_threads = |threads: Option<usize>| -> engine_core::Engine {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(Physics2dPlugin).unwrap();
        let engine = builder.build(scene.clone(), 1337).unwrap();
        if let Some(n) = threads {
            let pool = crate::parallel::build_rapier_thread_pool(n).unwrap();
            engine
                .edited_candidate(|w| {
                    w.resource_mut::<crate::state::PhysicsState>()
                        .unwrap()
                        .world
                        .set_thread_pool(Some(pool));
                    Ok(())
                })
                .unwrap()
        } else {
            engine
        }
    };

    type BodyPoseBits2d = ([u32; 3], [u32; 4], [u32; 2], u32);
    let capture_pose_bits = |engine: &engine_core::Engine| -> Vec<BodyPoseBits2d> {
        dynamic_ids
            .iter()
            .map(|id| {
                let t = engine.world().get::<Transform>(id).unwrap();
                let rb = engine.world().get::<RigidBody2d>(id).unwrap();
                (
                    t.translation.map(f32::to_bits),
                    t.rotation.map(f32::to_bits),
                    rb.velocity.map(f32::to_bits),
                    rb.angular_velocity.to_bits(),
                )
            })
            .collect()
    };

    // Baseline: single-threaded Rapier pool (1T).
    let mut reference = build_with_threads(Some(1));
    let mut runners: Vec<(&str, engine_core::Engine)> = vec![
        ("2T", build_with_threads(Some(2))),
        ("4T", build_with_threads(Some(4))),
        ("8T", build_with_threads(Some(8))),
        ("default_shared", build_with_threads(None)),
    ];

    let mut saw_contacts = false;
    let mut saw_sensors = false;

    for checkpoint_step in 1..=6usize {
        reference.advance(20, InputState::default()).unwrap();
        let ref_hash = reference.snapshot().unwrap().state_hash;
        let ref_cp = reference.checkpoint().unwrap();
        let ref_poses = capture_pose_bits(&reference);
        {
            let physics = reference
                .world()
                .resource::<crate::state::PhysicsState>()
                .unwrap();
            assert_eq!(physics.world.num_threads(), Some(1));
            saw_contacts |= !physics.contacts.is_empty();
            saw_sensors |= !physics.sensors.is_empty();
        }

        for (label, runner) in &mut runners {
            runner.advance(20, InputState::default()).unwrap();
            let tick = checkpoint_step * 20;
            let got_hash = runner.snapshot().unwrap().state_hash;
            assert_eq!(
                got_hash, ref_hash,
                "2D canonical state_hash diverged for {label} at tick {tick}"
            );
            assert_eq!(
                capture_pose_bits(runner),
                ref_poses,
                "2D body poses/velocities diverged for {label} at tick {tick}"
            );
            assert_eq!(
                runner.checkpoint().unwrap(),
                ref_cp,
                "2D full checkpoint (including Rapier2D solver bytes) diverged for {label} at tick {tick}"
            );
        }
    }

    assert!(
        saw_contacts,
        "2D determinism pile must produce active contacts"
    );
    assert!(
        saw_sensors,
        "2D determinism pile must trigger sensor intersections"
    );

    // Verify the default runner bound the process-wide bounded shared Rayon pool sized to
    // `worker_count()` and preserves that binding across checkpoint restore.
    let shared_pool = crate::parallel::shared_rapier_thread_pool();
    assert_eq!(
        shared_pool.current_num_threads(),
        crate::parallel::worker_count()
    );
    let (_, default_runner) = runners.last_mut().unwrap();
    {
        let physics = default_runner
            .world()
            .resource::<crate::state::PhysicsState>()
            .unwrap();
        assert_eq!(
            physics.world.num_threads(),
            Some(crate::parallel::worker_count())
        );
        let bound = physics.world.thread_pool().expect("shared pool bound");
        assert!(Arc::ptr_eq(&bound, &shared_pool));
    }

    let cp = default_runner.checkpoint().unwrap();
    let mut restored = build_with_threads(None);
    restored
        .restore(serde_json::from_str(&serde_json::to_string(&cp).unwrap()).unwrap())
        .unwrap();
    reference.advance(20, InputState::default()).unwrap();
    default_runner.advance(20, InputState::default()).unwrap();
    restored.advance(20, InputState::default()).unwrap();
    assert_eq!(
        restored.snapshot().unwrap().state_hash,
        reference.snapshot().unwrap().state_hash
    );
    assert_eq!(
        restored.snapshot().unwrap().state_hash,
        default_runner.snapshot().unwrap().state_hash
    );
    let restored_pool = restored
        .world()
        .resource::<crate::state::PhysicsState>()
        .unwrap()
        .world
        .thread_pool()
        .expect("restored world rebinds shared pool");
    assert!(Arc::ptr_eq(&restored_pool, &shared_pool));
}

#[test]
fn wave5a_2d_joints_motors_contact_deltas_pair_filter_and_shadows_stay_warm_and_bit_exact() {
    use engine_core::{EngineBuilder, EngineWorld, InputState, SystemDescriptor, Transform};
    use engine_model::{EntityDef, Scene};
    use serde_json::json;
    use std::cell::Cell;
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    thread_local! {
        static ARMED_2D: Cell<bool> = const { Cell::new(false) };
    }
    ARMED_2D.with(|c| c.set(false));
    const FLOOR: &str = "75b00000-0000-4000-8000-000000000001";
    const ANCHOR: &str = "75b00000-0000-4000-8000-000000000002";
    const BOB: &str = "75b00000-0000-4000-8000-000000000003";
    const JOINT: &str = "75b00000-0000-4000-8000-000000000004";
    const CHAR: &str = "75b00000-0000-4000-8000-000000000005";
    const DYN_A: &str = "75b00000-0000-4000-8000-000000000006";
    const DYN_B: &str = "75b00000-0000-4000-8000-000000000007";
    const STATIC_OCC: &str = "75b00000-0000-4000-8000-000000000008";

    let mut entities = BTreeMap::new();
    entities.insert(
        FLOOR.into(),
        EntityDef {
            label: "floor".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.into(),
                    json!(Transform {
                        translation: [0., -0.5, 0.],
                        scale: [40., 1., 1.],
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
    entities.insert(
        ANCHOR.into(),
        EntityDef {
            label: "anchor".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.into(),
                    json!(Transform {
                        translation: [5., 4., 0.],
                        scale: [0.5, 0.5, 1.],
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
    entities.insert(
        BOB.into(),
        EntityDef {
            label: "bob".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.into(),
                    json!(Transform {
                        translation: [6., 3., 0.],
                        scale: [0.6, 0.6, 1.],
                        ..Default::default()
                    }),
                ),
                (
                    RIGID_BODY2D.into(),
                    json!(RigidBody2d {
                        kind: BodyKind2d::Dynamic,
                        mass: 1.,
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
                    COLLIDER_OCCLUDER2D.into(),
                    json!(ColliderOccluder2d::default()),
                ),
            ]),
        },
    );
    entities.insert(
        JOINT.into(),
        EntityDef {
            label: "joint".into(),
            parent: None,
            components: BTreeMap::from([(
                PHYSICS_JOINT2D.into(),
                json!({
                    "kind": "revolute",
                    "body_a": ANCHOR,
                    "body_b": BOB,
                    "local_frame_a": {"translation": [0., 0.], "rotation": 0.},
                    "local_frame_b": {"translation": [-1., 1.], "rotation": 0.},
                    "enabled": true,
                    "contacts_enabled": false
                }),
            )]),
        },
    );
    entities.insert(
        CHAR.into(),
        EntityDef {
            label: "char".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.into(),
                    json!(Transform {
                        translation: [0., 1.0, 0.],
                        scale: [0.8, 1.8, 1.],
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
                    CHARACTER_CONTROLLER2D.into(),
                    json!(CharacterController2d::default()),
                ),
                (
                    CHARACTER_MOTOR2D.into(),
                    json!(CharacterMotor2d {
                        desired_velocity: 2.0,
                        ..Default::default()
                    }),
                ),
            ]),
        },
    );
    entities.insert(
        DYN_A.into(),
        EntityDef {
            label: "dyn_a".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.into(),
                    json!(Transform {
                        translation: [-5., 2.0, 0.],
                        scale: [1., 1., 1.],
                        ..Default::default()
                    }),
                ),
                (
                    RIGID_BODY2D.into(),
                    json!(RigidBody2d {
                        kind: BodyKind2d::Dynamic,
                        mass: 1.,
                        ..Default::default()
                    }),
                ),
                (COLLIDER2D.into(), json!(Collider2d::default())),
            ]),
        },
    );
    entities.insert(
        DYN_B.into(),
        EntityDef {
            label: "dyn_b".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.into(),
                    json!(Transform {
                        translation: [-5., 3.5, 0.],
                        scale: [1., 1., 1.],
                        ..Default::default()
                    }),
                ),
                (
                    RIGID_BODY2D.into(),
                    json!(RigidBody2d {
                        kind: BodyKind2d::Dynamic,
                        mass: 1.,
                        ..Default::default()
                    }),
                ),
                (COLLIDER2D.into(), json!(Collider2d::default())),
            ]),
        },
    );
    entities.insert(
        STATIC_OCC.into(),
        EntityDef {
            label: "static_occ".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.into(),
                    json!(Transform {
                        translation: [10., 2.0, 0.],
                        scale: [1., 2., 1.],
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
                (
                    COLLIDER2D.into(),
                    json!(Collider2d {
                        shape: ColliderShape2d::Capsule,
                        ..Default::default()
                    }),
                ),
                (
                    COLLIDER_OCCLUDER2D.into(),
                    json!(ColliderOccluder2d::default()),
                ),
            ]),
        },
    );

    let scene = Scene {
        schema_version: 1,
        id: "75b00000-0000-4000-9000-000000000000".into(),
        label: "Wave 5A 2D Warm Caches & Parity".into(),
        entities,
    };

    let make = |force_cold: bool, observe_armed: bool| {
        fn force_invalidation(
            world: &mut EngineWorld,
            _: &engine_core::TickContext,
        ) -> Result<(), String> {
            if let Some(s) = world.resource_mut::<crate::state::PhysicsState>() {
                s.invalidate_live_validation();
                s.contacts_synced_live = false;
                s.invalidate_character_cache();
                s.invalidate_pair_filter();
            }
            Ok(())
        }
        fn noop(_: &mut EngineWorld, _: &engine_core::TickContext) -> Result<(), String> {
            Ok(())
        }
        fn check_armed_2d(
            w: &mut EngineWorld,
            ctx: &engine_core::TickContext,
        ) -> Result<(), String> {
            if ctx.tick >= 3 {
                let s = w.resource::<crate::state::PhysicsState>().unwrap();
                ARMED_2D.with(|c| c.set(s.live_validate_armed.load(Ordering::Relaxed)));
            }
            Ok(())
        }
        let mut builder = EngineBuilder::new();
        builder.add_plugin(Physics2dPlugin).unwrap();
        builder
            .add_system(
                SystemDescriptor::new("test.force_cold_2d")
                    .before("physics2d.step")
                    .writes(PHYSICS2D_STATE),
                if force_cold { force_invalidation } else { noop },
            )
            .unwrap();
        builder
            .add_system(
                SystemDescriptor::new("test.check_armed_2d").after("physics2d.step"),
                if observe_armed { check_armed_2d } else { noop },
            )
            .unwrap();
        builder.build(scene.clone(), 52).unwrap()
    };

    let mut warm = make(false, true);
    let mut cold = make(true, false);

    // Add a collision exception so PairFilter is non-empty and exercises caching.
    let add_exc = |w: &mut EngineWorld| {
        let a = w.entity_lifetime(DYN_A).unwrap();
        let b = w.entity_lifetime(DYN_B).unwrap();
        add_collision_exception(w, &a, &b).map(|_| ())
    };
    warm = warm.edited_candidate(add_exc).unwrap();
    cold = cold.edited_candidate(add_exc).unwrap();

    let mut prev_filter_ptr: Option<*const crate::collision_exceptions::PairFilter> = None;
    let mut saw_contact_delta = false;
    let mut initial_outline_rebuilds = 0usize;

    for tick in 0..35u32 {
        warm.step(InputState::default()).unwrap();
        cold.step(InputState::default()).unwrap();

        assert_eq!(
            warm.state_hash().unwrap(),
            cold.state_hash().unwrap(),
            "2D warm vs cold state_hash diverged at tick {tick}"
        );
        assert_eq!(
            warm.checkpoint().unwrap(),
            cold.checkpoint().unwrap(),
            "2D warm vs cold checkpoint diverged at tick {tick}"
        );
        assert_eq!(
            engine_core::canonical_hash(&warm.presentation_ref()).unwrap(),
            engine_core::canonical_hash(&cold.presentation_ref()).unwrap(),
            "2D cached shadow presentation diverged at tick {tick}"
        );

        let s = warm
            .world()
            .resource::<crate::state::PhysicsState>()
            .unwrap();
        if tick == 2 {
            initial_outline_rebuilds = s.shadow_cache.lock().unwrap().outline_rebuilds;
            assert_eq!(initial_outline_rebuilds, 2); // BOB (circle) + STATIC_OCC (capsule)
        }
        if tick >= 3 {
            assert!(
                s.full_validated_once.load(Ordering::Relaxed),
                "2D full_validated_once was unexpectedly cleared at tick {tick}"
            );
            assert!(
                s.contacts_synced_live,
                "2D contacts_synced_live was unexpectedly cleared at tick {tick}"
            );
            assert!(
                s.contacts_delta_only,
                "2D contacts_delta_only should be true at tick {tick}"
            );
            assert!(
                s.character_cache.is_some(),
                "2D CharacterQueryCache2d was unexpectedly destroyed at tick {tick}"
            );
            if s.contacts_dirty {
                saw_contact_delta = true;
            }
            let filter_arc = s
                .cached_pair_filter
                .as_ref()
                .expect("2D PairFilter should be cached");
            let ptr = Arc::as_ptr(filter_arc);
            if let Some(prev) = prev_filter_ptr {
                assert_eq!(
                    ptr, prev,
                    "2D PairFilter was unexpectedly rebuilt on steady-state tick {tick}"
                );
            }
            prev_filter_ptr = Some(ptr);
            // Moving BOB must NOT rebuild its cached local circle silhouette!
            assert_eq!(
                s.shadow_cache.lock().unwrap().outline_rebuilds,
                initial_outline_rebuilds,
                "2D shadow polygon unexpectedly rebuilt on moving tick {tick}"
            );
        }
    }
    assert!(
        ARMED_2D.with(Cell::get),
        "2D live_validate_armed must remain true across steady-state ticks with joints + CharacterMotor2d"
    );
    assert!(
        saw_contact_delta,
        "test must exercise live contact deltas while keeping live_validate_armed"
    );

    // Editing STATIC_OCC collider shape invalidates its cached outline and matches fresh output.
    let edit_shape = |w: &mut EngineWorld| {
        w.get_mut::<Collider2d>(STATIC_OCC).unwrap().shape = ColliderShape2d::Box;
        Ok(())
    };
    warm = warm.edited_candidate(edit_shape).unwrap();
    cold = cold.edited_candidate(edit_shape).unwrap();
    assert_eq!(
        engine_core::canonical_hash(&warm.presentation_ref()).unwrap(),
        engine_core::canonical_hash(&cold.presentation_ref()).unwrap()
    );
    let occ_verts = warm
        .presentation_ref()
        .iter()
        .find(|e| e.id == STATIC_OCC)
        .unwrap()
        .light2d_occluder
        .as_ref()
        .unwrap()
        .vertices
        .len();
    assert_eq!(occ_verts, 4);
}

#[test]
fn physics2d_epoch_skip_and_bounded_dirty_handle_reconcile_1000_bodies_bit_exact() {
    use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform};
    use engine_model::{EntityDef, Scene};
    use serde::{Deserialize, Serialize};
    use serde_json::json;
    use std::collections::BTreeMap;

    #[derive(engine_core::Component, Clone, Debug, Default, Serialize, Deserialize)]
    struct NonPhysMarker2d(u64);
    const MARKER: &str = "test.non_phys_marker2d@1";

    fn body_id(i: usize) -> String {
        format!("b2d00000-0000-4000-8000-{i:012}")
    }
    let mut entities = BTreeMap::new();
    for i in 0..1000usize {
        let col = (i % 40) as f32 * 3.0;
        let row = (i / 40) as f32 * 3.0;
        let is_dynamic = i < 10;
        entities.insert(
            body_id(i),
            EntityDef {
                label: format!("Body2d {i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [col, if is_dynamic { row + 4.0 } else { row }, 0.0],
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY2D.into(),
                        json!(RigidBody2d {
                            kind: if is_dynamic {
                                BodyKind2d::Dynamic
                            } else {
                                BodyKind2d::Fixed
                            },
                            ..Default::default()
                        }),
                    ),
                    (COLLIDER2D.into(), json!(Collider2d::default())),
                    (MARKER.into(), json!(NonPhysMarker2d(i as u64))),
                ]),
            },
        );
    }
    let scene = Scene {
        schema_version: 1,
        id: "b2d00000-0000-4000-8000-ffffffffffff".into(),
        label: "Physics2D 1000-body epoch + dirty-handle reconcile".into(),
        entities,
    };

    let build = || {
        let mut b = EngineBuilder::new();
        b.register_component::<NonPhysMarker2d>(MARKER, json!({}), |_| Ok(()))
            .unwrap();
        b.add_plugin(Physics2dPlugin).unwrap();
        b.add_system(
            SystemDescriptor::new("test.driver2d").before("physics2d.step"),
            |world, ctx| {
                match ctx.tick {
                    1..=5 => {
                        for i in 0..50usize {
                            world.get_mut::<NonPhysMarker2d>(&body_id(i)).unwrap().0 += 1;
                        }
                    }
                    6 => {
                        world.get_mut::<Transform>(&body_id(0)).unwrap().translation[1] += 1.5;
                        world.get_mut::<RigidBody2d>(&body_id(1)).unwrap().velocity = [2.0, -0.5];
                        world
                            .get_mut::<Transform>(&body_id(500))
                            .unwrap()
                            .translation[0] += 0.25;
                    }
                    7 => {
                        for i in 0..600usize {
                            world.get_mut::<Transform>(&body_id(i)).unwrap().translation[0] += 0.01;
                        }
                    }
                    8 => {
                        world.get_mut::<NonPhysMarker2d>(&body_id(0)).unwrap().0 += 7;
                    }
                    _ => {}
                }
                Ok(())
            },
        )
        .unwrap();
        b.build(scene.clone(), 92).unwrap()
    };

    let mut fast = build();
    let mut full = build();

    // Tick 0: warmup.
    simulation::set_force_full_reconcile(false);
    fast.step(InputState::default()).unwrap();
    simulation::set_force_full_reconcile(true);
    full.step(InputState::default()).unwrap();
    assert_eq!(fast.state_hash().unwrap(), full.state_hash().unwrap());

    // Phase A (ticks 1..=5): non-physics mutations must trigger O(1) fast-skip every tick.
    simulation::reset_reconcile_counters();
    for tick in 1..=5 {
        simulation::set_force_full_reconcile(false);
        fast.step(InputState::default()).unwrap();
        simulation::set_force_full_reconcile(true);
        full.step(InputState::default()).unwrap();
        assert_eq!(
            fast.state_hash().unwrap(),
            full.state_hash().unwrap(),
            "phase A 2D mismatch at tick {tick}"
        );
    }
    let (full_calls, skip_calls) = simulation::reconcile_counters();
    let (inc_calls, inc_bodies) = simulation::incremental_reconcile_counters();
    assert_eq!(full_calls, 5, "only forced-full reference should run full");
    assert_eq!(skip_calls, 5, "all 5 non-physics ticks must O(1) skip");
    assert_eq!((inc_calls, inc_bodies), (0, 0));

    // Phase B (tick 6): mutating 3 bodies in 1,000-body world reconciles ONLY those 3 bodies.
    simulation::reset_reconcile_counters();
    simulation::set_force_full_reconcile(false);
    fast.step(InputState::default()).unwrap();
    let (fast_full_b, fast_skip_b) = simulation::reconcile_counters();
    let (inc_calls_b, inc_bodies_b) = simulation::incremental_reconcile_counters();
    assert_eq!(fast_full_b, 0, "3-body edit must not fall back to full");
    assert_eq!(fast_skip_b, 0);
    assert_eq!(inc_calls_b, 1, "must take O(k) incremental reconcile path");
    assert_eq!(inc_bodies_b, 3, "must reconcile ONLY the 3 dirty bodies");

    simulation::set_force_full_reconcile(true);
    full.step(InputState::default()).unwrap();
    assert_eq!(
        fast.state_hash().unwrap(),
        full.state_hash().unwrap(),
        "O(k) incremental 2D reconcile must be bit-exact vs full"
    );

    // Phase C (tick 7): >512 dirty handles overflow falls back cleanly to full reconcile.
    simulation::reset_reconcile_counters();
    simulation::set_force_full_reconcile(false);
    fast.step(InputState::default()).unwrap();
    let (fast_full_c, _) = simulation::reconcile_counters();
    let (inc_calls_c, _) = simulation::incremental_reconcile_counters();
    assert_eq!(fast_full_c, 1, "overflow must fall back to full reconcile");
    assert_eq!(inc_calls_c, 0);

    simulation::set_force_full_reconcile(true);
    full.step(InputState::default()).unwrap();
    assert_eq!(fast.state_hash().unwrap(), full.state_hash().unwrap());

    // Phase D (tick 8): back to O(1) skip after overflow recovery.
    simulation::reset_reconcile_counters();
    simulation::set_force_full_reconcile(false);
    fast.step(InputState::default()).unwrap();
    let (fast_full_d, fast_skip_d) = simulation::reconcile_counters();
    assert_eq!((fast_full_d, fast_skip_d), (0, 1));
    simulation::set_force_full_reconcile(true);
    full.step(InputState::default()).unwrap();
    simulation::set_force_full_reconcile(false);

    assert_eq!(fast.state_hash().unwrap(), full.state_hash().unwrap());
    assert_eq!(fast.checkpoint().unwrap(), full.checkpoint().unwrap());
}
