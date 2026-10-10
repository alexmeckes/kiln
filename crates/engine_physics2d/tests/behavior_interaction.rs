use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_features::{
    FeaturesPlugin,
    behavior::{BEHAVIOR, BehaviorRegistry},
};
use engine_physics2d::*;
use serde_json::json;

#[path = "../examples/support/behavior_interaction.rs"]
mod fixture;
use fixture::*;

#[test]
fn prior_tick_enter_hold_exit_survives_diagnostic_overflow() {
    for sensor in [true, false] {
        let mut builder = builder(true);
        builder
            .add_system(
                SystemDescriptor::new("test.diagnostics").after("physics2d.step"),
                |world, _| {
                    for _ in 0..600 {
                        world.emit("test.noise", OBSERVER, None, "diagnostic pressure");
                    }
                    Ok(())
                },
            )
            .unwrap();
        let mut engine = builder.build(scene(sensor), 1).unwrap();
        engine.step(InputState::default()).unwrap();
        assert_eq!(active(&engine), "waiting");
        assert!(
            engine
                .world()
                .events()
                .iter()
                .all(|event| event.kind == "test.noise")
        );
        assert_eq!(
            inspect_physics2d_interactions(engine.world())
                .unwrap()
                .observations
                .len(),
            1
        );
        engine.step(InputState::default()).unwrap();
        assert_eq!(active(&engine), "entered");
        engine.advance(4, InputState::default()).unwrap();
        assert_eq!(active(&engine), "held");
        engine = engine
            .edited_candidate(|world| {
                let mut transform = world.get::<Transform>(OTHER).unwrap().clone();
                transform.translation[0] = 20.;
                world.insert(OTHER, transform)
            })
            .unwrap();
        engine.step(InputState::default()).unwrap();
        assert_eq!(active(&engine), "held");
        engine.step(InputState::default()).unwrap();
        assert_eq!(active(&engine), "done");
    }
}

