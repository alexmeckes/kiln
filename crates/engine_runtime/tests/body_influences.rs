#[path = "../examples/support/body_influences.rs"]
mod fixture;
#[test]
fn composed_forces_gravity_and_saved_continuation() {
    assert_eq!(fixture::run().unwrap()["passed"], true);
}
use engine_core::body_influences::*;
use engine_core::{Checkpoint, InputState};
use serde_json::json;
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
fn force(x: f32) -> BodyInfluence {
    BodyInfluence::Force {
        force: [x, 0., 0.],
        torque: [0.; 3],
    }
}
fn admission<const D: u8>() {
    let source = fixture::scene::<D>();
    let mut e = fixture::builder::<D>()
        .unwrap()
        .build(source.clone(), 7)
        .unwrap();
    let mut first = None;
    e = e
        .edited_candidate(|w| {
            for _ in 0..MAX_BODY_INFLUENCES {
                let id = fixture::add::<D>(w, fixture::SOURCE, fixture::LIGHT, force(0.))?;
                first.get_or_insert(id);
            }
            let before = body_influences::<D>(w).to_vec();
            assert!(fixture::add::<D>(w, fixture::SOURCE, fixture::LIGHT, force(0.)).is_err());
            assert_eq!(body_influences::<D>(w), before);
            for v in [
                force(f32::INFINITY),
                force(100001.),
                BodyInfluence::Gravity {
                    acceleration: [101., 0., 0.],
                    priority: 0,
                },
            ] {
                assert!(update_body_influence::<D>(w, first.unwrap(), v).is_err());
                assert_eq!(body_influences::<D>(w), before);
            }
            assert!(fixture::add::<D>(w, fixture::SOURCE, fixture::OTHER, force(1.)).is_err());
            if D == 2 {
                assert!(
                    update_body_influence::<D>(
                        w,
                        first.unwrap(),
                        BodyInfluence::Gravity {
                            acceleration: [0., 0., 1.],
                            priority: 0
                        }
                    )
                    .is_err()
                );
            }
            Ok(())
        })
        .unwrap();
    e.step(InputState::default()).unwrap();
    let saved = e.checkpoint().unwrap();
    let name = body_influences_name::<D>();
    for mutation in 0..10 {
        let mut bad = saved.clone();
        let resource = bad.resources.get_mut(name).unwrap();
        match mutation {
            0 => resource["serial"] = json!(0),
            1 => resource["records"][0]["source"]["generation"] = json!(engine_core::MAX_TICK),
            2 => resource["records"].as_array_mut().unwrap().swap(0, 1),
            3 => {
                resource["sampled"][fixture::LIGHT]["gravity_source"] = json!(engine_core::MAX_TICK)
            }
            4 => resource["sampled"][fixture::LIGHT]["contributors"][0] = json!(0),
            5 => resource["records"][0]["target"]["entity_id"] = json!("not-a-uuid"),
            6 => resource["sampled"][fixture::LIGHT]["target"]["entity_id"] = json!(fixture::HEAVY),
            7 => resource["sampled"][fixture::LIGHT]["gravity"] = json!([1001., 0., 0.]),
            8 => resource["records"][0]["target"]["entity_id"] = json!(fixture::HEAVY),
            _ => resource["unknown"] = json!(true),
        }
        resign(&mut bad);
        assert!(
            fixture::builder::<D>()
                .unwrap()
                .restore_checkpoint(source.clone(), bad)
                .is_err(),
            "Forged case {mutation}"
        );
    }
    // Freeing capacity preserves the monotonic sequence; failed admission doesn't burn IDs.
    let old = first.unwrap();
    e = e
        .edited_candidate(|w| {
            assert!(cancel_body_influence::<D>(w, old)?);
            let new = fixture::add::<D>(w, fixture::SOURCE, fixture::LIGHT, force(0.))?;
            assert_eq!(
                serde_json::to_value(new).unwrap(),
                json!(MAX_BODY_INFLUENCES + 1)
            );
            assert!(update_body_influence::<D>(w, old, force(1.)).is_err());
            Ok(())
        })
        .unwrap();
    assert_eq!(body_influences::<D>(e.world()).len(), MAX_BODY_INFLUENCES);
}
#[test]
fn bounded_admission_and_restore_validation() {
    admission::<2>();
    admission::<3>();
}

