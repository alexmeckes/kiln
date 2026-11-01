use engine_core::{
    Component, Engine, EngineBuilder, EntityBatch, Transform,
    change_tracking::{CHANGE_TRACKING, ChangeKind, ChangeReadError, ChangeTrackingPlugin},
};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{cell::Cell, collections::BTreeMap};

const ROOT: &str = "cb000000-0000-4000-8000-000000000001";
const CHILD: &str = "cb000000-0000-4000-8000-000000000002";
const OTHER: &str = "cb000000-0000-4000-8000-000000000003";
const TAG: &str = "test.change_tag@1";
#[derive(Component, Clone, Serialize, Deserialize)]
struct Tag(u32);
#[derive(Clone, Serialize, Deserialize)]
struct Counter(u32);
fn entity(parent: Option<&str>) -> EntityDef {
    EntityDef {
        label: "Journal fixture".into(),
        parent: parent.map(str::to_owned),
        components: BTreeMap::from([("engine.transform3d@1".into(), json!(Transform::default()))]),
    }
}
fn scene() -> Scene {
    let mut scene = engine_legacy::sample_scene();
    scene.entities = BTreeMap::from([
        (ROOT.into(), entity(None)),
        (CHILD.into(), entity(Some(ROOT))),
        (OTHER.into(), entity(None)),
    ]);
    scene
}
fn builder(capacity: usize) -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder
        .add_plugin(ChangeTrackingPlugin::with_capacity(capacity))
        .unwrap();
    builder
        .register_component::<Tag>(TAG, json!({}), |_| Ok(()))
        .unwrap();
    builder
        .register_resource("test.change_counter@1", Counter(0), |_| Ok(()))
        .unwrap();
    builder
}
fn engine() -> Engine {
    builder(4096).build(scene(), 1).unwrap()
}

#[test]
fn typed_membership_and_conservative_mutable_access_are_incremental() {
    let e = engine();
    let e = e
        .edited_candidate(|w| {
            assert_eq!(w.change_revision().unwrap(), 0);
            assert!(w.get_mut::<Tag>(ROOT).is_none());
            assert_eq!(w.change_revision().unwrap(), 0);
            w.insert(ROOT, Tag(1))?;
            let _ = w.get_mut::<Tag>(ROOT).unwrap(); // conservatively dirty even without a value edit
            w.insert(ROOT, Tag(2))?;
            assert!(w.remove_component::<Tag>(ROOT)?);
            assert!(!w.remove_component::<Tag>(ROOT)?);
            let records = w.changes_since(0).unwrap().records;
            assert_eq!(
                records.iter().map(|r| &r.change).collect::<Vec<_>>(),
                vec![
                    &ChangeKind::ComponentAdded {
                        component: TAG.into()
                    },
                    &ChangeKind::ComponentChanged {
                        component: TAG.into()
                    },
                    &ChangeKind::ComponentChanged {
                        component: TAG.into()
                    },
                    &ChangeKind::ComponentRemoved {
                        component: TAG.into()
                    },
                ]
            );
            assert!(
                records
                    .iter()
                    .all(|r| r.entity_id.as_deref() == Some(ROOT) && r.generation == Some(0))
            );
            Ok(())
        })
        .unwrap();
    assert_eq!(e.world().change_revision().unwrap(), 4);
}

