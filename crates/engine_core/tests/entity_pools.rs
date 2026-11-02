use engine_core::{Checkpoint, Engine, EngineBuilder, EntityBatch, Transform, entity_pools::*};
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;
const A: &str = "e9000000-0000-4000-8000-000000000001";
const B: &str = "e9000000-0000-4000-8000-000000000002";
fn entity(parent: Option<&str>) -> EntityDef {
    EntityDef {
        label: "slot".into(),
        parent: parent.map(str::to_owned),
        components: BTreeMap::from([("engine.transform3d@1".into(), json!(Transform::default()))]),
    }
}
fn fragment(id: &str) -> BTreeMap<String, EntityDef> {
    BTreeMap::from([(id.into(), entity(None))])
}
fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "e9000000-0000-4000-8000-000000000000".into(),
        label: "pools".into(),
        entities: BTreeMap::new(),
    }
}
fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.add_plugin(EntityPoolsPlugin).unwrap();
    b
}
fn setup() -> (Engine, EntityPoolId) {
    let e = builder().build(scene(), 1).unwrap();
    let mut id = None;
    let e = e
        .edited_candidate(|w| {
            id = Some(w.create_entity_pool(vec![fragment(A), fragment(B)])?);
            Ok(())
        })
        .unwrap();
    (e, id.unwrap())
}
#[test]
fn bounded_capacity_reset_and_stale_return_are_atomic() {
    let (e, id) = setup();
    let e = e
        .edited_candidate(|w| {
            assert!(w.ids().is_empty());
            let a = w.acquire_entity_pool(&id)?.unwrap();
            let b = w.acquire_entity_pool(&id)?.unwrap();
            assert_eq!(a.slot, 0);
            assert_eq!(b.slot, 1);
            let before = w.resource_json(ENTITY_POOLS)?;
            assert!(w.acquire_entity_pool(&id)?.is_none());
            assert_eq!(before, w.resource_json(ENTITY_POOLS)?);
            assert!(w.remove_entity_pool(&id).is_err());
            w.get_mut::<Transform>(A).unwrap().translation[0] = 10.;
            w.return_entity_pool(&a)?;
            let fresh = w.acquire_entity_pool(&id)?.unwrap();
            assert!(fresh.members[0].generation > a.members[0].generation);
            assert_eq!(w.get::<Transform>(A).unwrap().translation, [0.; 3]);
            assert!(w.return_entity_pool(&a).is_err());
            w.return_entity_pool(&fresh)?;
            w.return_entity_pool(&b)?;
            w.remove_entity_pool(&id)?;
            assert!(w.entity_pool(&id).is_err());
            assert_ne!(w.create_entity_pool(vec![fragment(A)])?, id);
            Ok(())
        })
        .unwrap();
    assert!(e.world().ids().is_empty());
}
#[test]
fn admission_rejects_duplicate_external_invalid_and_oversized_fragments_without_writes() {
    let (e, id) = setup();
    let before = e.checkpoint().unwrap();
    let e = e
        .edited_candidate(|w| {
            assert!(w.create_entity_pool(vec![]).is_err());
            assert!(w.create_entity_pool(vec![BTreeMap::new()]).is_err());
            assert!(w.create_entity_pool(vec![fragment(A)]).is_err());
            let mut f = fragment("e9000000-0000-4000-8000-000000000003");
            f.values_mut().next().unwrap().parent = Some(A.into());
            assert!(w.create_entity_pool(vec![f.clone()]).is_err());
            f.values_mut().next().unwrap().parent = None;
            f.values_mut()
                .next()
                .unwrap()
                .components
                .insert("unknown.component@1".into(), json!({}));
            assert!(w.create_entity_pool(vec![f]).is_err());
            assert!(
                w.create_entity_pool(vec![fragment(A); MAX_ENTITY_POOL_SLOTS + 1])
                    .is_err()
            );
            let mut foreign = json!(id);
            foreign["scene_id"] = json!(A);
            assert!(
                w.acquire_entity_pool(&serde_json::from_value(foreign).unwrap())
                    .is_err()
            );
            Ok(())
        })
        .unwrap();
    assert_eq!(before, e.checkpoint().unwrap());
}
#[test]
fn foreign_children_and_replacement_incarnations_are_never_removed() {
    let (e, id) = setup();
    let _ = e
        .edited_candidate(|w| {
            let a = w.acquire_entity_pool(&id)?.unwrap();
            w.spawn(B, entity(Some(A)))?;
            let before = w.scene()?;
            assert!(w.return_entity_pool(&a).is_err());
            assert_eq!(before, w.scene()?);
            w.despawn(B)?;
            w.despawn(A)?;
            w.spawn(A, entity(None))?;
            let before = w.scene()?;
            assert!(w.return_entity_pool(&a).is_err());
            assert_eq!(before, w.scene()?);
            w.despawn(A)?;
            w.return_entity_pool(&a)?;
            assert!(w.entity_pool(&id)?.occupied.is_empty());
            Ok(())
        })
        .unwrap();
}
#[test]
fn idle_identity_conflict_never_consumes_slot_or_generation() {
    let (e, id) = setup();
    let _ = e
        .edited_candidate(|w| {
            w.spawn(A, entity(None))?;
            let before = w.resource_json(engine_core::ENTITY_LIFECYCLE)?;
            let pool = w.resource_json(ENTITY_POOLS)?;
            assert!(w.acquire_entity_pool(&id).is_err());
            assert_eq!(before, w.resource_json(engine_core::ENTITY_LIFECYCLE)?);
            assert_eq!(pool, w.resource_json(ENTITY_POOLS)?);
            Ok(())
        })
        .unwrap();
}
#[test]
fn partial_external_destruction_preserves_receipt_until_explicit_return() {
    let e = builder().build(scene(), 1).unwrap();
    let mut saved = None;
    let e = e
        .edited_candidate(|w| {
            let mut f = fragment(A);
            f.insert(B.into(), entity(Some(A)));
            let id = w.create_entity_pool(vec![f])?;
            let lease = w.acquire_entity_pool(&id)?.unwrap();
            w.despawn(B)?;
            saved = Some((id, lease));
            Ok(())
        })
        .unwrap();
    let cp = e.checkpoint().unwrap();
    let e = builder().restore_checkpoint(scene(), cp.clone()).unwrap();
    assert_eq!(e.checkpoint().unwrap(), cp);
    let (id, lease) = saved.unwrap();
    let e = e
        .edited_candidate(|w| {
            w.return_entity_pool(&lease)?;
            assert_eq!(w.acquire_entity_pool(&id)?.unwrap().members.len(), 2);
            Ok(())
        })
        .unwrap();
    assert!(e.world().contains(B));
}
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
#[test]
fn malformed_saved_templates_and_future_generations_reject() {
    let (e, _) = setup();
    for mode in 0..3 {
        let mut cp = e.checkpoint().unwrap();
        let slot = &mut cp.resources.get_mut(ENTITY_POOLS).unwrap()["pools"]["1"][0];
        match mode {
            0 => slot["generation"] = json!(999),
            1 => slot["reset"][A]["components"]["engine.transform3d@1"]["scale"] = json!([0, 0, 0]),
            _ => slot["reset"][A]["parent"] = json!(B),
        }
        resign(&mut cp);
        assert!(builder().restore_checkpoint(scene(), cp).is_err());
    }
}
#[test]
fn declared_reference_repairs_are_atomic_with_return() {
    use engine_core::Component;
    use serde::{Deserialize, Serialize};
    #[derive(Component, Clone, Serialize, Deserialize)]
    struct Link {
        target: Option<String>,
    }
    let mut b = builder();
    b.register_component::<Link>(
        "test.pool_link@1",
        json!({"entity_references":["/target"]}),
        |_| Ok(()),
    )
    .unwrap();
    let e = b.build(scene(), 1).unwrap();
    let _ = e
        .edited_candidate(|w| {
            let id = w.create_entity_pool(vec![fragment(A)])?;
            let lease = w.acquire_entity_pool(&id)?.unwrap();
            let mut watcher = entity(None);
            watcher
                .components
                .insert("test.pool_link@1".into(), json!({"target":A}));
            w.spawn(B, watcher.clone())?;
            let before = w.scene()?;
            assert!(w.return_entity_pool(&lease).is_err());
            assert_eq!(before, w.scene()?);
            watcher.components.get_mut("test.pool_link@1").unwrap()["target"] = json!(null);
            w.return_entity_pool_with_repairs(&lease, BTreeMap::from([(B.into(), watcher)]))?;
            assert!(!w.contains(A));
            assert_eq!(w.get::<Link>(B).unwrap().target, None);
            Ok(())
        })
        .unwrap();
}
#[test]
fn pool_handles_do_not_recycle_after_removal() {
    let (e, id) = setup();
    let _ = e
        .edited_candidate(|w| {
            w.remove_entity_pool(&id)?;
            let fresh = w.create_entity_pool(vec![fragment(A)])?;
            assert_ne!(id, fresh);
            assert!(w.acquire_entity_pool(&id).is_err());
            w.apply_entity_batch(EntityBatch::default())?;
            Ok(())
        })
        .unwrap();
}

