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
