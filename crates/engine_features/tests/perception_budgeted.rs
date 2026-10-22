use engine_core::{Engine, EngineBuilder, Plugin, Transform, canonical_hash};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

fn sensor(index: usize) -> String {
    format!("79120000-0000-4000-8000-{index:012x}")
}
fn target(index: usize) -> String {
    format!("79120000-0000-4000-8000-{:012x}", index + 256)
}
fn sensor_entity(dimension: PerceptionDimension) -> EntityDef {
    EntityDef {
        label: "Budgeted sensor".into(),
        parent: None,
        components: BTreeMap::from([
            (engine_model::TRANSFORM.into(), json!(Transform::default())),
            (
                PERCEPTION.into(),
                json!(Perception {
                    dimension,
                    range: 10.,
                    cone_cos: -1.,
                    forward: [1., 0., 0.],
                    memory_ticks: 20,
                    ..Default::default()
                }),
            ),
        ]),
    }
}
fn scene(sensors: usize) -> Scene {
    let mut entities = BTreeMap::new();
    for index in 1..=sensors {
        entities.insert(
            sensor(index),
            sensor_entity(if index % 2 == 0 {
                PerceptionDimension::Xy
            } else {
                PerceptionDimension::Xyz
            }),
        );
    }
    for index in 0..128 {
        entities.insert(
            target(index),
            EntityDef {
                label: "Sight target".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: [
                                2. + (index % 8) as f32 * 0.1,
                                (index / 8) as f32 * 0.1,
                                0.
                            ],
                            ..Default::default()
                        }),
                    ),
                    (PERCEPTION_TARGET.into(), json!(PerceptionTarget::default())),
                ]),
            },
        );
    }
    Scene {
        schema_version: 1,
        id: "79120000-0000-4000-8000-000000000000".into(),
        label: "Budgeted perception".into(),
        entities,
    }
}
fn builder(budget: Option<usize>) -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    FeaturesPlugin.build(&mut builder).unwrap();
    PerceptionPlugin.build(&mut builder).unwrap();
    if let Some(sight_budget) = budget {
        PerceptionBudgetedPlugin { sight_budget }
            .build(&mut builder)
            .unwrap();
    }
    builder.enable_player_controls("pause").unwrap();
    builder
}
fn build(sensors: usize, budget: usize) -> Engine {
    builder(Some(budget)).build(scene(sensors), 23).unwrap()
}
fn current_samples(engine: &Engine, sensors: usize) -> BTreeSet<String> {
    (1..=sensors)
        .map(sensor)
        .filter(|id| {
            inspect_perception(engine.world(), id)
                .unwrap()
                .frame
                .as_ref()
                .is_some_and(|frame| !frame.sight.is_empty())
        })
        .collect()
}
fn replay_step(original: &mut Engine, restored: &mut Engine) {
    original.step(Default::default()).unwrap();
    restored.step(Default::default()).unwrap();
    assert_eq!(original.snapshot().unwrap(), restored.snapshot().unwrap());
    assert_eq!(
        original.checkpoint().unwrap(),
        restored.checkpoint().unwrap()
    );
}

#[test]
fn atomic_sensor_quota_round_robin_and_every_boundary_restore_are_exact() {
    let mut engine = build(4, 128);
    assert!(
        perception_sight_observation(engine.world(), &sensor(1), 20)
            .unwrap()
            .is_none()
    );
    for boundary in 0..12 {
        let mut restored = engine
            .restored_candidate(engine.checkpoint().unwrap())
            .unwrap();
        replay_step(&mut engine, &mut restored);
        let expected = sensor(boundary % 4 + 1);
        let work = inspect_perception_budget(engine.world()).unwrap();
        assert_eq!(work.sequence, boundary as u64 + 1);
        assert_eq!(work.last_sensors_sampled, 1);
        assert_eq!(work.last_reserved_units, 128);
        assert!(work.last_reserved_units <= work.sight_budget);
        assert_eq!(
            current_samples(&engine, 4),
            BTreeSet::from([expected.clone()])
        );
        for index in 1..=4 {
            let observation =
                perception_sight_observation(engine.world(), &sensor(index), 0).unwrap();
            assert_eq!(observation.is_some(), sensor(index) == expected);
            if let Some(observation) = observation {
                assert_eq!(observation.age_ticks, 0);
                assert!(observation.current_frame_sampled);
                assert!(observation.any_visible);
                assert_eq!(observation.frame.sight.len(), 128);
                assert!(observation.frame.sounds.is_empty());
            }
        }
    }
}