#[test]
fn pending_edges_restore_exactly_and_forged_frames_fail() {
    let source = scene(true);
    let mut engine = builder(true).build(source.clone(), 1).unwrap();
    engine.step(InputState::default()).unwrap();
    let checkpoint = engine.checkpoint().unwrap();
    let mut restored = builder(true)
        .restore_checkpoint(source.clone(), checkpoint.clone())
        .unwrap();
    for _ in 0..8 {
        engine.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
    for mutation in ["clock", "membership", "touching", "duplicate", "identity"] {
        let mut forged = checkpoint.clone();
        let frame = &mut forged
            .resources
            .get_mut(PHYSICS2D_INTERACTION_FRAME)
            .unwrap()["frame"];
        match mutation {
            "clock" => frame["tick"] = json!(12),
            "membership" => frame["observations"] = json!([]),
            "touching" => frame["observations"][0]["touching"] = json!(false),
            "duplicate" => {
                let item = frame["observations"][0].clone();
                frame["observations"].as_array_mut().unwrap().push(item);
            }
            "identity" => frame["observations"][0]["pair"]["second"] = json!(OBSERVER),
            _ => unreachable!(),
        }
        forged.checksum = engine_core::canonical_hash(&(
            forged.format,
            &forged.engine,
            &forged.catalog_hash,
            &forged.scene_revision,
            forged.tick,
            forged.seed,
            &forged.scene,
            &forged.resources,
            &forged.events,
        ))
        .unwrap();
        assert!(
            builder(true)
                .restore_checkpoint(source.clone(), forged)
                .is_err(),
            "{mutation}"
        );
    }
}

#[test]
fn collision_filters_prevent_delivery_and_read_only_inspection_changes_nothing() {
    let mut source = scene(true);
    source
        .entities
        .get_mut(OTHER)
        .unwrap()
        .components
        .get_mut(COLLIDER2D)
        .unwrap()["filter"] = json!(0);
    let mut engine = builder(true).build(source, 1).unwrap();
    engine.advance(5, InputState::default()).unwrap();
    assert_eq!(active(&engine), "waiting");
    let before = engine.checkpoint().unwrap();
    assert!(
        !inspect_physics2d_interactions(engine.world())
            .unwrap()
            .observations[0]
            .touching
    );
    assert_eq!(before, engine.checkpoint().unwrap());
}

#[test]
fn removal_of_a_closed_observer_group_drops_subscriptions() {
    let mut engine = builder(true).build(scene(true), 1).unwrap();
    engine.step(InputState::default()).unwrap();
    let engine = engine
        .edited_candidate(|world| {
            world.despawn(OBSERVER)?;
            world.despawn(OTHER)?;
            Ok(())
        })
        .unwrap();
    assert!(
        inspect_physics2d_interactions(engine.world())
            .unwrap()
            .observations
            .is_empty()
    );
    engine.checkpoint().unwrap();
}

#[test]
fn missing_plugin_and_invalid_pair_authority_fail_explicitly() {
    let mut engine = builder(false).build(scene(true), 1).unwrap();
    assert!(
        engine
            .step(InputState::default())
            .unwrap_err()
            .contains("Missing Physics2dBehaviorPlugin")
    );
    for mutation in ["other_type", "self_pair", "wrong_kind", "literal_uuid"] {
        let mut source = scene(true);
        match mutation {
            "other_type" => {
                source
                    .entities
                    .get_mut(OTHER)
                    .unwrap()
                    .components
                    .remove(RIGID_BODY2D);
            }
            "self_pair" => {
                source
                    .entities
                    .get_mut(OBSERVER)
                    .unwrap()
                    .components
                    .get_mut(BEHAVIOR)
                    .unwrap()["bindings"][0]["entity_id"] = json!(OBSERVER)
            }
            "wrong_kind" => {
                source
                    .entities
                    .get_mut(OBSERVER)
                    .unwrap()
                    .components
                    .get_mut(COLLIDER2D)
                    .unwrap()["sensor"] = json!(false)
            }
            "literal_uuid" => {
                source
                    .entities
                    .get_mut(OBSERVER)
                    .unwrap()
                    .components
                    .get_mut(BEHAVIOR)
                    .unwrap()["states"][0]["transitions"][0]["conditions"][0]["arguments"]["other"] =
                    json!({"kind":"literal","value":{"type":"text","value":OTHER}})
            }
            _ => unreachable!(),
        }
        assert!(builder(true).build(source, 1).is_err(), "{mutation}");
    }
}

#[test]
fn independent_observers_and_complete_saved_continuation() {
    fixture::run().unwrap();
}

#[test]
fn feature_first_installation_keeps_behavior_before_physics() {
    let mut builder = EngineBuilder::new();
    let mut registry = BehaviorRegistry::builtin();
    register_physics2d_behaviors(&mut registry).unwrap();
    registry.install(&mut builder).unwrap();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder.add_plugin(Physics2dPlugin).unwrap();
    builder.add_plugin(Physics2dBehaviorPlugin).unwrap();
    let mut engine = builder.build(scene(true), 1).unwrap();
    let (result, trace) = engine.step_traced(InputState::default());
    result.unwrap();
    let behavior = trace
        .iter()
        .position(|entry| entry.system == "features.behavior")
        .unwrap();
    let physics = trace
        .iter()
        .position(|entry| entry.system == "physics2d.step")
        .unwrap();
    assert!(behavior < physics);
    assert_eq!(active(&engine), "waiting");
    engine.step(InputState::default()).unwrap();
    assert_eq!(active(&engine), "entered");
}

#[test]
fn authoring_capacity_counts_unique_bound_pairs_not_condition_calls() {
    let make_source = |owners| {
        let mut source = scene(true);
        source.entities.clear();
        let other_ids: Vec<_> = (100..116)
            .map(|index| format!("ab000000-0000-4000-8000-{index:012x}"))
            .collect();
        for id in &other_ids {
            source
                .entities
                .insert(id.clone(), entity(false, false, [0.8, 0., 0.]));
        }
        for index in 1..=owners {
            let id = format!("ab000000-0000-4000-8000-{index:012x}");
            let mut observer = entity(true, true, [0.; 3]);
            let bindings: Vec<_> = other_ids
                .iter()
                .enumerate()
                .map(|(index, id)| json!({"name":format!("other_{index}"),"entity_id":id}))
                .collect();
            let transitions: Vec<_> = (0..16).map(|index| json!({
                "to":"waiting", "trigger":{"kind":"always"},
                "conditions":[{"capability":"physics2d.sensor_touching","arguments":{"other":{"kind":"binding","name":format!("other_{index}")}}}]
            })).collect();
            observer.components.insert(BEHAVIOR.into(), json!({"initial":"waiting","bindings":bindings,"states":[{"name":"waiting","transitions":transitions}]}));
            source.entities.insert(id, observer);
        }
        source
    };
    let builder = builder(true);
    let accepted = make_source(16).validate_with_registry(builder.model_registry());
    assert!(accepted.is_empty(), "{accepted:?}");
    let rejected = make_source(17).validate_with_registry(builder.model_registry());
    assert!(
        rejected
            .iter()
            .any(|error| error.code == "interaction_subscriptions"),
        "{rejected:?}"
    );
}

#[test]
fn fresh_world_admission_at_a_continuous_clock_has_no_synthetic_edge() {
    let source = scene(true);
    let entities = source.entities.clone();
    let mut engine = builder(true)
        .build_composed(source, 1, 77, Default::default(), entities)
        .unwrap();
    let frame = inspect_physics2d_interactions(engine.world()).unwrap();
    assert_eq!(frame.initialized_tick, 77);
    assert_eq!(frame.tick, None);
    assert!(
        frame
            .observations
            .iter()
            .all(|entry| entry.previous == entry.touching)
    );
    engine.checkpoint().unwrap();
    engine.step(InputState::default()).unwrap();
    assert_eq!(active(&engine), "waiting");
    engine.step(InputState::default()).unwrap();
    assert_eq!(active(&engine), "entered");
}

#[test]
fn zero_delta_reconciliation_keeps_pending_delivery_and_world_clock() {
    let mut engine = builder(true).build(scene(true), 1).unwrap();
    engine.step(InputState::default()).unwrap();
    let before = inspect_physics2d_interactions(engine.world())
        .unwrap()
        .clone();
    let mut reconciled = engine.edited_candidate(|_| Ok(())).unwrap();
    assert_eq!(reconciled.tick(), engine.tick());
    assert_eq!(
        inspect_physics2d_interactions(reconciled.world()).unwrap(),
        &before
    );
    reconciled.step(InputState::default()).unwrap();
    assert_eq!(active(&reconciled), "entered");
}
