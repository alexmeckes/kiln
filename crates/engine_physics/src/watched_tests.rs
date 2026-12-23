use super::*;
use engine_core::InputState;
use engine_model::{EntityDef, Scene};

fn uuid(n: u32) -> String {
    format!("c3000000-0000-4000-8000-{n:012}")
}

fn legacy_validate(world: &EngineWorld) -> Result<(), String> {
    let scene = world.scene()?;
    let diags = scene.validate_with_registry(world.model_registry());
    if diags.is_empty() {
        Ok(())
    } else {
        Err(serde_json::to_string(&diags).unwrap())
    }
}

fn basic_physics3d_scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "c3000000-0000-4000-8000-ffffffffffff".into(),
        label: "Watched3DRegression".into(),
        entities: BTreeMap::from([
            (
                uuid(1),
                EntityDef {
                    label: "Floor".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [0.0, -2.0, 0.0],
                                scale: [40.0, 1.0, 40.0],
                                ..Default::default()
                            }),
                        ),
                        (
                            RIGID_BODY.into(),
                            json!(RigidBody {
                                kind: "fixed".into(),
                                ..Default::default()
                            }),
                        ),
                        (
                            COLLIDER.into(),
                            json!(Collider {
                                shape: "box".into(),
                                sensor: false,
                            }),
                        ),
                    ]),
                },
            ),
            (
                uuid(2),
                EntityDef {
                    label: "MovingCapsule".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [0.0, 4.0, 0.0],
                                scale: [1.0, 2.0, 1.0],
                                ..Default::default()
                            }),
                        ),
                        (
                            RIGID_BODY.into(),
                            json!(RigidBody {
                                kind: "dynamic".into(),
                                gravity_scale: 0.0,
                                velocity: [1.0, 0.0, 0.0],
                                ..Default::default()
                            }),
                        ),
                        (
                            COLLIDER.into(),
                            json!(Collider {
                                shape: "capsule".into(),
                                sensor: false,
                            }),
                        ),
                    ]),
                },
            ),
        ]),
    }
}

#[test]
fn watched_physics3d_catches_invalid_capsule_scale_collider_and_parent_on_exact_tick() {
    // 1. Mutating capsule scale to non-uniform X != Z on tick 3 is caught immediately.
    let mut b = EngineBuilder::new();
    b.add_plugin(PhysicsPlugin).unwrap();
    b.add_system(
        SystemDescriptor::new("bad_capsule_scale").after("physics.step"),
        |world, ctx| {
            if ctx.tick == 3 {
                world.get_mut::<Transform>(&uuid(2)).unwrap().scale = [1.0, 2.0, 1.5];
            }
            Ok(())
        },
    )
    .unwrap();
    let mut engine = b.build(basic_physics3d_scene(), 1).unwrap();
    for _ in 0..3 {
        engine.step(InputState::default()).unwrap();
        assert_eq!(
            engine.state_hash().unwrap(),
            engine.snapshot().unwrap().state_hash
        );
    }
    let err = engine.step(InputState::default()).unwrap_err();
    assert!(err.contains("physics_geometry"), "unexpected error: {err}");
    assert_eq!(Err(err), legacy_validate(engine.world()));

    // 2. Mutating collider shape to trimesh without TriMeshCollider on tick 3 is caught immediately.
    let mut b = EngineBuilder::new();
    b.add_plugin(PhysicsPlugin).unwrap();
    b.add_system(
        SystemDescriptor::new("bad_collider_shape").after("physics.step"),
        |world, ctx| {
            if ctx.tick == 3 {
                world.get_mut::<Collider>(&uuid(2)).unwrap().shape = "trimesh".into();
            }
            Ok(())
        },
    )
    .unwrap();
    let mut engine = b.build(basic_physics3d_scene(), 2).unwrap();
    for _ in 0..3 {
        engine.step(InputState::default()).unwrap();
    }
    let err = engine.step(InputState::default()).unwrap_err();
    assert!(err.contains("physics_geometry"), "unexpected error: {err}");
    assert_eq!(Err(err), legacy_validate(engine.world()));

    // 3. Mutating parent anchor to non-uniform scale above a RigidBody is caught immediately.
    let mut parented_scene = basic_physics3d_scene();
    parented_scene.entities.insert(
        uuid(99),
        EntityDef {
            label: "Anchor".into(),
            parent: None,
            components: BTreeMap::from([(
                "engine.transform3d@1".into(),
                json!(Transform::default()),
            )]),
        },
    );
    parented_scene.entities.get_mut(&uuid(2)).unwrap().parent = Some(uuid(99));
    let mut b = EngineBuilder::new();
    b.add_plugin(PhysicsPlugin).unwrap();
    b.add_system(
        SystemDescriptor::new("bad_parent_scale").after("physics.step"),
        |world, ctx| {
            if ctx.tick == 3 {
                world.get_mut::<Transform>(&uuid(99)).unwrap().scale = [1.0, 2.0, 1.0];
            }
            Ok(())
        },
    )
    .unwrap();
    let mut engine = b.build(parented_scene, 3).unwrap();
    for _ in 0..3 {
        engine.step(InputState::default()).unwrap();
    }
    let err = engine.step(InputState::default()).unwrap_err();
    assert!(
        err.contains("physics_parent_transform"),
        "unexpected error: {err}"
    );
    assert_eq!(Err(err), legacy_validate(engine.world()));
}