#[test]
fn stale_sight_is_explicit_and_skipped_sensors_hear_at_original_delivery_boundary() {
    let mut engine = build(4, 128);
    engine.step(Default::default()).unwrap();
    assert!(
        inspect_perception(engine.world(), &sensor(1))
            .unwrap()
            .memories
            .iter()
            .any(|memory| memory.visible)
    );
    engine = engine
        .edited_candidate(|world| {
            emit_perception_sound(world, &target(0), [2., 0., 0.], 10., 0.8, 1)?;
            Ok(())
        })
        .unwrap();
    engine.step(Default::default()).unwrap();
    let skipped = inspect_perception(engine.world(), &sensor(1)).unwrap();
    assert!(skipped.frame.as_ref().unwrap().sight.is_empty());
    assert!(
        skipped
            .memories
            .iter()
            .all(|memory| !memory.visible && !memory.heard && memory.age_ticks == 1)
    );
    assert!(
        perception_sight_observation(engine.world(), &sensor(1), 0)
            .unwrap()
            .is_none()
    );
    let older = perception_sight_observation(engine.world(), &sensor(1), 1)
        .unwrap()
        .unwrap();
    assert_eq!(older.age_ticks, 1);
    assert!(!older.current_frame_sampled);
    assert!(older.any_visible);

    let mut restored = engine
        .restored_candidate(engine.checkpoint().unwrap())
        .unwrap();
    replay_step(&mut engine, &mut restored);
    assert_eq!(current_samples(&engine, 4), BTreeSet::from([sensor(3)]));
    for index in 1..=4 {
        let state = inspect_perception(engine.world(), &sensor(index)).unwrap();
        let sounds = &state.frame.as_ref().unwrap().sounds;
        assert_eq!(sounds.len(), 1);
        assert_eq!(sounds[0].delivery_tick, state.sampled_tick);
    }
    let skipped = inspect_perception(engine.world(), &sensor(1)).unwrap();
    let heard = skipped
        .memories
        .iter()
        .find(|memory| memory.target == target(0))
        .unwrap();
    assert!(heard.heard);
    assert!(!heard.visible);
    assert_eq!(heard.age_ticks, 0);
    assert!(
        engine
            .world()
            .resource::<PerceptionSounds>()
            .unwrap()
            .pending
            .is_empty()
    );
}

#[test]
fn global_pause_preserves_pending_hearing_sight_freshness_and_saved_fair_cursor() {
    let mut engine = build(4, 128);
    engine.step(Default::default()).unwrap();
    engine = engine
        .edited_candidate(|world| {
            emit_perception_sound(world, &target(0), [2., 0., 0.], 10., 1., 1)?;
            Ok(())
        })
        .unwrap();
    engine.set_player_paused(true).unwrap();
    let tick = engine.tick();
    let queue = engine
        .world()
        .resource::<PerceptionSounds>()
        .unwrap()
        .clone();
    let sight = perception_sight_observation(engine.world(), &sensor(1), 0).unwrap();
    let states: Vec<_> = (1..=4)
        .map(|index| inspect_perception(engine.world(), &sensor(index)).unwrap())
        .collect();
    for _ in 0..8 {
        engine.step(Default::default()).unwrap();
        assert_eq!(engine.tick(), tick);
        assert_eq!(
            engine.world().resource::<PerceptionSounds>().unwrap(),
            &queue
        );
        assert_eq!(
            perception_sight_observation(engine.world(), &sensor(1), 0).unwrap(),
            sight
        );
        for index in 1..=4 {
            assert_eq!(
                inspect_perception(engine.world(), &sensor(index)).unwrap(),
                states[index - 1]
            );
        }
    }
    let mut restored = engine
        .restored_candidate(engine.checkpoint().unwrap())
        .unwrap();
    engine.set_player_paused(false).unwrap();
    restored.set_player_paused(false).unwrap();
    replay_step(&mut engine, &mut restored);
    assert_eq!(current_samples(&engine, 4), BTreeSet::from([sensor(2)]));
    assert_eq!(
        engine
            .world()
            .resource::<PerceptionSounds>()
            .unwrap()
            .pending,
        queue.pending
    );
    replay_step(&mut engine, &mut restored);
    assert!(
        engine
            .world()
            .resource::<PerceptionSounds>()
            .unwrap()
            .pending
            .is_empty()
    );
    assert_eq!(
        inspect_perception(engine.world(), &sensor(4))
            .unwrap()
            .frame
            .unwrap()
            .sounds
            .len(),
        1
    );
}

