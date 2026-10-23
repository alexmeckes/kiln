use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_model::{EntityDef, Scene};
use engine_physics::*;
use serde_json::json;
use std::collections::BTreeMap;
const BODY: &str = "ed000000-0000-4000-8000-000000000001";
fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "ed000000-0000-4000-8000-000000000000".into(),
        label: "Lifecycle".into(),
        entities: BTreeMap::from([(
            BODY.into(),
            EntityDef {
                label: "Body".into(),
                parent: None,
                components: BTreeMap::from([
                    ("engine.transform3d@1".into(), json!(Transform::default())),
                    (RIGID_BODY.into(), json!(RigidBody::default())),
                    (
                        COLLIDER.into(),
                        json!(Collider {
                            shape: "box".into(),
                            sensor: false
                        }),
                    ),
                ]),
            },
        )]),
    }
}
#[test]
fn same_tick_recreation_replaces_the_solver_body_and_restores_exactly() {
    fn builder() -> EngineBuilder {
        let mut b = EngineBuilder::new();
        b.add_plugin(PhysicsPlugin).unwrap();
        b.register_action("replace", "Recreate body", 0., 1.)
            .unwrap();
        b.add_system(
            SystemDescriptor::new("fixture.replace").before("physics.step"),
            |w, c| {
                if c.input.action("replace") > 0. {
                    let body = w.scene()?.entities[BODY].clone();
                    w.despawn(BODY)?;
                    w.spawn(BODY, body)?;
                }
                Ok(())
            },
        )
        .unwrap();
        b
    }
    let mut e = builder().build(scene(), 7).unwrap();
    e.step(InputState::default()).unwrap();
    let before = e.world().resource_json(PHYSICS_STATE).unwrap()["links"][BODY]["body"].clone();
    let input = InputState {
        actions: BTreeMap::from([("replace".into(), 1.)]),
        ..Default::default()
    };
    e.step(input).unwrap();
    let after = e.world().resource_json(PHYSICS_STATE).unwrap()["links"][BODY]["body"].clone();
    assert_ne!(
        before, after,
        "a newly created entity must not inherit the old Rapier allocation"
    );
    let checkpoint = e.checkpoint().unwrap();
    let mut restored = builder().restore_checkpoint(scene(), checkpoint).unwrap();
    for _ in 0..5 {
        e.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
}

#[test]
fn recycled_overlapping_body_gets_a_fresh_sensor_enter() {
    const SENSOR: &str = "ed000000-0000-4000-8000-000000000002";
    let mut source = scene();
    let mut sensor = source.entities[BODY].clone();
    sensor.components.get_mut(COLLIDER).unwrap()["sensor"] = json!(true);
    source.entities.insert(SENSOR.into(), sensor);
    let mut b = EngineBuilder::new();
    b.add_plugin(PhysicsPlugin).unwrap();
    b.register_action("replace", "Replace", 0., 1.).unwrap();
    b.add_system(
        SystemDescriptor::new("test.recycle").before("physics.step"),
        |w, c| {
            if c.input.action("replace") > 0. {
                let old = w.scene()?.entities[BODY].clone();
                w.despawn(BODY)?;
                w.spawn(BODY, old)?;
            }
            Ok(())
        },
    )
    .unwrap();
    let mut e = b.build(source, 3).unwrap();
    e.step(InputState::default()).unwrap();
    let enters = |e: &engine_core::Engine| {
        e.world()
            .events()
            .iter()
            .filter(|v| v.kind == "sensor.entered")
            .count()
    };
    assert_eq!(enters(&e), 1);
    e.step(InputState {
        actions: BTreeMap::from([("replace".into(), 1.)]),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(
        enters(&e),
        2,
        "same UUID must not suppress new incarnation's enter"
    );
}

#[test]
fn late_same_uuid_recreation_cannot_publish_a_stale_solver_checkpoint() {
    let mut b = EngineBuilder::new();
    b.add_plugin(PhysicsPlugin).unwrap();
    b.add_system(
        SystemDescriptor::new("test.late_recycle").after("physics.step"),
        |w, _| {
            let old = w.scene()?.entities[BODY].clone();
            w.despawn(BODY)?;
            w.spawn(BODY, old)?;
            Ok(())
        },
    )
    .unwrap();
    let mut e = b.build(scene(), 3).unwrap();
    assert!(e.step(InputState::default()).is_err());
    assert!(e.checkpoint().is_err());
}

#[test]
fn ordinary_kinematic_bodies_report_fixed_sensor_contacts_and_restore_them() {
    const SENSOR: &str = "ed000000-0000-4000-8000-000000000002";
    fn builder() -> EngineBuilder {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        builder
            .register_action("leave", "Leave sensor", 0., 1.)
            .unwrap();
        builder
            .add_system(
                SystemDescriptor::new("fixture.leave").before("physics.step"),
                |world, context| {
                    if context.input.action("leave") > 0. {
                        world.get_mut::<Transform>(BODY).unwrap().translation[0] = 10.;
                    }
                    Ok(())
                },
            )
            .unwrap();
        builder
    }
    let mut source = scene();
    source
        .entities
        .get_mut(BODY)
        .unwrap()
        .components
        .get_mut(RIGID_BODY)
        .unwrap()["kind"] = json!("kinematic");
    let mut sensor = source.entities[BODY].clone();
    sensor.components.get_mut(RIGID_BODY).unwrap()["kind"] = json!("fixed");
    sensor.components.get_mut(COLLIDER).unwrap()["sensor"] = json!(true);
    source.entities.insert(SENSOR.into(), sensor);
    let mut run = builder().build(source.clone(), 17).unwrap();
    run.step(InputState::default()).unwrap();
    assert_eq!(
        run.world()
            .events()
            .iter()
            .filter(|event| event.kind == "sensor.entered")
            .count(),
        1
    );
    let saved = run.checkpoint().unwrap();
    let mut resumed = builder().restore_checkpoint(source, saved).unwrap();
    let leave = InputState {
        actions: BTreeMap::from([("leave".into(), 1.)]),
        ..Default::default()
    };
    run.step(leave.clone()).unwrap();
    resumed.step(leave).unwrap();
    assert_eq!(run.checkpoint().unwrap(), resumed.checkpoint().unwrap());
    // Position-based motion is committed by Rapier before its next contact sample.
    run.step(InputState::default()).unwrap();
    resumed.step(InputState::default()).unwrap();
    assert_eq!(run.checkpoint().unwrap(), resumed.checkpoint().unwrap());
    assert_eq!(
        run.world()
            .events()
            .iter()
            .filter(|event| event.kind == "sensor.exited")
            .count(),
        1
    );
}

#[test]
fn zero_time_kinematic_pose_edit_restores_and_preserves_ordinary_step_velocity() {
    fn builder() -> EngineBuilder {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        builder
            .register_action("move", "Move kinematic body", 0., 1.)
            .unwrap();
        builder
            .add_system(
                SystemDescriptor::new("fixture.kinematic_move").before("physics.step"),
                |world, context| {
                    if context.input.action("move") > 0. {
                        world.get_mut::<Transform>(BODY).unwrap().translation[0] += 3. * context.dt;
                    }
                    Ok(())
                },
            )
            .unwrap();
        builder
    }
    let mut source = scene();
    source.entities.get_mut(BODY).unwrap().components.insert(
        RIGID_BODY.into(),
        json!(RigidBody {
            kind: "kinematic".into(),
            ..Default::default()
        }),
    );
    let movement = InputState {
        actions: [("move".into(), 1.)].into(),
        ..Default::default()
    };
    let mut engine = builder().build(source.clone(), 31).unwrap();
    engine.step(movement.clone()).unwrap();
    assert!((engine.world().get::<RigidBody>(BODY).unwrap().velocity[0] - 3.).abs() < 0.0001);

    // This pose must be complete immediately, including the collider and next
    // kinematic pose, while the solver clock remains unchanged.
    let tick = engine.tick();
    let edited_pose = Transform {
        translation: [5., 2., 0.],
        rotation: glam::Quat::from_rotation_y(0.5).to_array(),
        ..Default::default()
    };
    engine = engine
        .edited_candidate(|world| {
            *world.get_mut::<Transform>(BODY).unwrap() = edited_pose.clone();
            Ok(())
        })
        .unwrap();
    assert_eq!(engine.tick(), tick);
    assert_eq!(engine.world().get::<Transform>(BODY).unwrap(), &edited_pose);
    // Current filtered queries inspect reconciled collider poses directly;
    // the legacy ray adapter's broadphase is refreshed by the next solver step.
    let ray = |origin| RayQuery3d {
        origin,
        direction: [0., 0., 1.],
        max_distance: 10.,
        ..Default::default()
    };
    assert_eq!(
        filtered_ray_cast(engine.world(), &ray([5., 2., -5.]))
            .unwrap()
            .unwrap()
            .entity_id,
        BODY,
        "zero-time publication must move physical query geometry immediately",
    );
    assert!(
        filtered_ray_cast(engine.world(), &ray([0.05, 0., -5.]))
            .unwrap()
            .is_none()
    );
    let checkpoint = engine.checkpoint().unwrap();
    let checkpoint = serde_json::from_str(&serde_json::to_string(&checkpoint).unwrap()).unwrap();
    let mut restored = builder().restore_checkpoint(source, checkpoint).unwrap();
    assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
    assert_eq!(engine.snapshot().unwrap(), restored.snapshot().unwrap());
    for input in [
        InputState::default(),
        movement.clone(),
        movement,
        InputState::default(),
    ] {
        engine.step(input.clone()).unwrap();
        restored.step(input.clone()).unwrap();
        assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
        assert_eq!(engine.snapshot().unwrap(), restored.snapshot().unwrap());
        let expected_velocity = if input.action("move") > 0. { 3. } else { 0. };
        assert!(
            (engine.world().get::<RigidBody>(BODY).unwrap().velocity[0] - expected_velocity).abs()
                < 0.0001
        );
    }
}