#[test]
fn watched_physics3d_catches_invalid_character_and_joint_mutations_on_exact_tick() {
    // 1. Character: mutating RigidBody.kind off kinematic or Transform rotation off +Y is caught.
    let mut char_scene = basic_physics3d_scene();
    char_scene.entities.insert(
        uuid(10),
        EntityDef {
            label: "Char".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: [5.0, 1.0, 0.0],
                        scale: [0.8, 1.8, 0.8],
                        ..Default::default()
                    }),
                ),
                (
                    RIGID_BODY.into(),
                    json!(RigidBody {
                        kind: "kinematic".into(),
                        ..Default::default()
                    }),
                ),
                (
                    COLLIDER.into(),
                    json!(Collider {
                        shape: "capsule".into(),
                        sensor: false,
                    }),
                ),
                (
                    CHARACTER_CONTROLLER.into(),
                    json!(CharacterController::default()),
                ),
                (
                    CHARACTER_MOTOR.into(),
                    json!(CharacterMotor {
                        desired_velocity: [2.0, 0.0],
                        ..Default::default()
                    }),
                ),
            ]),
        },
    );
    let mut b = EngineBuilder::new();
    b.add_plugin(PhysicsPlugin).unwrap();
    b.add_system(
        SystemDescriptor::new("bad_char_kind").after("physics.step"),
        |world, ctx| {
            if ctx.tick == 3 {
                world.get_mut::<RigidBody>(&uuid(10)).unwrap().kind = "dynamic".into();
            }
            Ok(())
        },
    )
    .unwrap();
    let mut engine = b.build(char_scene.clone(), 4).unwrap();
    for _ in 0..3 {
        engine.step(InputState::default()).unwrap();
    }
    let err = engine.step(InputState::default()).unwrap_err();
    assert!(err.contains("physics_character"), "unexpected error: {err}");
    assert_eq!(Err(err), legacy_validate(engine.world()));

    let mut b = EngineBuilder::new();
    b.add_plugin(PhysicsPlugin).unwrap();
    b.add_system(
        SystemDescriptor::new("bad_char_tilt").after("physics.step"),
        |world, ctx| {
            if ctx.tick == 3 {
                world.get_mut::<Transform>(&uuid(10)).unwrap().rotation =
                    glam::Quat::from_rotation_x(0.5).to_array();
            }
            Ok(())
        },
    )
    .unwrap();
    let mut engine = b.build(char_scene, 5).unwrap();
    for _ in 0..3 {
        engine.step(InputState::default()).unwrap();
    }
    let err = engine.step(InputState::default()).unwrap_err();
    assert!(err.contains("physics_character"), "unexpected error: {err}");
    assert_eq!(Err(err), legacy_validate(engine.world()));

    // 2. Joint: mutating the dynamic endpoint to fixed while joint is enabled is caught.
    let mut joint_scene = basic_physics3d_scene();
    joint_scene.entities.insert(
        uuid(20),
        EntityDef {
            label: "Joint".into(),
            parent: None,
            components: BTreeMap::from([(
                PHYSICS_JOINT.into(),
                json!(PhysicsJoint {
                    kind: JointKind::Fixed,
                    body_a: uuid(1),
                    body_b: uuid(2),
                    local_frame_a: JointFrame::default(),
                    local_frame_b: JointFrame::default(),
                    enabled: true,
                    contacts_enabled: false,
                    limits: None,
                    rope: None,
                    break_threshold: None,
                    motor: None,
                }),
            )]),
        },
    );
    let mut b = EngineBuilder::new();
    b.add_plugin(PhysicsPlugin).unwrap();
    b.add_system(
        SystemDescriptor::new("bad_joint_endpoint").after("physics.step"),
        |world, ctx| {
            if ctx.tick == 3 {
                let rb = world.get_mut::<RigidBody>(&uuid(2)).unwrap();
                rb.kind = "fixed".into();
                rb.velocity = [0.0; 3];
            }
            Ok(())
        },
    )
    .unwrap();
    let mut engine = b.build(joint_scene, 6).unwrap();
    for _ in 0..3 {
        engine.step(InputState::default()).unwrap();
    }
    let err = engine.step(InputState::default()).unwrap_err();
    assert!(err.contains("physics_joint"), "unexpected error: {err}");
    assert_eq!(Err(err), legacy_validate(engine.world()));
}
