use engine_core::{
    Component, Engine, EngineBuilder, EntityBatch, InputState, SystemDescriptor, Transform,
    change_tracking::{CHANGE_TRACKING, ChangeKind, ChangeTrackingPlugin},
    typed_queries::{Exclude, OptionalRead, OptionalWrite, Read, TypedQuery, Write},
};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

const A: &str = "test.query.a@1";
const B: &str = "test.query.b@1";
const C: &str = "test.query.c@1";
#[derive(Component, Clone, Serialize, Deserialize)]
struct Position(u32);
#[derive(Component, Clone, Serialize, Deserialize)]
struct Velocity(u32);
#[derive(Component, Clone, Serialize, Deserialize)]
struct Hidden;
#[derive(Component)]
struct Unregistered;
fn id(index: usize) -> String {
    format!("fa000000-0000-4000-8000-{index:012}")
}
fn entity(index: usize) -> EntityDef {
    let mut components =
        BTreeMap::from([("engine.transform3d@1".into(), json!(Transform::default()))]);
    if index.is_multiple_of(4) {
        components.insert(A.into(), json!(Position(index as u32)));
    }
    if index.is_multiple_of(8) {
        components.insert(B.into(), json!(Velocity(2)));
    }
    if index == 0 {
        components.insert(C.into(), json!(Hidden));
    }
    EntityDef {
        label: format!("Query {index}"),
        parent: None,
        components,
    }
}
fn scene() -> Scene {
    let mut scene = engine_legacy::sample_scene();
    scene.entities = (0..64).rev().map(|i| (id(i), entity(i))).collect();
    scene
}
fn builder(capacity: usize) -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.register_component::<Position>(A, json!({}), |_| Ok(()))
        .unwrap();
    b.register_component::<Velocity>(B, json!({}), |_| Ok(()))
        .unwrap();
    b.register_component::<Hidden>(C, json!({}), |_| Ok(()))
        .unwrap();
    b.add_plugin(ChangeTrackingPlugin::with_capacity(capacity))
        .unwrap();
    b
}
fn engine() -> Engine {
    builder(4096).build(scene(), 5).unwrap()
}

#[test]
fn archetype_selection_is_ordered_selective_and_refreshes_membership() {
    let mut q = TypedQuery::<(Read<Position>, OptionalRead<Velocity>), Exclude<Hidden>>::new();
    engine()
        .edited_candidate(|w| {
            let mut rows = vec![];
            let report = q.for_each(w, |id, (p, v)| {
                rows.push((id.to_owned(), p.0, v.map(|v| v.0)));
                Ok(())
            })?;
            assert_eq!(report.candidates_visited, 15);
            assert_eq!(report.rows_visited, 15);
            assert_eq!(report.cache_rebuilds, 1);
            assert!(rows.windows(2).all(|r| r[0].0 < r[1].0));
            assert_eq!(rows[0], (id(4), 4, None));
            w.remove_component::<Hidden>(&id(0))?;
            w.insert(&id(1), Position(91))?; // previously unseen matching archetype
            w.insert(&id(1), Velocity(3))?;
            let report = q.for_each(w, |_, _| Ok(()))?;
            assert_eq!(report.cache_rebuilds, 0);
            assert_eq!(report.rows_visited, 17);
            assert_eq!(report.candidates_visited, 17);
            Ok(())
        })
        .unwrap();
}

#[test]
fn optional_only_queries_match_every_entity_and_optional_writes_skip_absence() {
    engine()
        .edited_candidate(|w| {
            let mut q = TypedQuery::<(OptionalRead<Position>, OptionalWrite<Velocity>)>::new();
            let before = w.change_revision().unwrap();
            let report = q.for_each(w, |_, (_, velocity)| {
                if let Some(v) = velocity {
                    v.0 += 1;
                }
                Ok(())
            })?;
            assert_eq!(report.rows_visited, 64);
            let changes = w.changes_since(before).unwrap();
            assert_eq!(changes.records.len(), 8);
            assert!(changes.records.iter().all(|r| r.change
                == ChangeKind::ComponentChanged {
                    component: B.into()
                }));
            Ok(())
        })
        .unwrap();
}