#[test]
fn composed_transform_invalidations_are_separate_from_local_writes() {
    let e = engine()
        .edited_candidate(|w| {
            w.get_mut::<Transform>(ROOT).unwrap().translation[0] = 3.;
            let records = w.changes_since(0).unwrap().records;
            assert!(records.iter().any(|r| r.entity_id.as_deref() == Some(CHILD)
                && r.change == ChangeKind::WorldTransformInvalidated));
            assert!(
                !records.iter().any(|r| r.entity_id.as_deref() == Some(CHILD)
                    && matches!(r.change, ChangeKind::ComponentChanged { .. }))
            );
            assert!(
                !records
                    .iter()
                    .any(|r| r.entity_id.as_deref() == Some(OTHER))
            );
            let before = w.change_revision().unwrap();
            w.set_parent(CHILD, Some(OTHER))?;
            let records = w.changes_since(before).unwrap().records;
            assert!(
                records
                    .iter()
                    .any(|r| r.change == ChangeKind::ParentChanged)
            );
            assert!(
                records
                    .iter()
                    .any(|r| r.change == ChangeKind::WorldTransformInvalidated)
            );
            Ok(())
        })
        .unwrap();
    assert!(e.world().changes_since(0).unwrap().records.len() >= 5);
}

#[test]
fn named_readers_acknowledge_independently_and_survive_checkpoint_restore() {
    let e = engine()
        .edited_candidate(|w| {
            w.subscribe_changes("fast")?;
            w.subscribe_changes("slow")?;
            w.insert(ROOT, Tag(7))?;
            let batch = w.read_change_cursor("fast").unwrap();
            w.acknowledge_changes("fast", batch.through_revision)
                .unwrap();
            assert!(w.read_change_cursor("fast").unwrap().records.is_empty());
            assert_eq!(w.read_change_cursor("slow").unwrap(), batch);
            Ok(())
        })
        .unwrap();
    let cp = serde_json::from_value(json!(e.checkpoint().unwrap())).unwrap();
    let restored = e.restored_candidate(cp).unwrap();
    assert_eq!(
        e.world().read_change_cursor("slow"),
        restored.world().read_change_cursor("slow")
    );
    assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
    let advance = |w: &mut engine_core::EngineWorld| {
        w.resource_mut::<Counter>().unwrap().0 += 1;
        Ok(())
    };
    assert_eq!(
        e.edited_candidate(advance).unwrap().checkpoint().unwrap(),
        restored
            .edited_candidate(advance)
            .unwrap()
            .checkpoint()
            .unwrap()
    );
}

#[test]
fn removal_and_same_uuid_recreation_keep_distinct_incarnations() {
    let e = engine()
        .edited_candidate(|w| {
            w.despawn(OTHER)?;
            w.spawn(OTHER, entity(None))?;
            let records = w.changes_since(0).unwrap().records;
            let removed = records
                .iter()
                .find(|r| r.change == ChangeKind::EntityRemoved)
                .unwrap();
            let added = records
                .iter()
                .find(|r| r.change == ChangeKind::EntityAdded)
                .unwrap();
            assert_eq!(removed.entity_id, added.entity_id);
            assert_eq!(removed.generation, Some(0));
            assert!(added.generation.unwrap() > removed.generation.unwrap());
            Ok(())
        })
        .unwrap();
    assert!(e.world().entity_generation(OTHER).unwrap() > 0);
}

#[test]
fn overflow_requires_explicit_resynchronization_and_preserves_fast_readers() {
    let e = builder(2)
        .build(scene(), 1)
        .unwrap()
        .edited_candidate(|w| {
            w.subscribe_changes("fast")?;
            w.subscribe_changes("slow")?;
            for n in 0..8 {
                w.insert(OTHER, Tag(n))?;
                let batch = w.read_change_cursor("fast").unwrap();
                w.acknowledge_changes("fast", batch.through_revision)
                    .unwrap();
            }
            assert!(matches!(
                w.read_change_cursor("slow"),
                Err(ChangeReadError::ResyncRequired { .. })
            ));
            assert!(matches!(
                w.acknowledge_changes("slow", 8),
                Err(ChangeReadError::ResyncRequired { .. })
            ));
            assert_eq!(w.changes_since(6).unwrap().records.len(), 2);
            assert!(w.acknowledge_changes("fast", 99).is_err());
            w.resync_change_cursor("slow").unwrap();
            assert!(w.read_change_cursor("slow").unwrap().records.is_empty());
            Ok(())
        })
        .unwrap();
    let restored = e.restored_candidate(e.checkpoint().unwrap()).unwrap();
    assert!(
        restored
            .world()
            .read_change_cursor("slow")
            .unwrap()
            .records
            .is_empty()
    );
}

