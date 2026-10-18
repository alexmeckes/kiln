//! Test observable motion and lifecycle, not private solver implementation.
#[allow(dead_code)]
#[path = "../examples/support/mechanisms.rs"]
mod mechanisms;
use engine_core::{InputState, SystemDescriptor, Transform};
use engine_physics2d::*;
use mechanisms::*;
use serde_json::{Value, json};

fn config(source: &mut engine_model::Scene) -> &mut Value {
    source
        .entities
        .get_mut(JOINT)
        .unwrap()
        .components
        .get_mut(PHYSICS_JOINT2D)
        .unwrap()
}

#[test]
fn joint_types_constrain_motion_and_restore_exact_solver_continuation() {
    run_conformance().unwrap();
    for kind in KINDS {
        let mut run = builder().unwrap().build(scene(kind), 17).unwrap();
        run.advance(240, InputState::default()).unwrap();
        let status = run.world().get::<JointState2d>(JOINT).unwrap();
        match kind {
            JointKind2d::Rope => assert!(status.position.unwrap() <= 1.52),
            JointKind2d::Fixed => {
                assert_eq!(status.position, None);
                assert_eq!(status.velocity, None);
            }
            JointKind2d::Revolute => assert!(
                (status.position.unwrap() - 1.13564).abs() < 0.02,
                "{status:?}"
            ),
            JointKind2d::Prismatic => {
                assert!((status.position.unwrap() - 0.8).abs() < 0.02, "{status:?}")
            }
            JointKind2d::Spring => {
                assert!((status.position.unwrap() - 1.5).abs() < 0.02, "{status:?}")
            }
        }
    }
}

#[test]
fn malformed_joints_reject_before_startup() {
    for invalid in [
        "same",
        "missing",
        "self",
        "fixed_pair",
        "character",
        "reversed",
        "angle",
        "fixed_motor",
        "spring_missing",
        "spring_fixed",
        "spring_zero",
        "motor_negative",
        "motor_limit",
        "orphan_state",
    ] {
        let mut source = scene(JointKind2d::Revolute);
        match invalid {
            "same" => config(&mut source)["body_b"] = json!(A),
            "missing" => {
                config(&mut source)["body_b"] = json!("b2d00000-0000-4000-8000-000000000099")
            }
            "self" => config(&mut source)["body_b"] = json!(JOINT),
            "fixed_pair" => {
                source
                    .entities
                    .get_mut(B)
                    .unwrap()
                    .components
                    .get_mut(RIGID_BODY2D)
                    .unwrap()["kind"] = json!("fixed")
            }
            "character" => {
                source.entities.get_mut(B).unwrap().components.insert(
                    CHARACTER_CONTROLLER2D.into(),
                    json!(CharacterController2d::default()),
                );
            }
            "reversed" => config(&mut source)["limits"] = json!([1., -1.]),
            "angle" => {
                config(&mut source)["local_frame_a"] = json!({"translation":[0,0],"rotation":4.})
            }
            "fixed_motor" => config(&mut source)["kind"] = json!("fixed"),
            "spring_missing" => {
                source = scene(JointKind2d::Spring);
                config(&mut source)["spring"] = Value::Null;
            }
            "spring_fixed" => {
                source = scene(JointKind2d::Spring);
                config(&mut source)["kind"] = json!("fixed");
            }
            "spring_zero" => {
                source = scene(JointKind2d::Spring);
                config(&mut source)["spring"]["rest_length"] = json!(0);
            }
            "motor_negative" => config(&mut source)["motor"]["max_force"] = json!(-1.),
            "motor_limit" => {
                config(&mut source)["motor"]["stiffness"] = json!(2.);
                config(&mut source)["motor"]["target_position"] = json!(2.);
            }
            "orphan_state" => {
                let components = &mut source.entities.get_mut(JOINT).unwrap().components;
                components.remove(PHYSICS_JOINT2D);
                components.insert(
                    JOINT_STATE2D.into(),
                    json!({"position":null,"velocity":null,"anchor_error":0.,"enabled":true}),
                );
            }
            _ => unreachable!(),
        }
        assert!(
            builder().unwrap().build(source, 17).is_err(),
            "accepted {invalid}"
        );
    }
}