#[test]
fn dormant_rebase_freezes_relative_sight_age_and_pending_sound_delivery() {
    let mut engine = build(4, 128);
    engine.advance(2, Default::default()).unwrap();
    engine = engine
        .edited_candidate(|world| {
            emit_perception_sound(world, &target(0), [2., 0., 0.], 10., 1., 1)?;
            Ok(())
        })
        .unwrap();
    let old = perception_sight_observation(engine.world(), &sensor(1), 20)
        .unwrap()
        .unwrap();
    let delta = 1000;
    let mut dormant = engine.dormant_candidate(engine.tick() + delta).unwrap();
    let rebased = perception_sight_observation(dormant.world(), &sensor(1), 20)
        .unwrap()
        .unwrap();
    assert_eq!(rebased.age_ticks, old.age_ticks);
    assert_eq!(rebased.sampled_tick, old.sampled_tick + delta);
    assert_eq!(rebased.frame, old.frame);
    assert_eq!(rebased.current_frame_sampled, old.current_frame_sampled);
    let mut restored = dormant
        .restored_candidate(dormant.checkpoint().unwrap())
        .unwrap();
    for _ in 0..6 {
        replay_step(&mut dormant, &mut restored);
    }
}

#[test]
fn sensor_incarnation_replacement_and_explicit_source_reset_discard_old_sight() {
    let mut engine = build(4, 128);
    engine.step(Default::default()).unwrap();
    let owner = engine.world().entity_lifetime(&sensor(1)).unwrap();
    engine = engine
        .edited_candidate(|world| {
            world.despawn(&sensor(1))?;
            world.spawn(&sensor(1), sensor_entity(PerceptionDimension::Xyz))?;
            Ok(())
        })
        .unwrap();
    assert_ne!(engine.world().entity_lifetime(&sensor(1)).unwrap(), owner);
    assert!(
        perception_sight_observation(engine.world(), &sensor(1), 20)
            .unwrap()
            .is_none()
    );
    let mut restored = engine
        .restored_candidate(engine.checkpoint().unwrap())
        .unwrap();
    replay_step(&mut engine, &mut restored);
    engine = engine
        .edited_candidate(|world| {
            world.get_mut::<Perception>(&sensor(2)).unwrap().range = 5.;
            world.remove_component::<PerceptionState>(&sensor(2))?;
            Ok(())
        })
        .unwrap();
    assert!(
        perception_sight_observation(engine.world(), &sensor(2), 20)
            .unwrap()
            .is_none()
    );
    let mut restored = engine
        .restored_candidate(engine.checkpoint().unwrap())
        .unwrap();
    for _ in 0..5 {
        replay_step(&mut engine, &mut restored);
    }
}

#[test]
fn full_budget_preserves_complete_default_perception_states_and_sound_history() {
    let source = scene(4);
    let mut default = builder(None).build(source.clone(), 23).unwrap();
    let mut budgeted = builder(Some(4096)).build(source, 23).unwrap();
    for boundary in 0..6 {
        if boundary == 1 {
            default = default
                .edited_candidate(|world| {
                    emit_perception_sound(world, &target(0), [2., 0., 0.], 10., 1., 1)?;
                    Ok(())
                })
                .unwrap();
            budgeted = budgeted
                .edited_candidate(|world| {
                    emit_perception_sound(world, &target(0), [2., 0., 0.], 10., 1., 1)?;
                    Ok(())
                })
                .unwrap();
        }
        default.step(Default::default()).unwrap();
        budgeted.step(Default::default()).unwrap();
        for index in 1..=4 {
            assert_eq!(
                inspect_perception(default.world(), &sensor(index)).unwrap(),
                inspect_perception(budgeted.world(), &sensor(index)).unwrap()
            );
        }
        assert_eq!(
            default.world().resource::<PerceptionSounds>().unwrap(),
            budgeted.world().resource::<PerceptionSounds>().unwrap()
        );
    }
}