#[test]
fn rejected_candidates_and_batches_do_not_publish_journal_entries() {
    let e = engine();
    let before = e.checkpoint().unwrap();
    assert!(
        e.edited_candidate(|w| {
            w.insert(ROOT, Tag(4))?;
            Err("reject candidate".into())
        })
        .is_err()
    );
    assert_eq!(before, e.checkpoint().unwrap());
    let after = e
        .edited_candidate(|w| {
            let before = w.resource_json(CHANGE_TRACKING)?;
            assert!(
                w.apply_entity_batch(EntityBatch {
                    spawn: BTreeMap::from([(ROOT.into(), entity(None))]),
                    ..Default::default()
                })
                .is_err()
            );
            assert_eq!(before, w.resource_json(CHANGE_TRACKING)?);
            assert!(w.set_parent(ROOT, Some(CHILD)).is_err());
            assert_eq!(before, w.resource_json(CHANGE_TRACKING)?);
            Ok(())
        })
        .unwrap();
    assert_eq!(before, after.checkpoint().unwrap());
}

#[test]
fn structural_replacement_reports_removed_components_and_parent_changes() {
    let e = engine()
        .edited_candidate(|w| {
            w.insert(CHILD, Tag(1))?;
            let before = w.change_revision().unwrap();
            w.apply_entity_batch(EntityBatch {
                replace: BTreeMap::from([(CHILD.into(), entity(Some(OTHER)))]),
                ..Default::default()
            })?;
            let records = w.changes_since(before).unwrap().records;
            assert!(records.iter().any(|r| r.change
                == ChangeKind::ComponentRemoved {
                    component: TAG.into()
                }));
            assert!(
                records
                    .iter()
                    .any(|r| r.change == ChangeKind::ParentChanged)
            );
            let before = w.change_revision().unwrap();
            w.apply_entity_batch(EntityBatch {
                replace: BTreeMap::from([(CHILD.into(), entity(Some(OTHER)))]),
                ..Default::default()
            })?;
            assert_eq!(before, w.change_revision().unwrap());
            Ok(())
        })
        .unwrap();
    assert!(e.world().get::<Tag>(CHILD).is_none());
}

#[test]
fn resource_replacements_are_journaled_only_after_successful_publication() {
    let mut e = engine();
    let before = e.world().change_revision().unwrap();
    e.replace_resources(BTreeMap::from([("test.change_counter@1".into(), json!(7))]))
        .unwrap();
    let records = e.world().changes_since(before).unwrap().records;
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0].change,
        ChangeKind::ResourceChanged {
            resource: "test.change_counter@1".into()
        }
    );
    let before = e.checkpoint().unwrap();
    assert!(
        e.replace_resources(BTreeMap::from([(
            "test.change_counter@1".into(),
            json!("bad")
        )]))
        .is_err()
    );
    assert_eq!(before, e.checkpoint().unwrap());
    let e = e
        .edited_candidate_with_resources(
            BTreeMap::from([("test.change_counter@1".into(), json!(9))]),
            |_| Ok(()),
        )
        .unwrap();
    assert_eq!(
        e.world()
            .changes_since(records[0].revision)
            .unwrap()
            .records
            .len(),
        1
    );
}