#[test]
fn aggregate_pool_slot_member_and_wire_bounds_reject() {
    let id = |i: usize| format!("e9010000-0000-4000-8000-{i:012x}");
    let e = builder().build(scene(), 1).unwrap();
    let _ = e
        .edited_candidate(|w| {
            for i in 0..MAX_ENTITY_POOLS {
                w.create_entity_pool(vec![fragment(&id(i))])?;
            }
            let before = w.resource_json(ENTITY_POOLS)?;
            assert!(
                w.create_entity_pool(vec![fragment(&id(MAX_ENTITY_POOLS))])
                    .is_err()
            );
            assert_eq!(before, w.resource_json(ENTITY_POOLS)?);
            Ok(())
        })
        .unwrap();
    let e = builder().build(scene(), 1).unwrap();
    let _ = e
        .edited_candidate(|w| {
            assert!(
                w.create_entity_pool(
                    (0..=MAX_ENTITY_POOL_SLOTS)
                        .map(|i| fragment(&id(i)))
                        .collect()
                )
                .is_err()
            );
            let oversized = (0..=MAX_ENTITY_POOL_MEMBERS)
                .map(|i| (id(i), entity(None)))
                .collect();
            assert!(w.create_entity_pool(vec![oversized]).is_err());
            assert_eq!(w.resource_json(ENTITY_POOLS)?["serial"], json!(0));
            Ok(())
        })
        .unwrap();
    use engine_core::Component;
    use serde::{Deserialize, Serialize};
    #[derive(Component, Clone, Serialize, Deserialize)]
    struct Blob {
        value: String,
    }
    let mut b = builder();
    b.register_component::<Blob>("test.pool_blob@1", json!({}), |_| Ok(()))
        .unwrap();
    let e = b.build(scene(), 1).unwrap();
    let _ = e
        .edited_candidate(|w| {
            let mut f = fragment(A);
            f.get_mut(A).unwrap().components.insert(
                "test.pool_blob@1".into(),
                json!({"value":"x".repeat(MAX_ENTITY_POOL_BYTES)}),
            );
            assert!(w.create_entity_pool(vec![f]).is_err());
            assert_eq!(w.resource_json(ENTITY_POOLS)?["serial"], json!(0));
            Ok(())
        })
        .unwrap();
}