#[test]
fn body_replacement_disable_reenable_and_joint_removal_preserve_lifecycle() {
    let mut builder = builder().unwrap();
    builder
        .add_system(
            SystemDescriptor::new("test.mechanism").before("physics2d.step"),
            |world, context| {
                match context.tick {
                    5 => world.get_mut::<RigidBody2d>(B).unwrap().mass = 2.,
                    15 => world.get_mut::<PhysicsJoint2d>(JOINT).unwrap().enabled = false,
                    16 => set_velocity(world, B, [3., 0.], 0.)?,
                    30 => world.get_mut::<PhysicsJoint2d>(JOINT).unwrap().enabled = true,
                    60 => {
                        world.despawn(JOINT)?;
                    }
                    61 => {
                        world.despawn(B)?;
                    }
                    _ => {}
                }
                Ok(())
            },
        )
        .unwrap();
    let mut run = builder.build(scene(JointKind2d::Fixed), 17).unwrap();
    run.advance(14, InputState::default()).unwrap();
    assert!(run.world().get::<JointState2d>(JOINT).unwrap().anchor_error < 0.01);
    run.advance(14, InputState::default()).unwrap();
    assert!(!run.world().get::<JointState2d>(JOINT).unwrap().enabled);
    assert!(run.world().get::<Transform>(B).unwrap().translation[0] > 0.3);
    run.advance(30, InputState::default()).unwrap();
    assert!(run.world().get::<JointState2d>(JOINT).unwrap().anchor_error < 0.03);
    run.advance(5, InputState::default()).unwrap();
    assert!(run.world().get::<JointState2d>(JOINT).is_none());
    run.checkpoint().unwrap();
}

#[test]
fn rotated_slider_axis_ignores_visual_scale_and_velocity_motor_reaches_stop() {
    let mut source = scene(JointKind2d::Prismatic);
    config(&mut source)["local_frame_a"] =
        json!({"translation":[0,0],"rotation":std::f32::consts::FRAC_PI_2});
    config(&mut source)["local_frame_b"] = config(&mut source)["local_frame_a"].clone();
    config(&mut source)["motor"] = json!({"target_position":0.,"target_velocity":2.,"stiffness":0.,"damping":5.,"max_force":100.});
    let mut run = builder().unwrap().build(source, 17).unwrap();
    run.advance(240, InputState::default()).unwrap();
    let transform = run.world().get::<Transform>(B).unwrap();
    assert!(transform.translation[0].abs() < 0.01, "{transform:?}");
    assert!(
        (transform.translation[1] - 1.2).abs() < 0.02,
        "{transform:?}"
    );
}

#[test]
fn impulse_at_point_uses_inertia_and_commits_both_velocities_atomically() {
    let mut source = scene(JointKind2d::Fixed);
    source.entities.remove(JOINT);
    source
        .entities
        .get_mut(A)
        .unwrap()
        .components
        .get_mut(COLLIDER2D)
        .unwrap()["filter"] = json!(0);
    let mut builder = builder().unwrap();
    builder
        .add_system(
            SystemDescriptor::new("test.impulse").before("physics2d.step"),
            |world, context| {
                if context.tick == 1 {
                    apply_impulse_at_point(world, B, [2., 0.], [0., 1.])?;
                    let observed = world.get::<RigidBody2d>(B).unwrap().clone();
                    assert_eq!(observed.velocity, [2., 0.]);
                    assert!(observed.angular_velocity < -1.);
                    assert!(
                        apply_impulse_at_point(world, B, [100000., 100000.], [100000., 100000.])
                            .is_err()
                    );
                    assert_eq!(world.get::<RigidBody2d>(B), Some(&observed));
                    assert!(apply_impulse_at_point(world, A, [1., 0.], [0., 1.]).is_err());
                }
                Ok(())
            },
        )
        .unwrap();
    let mut run = builder.build(source, 17).unwrap();
    run.advance(2, InputState::default()).unwrap();
    assert!(run.world().get::<RigidBody2d>(B).unwrap().angular_velocity < 0.);
}