#[test]
fn tuple_writes_are_conservative_before_callback_errors_and_invalidate_hierarchy() {
    engine()
        .edited_candidate(|w| {
            w.set_parent(&id(1), Some(&id(0)))?;
            let before = w.change_revision().unwrap();
            let mut q =
                TypedQuery::<(Write<Transform>, Write<Position>, OptionalWrite<Velocity>)>::new();
            assert!(
                q.for_each(w, |uuid, (t, p, velocity)| {
                    assert_eq!(uuid, id(0));
                    t.translation[0] = 3.;
                    p.0 = 99;
                    velocity.unwrap().0 = 4;
                    Err("intentional callback failure".into())
                })
                .is_err()
            );
            assert_eq!(w.get::<Position>(&id(0)).unwrap().0, 99);
            assert_eq!(w.world_transform(&id(1))?.translation[0], 3.);
            let records = w.changes_since(before).unwrap().records;
            for name in ["engine.transform3d@1", A, B] {
                assert!(
                    records
                        .iter()
                        .any(|r| r.entity_id.as_deref() == Some(id(0).as_str())
                            && r.change
                                == ChangeKind::ComponentChanged {
                                    component: name.into()
                                })
                );
            }
            assert!(
                records
                    .iter()
                    .any(|r| r.entity_id.as_deref() == Some(id(1).as_str())
                        && r.change == ChangeKind::WorldTransformInvalidated)
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn mutable_aliases_and_unregistered_types_fail_without_writes_or_bevy_panics() {
    engine()
        .edited_candidate(|w| {
            let before = w.change_revision().unwrap();
            let mut duplicate = TypedQuery::<(Write<Position>, OptionalRead<Position>)>::new();
            assert!(
                duplicate
                    .for_each(w, |_, _| Ok(()))
                    .unwrap_err()
                    .contains("duplicate mutable")
            );
            let mut duplicate = TypedQuery::<(Write<Position>, Write<Position>)>::new();
            assert!(duplicate.for_each(w, |_, _| Ok(())).is_err());
            let mut missing = TypedQuery::<Read<Unregistered>>::new();
            assert!(
                missing
                    .for_each(w, |_, _| Ok(()))
                    .unwrap_err()
                    .contains("unregistered")
            );
            let mut shared = TypedQuery::<(Read<Position>, OptionalRead<Position>)>::new();
            assert_eq!(
                shared
                    .for_each(w, |_, (a, b)| {
                        assert_eq!(a.0, b.unwrap().0);
                        Ok(())
                    })?
                    .rows_visited,
                16
            );
            assert_eq!(before, w.change_revision().unwrap());
            Ok(())
        })
        .unwrap();
}

#[test]
fn compiled_queries_rebuild_for_ecs_replacement_source_world_and_checkpoint_restore() {
    let mut q = TypedQuery::<(Read<Position>, Read<Velocity>), Exclude<Hidden>>::new();
    let e = engine()
        .edited_candidate(|w| {
            assert_eq!(q.for_each(w, |_, _| Ok(()))?.cache_rebuilds, 1);
            assert_eq!(q.for_each(w, |_, _| Ok(()))?.cache_rebuilds, 0);
            let mut replacement = entity(8);
            replacement.components.remove(B);
            w.apply_entity_batch(EntityBatch {
                replace: BTreeMap::from([(id(8), replacement)]),
                ..Default::default()
            })?;
            let report = q.for_each(w, |uuid, _| {
                assert_ne!(uuid, id(8));
                Ok(())
            })?;
            assert_eq!(report.cache_rebuilds, 1); // same EngineWorld, different Bevy WorldId
            assert_eq!(report.rows_visited, 6);
            Ok(())
        })
        .unwrap();
    let saved = e.checkpoint().unwrap();
    e.restored_candidate(saved)
        .unwrap()
        .edited_candidate(|w| {
            assert_eq!(q.for_each(w, |_, _| Ok(()))?.cache_rebuilds, 1);
            Ok(())
        })
        .unwrap();
    engine()
        .edited_candidate(|w| {
            assert_eq!(q.for_each(w, |_, _| Ok(()))?.rows_visited, 7);
            Ok(())
        })
        .unwrap();
}

#[test]
fn changed_selection_is_independent_explicit_and_handles_optional_excluded_and_recycled_ids() {
    let mut q = TypedQuery::<(Read<Position>, OptionalRead<Velocity>), Exclude<Hidden>>::new();
    engine()
        .edited_candidate(|w| {
            w.subscribe_changes("first")?;
            w.subscribe_changes("second")?;
            w.get_mut::<Position>(&id(4)).unwrap().0 += 1;
            w.insert(&id(1), Velocity(4))?; // changed candidate fails required Position
            w.insert(&id(12), Velocity(5))?; // optional membership change
            w.remove_component::<Hidden>(&id(0))?; // exclusion membership change
            w.apply_entity_batch(EntityBatch {
                despawn: BTreeSet::from([id(8)]),
                ..Default::default()
            })?;
            w.apply_entity_batch(EntityBatch {
                spawn: BTreeMap::from([(id(8), entity(8))]),
                ..Default::default()
            })?;
            let mut first = vec![];
            let report = q.for_each_changed(w, "first", |uuid, _| {
                first.push(uuid.to_owned());
                Ok(())
            })?;
            assert_eq!(first, vec![id(0), id(4), id(8), id(12)]);
            assert_eq!(report.candidates_visited, 5);
            assert_eq!(report.rows_visited, 4);
            assert_eq!(
                q.for_each_changed(w, "first", |_, _| Ok(()))?.rows_visited,
                4
            );
            w.acknowledge_changes("first", report.through_revision.unwrap())
                .unwrap();
            assert_eq!(
                q.for_each_changed(w, "first", |_, _| Ok(()))?.rows_visited,
                0
            );
            assert_eq!(
                q.for_each_changed(w, "second", |_, _| Ok(()))?.rows_visited,
                4
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn changed_writers_return_original_ack_boundary_and_saved_cursors_resume() {
    let mut q = TypedQuery::<Write<Position>>::new();
    let e = engine()
        .edited_candidate(|w| {
            w.subscribe_changes("move")?;
            w.get_mut::<Position>(&id(4)).unwrap().0 += 1;
            let before = w.change_revision().unwrap();
            let report = q.for_each_changed(w, "move", |_, p| {
                p.0 += 1;
                Ok(())
            })?;
            assert_eq!(report.through_revision, Some(before));
            assert!(w.change_revision().unwrap() > before);
            w.acknowledge_changes("move", before).unwrap();
            Ok(())
        })
        .unwrap();
    let cp = serde_json::from_value(json!(e.checkpoint().unwrap())).unwrap();
    let restored = e.restored_candidate(cp).unwrap();
    for source in [&e, &restored] {
        source
            .edited_candidate(|w| {
                assert_eq!(
                    q.for_each_changed(w, "move", |uuid, _| {
                        assert_eq!(uuid, id(4));
                        Ok(())
                    })?
                    .rows_visited,
                    1
                );
                Ok(())
            })
            .unwrap();
    }
}

#[test]
fn lost_history_and_external_reset_require_explicit_resynchronization() {
    builder(2)
        .build(scene(), 5)
        .unwrap()
        .edited_candidate(|w| {
            let mut q = TypedQuery::<Read<Position>>::new();
            w.subscribe_changes("slow")?;
            for _ in 0..3 {
                w.get_mut::<Position>(&id(4)).unwrap().0 += 1;
            }
            assert!(
                q.for_each_changed(w, "slow", |_, _| Ok(()))
                    .unwrap_err()
                    .contains("ResyncRequired")
            );
            q.for_each(w, |_, _| Ok(()))?;
            w.resync_change_cursor("slow").unwrap();
            assert_eq!(
                q.for_each_changed(w, "slow", |_, _| Ok(()))?.rows_visited,
                0
            );
            let observation = w.observe_changes().unwrap();
            w.mark_presentation_discontinuity();
            assert!(
                q.for_each_after(w, &observation, |_, _| Ok(()))
                    .unwrap_err()
                    .contains("ResetRequired")
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn checked_queries_enforce_actual_types_including_optional_exclusion_and_journal_access() {
    for missing in [A, B, C, CHANGE_TRACKING] {
        let mut b = builder(4096);
        let mut descriptor = SystemDescriptor::new("typed.checked");
        for name in [A, B, C, CHANGE_TRACKING] {
            if name != missing {
                descriptor = descriptor.reads(name);
            }
        }
        b.add_checked_system(descriptor, |w, _| {
            let mut q =
                TypedQuery::<(Read<Position>, OptionalRead<Velocity>), Exclude<Hidden>>::new();
            let _ignored = w.for_each_typed_changed(&mut q, "not-registered", |_, _| {
                panic!("forbidden callback")
            });
            Ok(())
        })
        .unwrap();
        let mut e = b.build(scene(), 5).unwrap();
        assert!(
            e.step(InputState::default())
                .unwrap_err()
                .contains("access violation")
        );
    }
    let mut b = builder(4096);
    b.add_checked_system(
        SystemDescriptor::new("typed.allowed")
            .writes(A)
            .reads(B)
            .reads(C),
        |w, _| {
            let mut q =
                TypedQuery::<(Write<Position>, OptionalRead<Velocity>), Exclude<Hidden>>::new();
            let mut batch = EntityBatch::default();
            let report = w.for_each_typed(&mut q, |uuid, (p, v)| {
                p.0 += v.map_or(1, |v| v.0);
                batch.despawn.insert(uuid.to_owned());
                Ok(())
            })?;
            assert_eq!(report.rows_visited, batch.despawn.len());
            Ok(())
        },
    )
    .unwrap();
    let mut e = b.build(scene(), 5).unwrap();
    e.step(InputState::default()).unwrap();
    assert_eq!(e.world().get::<Position>(&id(4)).unwrap().0, 5);
}

#[test]
fn scheduled_systems_share_transient_plans_and_cache_errors_do_not_discard_them() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<engine_core::EngineWorld>();
    assert_send_sync::<TypedQuery<(Write<Position>, OptionalRead<Velocity>), Exclude<Hidden>>>();
    let mut b = builder(4096);
    b.add_checked_system(
        SystemDescriptor::new("typed.cached.first").writes(A),
        |w, tick| {
            let report = w.for_each_cached_typed::<Write<Position>, ()>(|_, p| {
                p.0 += 1;
                Ok(())
            })?;
            assert_eq!(report.cache_rebuilds, usize::from(tick.tick == 0));
            let error = w
                .for_each_cached_typed::<Write<Position>, ()>(|_, _| Err("callback failed".into()));
            assert!(error.is_err());
            assert_eq!(
                w.for_each_cached_typed::<Write<Position>, ()>(|_, _| Ok(()))?
                    .cache_rebuilds,
                0
            );
            Ok(())
        },
    )
    .unwrap();
    b.add_system(
        SystemDescriptor::new("typed.cached.second").after("typed.cached.first"),
        |w, _| {
            assert_eq!(
                w.for_each_cached_typed::<Write<Position>, ()>(|_, _| Ok(()))?
                    .cache_rebuilds,
                0
            );
            Ok(())
        },
    )
    .unwrap();
    let mut e = b.build(scene(), 5).unwrap();
    let checkpoint_before = e.checkpoint().unwrap();
    e.advance(3, InputState::default()).unwrap();
    assert_eq!(e.world().get::<Position>(&id(4)).unwrap().0, 7);
    // A restored world starts with an empty private cache and cannot inherit a
    // compiled state tied to its source's Bevy world.
    let mut restored = e.restored_candidate(checkpoint_before).unwrap();
    restored.step(InputState::default()).unwrap();
    assert_eq!(restored.world().get::<Position>(&id(4)).unwrap().0, 5);
}

#[test]
fn cached_queries_rebuild_after_structural_replacement_and_do_not_enter_checkpoints() {
    let e = engine();
    let before = e.checkpoint().unwrap();
    let e = e
        .edited_candidate(|w| {
            assert_eq!(
                w.for_each_cached_typed::<Read<Position>, ()>(|_, _| Ok(()))?
                    .cache_rebuilds,
                1
            );
            assert_eq!(
                w.for_each_cached_typed::<Read<Position>, ()>(|_, _| Ok(()))?
                    .cache_rebuilds,
                0
            );
            let mut changed = entity(4);
            changed.label.push_str(" replacement");
            w.apply_entity_batch(EntityBatch {
                replace: BTreeMap::from([(id(4), changed)]),
                ..Default::default()
            })?;
            assert_eq!(
                w.for_each_cached_typed::<Read<Position>, ()>(|_, _| Ok(()))?
                    .cache_rebuilds,
                1
            );
            Ok(())
        })
        .unwrap();
    assert_eq!(e.world().ids().len(), 64);
    let checkpoint = json!(e.checkpoint().unwrap());
    assert!(!checkpoint.to_string().contains("typed_query_cache"));
    // Read-only cache warming has no authored/saved effect.
    let warmed = engine()
        .edited_candidate(|w| {
            w.for_each_cached_typed::<Read<Position>, ()>(|_, _| Ok(()))?;
            Ok(())
        })
        .unwrap();
    assert_eq!(json!(before), json!(warmed.checkpoint().unwrap()));
}

#[test]
fn term_bound_is_explicit_and_checked_invalid_aliases_latch() {
    type Four = (
        Read<Position>,
        Read<Position>,
        Read<Position>,
        Read<Position>,
    );
    type Sixteen = (Four, Four, Four, Four);
    engine()
        .edited_candidate(|w| {
            let mut q = TypedQuery::<(Sixteen, Read<Position>)>::new();
            assert!(
                q.for_each(w, |_, _| Ok(()))
                    .unwrap_err()
                    .contains("16 component terms")
            );
            Ok(())
        })
        .unwrap();
    let mut b = builder(4096);
    b.add_checked_system(
        SystemDescriptor::new("typed.cached.invalid").writes(A),
        |w, _| {
            let _ignored =
                w.for_each_cached_typed::<(Write<Position>, Read<Position>), ()>(|_, _| {
                    panic!("aliased callback")
                });
            Ok(())
        },
    )
    .unwrap();
    let mut e = b.build(scene(), 5).unwrap();
    assert!(
        e.step(InputState::default())
            .unwrap_err()
            .contains("access violation")
    );
}

#[test]
fn derived_permissions_match_explicit_checked_system_and_save_bytes() {
    use engine_core::{effects::Effects, typed_system};
    type Data = (Write<Position>, OptionalRead<Velocity>);
    let mut inferred = builder(4096);
    typed_system!(
        inferred,
        SystemDescriptor::new("game.move"),
        Data,
        Exclude<Hidden>,
        |tick, _, (pos, speed)| {
            pos.0 += tick.tick as u32 + speed.map_or(0, |v| v.0);
            Ok(())
        }
    )
    .unwrap();
    let mut explicit = builder(4096);
    explicit
        .add_checked_system(
            SystemDescriptor::new("game.move")
                .reads(B)
                .reads(C)
                .writes(A),
            |w, tick| {
                w.for_each_cached_typed::<Data, Exclude<Hidden>>(|_, (pos, speed)| {
                    pos.0 += tick.tick as u32 + speed.map_or(0, |v| v.0);
                    Ok(())
                })?;
                Ok(())
            },
        )
        .unwrap();
    let effects = inferred.tick_effects().unwrap();
    assert_eq!(effects, explicit.tick_effects().unwrap());
    let movement = &effects["game.move"];
    assert!(!movement.opaque);
    assert_eq!(
        movement.reads,
        BTreeSet::from([B.to_string(), C.to_string()])
    );
    assert_eq!(movement.writes, BTreeSet::from([A.to_string()]));
    let mut allowed = Effects::default();
    allowed.read(A);
    allowed.write(B);
    allowed.write(C);
    assert_eq!(movement.violations(&allowed).writes, movement.writes);
    allowed.write(A);
    assert!(movement.violations(&allowed).is_empty());
    assert_eq!(inferred.catalog(), explicit.catalog());
    let mut a = inferred.build(scene(), 8).unwrap();
    assert_eq!(a.tick_effects(), effects);
    let mut b = explicit.build(scene(), 8).unwrap();
    for _ in 0..4 {
        a.step(InputState::default()).unwrap();
        b.step(InputState::default()).unwrap();
        assert_eq!(a.state_hash().unwrap(), b.state_hash().unwrap());
        assert_eq!(
            serde_json::to_vec(&a.checkpoint().unwrap()).unwrap(),
            serde_json::to_vec(&b.checkpoint().unwrap()).unwrap()
        );
    }
    assert_eq!(a.world().get::<Position>(&id(0)).unwrap().0, 0);
    assert_eq!(a.world().get::<Position>(&id(8)).unwrap().0, 22);
}

#[test]
fn derived_system_rejects_extra_or_unknown_access_before_startup() {
    use engine_core::typed_system;
    let mut b = builder(64);
    assert!(
        typed_system!(
            b,
            SystemDescriptor::new("game.invalid").writes(B),
            Read<Position>,
            (),
            |_, _, _| Ok(())
        )
        .is_err()
    );
    assert!(
        typed_system!(
            b,
            SystemDescriptor::new("game.invalid"),
            OptionalRead<Unregistered>,
            (),
            |_, _, _| Ok(())
        )
        .is_err()
    );
    assert!(
        typed_system!(
            b,
            SystemDescriptor::new("game.invalid"),
            (Write<Position>, Read<Position>),
            (),
            |_, _, _| Ok(())
        )
        .is_err()
    );
    assert!(!b.has_tick_system("game.invalid"));
    b.add_system(SystemDescriptor::new("trusted"), |_, _| Ok(()))
        .unwrap();
    assert!(b.tick_effects().unwrap()["trusted"].opaque);
    b.add_parallel_system(SystemDescriptor::new("buffered"), |_, _, _| Ok(()))
        .unwrap();
    let buffered = &b.tick_effects().unwrap()["buffered"];
    assert!(
        buffered
            .writes
            .contains(engine_core::system_access::COMMANDS)
    );
    assert!(buffered.emits.contains("event"));
}
