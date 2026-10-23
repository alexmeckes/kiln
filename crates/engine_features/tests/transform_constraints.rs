#[path = "../examples/support/transform_constraints.rs"]
mod fixture;

use engine_core::{Checkpoint, EngineBuilder, InputState, Transform};
use engine_features::*;
use engine_model::Scene;
use serde_json::json;

fn checksum(checkpoint: &mut Checkpoint) {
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
}

fn reject(source: Scene, expected: &str) {
    let error = fixture::builder()
        .unwrap()
        .build(source, 29)
        .err()
        .expect("candidate must reject");
    assert!(error.contains(expected), "Expected {expected}: {error}");
}

#[test]
fn complete_native_wasm_fixture_has_independent_geometry_and_exact_json_continuation() {
    let result = fixture::run().unwrap();
    assert_eq!(result["passed"], true);
    assert_eq!(result["trials"].as_array().unwrap().len(), 4);
}

#[test]
fn direct_target_cycles_and_target_descendants_reject() {
    let mut source = fixture::scene();
    source
        .entities
        .get_mut(fixture::COPY)
        .unwrap()
        .components
        .get_mut(TRANSFORM_CONSTRAINT)
        .unwrap()["target"] = json!(fixture::COPY);
    reject(source, "transform_constraint");
    let mut source = fixture::scene();
    source.entities.get_mut(fixture::TARGET).unwrap().parent = Some(fixture::COPY.into());
    reject(source, "transform_constraint");
    let mut source = fixture::scene();
    source
        .entities
        .get_mut(fixture::COPY)
        .unwrap()
        .components
        .get_mut(TRANSFORM_CONSTRAINT)
        .unwrap()["target"] = json!(fixture::CHAIN);
    reject(source, "transform_constraint");
}

#[test]
fn cycles_through_target_ancestors_and_owner_parent_dependencies_reject() {
    // COPY reads TARGET below CHAIN; CHAIN already reads COPY. No direct target cycle exists.
    let mut source = fixture::scene();
    source.entities.get_mut(fixture::TARGET).unwrap().parent = Some(fixture::CHAIN.into());
    reject(source, "transform_constraint");
    // PARENT depends on its own descendant COPY even though COPY targets a separate entity.
    let mut source = fixture::scene();
    source
        .entities
        .get_mut(fixture::PARENT)
        .unwrap()
        .components
        .insert(
            TRANSFORM_CONSTRAINT.into(),
            json!({
                "target":fixture::CHAIN,"position":{}
            }),
        );
    reject(source, "transform_constraint");
}

#[test]
fn constrained_parent_is_solved_before_child_local_conversion() {
    let mut source = fixture::scene();
    source
        .entities
        .get_mut(fixture::PARENT)
        .unwrap()
        .components
        .insert(
            TRANSFORM_CONSTRAINT.into(),
            json!({
                "target":fixture::OTHER,"position":{"offset":[20,0,0]}
            }),
        );
    let mut run = fixture::builder().unwrap().build(source, 29).unwrap();
    run.step(InputState::default()).unwrap();
    assert!(fixture::near3(
        fixture::transform(&run, fixture::PARENT).translation,
        [20., 0., 0.]
    ));
    // World COPY starts at x=20, targets x=8, partial blend gives x=14; local x=-3.
    assert!(fixture::near3(
        fixture::transform(&run, fixture::COPY).translation,
        [-3., 0.5, 0.]
    ));
    assert!(fixture::near3(
        fixture::transform(&run, fixture::CHAIN).translation,
        [15., 1., 0.]
    ));
}