#[test]
fn newly_spawned_joint_is_pending_until_next_step_and_its_references_are_declared() {
    let mut source = scene(JointKind2d::Fixed);
    source.entities.remove(JOINT).unwrap();
    let build = || {
        let mut builder = builder().unwrap();
        builder
            .add_system(
                SystemDescriptor::new("test.late_joint").after("physics2d.step"),
                |world, context| {
                    if context.tick == 0 {
                        world.spawn(
                            JOINT,
                            scene(JointKind2d::Fixed).entities.remove(JOINT).unwrap(),
                        )?;
                    }
                    Ok(())
                },
            )
            .unwrap();
        builder
    };
    let mut run = build().build(source.clone(), 17).unwrap();
    let schema = run.catalog();
    assert_eq!(
        schema["components"][PHYSICS_JOINT2D]["entity_references"],
        json!(["/body_a", "/body_b"])
    );
    run.step(InputState::default()).unwrap();
    assert!(run.world().get::<PhysicsJoint2d>(JOINT).is_some());
    assert!(run.world().get::<JointState2d>(JOINT).is_none());
    let checkpoint = run.checkpoint().unwrap();
    let mut restored = build().restore_checkpoint(source, checkpoint).unwrap();
    run.advance(20, InputState::default()).unwrap();
    restored.advance(20, InputState::default()).unwrap();
    assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
    assert!(run.world().get::<JointState2d>(JOINT).is_some());
}

#[test]
fn checkpoint_cannot_change_authored_joint_or_its_observation_in_isolation() {
    let source = scene(JointKind2d::Prismatic);
    let mut run = builder().unwrap().build(source, 17).unwrap();
    run.advance(30, InputState::default()).unwrap();
    let before = run.checkpoint().unwrap();
    for field in ["motor", "position", "enabled"] {
        let mut checkpoint = before.clone();
        let components = &mut checkpoint.scene.entities.get_mut(JOINT).unwrap().components;
        match field {
            "motor" => {
                components.get_mut(PHYSICS_JOINT2D).unwrap()["motor"]["target_position"] = json!(1.)
            }
            "position" => components.get_mut(JOINT_STATE2D).unwrap()["position"] = json!(99.),
            "enabled" => components.get_mut(JOINT_STATE2D).unwrap()["enabled"] = json!(false),
            _ => unreachable!(),
        }
        checkpoint.checksum = engine_core::canonical_hash(&(
            checkpoint.format,
            &checkpoint.engine,
            &checkpoint.catalog_hash,
            &checkpoint.scene_revision,
            checkpoint.tick,
            checkpoint.seed,
            &checkpoint.scene,
            &checkpoint.resources,
            &checkpoint.events,
        ))
        .unwrap();
        assert!(run.restore(checkpoint).is_err(), "accepted {field}");
        assert_eq!(run.checkpoint().unwrap(), before);
    }
}

#[test]
fn prefab_endpoints_remap_and_incomplete_mechanisms_do_not_spawn() {
    use engine_features::{FeaturesTypesPlugin, PrefabInstance, PrefabTemplate, expand_prefab};
    let source = scene(JointKind2d::Fixed);
    let template = PrefabTemplate {
        schema_version: source.schema_version,
        id: source.id.clone(),
        label: source.label.clone(),
        entities: source.entities.clone(),
    };
    let instance = PrefabInstance {
        id: "b2d00000-0000-4000-8000-000000000010".into(),
        template_id: template.id.clone(),
        parent: None,
        transform: Transform {
            translation: [4., 2., 0.],
            ..Default::default()
        },
        source: None,
        overrides: vec![],
    };
    let mut builder = builder().unwrap();
    builder.add_plugin(FeaturesTypesPlugin).unwrap();
    let expansion = expand_prefab(&template, &instance, builder.model_registry()).unwrap();
    let mapped_joint = expansion.entity_map[JOINT].clone();
    let mapped_a = expansion.entity_map[A].clone();
    let mapped_b = expansion.entity_map[B].clone();
    assert_eq!(
        expansion.entities[&mapped_joint].components[PHYSICS_JOINT2D]["body_a"],
        mapped_a
    );
    assert_eq!(
        expansion.entities[&mapped_joint].components[PHYSICS_JOINT2D]["body_b"],
        mapped_b
    );
    #[derive(Clone, serde::Serialize, serde::Deserialize)]
    struct SpawnFixture {
        entities: std::collections::BTreeMap<String, engine_model::EntityDef>,
        missing: String,
    }
    builder
        .register_resource(
            "test.mechanism_spawn@1",
            SpawnFixture {
                entities: expansion.entities,
                missing: mapped_a,
            },
            |_| Ok(()),
        )
        .unwrap();
    builder
        .add_system(
            SystemDescriptor::new("test.spawn_mechanism").before("physics2d.step"),
            |world, context| {
                if context.tick == 0 {
                    let before = world.scene()?;
                    let fixture = world.resource::<SpawnFixture>().unwrap().clone();
                    let mut invalid = fixture.entities.clone();
                    invalid.remove(&fixture.missing);
                    assert!(world.spawn_batch(invalid).is_err());
                    assert_eq!(world.scene()?, before);
                    world.spawn_batch(fixture.entities)?;
                }
                Ok(())
            },
        )
        .unwrap();
    let mut empty = source;
    empty.entities.clear();
    let mut run = builder.build(empty, 17).unwrap();
    run.advance(60, InputState::default()).unwrap();
    assert!(
        run.world()
            .get::<JointState2d>(&mapped_joint)
            .unwrap()
            .enabled
    );
    let transform = run.world().world_transform(&mapped_b).unwrap();
    assert!((transform.translation[0] - 4.).abs() < 0.02);
    assert!((transform.translation[1] - 2.).abs() < 0.02);
}

