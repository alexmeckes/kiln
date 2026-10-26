use engine_core::body_controls::*;
use engine_core::{Engine, EngineBuilder, EntityBatch};
use engine_model::Scene;
use serde_json::json;
const BODY: &str = "bd020000-0000-4000-8000-000000000001";
fn scene() -> Scene {
    serde_json::from_value(json!({"schema_version":1,"id":"bd020000-0000-4000-8000-000000000000","label":"Control contract","entities":{BODY:{"label":"Body","components":{}}}})).unwrap()
}
fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    register_body_controls::<3>(&mut b).unwrap();
    b
}
fn engine() -> Engine {
    builder().build(scene(), 1).unwrap()
}
fn impulse() -> BodyCommand {
    BodyCommand::Impulse {
        impulse: [1., 0., 0.],
        point: None,
    }
}
#[test]
fn admission_bounds_are_atomic_and_receipts_require_acknowledgement() {
    let mut e = engine();
    let mut ids = vec![];
    e = e
        .edited_candidate(|w| {
            let pin = w.entity_lifetime(BODY).unwrap();
            for _ in 0..128 {
                ids.push(enqueue_body_command::<3>(w, &pin, impulse())?);
            }
            Ok(())
        })
        .unwrap();
    let before = e.checkpoint().unwrap();
    assert!(
        e.edited_candidate(|w| enqueue_body_command::<3>(
            w,
            &w.entity_lifetime(BODY).unwrap(),
            impulse()
        )
        .map(|_| ()))
            .is_err()
    );
    assert!(
        e.edited_candidate(|w| acknowledge_body_command::<3>(w, ids[0]))
            .is_err()
    );
    assert_eq!(e.checkpoint().unwrap(), before);
    e = e
        .edited_candidate(|w| {
            assert!(cancel_body_command::<3>(w, ids[0])?);
            assert!(!cancel_body_command::<3>(w, ids[0])?);
            acknowledge_body_command::<3>(w, ids[0])
        })
        .unwrap();
    let mut later = None;
    e = e
        .edited_candidate(|w| {
            later = Some(enqueue_body_command::<3>(
                w,
                &w.entity_lifetime(BODY).unwrap(),
                impulse(),
            )?);
            Ok(())
        })
        .unwrap();
    assert!(later.unwrap() > *ids.last().unwrap());
    assert!(body_command_record::<3>(e.world(), ids[0]).is_none());
}
#[test]
fn expired_incarnations_never_retarget_recreated_entities() {
    let mut e = engine();
    let pin = e.world().entity_lifetime(BODY).unwrap();
    let mut id = None;
    e = e
        .edited_candidate(|w| {
            id = Some(enqueue_body_command::<3>(w, &pin, impulse())?);
            w.apply_entity_batch(EntityBatch {
                despawn: [BODY.into()].into(),
                ..Default::default()
            })?;
            Ok(())
        })
        .unwrap();
    let saved = e.checkpoint().unwrap();
    e = builder()
        .restore_checkpoint(scene(), saved.clone())
        .unwrap();
    assert_eq!(e.checkpoint().unwrap(), saved);
    e = e
        .edited_candidate(|w| w.spawn(BODY, scene().entities[BODY].clone()))
        .unwrap();
    assert!(
        e.edited_candidate(|w| enqueue_body_command::<3>(w, &pin, impulse()).map(|_| ()))
            .is_err()
    );
    e = e
        .edited_candidate(|w| {
            let next =
                prepare_body_controls::<3>(w, |_| true, |_, _| panic!("Expired command executed"))?;
            *w.resource_mut::<BodyControls<3>>().unwrap() = next;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        body_command_record::<3>(e.world(), id.unwrap())
            .unwrap()
            .outcome,
        Some(BodyCommandOutcome::TargetExpired)
    );
}
#[test]
fn dimension_and_numeric_validation_rejects_invalid_intent() {
    for c in [
        BodyCommand::Impulse {
            impulse: [f32::NAN, 0., 0.],
            point: None,
        },
        BodyCommand::SetForces {
            force: [100001., 0., 0.],
            torque: [0.; 3],
        },
        BodyCommand::SetVelocity {
            linear: [1001., 0., 0.],
            angular: [0.; 3],
        },
    ] {
        assert!(c.validate::<3>().is_err());
    }
    for c in [
        BodyCommand::Impulse {
            impulse: [0., 0., 1.],
            point: None,
        },
        BodyCommand::AngularImpulse {
            impulse: [1., 0., 0.],
        },
        BodyCommand::SetForces {
            force: [0.; 3],
            torque: [0., 1., 0.],
        },
    ] {
        assert!(c.validate::<2>().is_err());
        assert!(c.validate::<3>().is_ok());
    }
}
#[test]
fn malformed_saved_queue_and_forces_reject_without_running_commands() {
    let e = engine();
    let e = e
        .edited_candidate(|w| {
            enqueue_body_command::<3>(w, &w.entity_lifetime(BODY).unwrap(), impulse())?;
            Ok(())
        })
        .unwrap();
    let saved = e.checkpoint().unwrap();
    for (path, value) in [
        ("/serial", json!(0)),
        ("/records/0/target/generation", json!(9999)),
        ("/records/0/command/impulse/0", json!(100001)),
        ("/records/0/id", json!(0)),
    ] {
        let mut bad = saved.clone();
        *bad.resources
            .get_mut(body_controls_name::<3>())
            .unwrap()
            .pointer_mut(path)
            .unwrap() = value;
        assert!(
            builder().restore_checkpoint(scene(), bad).is_err(),
            "{path}"
        );
    }
    let mut bad = saved.clone();
    bad.resources.get_mut(body_controls_name::<3>()).unwrap()["forces"] = json!({BODY:{"target":e.world().entity_lifetime(BODY).unwrap(),"force":[0,0,0],"torque":[0,0,0]}});
    assert!(builder().restore_checkpoint(scene(), bad).is_err());
    assert_eq!(
        builder()
            .restore_checkpoint(scene(), saved.clone())
            .unwrap()
            .checkpoint()
            .unwrap(),
        saved
    );
}

#[test]
fn persistent_force_reservations_bound_future_publication() {
    let mut source = scene();
    for index in 2..=129 {
        source.entities.insert(
            format!("bd020000-0000-4000-8000-{index:012}"),
            source.entities[BODY].clone(),
        );
    }
    let mut e = builder().build(source, 1).unwrap();
    e = e
        .edited_candidate(|w| {
            let ids: Vec<_> = (1..=128)
                .map(|i| format!("bd020000-0000-4000-8000-{i:012}"))
                .collect();
            let mut tickets = vec![];
            for id in ids {
                tickets.push(enqueue_body_command::<3>(
                    w,
                    &w.entity_lifetime(&id).unwrap(),
                    BodyCommand::SetForces {
                        force: [1., 0., 0.],
                        torque: [0.; 3],
                    },
                )?);
            }
            *w.resource_mut::<BodyControls<3>>().unwrap() =
                prepare_body_controls::<3>(w, |_| true, |_, _| Ok(()))?;
            for id in tickets {
                acknowledge_body_command::<3>(w, id)?;
            }
            Ok(())
        })
        .unwrap();
    let before = e.checkpoint().unwrap();
    let extra = "bd020000-0000-4000-8000-000000000129";
    assert!(
        e.edited_candidate(|w| enqueue_body_command::<3>(
            w,
            &w.entity_lifetime(extra).unwrap(),
            BodyCommand::SetForces {
                force: [1., 0., 0.],
                torque: [0.; 3]
            }
        )
        .map(|_| ()))
            .is_err()
    );
    assert_eq!(before, e.checkpoint().unwrap());
    e.edited_candidate(|w| {
        // Replacing a reserved body's binding does not consume another slot.
        enqueue_body_command::<3>(
            w,
            &w.entity_lifetime(BODY).unwrap(),
            BodyCommand::SetForces {
                force: [2., 0., 0.],
                torque: [0.; 3],
            },
        )?;
        Ok(())
    })
    .unwrap();
}