#[test]
fn malformed_and_missing_state_reject_without_mutating_the_live_runtime() {
    let mut run = fixture::builder()
        .unwrap()
        .build(fixture::scene(), 29)
        .unwrap();
    run.step(InputState::default()).unwrap();
    let checkpoint = run.checkpoint().unwrap();
    let mut invalid_output =
        serde_json::to_value(fixture::state(&run, fixture::COPY).output_local.clone()).unwrap();
    invalid_output["translation"] = json!([77, 88, 99]);
    for (field, value) in [
        (
            "owner",
            json!({"entity_id":fixture::COPY,"generation":999999}),
        ),
        (
            "target",
            json!({"entity_id":fixture::TARGET,"generation":999999}),
        ),
        ("sampled_tick", json!(999999)),
        ("output_local", invalid_output),
        ("status", json!("unrecognized")),
    ] {
        let mut corrupt = checkpoint.clone();
        corrupt
            .scene
            .entities
            .get_mut(fixture::COPY)
            .unwrap()
            .components
            .get_mut(TRANSFORM_CONSTRAINT_STATE)
            .unwrap()[field] = value;
        checksum(&mut corrupt);
        assert!(run.restore(corrupt.clone()).is_err(), "{field}");
        assert_eq!(run.checkpoint().unwrap(), checkpoint, "{field}");
        assert!(
            fixture::builder()
                .unwrap()
                .restore_checkpoint(fixture::scene(), corrupt)
                .is_err(),
            "{field}"
        );
    }
    let mut missing = checkpoint.clone();
    missing
        .scene
        .entities
        .get_mut(fixture::COPY)
        .unwrap()
        .components
        .remove(TRANSFORM_CONSTRAINT_STATE);
    checksum(&mut missing);
    assert!(run.restore(missing.clone()).is_err());
    assert!(
        fixture::builder()
            .unwrap()
            .restore_checkpoint(fixture::scene(), missing)
            .is_err()
    );
    assert_eq!(run.checkpoint().unwrap(), checkpoint);
}

#[test]
fn invalid_axes_weights_offsets_and_hierarchy_geometry_reject() {
    for (field, value) in [
        ("weight", json!(-0.1)),
        ("weight", json!(1.1)),
        ("position", json!({"offset":[100001,0,0]})),
        ("rotation", json!({"kind":"copy","offset":[0,0,0,0]})),
        (
            "rotation",
            json!({"kind":"aim","local_forward":[0,0,0],"local_up":[0,1,0],"world_up":[0,1,0]}),
        ),
        (
            "rotation",
            json!({"kind":"aim","local_forward":[1,0,0],"local_up":[1,0,0],"world_up":[0,1,0]}),
        ),
        (
            "rotation",
            json!({"kind":"aim","local_forward":[1,0,0],"local_up":[0,1,0],"world_up":[0,0,0]}),
        ),
    ] {
        let mut source = fixture::scene();
        source
            .entities
            .get_mut(fixture::COPY)
            .unwrap()
            .components
            .get_mut(TRANSFORM_CONSTRAINT)
            .unwrap()[field] = value;
        reject(source, "transform_constraint");
    }
    for scale in [[0., 1., 1.], [-1., -1., -1.], [1., 2., 1.]] {
        let mut source = fixture::scene();
        source
            .entities
            .get_mut(fixture::PARENT)
            .unwrap()
            .components
            .get_mut("engine.transform3d@1")
            .unwrap()["scale"] = json!(scale);
        // Invalid base Transform scales reject before subsystem admission.
        reject(
            source,
            if scale[0] <= 0. {
                "number_out_of_range"
            } else {
                "transform_constraint"
            },
        );
    }
}

#[test]
fn physical_rig_and_animation_writers_cannot_share_constraint_authority() {
    for component in [
        "engine.body@1",
        "engine.rigid_body@1",
        "engine.rigid_body2d@1",
        "engine.character_controller@1",
        "engine.character_controller2d@1",
        "engine.rig@1",
        "engine.joint@1",
    ] {
        let mut source = fixture::scene();
        source
            .entities
            .get_mut(fixture::COPY)
            .unwrap()
            .components
            .insert(component.into(), json!({}));
        reject(source, "transform_constraint");
    }
    let mut source = fixture::scene();
    source.entities.get_mut(fixture::OTHER).unwrap().parent = Some(fixture::COPY.into());
    source
        .entities
        .get_mut(fixture::OTHER)
        .unwrap()
        .components
        .insert(
            "engine.body@1".into(),
            json!({"kind":"dynamic","solid":true}),
        );
    reject(source, "transform_constraint");
    for property in ["translation", "rotation"] {
        let value = if property == "translation" {
            json!([0, 0, 0])
        } else {
            json!([0, 0, 0, 1])
        };
        let mut source = fixture::scene();
        source.entities.get_mut(fixture::COPY).unwrap().components.insert(ANIMATION.into(),json!({
            "duration_ticks":4,"tracks":[{"property":property,"keys":[{"tick":0,"value":value}]}]
        }));
        reject(source, "transform_constraint");
    }
    let mut source = fixture::scene();
    source.entities.get_mut(fixture::COPY).unwrap().parent = None;
    source
        .entities
        .get_mut(fixture::COPY)
        .unwrap()
        .components
        .insert(PATH_TRANSFORM.into(), json!({}));
    source
        .entities
        .get_mut(fixture::COPY)
        .unwrap()
        .components
        .insert(PATH_FOLLOWER.into(), json!({"path":fixture::OTHER}));
    source
        .entities
        .get_mut(fixture::OTHER)
        .unwrap()
        .components
        .insert(
            SPATIAL_PATH.into(),
            json!({"points":[{"position":[0,0,0]},{"position":[4,0,0]}]}),
        );
    assert!(fixture::builder().unwrap().build(source, 29).is_err());
}