fn overflow<const D: u8>() {
    let mut e = fixture::builder::<D>()
        .unwrap()
        .build(fixture::scene::<D>(), 7)
        .unwrap();
    let mut queued = None;
    e = e
        .edited_candidate(|w| {
            fixture::add::<D>(w, fixture::SOURCE, fixture::LIGHT, force(100000.))?;
            let pin = w.entity_lifetime(fixture::LIGHT).unwrap();
            let command = engine_core::body_controls::BodyCommand::Wake;
            queued = Some(if D == 2 {
                engine_physics2d::queue_body_command(w, &pin, command)?
            } else {
                engine_physics::queue_body_command(w, &pin, command)?
            });
            Ok(())
        })
        .unwrap();
    let error = e.step(InputState::default()).unwrap_err();
    assert!(
        error.contains("Combined body influences exceed velocity bounds"),
        "{error}"
    );
    assert!(
        engine_core::body_controls::body_command_record::<D>(e.world(), queued.unwrap())
            .unwrap()
            .outcome
            .is_none()
    );
    assert!(body_influence_sample::<D>(e.world(), fixture::LIGHT).is_none());
    let motion = if D == 2 {
        engine_physics2d::body_motion(e.world(), fixture::LIGHT)
    } else {
        engine_physics::body_motion(e.world(), fixture::LIGHT)
    }
    .unwrap();
    assert_eq!(motion.linear, [0.; 3]);
}
#[test]
fn unsafe_combination_does_not_publish_partial_commands_or_samples() {
    overflow::<2>();
    overflow::<3>();
}
fn authority_and_locks<const D: u8>() {
    let source = fixture::scene::<D>();
    let mut e = fixture::builder::<D>()
        .unwrap()
        .build(source.clone(), 7)
        .unwrap();
    e = e
        .edited_candidate(|w| {
            fixture::add::<D>(
                w,
                fixture::SOURCE,
                fixture::LIGHT,
                BodyInfluence::Gravity {
                    acceleration: [6., 6., 0.],
                    priority: 0,
                },
            )?;
            w.insert(
                fixture::LIGHT,
                engine_core::body_motion_settings::BodyMotionSettings::<D> {
                    lock_translation: [true, false, false],
                    ..Default::default()
                },
            )
        })
        .unwrap();
    e.step(InputState::default()).unwrap();
    let motion = if D == 2 {
        engine_physics2d::body_motion(e.world(), fixture::LIGHT)
    } else {
        engine_physics::body_motion(e.world(), fixture::LIGHT)
    }
    .unwrap();
    assert_eq!(motion.linear[0], 0.);
    assert!((motion.linear[1] - 0.1).abs() < 0.002);
    e = e
        .edited_candidate(|w| {
            w.remove_component::<engine_core::body_motion_settings::BodyMotionSettings<D>>(
                fixture::LIGHT,
            )?;
            if D == 2 {
                let mut body = w
                    .get::<engine_physics2d::RigidBody2d>(fixture::LIGHT)
                    .unwrap()
                    .clone();
                body.kind = engine_physics2d::BodyKind2d::Kinematic;
                w.insert(fixture::LIGHT, body)
            } else {
                let mut body = w
                    .get::<engine_physics::RigidBody>(fixture::LIGHT)
                    .unwrap()
                    .clone();
                body.kind = "kinematic".into();
                w.insert(fixture::LIGHT, body)
            }
        })
        .unwrap();
    assert_eq!(body_influences::<D>(e.world()).len(), 1);
    let cp = e.checkpoint().unwrap();
    let mut restored = fixture::builder::<D>()
        .unwrap()
        .restore_checkpoint(source, cp.clone())
        .unwrap();
    assert_eq!(restored.checkpoint().unwrap(), cp);
    e.step(InputState::default()).unwrap();
    restored.step(InputState::default()).unwrap();
    assert!(body_influences::<D>(e.world()).is_empty());
    assert_eq!(restored.checkpoint().unwrap(), e.checkpoint().unwrap());
}
#[test]
fn gravity_respects_locks_and_changed_target_authority() {
    authority_and_locks::<2>();
    authority_and_locks::<3>();
}
fn gravity_change_builder<const D: u8>() -> engine_core::EngineBuilder {
    let mut builder = fixture::builder::<D>().unwrap();
    builder
        .add_system(
            engine_core::SystemDescriptor::new("fixture.gravity_change").before(if D == 2 {
                "physics2d.step"
            } else {
                "physics.step"
            }),
            |w, context| {
                if context.tick == 1 {
                    if D == 2 {
                        w.resource_mut::<engine_physics2d::Physics2dSettings>()
                            .unwrap()
                            .gravity = [0., 12.];
                    } else {
                        w.resource_mut::<engine_physics::PhysicsSettings>()
                            .unwrap()
                            .gravity = [0., 12., 0.];
                    }
                    let handle = body_influences::<D>(w)[0].id;
                    cancel_body_influence::<D>(w, handle)?;
                }
                Ok(())
            },
        )
        .unwrap();
    builder
}
fn current_world_gravity<const D: u8>() {
    let source = fixture::scene::<D>();
    let mut e = gravity_change_builder::<D>()
        .build(source.clone(), 7)
        .unwrap();
    e = e
        .edited_candidate(|w| {
            fixture::add::<D>(
                w,
                fixture::SOURCE,
                fixture::LIGHT,
                BodyInfluence::Gravity {
                    acceleration: [0.; 3],
                    priority: 0,
                },
            )?;
            Ok(())
        })
        .unwrap();
    e.step(InputState::default()).unwrap();
    let mut restored = gravity_change_builder::<D>()
        .restore_checkpoint(source, e.checkpoint().unwrap())
        .unwrap();
    e.step(InputState::default()).unwrap();
    restored.step(InputState::default()).unwrap();
    assert_eq!(restored.checkpoint().unwrap(), e.checkpoint().unwrap());
    assert_eq!(
        body_influence_sample::<D>(e.world(), fixture::LIGHT)
            .unwrap()
            .gravity,
        [0., 12., 0.]
    );
    let motion = if D == 2 {
        engine_physics2d::body_motion(e.world(), fixture::LIGHT)
    } else {
        engine_physics::body_motion(e.world(), fixture::LIGHT)
    }
    .unwrap();
    assert!((motion.linear[1] - 0.2).abs() < 0.002);
}
#[test]
fn cancellation_uses_current_world_gravity() {
    current_world_gravity::<2>();
    current_world_gravity::<3>();
}