thread_local! { static SERIALIZATIONS: Cell<u32> = const { Cell::new(0) }; }
#[derive(Component, Clone, Deserialize)]
struct Probe(u32);
impl Serialize for Probe {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        SERIALIZATIONS.with(|count| count.set(count.get() + 1));
        serializer.serialize_u32(self.0)
    }
}
#[test]
fn reading_journal_and_mutating_a_component_never_serialize_unrelated_entities() {
    let mut b = builder(4096);
    b.register_component::<Probe>("test.change_probe@1", json!({}), |_| Ok(()))
        .unwrap();
    let mut source = scene();
    source
        .entities
        .get_mut(OTHER)
        .unwrap()
        .components
        .insert("test.change_probe@1".into(), json!(5));
    b.build(source, 1)
        .unwrap()
        .edited_candidate(|w| {
            SERIALIZATIONS.with(|count| count.set(0));
            w.get_mut::<Transform>(ROOT).unwrap().translation[0] = 1.;
            w.resource_mut::<Counter>().unwrap().0 += 1;
            for _ in 0..8 {
                assert!(!w.changes_since(0).unwrap().records.is_empty());
            }
            SERIALIZATIONS.with(|count| assert_eq!(count.get(), 0));
            Ok(())
        })
        .unwrap();
}

#[test]
fn malformed_saved_journal_and_cursor_bounds_are_rejected_atomically() {
    let mut e = engine()
        .edited_candidate(|w| {
            w.insert(ROOT, Tag(1))?;
            w.subscribe_changes("reader")?;
            Ok(())
        })
        .unwrap();
    let before = e.checkpoint().unwrap();
    let value = before.resources[CHANGE_TRACKING].clone();
    for (field, bad) in [
        ("capacity", json!(0)),
        ("capacity", json!(3)),
        ("bytes", json!(0)),
        ("floor", json!(20)),
        ("revision", json!(99)),
        ("cursors", json!({"reader":99})),
    ] {
        let mut damaged = value.clone();
        damaged[field] = bad;
        assert!(
            e.replace_resources(BTreeMap::from([(CHANGE_TRACKING.into(), damaged)]))
                .is_err(),
            "{field}"
        );
        assert_eq!(before, e.checkpoint().unwrap());
    }
    for (pointer, bad) in [
        ("/records/0/tick", json!(1)),
        ("/records/0/generation", json!(1)),
        ("/records/0/entity_id", json!("not-a-uuid")),
        ("/records/0/change/component", json!("unknown.component@1")),
    ] {
        let mut damaged = value.clone();
        *damaged.pointer_mut(pointer).unwrap() = bad;
        let bytes: usize = damaged["records"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| serde_json::to_vec(r).unwrap().len())
            .sum();
        damaged["bytes"] = json!(bytes);
        assert!(
            e.replace_resources(BTreeMap::from([(CHANGE_TRACKING.into(), damaged)]))
                .is_err(),
            "{pointer}"
        );
        assert_eq!(before, e.checkpoint().unwrap());
    }
}

#[test]
fn cursor_capacity_and_opt_in_are_explicit() {
    let e = EngineBuilder::new().build(scene(), 1).unwrap();
    assert_eq!(e.world().change_revision(), Err(ChangeReadError::Disabled));
    assert!(
        !e.checkpoint()
            .unwrap()
            .resources
            .contains_key(CHANGE_TRACKING)
    );
    assert!(
        EngineBuilder::new()
            .add_plugin(ChangeTrackingPlugin::with_capacity(0))
            .is_err()
    );
    assert!(
        EngineBuilder::new()
            .add_plugin(ChangeTrackingPlugin::with_capacity(4097))
            .is_err()
    );
    engine()
        .edited_candidate(|w| {
            for n in 0..64 {
                w.subscribe_changes(&format!("reader{n}"))?;
            }
            assert!(w.subscribe_changes("extra").is_err());
            assert!(w.subscribe_changes("reader0").is_err());
            assert!(w.unsubscribe_changes("reader0"));
            w.subscribe_changes("extra")?;
            Ok(())
        })
        .unwrap();
}