#[test]
fn sequence_writers_and_registered_write_path_aliases_reject_even_when_stopped() {
    use engine_features::sequence_targets::*;
    let mut registry = SequenceTargetRegistry::builtin();
    registry
        .register(SequenceTargetAdapter::component::<Transform>(
            SequenceTargetDescriptor {
                property: "fixture.alias".into(),
                component: "engine.transform3d@1".into(),
                write_paths: vec!["/translation/0".into()],
                value_types: vec![SequenceValueType::Vec3],
                parameter: false,
                bounds: None,
                description: "Aliased transform write".into(),
            },
            |value, _| Ok(SequenceValue::Vec3(value.translation)),
            |_, _, _| Ok(()),
            |_| Ok(()),
            |_, _| Ok(()),
        ))
        .unwrap();
    for property in ["transform.translation", "fixture.alias"] {
        let mut builder = EngineBuilder::new();
        registry.clone().install(&mut builder).unwrap();
        builder.add_plugin(FeaturesPlugin).unwrap();
        let mut source = fixture::scene();
        source
            .entities
            .get_mut(fixture::OTHER)
            .unwrap()
            .components
            .insert(
                SEQUENCE.into(),
                json!({
                    "duration_ticks":4,"autoplay":false,"tracks":[{
                        "target":{"entity_id":fixture::COPY,"property":property},
                        "keys":[{"tick":0,"value":{"type":"vec3","value":[0,0,0]}}]
                    }]
                }),
            );
        let error = builder
            .build(source, 29)
            .err()
            .expect("sequence authority must reject");
        assert!(error.contains("transform_constraint"), "{error}");
    }
}

fn tween(property: &str, end: SequenceValue) -> TweenRequest {
    TweenRequest {
        target: SequenceTarget {
            entity_id: fixture::COPY.into(),
            property: property.into(),
            parameter: None,
        },
        end,
        duration_ticks: 4,
        easing: SequenceEasing::Linear,
        conflict: TweenConflict::Reject,
        clock: TweenClock::Gameplay,
        scope: None,
    }
}

#[test]
fn runtime_tween_admission_cannot_take_owned_transform_fields() {
    let run = fixture::builder()
        .unwrap()
        .build(fixture::scene(), 29)
        .unwrap();
    let before = run.checkpoint().unwrap();
    for request in [
        tween("transform.translation", SequenceValue::Vec3([1., 2., 3.])),
        tween(
            "transform.rotation",
            SequenceValue::Quaternion([0., 0., 0., 1.]),
        ),
    ] {
        assert!(
            run.edited_candidate(|world| {
                start_tween(world, request)?;
                Ok(())
            })
            .is_err()
        );
        assert_eq!(run.checkpoint().unwrap(), before);
    }
}

#[test]
fn disabled_zero_weight_constraints_retain_authority_without_writing() {
    for (field, value) in [("enabled", json!(false)), ("weight", json!(0))] {
        let mut source = fixture::scene();
        source
            .entities
            .get_mut(fixture::COPY)
            .unwrap()
            .components
            .get_mut(TRANSFORM_CONSTRAINT)
            .unwrap()[field] = value;
        let mut run = fixture::builder().unwrap().build(source, 29).unwrap();
        let before = fixture::transform(&run, fixture::COPY).clone();
        run.step(InputState::default()).unwrap();
        assert_eq!(fixture::transform(&run, fixture::COPY), &before);
        assert!(
            run.edited_candidate(|world| {
                start_tween(
                    world,
                    tween("transform.translation", SequenceValue::Vec3([1., 2., 3.])),
                )?;
                Ok(())
            })
            .is_err()
        );
    }
}