#[test]
fn warm_typed_queries_and_change_journal_observe_only_live_leases() {
    use engine_core::{
        change_tracking::{ChangeKind, ChangeTrackingPlugin},
        typed_queries::{Read, TypedQuery},
    };
    let mut b = builder();
    b.add_plugin(ChangeTrackingPlugin::with_capacity(128))
        .unwrap();
    let e = b.build(scene(), 1).unwrap();
    let _ = e
        .edited_candidate(|w| {
            let id = w.create_entity_pool(vec![fragment(A)])?;
            let before = w.change_revision().unwrap();
            let mut query = TypedQuery::<Read<Transform>>::new();
            assert_eq!(query.for_each(w, |_, _| Ok(()))?.rows_visited, 0);
            let first = w.acquire_entity_pool(&id)?.unwrap();
            assert_eq!(query.for_each(w, |_, _| Ok(()))?.rows_visited, 1);
            w.return_entity_pool(&first)?;
            assert_eq!(query.for_each(w, |_, _| Ok(()))?.rows_visited, 0);
            let second = w.acquire_entity_pool(&id)?.unwrap();
            assert_ne!(first.members, second.members);
            assert_eq!(query.for_each(w, |_, _| Ok(()))?.rows_visited, 1);
            let changes = w.changes_since(before).unwrap();
            assert_eq!(
                changes
                    .records
                    .iter()
                    .filter(|r| matches!(r.change, ChangeKind::EntityAdded))
                    .count(),
                2
            );
            assert_eq!(
                changes
                    .records
                    .iter()
                    .filter(|r| matches!(r.change, ChangeKind::EntityRemoved))
                    .count(),
                1
            );
            Ok(())
        })
        .unwrap();
}