#[test]
fn scene_stamped_observations_reject_foreign_scenes() {
    let e = engine();
    let observation = e.world().observe_changes().unwrap();
    let mut other_scene = scene();
    other_scene.id = "cb000000-0000-4000-8000-000000000004".into();
    let other = builder(4096).build(other_scene, 1).unwrap();
    assert_eq!(
        other.world().changes_after(&observation),
        Err(ChangeReadError::ForeignScene)
    );
    let saved = serde_json::from_value(json!(observation)).unwrap();
    assert_eq!(
        e.world().changes_after(&saved).unwrap().scene_id,
        e.world().scene_id()
    );
    let candidate = e.restored_candidate(e.checkpoint().unwrap()).unwrap();
    assert!(matches!(
        candidate.world().changes_after(&saved),
        Err(ChangeReadError::ResetRequired { .. })
    ));
}

#[test]
fn byte_limit_evicts_history_without_exceeding_record_capacity() {
    // Resource registrations accept names independently of entity component
    // contracts. A long but bounded name makes the byte limit win first.
    let name = format!("test.{}@1", "r".repeat(240));
    let mut b = builder(4096);
    #[derive(Clone, Serialize, Deserialize)]
    struct LongNameResource(u32);
    b.register_resource(&name, LongNameResource(0), |_| Ok(()))
        .unwrap();
    b.build(scene(), 1)
        .unwrap()
        .edited_candidate(|w| {
            for n in 0..4096 {
                w.resource_mut::<LongNameResource>().unwrap().0 = n;
            }
            let state = w.resource_json(CHANGE_TRACKING)?;
            assert!(
                state["bytes"].as_u64().unwrap()
                    <= engine_core::change_tracking::MAX_CHANGE_BYTES as u64
            );
            assert!(state["records"].as_array().unwrap().len() < 4096);
            assert!(state["floor"].as_u64().unwrap() > 0);
            assert!(matches!(
                w.changes_since(0),
                Err(ChangeReadError::ResyncRequired { .. })
            ));
            Ok(())
        })
        .unwrap();
}

#[test]
fn external_observations_require_a_new_baseline_after_restore_or_reset() {
    let mut e = engine()
        .edited_candidate(|w| {
            w.subscribe_changes("saved")?;
            w.insert(ROOT, Tag(1))?;
            Ok(())
        })
        .unwrap();
    let observation = e.world().observe_changes().unwrap();
    let saved_batch = e.world().read_change_cursor("saved").unwrap();
    let cp = e.checkpoint().unwrap();
    e.restore(cp.clone()).unwrap();
    assert_eq!(e.world().change_revision().unwrap(), observation.revision);
    assert!(matches!(
        e.world().changes_after(&observation),
        Err(ChangeReadError::ResetRequired { .. })
    ));
    assert_eq!(e.world().read_change_cursor("saved").unwrap(), saved_batch);
    assert_eq!(e.checkpoint().unwrap(), cp);

    // Rewind, then reach the same revision through a different value branch.
    // Revision equality alone must never make the old external cache look current.
    e = e.edited_candidate(|w| w.insert(ROOT, Tag(2))).unwrap();
    let branch = e.world().observe_changes().unwrap();
    e.restore(cp).unwrap();
    e = e.edited_candidate(|w| w.insert(ROOT, Tag(3))).unwrap();
    assert_eq!(branch.revision, e.world().change_revision().unwrap());
    assert!(matches!(
        e.world().changes_after(&branch),
        Err(ChangeReadError::ResetRequired { .. })
    ));

    let fresh = e.world().observe_changes().unwrap();
    assert!(e.world().changes_after(&fresh).unwrap().records.is_empty());
    let edited = e.edited_candidate(|_| Ok(())).unwrap();
    assert!(matches!(
        edited.world().changes_after(&fresh),
        Err(ChangeReadError::ResetRequired { .. })
    ));
    let epoch_before = edited.world().presentation_reset_epoch();
    let reset = edited
        .edited_candidate(|w| {
            let before = w.observe_changes().unwrap();
            w.mark_presentation_discontinuity();
            assert!(matches!(
                w.changes_after(&before),
                Err(ChangeReadError::ResetRequired { .. })
            ));
            Ok(())
        })
        .unwrap();
    assert!(reset.world().presentation_reset_epoch() > epoch_before);
}