#[test]
fn malformed_budget_and_rehashed_cursor_tampering_are_rejected() {
    for sight_budget in [0, 1, 127, 4097, usize::MAX] {
        let mut builder = builder(None);
        assert!(
            PerceptionBudgetedPlugin { sight_budget }
                .build(&mut builder)
                .is_err()
        );
    }
    let mut engine = build(4, 128);
    engine.step(Default::default()).unwrap();
    let before = engine.snapshot().unwrap();
    let saved = engine.checkpoint().unwrap();
    let mut invalid = saved.clone();
    invalid
        .resources
        .get_mut(PERCEPTION_BUDGETED_SIGHT)
        .unwrap()["cursor"] = json!("not-a-uuid");
    invalid.checksum = canonical_hash(&(
        invalid.format,
        &invalid.engine,
        &invalid.catalog_hash,
        &invalid.scene_revision,
        invalid.tick,
        invalid.seed,
        &invalid.scene,
        &invalid.resources,
        &invalid.events,
    ))
    .unwrap();
    assert!(engine.restore(invalid).is_err());
    assert_eq!(engine.snapshot().unwrap(), before);
    assert!(perception_sight_observation(engine.world(), &sensor(1), 216001).is_err());
}

#[test]
fn retained_sight_binding_clock_and_frame_tampering_is_rejected_atomically() {
    let mut engine = build(4, 128);
    engine.advance(2, Default::default()).unwrap();
    let before = engine.snapshot().unwrap();
    let saved = engine.checkpoint().unwrap();
    let first = sensor(1);
    let second = sensor(2);
    let prefix = format!("/sensors/{first}");
    let generation = engine.world().entity_lifetime(&first).unwrap().generation;
    let impossible_sound = json!([PerceptionSound {
        serial: 0,
        delivery_tick: 0,
        source: target(0),
        position: [2., 0., 0.],
        radius: 10.,
        strength: 1.,
        groups: 1,
    }]);
    for (pointer, value) in [
        (format!("{prefix}/last_sight/sampled_sequence"), json!(0)),
        (format!("{prefix}/last_sight/sampled_sequence"), json!(3)),
        (format!("{prefix}/owner/generation"), json!(generation + 1)),
        (format!("{prefix}/source_hash"), json!("a".repeat(64))),
        (
            format!("{prefix}/last_sight/frame/sounds"),
            impossible_sound,
        ),
        (
            format!("{prefix}/last_sight/frame/sight/0/target"),
            json!(first),
        ),
        (format!("/sensors/{second}/last_sight"), json!(null)),
        (
            format!("/sensors/{second}/last_sight/sampled_sequence"),
            json!(1),
        ),
        (
            format!("{prefix}/last_sight/frame/origin/0"),
            json!(100001.),
        ),
    ] {
        let mut invalid = saved.clone();
        *invalid
            .resources
            .get_mut(PERCEPTION_BUDGETED_SIGHT)
            .unwrap()
            .pointer_mut(&pointer)
            .unwrap() = value;
        invalid.checksum = canonical_hash(&(
            invalid.format,
            &invalid.engine,
            &invalid.catalog_hash,
            &invalid.scene_revision,
            invalid.tick,
            invalid.seed,
            &invalid.scene,
            &invalid.resources,
            &invalid.events,
        ))
        .unwrap();
        assert!(
            engine.restore(invalid).is_err(),
            "Accepted tampering at {pointer}"
        );
        assert_eq!(engine.snapshot().unwrap(), before);
    }
}