#[test]
fn orphan_saved_state_and_removed_constraint_reject_atomically() {
    let mut run = fixture::builder()
        .unwrap()
        .build(fixture::scene(), 29)
        .unwrap();
    run.step(InputState::default()).unwrap();
    let checkpoint = run.checkpoint().unwrap();
    let mut orphan = checkpoint.clone();
    let saved = orphan
        .scene
        .entities
        .get_mut(fixture::COPY)
        .unwrap()
        .components
        .remove(TRANSFORM_CONSTRAINT_STATE)
        .unwrap();
    orphan
        .scene
        .entities
        .get_mut(fixture::OTHER)
        .unwrap()
        .components
        .insert(TRANSFORM_CONSTRAINT_STATE.into(), saved);
    checksum(&mut orphan);
    assert!(run.restore(orphan).is_err());
    assert_eq!(run.checkpoint().unwrap(), checkpoint);
    assert!(
        run.edited_candidate(|world| {
            world.remove_component::<TransformConstraint>(fixture::COPY)?;
            Ok(())
        })
        .is_err()
    );
    assert_eq!(run.checkpoint().unwrap(), checkpoint);
}

#[test]
fn disabled_zero_weight_targets_still_expire_and_never_rebind_recreated_uuids() {
    for (field, value) in [("enabled", json!(false)), ("weight", json!(0))] {
        let mut source = fixture::scene();
        source
            .entities
            .get_mut(fixture::COPY)
            .unwrap()
            .components
            .get_mut(TRANSFORM_CONSTRAINT)
            .unwrap()[field] = value;
        let target = source.entities[fixture::TARGET].clone();
        let mut run = fixture::builder()
            .unwrap()
            .build(source.clone(), 29)
            .unwrap();
        let pin = fixture::state(&run, fixture::COPY).target.clone();
        let output = fixture::transform(&run, fixture::COPY).clone();
        fixture::edit(&mut run, |world| {
            world.despawn(fixture::TARGET)?;
            Ok(())
        })
        .unwrap();
        run.step(InputState::default()).unwrap();
        assert_eq!(
            fixture::state(&run, fixture::COPY).status,
            TransformConstraintStatus::TargetExpired
        );
        fixture::edit(&mut run, |world| world.spawn(fixture::TARGET, target)).unwrap();
        run.step(InputState::default()).unwrap();
        assert_eq!(fixture::state(&run, fixture::COPY).target, pin);
        assert_eq!(
            fixture::state(&run, fixture::COPY).status,
            TransformConstraintStatus::TargetExpired
        );
        assert_eq!(fixture::transform(&run, fixture::COPY), &output);
        let wire = serde_json::to_string(&run.checkpoint().unwrap()).unwrap();
        let mut restored = fixture::builder()
            .unwrap()
            .restore_checkpoint(source, serde_json::from_str(&wire).unwrap())
            .unwrap();
        run.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
}

#[test]
fn disjoint_path_translation_runs_before_aim_rotation_without_stealing_scale() {
    let mut source = fixture::scene();
    for (key, value) in [
        (PATH_TRANSFORM, json!({})),
        (
            PATH_FOLLOWER,
            json!({"path":fixture::OTHER,"speed":60,"autoplay":true}),
        ),
    ] {
        source
            .entities
            .get_mut(fixture::AIM)
            .unwrap()
            .components
            .insert(key.into(), value);
    }
    source
        .entities
        .get_mut(fixture::OTHER)
        .unwrap()
        .components
        .insert(
            SPATIAL_PATH.into(),
            json!({
                "points":[{"position":[0,0,0]},{"position":[4,0,0]}]
            }),
        );
    let mut run = fixture::builder().unwrap().build(source, 29).unwrap();
    run.step(InputState::default()).unwrap();
    let transform = fixture::transform(&run, fixture::AIM);
    assert!(fixture::near3(transform.translation, [1., 0., 0.]));
    let forward = (glam::Quat::from_array(transform.rotation) * glam::Vec3::X).to_array();
    let length = 17_f32.sqrt();
    assert!(
        fixture::near3(forward, [-1. / length, 0., 4. / length]),
        "{forward:?}"
    );
    assert_eq!(transform.scale, [1.; 3]);
}

#[test]
fn later_output_overflow_publishes_no_earlier_staged_transform_or_sample() {
    let mut source = fixture::scene();
    // COPY is solved first, then AIM, then CHAIN. Every authored coordinate and
    // offset is valid individually; CHAIN's desired x=9+100000 is out of bounds.
    source
        .entities
        .get_mut(fixture::CHAIN)
        .unwrap()
        .components
        .get_mut(TRANSFORM_CONSTRAINT)
        .unwrap()["position"]["offset"] = json!([100000, 0, 0]);
    let mut run = fixture::builder().unwrap().build(source, 29).unwrap();
    let before = [fixture::COPY, fixture::AIM, fixture::CHAIN].map(|id| {
        (
            fixture::transform(&run, id).clone(),
            fixture::state(&run, id).clone(),
        )
    });
    assert_eq!(before[0].0.translation, [0.; 3]);
    let error = run.step(InputState::default()).unwrap_err();
    assert!(error.contains("bounded"), "{error}");
    for (id, (transform, state)) in [fixture::COPY, fixture::AIM, fixture::CHAIN]
        .into_iter()
        .zip(before)
    {
        assert_eq!(
            fixture::transform(&run, id),
            &transform,
            "Partial transform publication on {id}"
        );
        assert_eq!(
            fixture::state(&run, id),
            &state,
            "Partial sampled-state publication on {id}"
        );
    }
}

#[test]
fn removing_target_transform_expires_same_incarnation_until_explicit_reset() {
    let mut run = fixture::builder()
        .unwrap()
        .build(fixture::scene(), 29)
        .unwrap();
    run.step(InputState::default()).unwrap();
    let target = fixture::transform(&run, fixture::TARGET).clone();
    let output = fixture::transform(&run, fixture::COPY).clone();
    let historical = fixture::state(&run, fixture::COPY).clone();
    let pin = run.world().entity_lifetime(fixture::TARGET).unwrap();
    fixture::edit(&mut run, |world| {
        world.remove_component::<Transform>(fixture::TARGET)?;
        Ok(())
    })
    .unwrap();
    assert_eq!(run.world().entity_lifetime(fixture::TARGET).unwrap(), pin);
    assert_eq!(fixture::state(&run, fixture::COPY), &historical);
    let wire = serde_json::to_string(&run.checkpoint().unwrap()).unwrap();
    let mut restored = fixture::builder()
        .unwrap()
        .restore_checkpoint(fixture::scene(), serde_json::from_str(&wire).unwrap())
        .unwrap();
    run.step(InputState::default()).unwrap();
    restored.step(InputState::default()).unwrap();
    assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
    assert_eq!(
        fixture::state(&run, fixture::COPY).status,
        TransformConstraintStatus::TargetExpired
    );
    assert_eq!(fixture::transform(&run, fixture::COPY), &output);
    fixture::edit(&mut run, |world| world.insert(fixture::TARGET, target)).unwrap();
    run.step(InputState::default()).unwrap();
    assert_eq!(fixture::state(&run, fixture::COPY).target, pin);
    assert_eq!(
        fixture::state(&run, fixture::COPY).status,
        TransformConstraintStatus::TargetExpired
    );
    assert_eq!(fixture::transform(&run, fixture::COPY), &output);
    fixture::edit(&mut run, |world| {
        reset_transform_constraint(world, fixture::COPY)
    })
    .unwrap();
    run.step(InputState::default()).unwrap();
    assert_eq!(
        fixture::state(&run, fixture::COPY).status,
        TransformConstraintStatus::Ready
    );
    assert!(fixture::near3(
        fixture::transform(&run, fixture::COPY).translation,
        [-0.75, 0.75, 0.]
    ));
}

#[test]
fn queued_target_deletion_restores_pending_work_and_applies_before_constraint_expiry() {
    use engine_core::{
        EntityBatch,
        deferred_commands::{DeferredCommandsPlugin, DeferredOutcome},
    };
    let builder = || {
        let mut builder = fixture::builder().unwrap();
        builder.add_plugin(DeferredCommandsPlugin).unwrap();
        builder
    };
    let mut run = builder().build(fixture::scene(), 29).unwrap();
    run.step(InputState::default()).unwrap();
    let retained = fixture::transform(&run, fixture::COPY).clone();
    let historical = fixture::state(&run, fixture::COPY).clone();
    let mut ticket = None;
    fixture::edit(&mut run, |world| {
        ticket = Some(world.defer_entity_batch(
            &world.entity_lifetime(fixture::OTHER).unwrap(),
            EntityBatch {
                despawn: [fixture::TARGET.into()].into(),
                ..Default::default()
            },
        )?);
        Ok(())
    })
    .unwrap();
    let ticket = ticket.unwrap();
    assert!(run.world().contains(fixture::TARGET));
    assert_eq!(fixture::state(&run, fixture::COPY), &historical);
    assert_eq!(run.world().pending_deferred_commands(), vec![ticket]);
    assert!(run.world().deferred_receipt(ticket).is_none());
    let wire = serde_json::to_string(&run.checkpoint().unwrap()).unwrap();
    let mut restored = builder()
        .restore_checkpoint(fixture::scene(), serde_json::from_str(&wire).unwrap())
        .unwrap();
    assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
    for _ in 0..3 {
        run.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(run.snapshot().unwrap(), restored.snapshot().unwrap());
        assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
        assert!(!run.world().contains(fixture::TARGET));
        assert!(run.world().pending_deferred_commands().is_empty());
        assert_eq!(
            run.world().deferred_receipt(ticket).unwrap().outcome,
            DeferredOutcome::Applied
        );
        assert_eq!(
            fixture::state(&run, fixture::COPY).status,
            TransformConstraintStatus::TargetExpired
        );
        assert_eq!(
            fixture::state(&run, fixture::COPY).target,
            historical.target
        );
        assert_eq!(fixture::transform(&run, fixture::COPY), &retained);
    }
}

fn damped_scene() -> Scene {
    let mut source = fixture::scene();
    let constraint = source
        .entities
        .get_mut(fixture::COPY)
        .unwrap()
        .components
        .get_mut(TRANSFORM_CONSTRAINT)
        .unwrap();
    constraint["weight"] = json!(1);
    constraint["position"]["damping"] = json!({"response_seconds":0.5,"max_speed":100});
    constraint["rotation"]["damping"] = json!({"response_seconds":0.5,"max_angular_speed":4});
    source
}

#[test]
fn damped_settings_reject_invalid_bounds_and_ambiguous_weight() {
    for (field, value) in [
        ("response_seconds", json!(0)),
        ("response_seconds", json!(61)),
        ("max_speed", json!(-1)),
        ("max_speed", json!(100001)),
    ] {
        let mut source = damped_scene();
        source
            .entities
            .get_mut(fixture::COPY)
            .unwrap()
            .components
            .get_mut(TRANSFORM_CONSTRAINT)
            .unwrap()["position"]["damping"][field] = value;
        assert!(fixture::builder().unwrap().build(source, 29).is_err());
    }
    let mut source = damped_scene();
    source
        .entities
        .get_mut(fixture::COPY)
        .unwrap()
        .components
        .get_mut(TRANSFORM_CONSTRAINT)
        .unwrap()["weight"] = json!(0.5);
    assert!(fixture::builder().unwrap().build(source, 29).is_err());
}

#[test]
fn damping_restore_rejects_missing_forged_momentum_and_time() {
    let source = damped_scene();
    let mut run = fixture::builder()
        .unwrap()
        .build(source.clone(), 29)
        .unwrap();
    run.step(InputState::default()).unwrap();
    let original = run.checkpoint().unwrap();
    for (path, value) in [
        ("/angular_damping", serde_json::Value::Null),
        ("/angular_damping/dt", json!(0)),
        ("/angular_damping/dt", json!(1. / 30.)),
        ("/angular_damping/input_velocity", json!([1, 2, 3])),
        ("/angular_damping/output_velocity", json!([1, 2, 3])),
        ("/angular_damping/output_velocity", json!([100001, 0, 0])),
        ("/damping", serde_json::Value::Null),
        ("/damping/dt", json!(0)),
        ("/damping/dt", json!(1. / 30.)),
        ("/damping/input_velocity", json!([1, 2, 3])),
        ("/damping/output_velocity", json!([1, 2, 3])),
        ("/damping/output_velocity", json!([100001, 0, 0])),
    ] {
        let mut bad = original.clone();
        let state = bad
            .scene
            .entities
            .get_mut(fixture::COPY)
            .unwrap()
            .components
            .get_mut(TRANSFORM_CONSTRAINT_STATE)
            .unwrap();
        *state.pointer_mut(path).unwrap() = value;
        checksum(&mut bad);
        assert!(
            fixture::builder()
                .unwrap()
                .restore_checkpoint(source.clone(), bad)
                .is_err(),
            "accepted forged {path}"
        );
    }
    let mut bad = original.clone();
    bad.scene
        .entities
        .get_mut(fixture::COPY)
        .unwrap()
        .components
        .get_mut(TRANSFORM_CONSTRAINT_STATE)
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("damping");
    checksum(&mut bad);
    assert!(
        fixture::builder()
            .unwrap()
            .restore_checkpoint(source, bad)
            .is_err()
    );
    assert_eq!(run.checkpoint().unwrap(), original);
}

#[test]
fn disabled_damping_preserves_zero_momentum_and_rejects_forged_reset_state() {
    let mut source = damped_scene();
    source
        .entities
        .get_mut(fixture::COPY)
        .unwrap()
        .components
        .get_mut(TRANSFORM_CONSTRAINT)
        .unwrap()["enabled"] = json!(false);
    let mut run = fixture::builder()
        .unwrap()
        .build(source.clone(), 29)
        .unwrap();
    let held = fixture::state(&run, fixture::COPY).clone();
    run.advance(3, InputState::default()).unwrap();
    assert_eq!(fixture::state(&run, fixture::COPY), &held);
    assert_eq!(held.damping.unwrap().output_velocity, [0.; 3]);
    assert_eq!(held.angular_damping.unwrap().output_velocity, [0.; 3]);
    let mut bad = run.checkpoint().unwrap();
    bad.scene
        .entities
        .get_mut(fixture::COPY)
        .unwrap()
        .components
        .get_mut(TRANSFORM_CONSTRAINT_STATE)
        .unwrap()["damping"]["input_velocity"] = json!([1, 0, 0]);
    checksum(&mut bad);
    assert!(
        fixture::builder()
            .unwrap()
            .restore_checkpoint(source, bad)
            .is_err()
    );
}

#[test]
fn failed_later_output_cannot_publish_earlier_damping_momentum() {
    let mut source = damped_scene();
    source
        .entities
        .get_mut(fixture::CHAIN)
        .unwrap()
        .components
        .get_mut(TRANSFORM_CONSTRAINT)
        .unwrap()["position"]["offset"] = json!([100000, 0, 0]);
    let mut run = fixture::builder().unwrap().build(source, 29).unwrap();
    let before = fixture::state(&run, fixture::COPY).clone();
    let position = fixture::transform(&run, fixture::COPY).clone();
    assert!(run.step(InputState::default()).is_err());
    assert_eq!(fixture::state(&run, fixture::COPY), &before);
    assert_eq!(fixture::transform(&run, fixture::COPY), &position);
}

#[test]
fn angular_settings_and_unapplied_angular_history_reject_invalid_admission() {
    for (field, value) in [
        ("response_seconds", json!(0)),
        ("response_seconds", json!(61)),
        ("max_angular_speed", json!(0)),
        ("max_angular_speed", json!(100001)),
    ] {
        let mut source = damped_scene();
        source
            .entities
            .get_mut(fixture::COPY)
            .unwrap()
            .components
            .get_mut(TRANSFORM_CONSTRAINT)
            .unwrap()["rotation"]["damping"][field] = value;
        assert!(fixture::builder().unwrap().build(source, 29).is_err());
    }
    let source = damped_scene();
    let run = fixture::builder()
        .unwrap()
        .build(source.clone(), 29)
        .unwrap();
    for path in [
        "/angular_damping/input_velocity",
        "/angular_damping/output_velocity",
    ] {
        let mut bad = run.checkpoint().unwrap();
        *bad.scene
            .entities
            .get_mut(fixture::COPY)
            .unwrap()
            .components
            .get_mut(TRANSFORM_CONSTRAINT_STATE)
            .unwrap()
            .pointer_mut(path)
            .unwrap() = json!([0, 1, 0]);
        checksum(&mut bad);
        assert!(
            fixture::builder()
                .unwrap()
                .restore_checkpoint(source.clone(), bad)
                .is_err()
        );
    }
    let mut bad = run.checkpoint().unwrap();
    bad.scene
        .entities
        .get_mut(fixture::COPY)
        .unwrap()
        .components
        .get_mut(TRANSFORM_CONSTRAINT_STATE)
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("angular_damping");
    checksum(&mut bad);
    assert!(
        fixture::builder()
            .unwrap()
            .restore_checkpoint(source, bad)
            .is_err()
    );
}