#[test]
fn sleeping_motor_retargets_without_replacing_handle_and_restores_exactly() {
    fn controlled_builder() -> engine_core::EngineBuilder {
        let mut builder = builder().unwrap();
        builder
            .add_system(
                SystemDescriptor::new("test.motor_target").before("physics2d.step"),
                |world, context| {
                    if context.tick == 360 {
                        world
                            .get_mut::<PhysicsJoint2d>(JOINT)
                            .unwrap()
                            .motor
                            .as_mut()
                            .unwrap()
                            .target_position = -0.25;
                    }
                    Ok(())
                },
            )
            .unwrap();
        builder
    }
    fn sleeping(run: &engine_core::Engine) -> bool {
        use base64::Engine as _;
        let resource = run.world().resource_json(PHYSICS2D_STATE).unwrap();
        let handle: rapier2d::prelude::RigidBodyHandle =
            serde_json::from_value(resource["links"][B]["body"].clone()).unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(resource["world"].as_str().unwrap())
            .unwrap();
        let backend: rapier2d::prelude::PhysicsWorld = postcard::from_bytes(&bytes).unwrap();
        backend.bodies[handle].is_sleeping()
    }
    let source = scene(JointKind2d::Prismatic);
    let mut run = controlled_builder().build(source.clone(), 17).unwrap();
    run.advance(360, InputState::default()).unwrap();
    assert!(sleeping(&run));
    let handle =
        run.world().resource_json(PHYSICS2D_STATE).unwrap()["joints"][JOINT]["handle"].clone();
    let mut restored = controlled_builder()
        .restore_checkpoint(source, run.checkpoint().unwrap())
        .unwrap();
    for ticks in [1, 179] {
        run.advance(ticks, InputState::default()).unwrap();
        restored.advance(ticks, InputState::default()).unwrap();
        assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
        assert_eq!(
            run.world().resource_json(PHYSICS2D_STATE).unwrap()["joints"][JOINT]["handle"],
            handle
        );
        if ticks == 1 {
            assert!(!sleeping(&run));
            assert!(
                run.world()
                    .get::<JointState2d>(JOINT)
                    .unwrap()
                    .velocity
                    .unwrap()
                    < 0.
            );
        }
    }
    assert!(
        (run.world()
            .get::<JointState2d>(JOINT)
            .unwrap()
            .position
            .unwrap()
            + 0.25)
            .abs()
            < 0.03
    );
}

#[test]
fn same_uuid_joint_recreation_allocates_a_fresh_constraint() {
    let mut b = builder().unwrap();
    b.register_action("recycle_joint", "Recycle joint", 0., 1.)
        .unwrap();
    b.add_system(
        SystemDescriptor::new("test.recycle_joint").before("physics2d.step"),
        |w, c| {
            if c.input.action("recycle_joint") > 0. {
                let mut old = w.scene()?.entities[JOINT].clone();
                old.components.remove(JOINT_STATE2D);
                w.despawn(JOINT)?;
                w.spawn(JOINT, old)?;
            }
            Ok(())
        },
    )
    .unwrap();
    let mut e = b.build(scene(JointKind2d::Fixed), 17).unwrap();
    e.step(InputState::default()).unwrap();
    let before =
        e.world().resource_json(PHYSICS2D_STATE).unwrap()["joints"][JOINT]["handle"].clone();
    e.step(InputState {
        actions: std::collections::BTreeMap::from([("recycle_joint".into(), 1.)]),
        ..Default::default()
    })
    .unwrap();
    let after =
        e.world().resource_json(PHYSICS2D_STATE).unwrap()["joints"][JOINT]["handle"].clone();
    assert_ne!(before, after);
    let cp = e.checkpoint().unwrap();
    e.restore(cp.clone()).unwrap();
    assert_eq!(e.checkpoint().unwrap(), cp);
}