#[test]
fn zero_time_target_replacement_preserves_historical_geometry_without_live_requery() {
    let mut engine = build(4, 128);
    engine.step(Default::default()).unwrap();
    let old = perception_sight_observation(engine.world(), &sensor(1), 20)
        .unwrap()
        .unwrap();
    let old_owner = engine.world().entity_lifetime(&target(0)).unwrap();
    let replacement = EntityDef {
        label: "Recreated historical target".into(),
        parent: None,
        components: BTreeMap::from([
            (
                engine_model::TRANSFORM.into(),
                json!(Transform {
                    translation: [100., 0., 0.],
                    ..Default::default()
                }),
            ),
            (PERCEPTION_TARGET.into(), json!(PerceptionTarget::default())),
        ]),
    };
    engine = engine
        .edited_candidate(|world| {
            world.despawn(&target(0))?;
            world.spawn(&target(0), replacement)?;
            Ok(())
        })
        .unwrap();
    assert_ne!(
        engine.world().entity_lifetime(&target(0)).unwrap(),
        old_owner
    );
    assert_eq!(
        perception_sight_observation(engine.world(), &sensor(1), 20)
            .unwrap()
            .unwrap(),
        old
    );
    let mut restored = engine
        .restored_candidate(engine.checkpoint().unwrap())
        .unwrap();
    replay_step(&mut engine, &mut restored);
    let history = perception_sight_observation(engine.world(), &sensor(1), 20)
        .unwrap()
        .unwrap();
    assert_eq!(history.frame, old.frame);
    assert_eq!(history.age_ticks, 1);
    assert!(!history.current_frame_sampled);
    let next = inspect_perception(engine.world(), &sensor(2)).unwrap();
    assert_eq!(
        next.frame
            .unwrap()
            .sight
            .iter()
            .find(|sample| sample.target == target(0))
            .unwrap()
            .position,
        [100., 0., 0.]
    );
}

#[test]
fn optional_recent_visibility_condition_reads_only_prior_completed_sight() {
    let mut source = scene(4);
    source.entities.get_mut(&sensor(4)).unwrap().components.insert(
        BEHAVIOR.into(),
        json!({"initial":"waiting","states":[
            {"name":"waiting","transitions":[{"to":"seen","trigger":{"kind":"always"},"conditions":[
                {"capability":"perception.visible_recent","arguments":{"max_age_ticks":{"kind":"literal","value":{"type":"integer","value":0}}}}
            ]}]},
            {"name":"seen"}
        ]}),
    );
    // Capability registration is explicit and leaves the ordinary factory alone.
    assert!(builder(None).build(source.clone(), 23).is_err());
    let mut configured = EngineBuilder::new();
    let mut registry = BehaviorRegistry::builtin();
    register_perception_budgeted_behaviors(&mut registry).unwrap();
    registry.install(&mut configured).unwrap();
    FeaturesPlugin.build(&mut configured).unwrap();
    PerceptionPlugin.build(&mut configured).unwrap();
    PerceptionBudgetedPlugin { sight_budget: 128 }
        .build(&mut configured)
        .unwrap();
    let mut engine = configured.build(source, 23).unwrap();
    for _ in 0..4 {
        engine.step(Default::default()).unwrap();
        assert_eq!(
            engine
                .world()
                .get::<BehaviorState>(&sensor(4))
                .unwrap()
                .state,
            "waiting"
        );
    }
    let mut restored = engine
        .restored_candidate(engine.checkpoint().unwrap())
        .unwrap();
    replay_step(&mut engine, &mut restored);
    assert_eq!(
        engine
            .world()
            .get::<BehaviorState>(&sensor(4))
            .unwrap()
            .state,
        "seen"
    );
    assert!(
        perception_sight_observation(engine.world(), &sensor(4), 0)
            .unwrap()
            .is_none()
    );
}

#[test]
fn quota_is_pinned_to_the_registered_factory_and_cannot_be_rehashed_in_a_save() {
    let mut original = build(4, 128);
    original.step(Default::default()).unwrap();
    let saved = original.checkpoint().unwrap();
    let before = original.snapshot().unwrap();
    let mut invalid = saved.clone();
    invalid
        .resources
        .get_mut(PERCEPTION_BUDGETED_SIGHT)
        .unwrap()["sight_budget"] = json!(4096);
    invalid.checksum = canonical_hash(&(
        invalid.format,
        &invalid.engine,
        &invalid.catalog_hash,
        &invalid.scene_revision,
        invalid.tick,
        invalid.seed,
        &invalid.scene,
        &invalid.resources,
        &invalid.events,
    ))
    .unwrap();
    assert!(original.restore(invalid).is_err());
    assert_eq!(original.snapshot().unwrap(), before);

    let mut different = build(4, 4096);
    assert_ne!(
        different.checkpoint().unwrap().catalog_hash,
        saved.catalog_hash
    );
    let different_before = different.snapshot().unwrap();
    assert!(different.restore(saved).is_err());
    assert_eq!(different.snapshot().unwrap(), different_before);
}

#[test]
fn newly_admitted_carried_memory_does_not_invent_owned_sight_history() {
    let mut engine = build(4, 128);
    engine.step(Default::default()).unwrap();
    let carried = inspect_perception(engine.world(), &sensor(1)).unwrap();
    assert!(carried.memories.iter().any(|memory| memory.visible));
    engine.step(Default::default()).unwrap();
    let budget = inspect_perception_budget(engine.world()).unwrap();
    engine = engine
        .edited_candidate(|world| {
            let mut transferred = sensor_entity(PerceptionDimension::Xyz);
            transferred
                .components
                .insert(PERCEPTION_STATE.into(), json!(carried));
            world.spawn(&sensor(5), transferred)?;
            Ok(())
        })
        .unwrap();
    // Generic remembered history may cross an entity-only admission. A new
    // scene-owned sensor binding cannot promote it to a physical sight receipt.
    assert_eq!(
        inspect_perception(engine.world(), &sensor(5)).unwrap(),
        carried
    );
    assert!(
        perception_sight_observation(engine.world(), &sensor(5), 20)
            .unwrap()
            .is_none()
    );
    assert_eq!(inspect_perception_budget(engine.world()).unwrap(), budget);
    let mut restored = engine
        .restored_candidate(engine.checkpoint().unwrap())
        .unwrap();
    replay_step(&mut engine, &mut restored);
    assert_eq!(current_samples(&engine, 5), BTreeSet::from([sensor(3)]));
    let current = inspect_perception(engine.world(), &sensor(5)).unwrap();
    assert!(current.frame.unwrap().sight.is_empty());
    assert!(!current.memories.is_empty());
    assert!(
        current
            .memories
            .iter()
            .all(|memory| !memory.visible && !memory.heard && memory.age_ticks == 1)
    );
    assert!(
        perception_sight_observation(engine.world(), &sensor(5), 20)
            .unwrap()
            .is_none()
    );
    for _ in 0..2 {
        replay_step(&mut engine, &mut restored);
    }
    assert!(
        perception_sight_observation(engine.world(), &sensor(5), 0)
            .unwrap()
            .unwrap()
            .any_visible
    );
}

#[test]
fn sight_sequences_cannot_claim_more_producer_boundaries_than_world_ticks() {
    let mut source = scene(4);
    for index in 1..=4 {
        source
            .entities
            .get_mut(&sensor(index))
            .unwrap()
            .components
            .get_mut(PERCEPTION)
            .unwrap()["target_mask"] = json!(0);
    }
    // Empty samples isolate the clock invariants from current visibility checks.
    let mut engine = builder(Some(128)).build(source, 23).unwrap();
    engine.advance(3, Default::default()).unwrap();
    let saved = engine.checkpoint().unwrap();
    let before = engine.snapshot().unwrap();
    for (pointer, value) in [
        ("/sequence".to_owned(), json!(engine.tick() + 1)),
        (
            format!("/sensors/{}/last_sight/sampled_sequence", sensor(1)),
            json!(2),
        ),
    ] {
        let mut invalid = saved.clone();
        *invalid
            .resources
            .get_mut(PERCEPTION_BUDGETED_SIGHT)
            .unwrap()
            .pointer_mut(&pointer)
            .unwrap() = value;
        invalid.checksum = canonical_hash(&(
            invalid.format,
            &invalid.engine,
            &invalid.catalog_hash,
            &invalid.scene_revision,
            invalid.tick,
            invalid.seed,
            &invalid.scene,
            &invalid.resources,
            &invalid.events,
        ))
        .unwrap();
        assert!(
            engine.restore(invalid).is_err(),
            "Accepted impossible sequence at {pointer}"
        );
        assert_eq!(engine.snapshot().unwrap(), before);
    }
}
