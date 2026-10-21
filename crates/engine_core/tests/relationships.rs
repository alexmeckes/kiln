use engine_core::{
    Engine, EngineBuilder, EngineWorld, EntityBatch, InputState, Transform,
    deferred_commands::{DeferredCommandsPlugin, DeferredOutcome},
    relationships::{
        RELATIONSHIPS, Relationship, RelationshipConfig, RelationshipDeletePolicy as Policy,
    },
};
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

const A: &str = "ea000000-0000-4000-8000-000000000001";
const B: &str = "ea000000-0000-4000-8000-000000000002";
const C: &str = "ea000000-0000-4000-8000-000000000003";
struct Follows;
impl Relationship for Follows {
    const NAME: &'static str = "test.follows@1";
}
struct Required;
impl Relationship for Required {
    const NAME: &'static str = "test.required@1";
}
fn entity(parent: Option<&str>) -> EntityDef {
    EntityDef {
        label: "Relationship fixture".into(),
        parent: parent.map(str::to_owned),
        components: BTreeMap::from([("engine.transform3d@1".into(), json!(Transform::default()))]),
    }
}
fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "ea000000-0000-4000-8000-000000000000".into(),
        label: "Relationships".into(),
        entities: BTreeMap::from([
            (A.into(), entity(None)),
            (B.into(), entity(None)),
            (C.into(), entity(Some(B))),
        ]),
    }
}
fn builder(source: Policy, target: Policy) -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.register_relationship::<Follows>(RelationshipConfig::default())
        .unwrap();
    b.register_relationship::<Required>(RelationshipConfig {
        on_source_delete: source,
        on_target_delete: target,
        ..Default::default()
    })
    .unwrap();
    b
}
fn engine() -> Engine {
    builder(Policy::Drop, Policy::Reject)
        .build(scene(), 7)
        .unwrap()
}
fn edit(e: &mut Engine, f: impl FnOnce(&mut EngineWorld) -> Result<(), String>) {
    *e = e.edited_candidate(f).unwrap();
}
fn link<T: Relationship>(w: &mut EngineWorld, source: &str, target: &str) {
    assert!(
        w.add_relationship::<T>(
            &w.entity_lifetime(source).unwrap(),
            &w.entity_lifetime(target).unwrap()
        )
        .unwrap()
    );
}
fn destroy(id: &str) -> EntityBatch {
    EntityBatch {
        despawn: BTreeSet::from([id.into()]),
        ..Default::default()
    }
}

#[test]
fn indexed_queries_are_ordered_kind_isolated_and_idempotent() {
    let mut e = engine();
    edit(&mut e, |w| {
        link::<Follows>(w, C, A);
        link::<Follows>(w, A, C);
        link::<Follows>(w, A, B);
        link::<Required>(w, A, C);
        let a = w.entity_lifetime(A).unwrap();
        let b = w.entity_lifetime(B).unwrap();
        let c = w.entity_lifetime(C).unwrap();
        assert!(!w.add_relationship::<Follows>(&a, &b)?);
        assert_eq!(
            w.relationship_targets::<Follows>(&a)?,
            vec![b.clone(), c.clone()]
        );
        assert_eq!(w.relationship_sources::<Follows>(&a)?, vec![c.clone()]);
        assert_eq!(w.relationship_targets::<Required>(&a)?, vec![c]);
        assert!(w.remove_relationship::<Follows>(&a, &b)?);
        assert!(!w.remove_relationship::<Follows>(&a, &b)?);
        assert!(w.relationship_sources::<Follows>(&b)?.is_empty());
        Ok(())
    });
}

#[test]
fn capacity_and_both_cardinalities_fail_without_resource_writes() {
    let mut b = EngineBuilder::new();
    b.register_relationship::<Follows>(RelationshipConfig {
        max_edges: 2,
        max_targets_per_source: 1,
        max_sources_per_target: 1,
        ..Default::default()
    })
    .unwrap();
    let mut e = b.build(scene(), 7).unwrap();
    edit(&mut e, |w| {
        link::<Follows>(w, A, B);
        let a = w.entity_lifetime(A).unwrap();
        let b = w.entity_lifetime(B).unwrap();
        let c = w.entity_lifetime(C).unwrap();
        let before = w.resource_json(RELATIONSHIPS)?;
        assert!(w.add_relationship::<Follows>(&a, &c).is_err());
        assert!(w.add_relationship::<Follows>(&c, &b).is_err());
        assert_eq!(before, w.resource_json(RELATIONSHIPS)?);
        link::<Follows>(w, B, C);
        let full = w.resource_json(RELATIONSHIPS)?;
        assert!(w.add_relationship::<Follows>(&c, &a).is_err());
        assert_eq!(full, w.resource_json(RELATIONSHIPS)?);
        Ok(())
    });
}

#[test]
fn reject_is_atomic_across_all_kinds_direct_and_batch_subtree_deletion() {
    let mut e = engine();
    edit(&mut e, |w| {
        link::<Follows>(w, A, B);
        link::<Required>(w, A, C);
        let before = w.scene()?;
        let resources = w.resource_json(RELATIONSHIPS)?;
        let c = w.entity_lifetime(C).unwrap();
        assert!(w.despawn(B).is_err());
        assert!(w.apply_entity_batch(destroy(B)).is_err());
        assert_eq!(before, w.scene()?);
        assert_eq!(resources, w.resource_json(RELATIONSHIPS)?);
        assert_eq!(Some(c), w.entity_lifetime(C));
        // Explicit edge removal releases the reject policy for the whole subtree.
        w.remove_relationship::<Required>(
            &w.entity_lifetime(A).unwrap(),
            &w.entity_lifetime(C).unwrap(),
        )?;
        assert_eq!(
            w.apply_entity_batch(destroy(B))?,
            vec![B.to_owned(), C.to_owned()]
        );
        assert!(w.relationships::<Follows>()?.is_empty());
        Ok(())
    });
}

#[test]
fn source_reject_includes_batch_where_both_endpoints_are_removed() {
    let mut e = builder(Policy::Reject, Policy::Drop)
        .build(scene(), 7)
        .unwrap();
    edit(&mut e, |w| {
        link::<Required>(w, A, B);
        assert!(w.despawn(A).is_err());
        assert!(
            w.apply_entity_batch(EntityBatch {
                despawn: BTreeSet::from([A.into(), B.into()]),
                ..Default::default()
            })
            .is_err()
        );
        assert!(w.contains(A));
        assert!(w.contains(B));
        w.despawn(B)?;
        assert!(w.relationships::<Required>()?.is_empty());
        Ok(())
    });
}

#[test]
fn deletion_drops_both_directions_and_never_reconnects_recreated_uuid() {
    let mut e = engine();
    edit(&mut e, |w| {
        link::<Follows>(w, A, B);
        link::<Follows>(w, B, A);
        let old = w.entity_lifetime(B).unwrap();
        let a = w.entity_lifetime(A).unwrap();
        w.despawn(B)?;
        w.spawn(B, entity(None))?;
        let replacement = w.entity_lifetime(B).unwrap();
        assert_ne!(old, replacement);
        assert!(w.relationship_targets::<Follows>(&a)?.is_empty());
        assert!(w.relationship_sources::<Follows>(&a)?.is_empty());
        assert!(w.relationship_targets::<Follows>(&old).is_err());
        assert!(w.add_relationship::<Follows>(&a, &old).is_err());
        assert!(w.remove_relationship::<Follows>(&old, &a).is_err());
        w.add_relationship::<Follows>(&replacement, &a)?;
        Ok(())
    });
    let restored = e.restored_candidate(e.checkpoint().unwrap()).unwrap();
    assert_eq!(
        e.world().relationships::<Follows>().unwrap(),
        restored.world().relationships::<Follows>().unwrap()
    );
}

#[test]
fn checkpoint_rebuilds_indexes_and_continues_exactly() {
    let mut e = engine();
    edit(&mut e, |w| {
        link::<Follows>(w, C, A);
        link::<Follows>(w, A, B);
        link::<Required>(w, C, B);
        Ok(())
    });
    let saved = e.checkpoint().unwrap();
    let wire = e.world().resource_json(RELATIONSHIPS).unwrap();
    assert!(wire["kinds"][Follows::NAME].get("indexes").is_none());
    let mut restored = builder(Policy::Drop, Policy::Reject)
        .restore_checkpoint(scene(), serde_json::from_value(json!(saved)).unwrap())
        .unwrap();
    assert_eq!(saved, restored.checkpoint().unwrap());
    for candidate in [&mut e, &mut restored] {
        edit(candidate, |w| {
            let a = w.entity_lifetime(A).unwrap();
            let b = w.entity_lifetime(B).unwrap();
            assert_eq!(w.relationship_targets::<Follows>(&a)?, vec![b]);
            w.despawn(C)?;
            Ok(())
        });
        candidate.step(InputState::default()).unwrap();
    }
    assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
}

#[test]
fn malformed_saves_cannot_change_configuration_edges_or_incarnations() {
    let mut e = engine();
    edit(&mut e, |w| {
        link::<Follows>(w, A, B);
        link::<Follows>(w, A, C);
        Ok(())
    });
    let before = e.checkpoint().unwrap();
    let wire = e.world().resource_json(RELATIONSHIPS).unwrap();
    for corrupt in [0, 1, 2, 3, 4, 5] {
        let mut bad = wire.clone();
        let table = &mut bad["kinds"][Follows::NAME];
        match corrupt {
            0 => table["config"]["on_target_delete"] = json!("reject"),
            1 => table["edges"][0]["target"]["generation"] = json!(1),
            2 => table["edges"].as_array_mut().unwrap().reverse(),
            3 => {
                let edge = table["edges"][0].clone();
                table["edges"].as_array_mut().unwrap().push(edge);
            }
            4 => table["indexes"] = json!({"forward": {}}),
            _ => {
                bad["kinds"].as_object_mut().unwrap().remove(Required::NAME);
            }
        }
        assert!(
            e.replace_resources(BTreeMap::from([(RELATIONSHIPS.into(), bad)]))
                .is_err(),
            "corruption {corrupt}"
        );
        assert_eq!(before, e.checkpoint().unwrap());
    }
}

#[test]
fn deferred_deletion_rechecks_new_relationships_before_publication() {
    let mut b = builder(Policy::Drop, Policy::Reject);
    b.add_plugin(DeferredCommandsPlugin).unwrap();
    let mut e = b.build(scene(), 7).unwrap();
    let mut ticket = None;
    edit(&mut e, |w| {
        ticket = Some(w.defer_entity_batch(&w.entity_lifetime(A).unwrap(), destroy(B))?);
        link::<Required>(w, A, C);
        // Admission also enforces the policy if the relation already exists.
        assert!(
            w.defer_entity_batch(&w.entity_lifetime(A).unwrap(), destroy(B))
                .is_err()
        );
        Ok(())
    });
    e.step(InputState::default()).unwrap();
    assert!(matches!(
        e.world().deferred_receipt(ticket.unwrap()).unwrap().outcome,
        DeferredOutcome::Rejected { .. }
    ));
    assert!(e.world().contains(B));
    assert!(e.world().contains(C));
}

#[test]
fn registration_contract_is_discoverable_and_changes_catalog_identity() {
    let b = builder(Policy::Drop, Policy::Reject);
    let catalog = b.catalog();
    assert_eq!(
        catalog["resources"][RELATIONSHIPS]["relationship_contract"]["kinds"][Required::NAME]["on_target_delete"],
        json!("reject")
    );
    assert_ne!(catalog, builder(Policy::Drop, Policy::Drop).catalog());
    let mut b = b;
    let before = b.catalog();
    assert!(
        b.register_relationship::<Follows>(RelationshipConfig::default())
            .is_err()
    );
    assert_eq!(before, b.catalog());
}

#[test]
fn preview_cannot_bypass_registered_policies_or_lifetime_integrity() {
    let mut e = builder(Policy::Drop, Policy::Reject)
        .for_preview()
        .build(scene(), 7)
        .unwrap();
    edit(&mut e, |w| {
        link::<Follows>(w, A, B);
        Ok(())
    });
    let before = e.checkpoint().unwrap();
    let mut bad = e.world().resource_json(RELATIONSHIPS).unwrap();
    bad["kinds"][Follows::NAME]["edges"][0]["target"]["generation"] = json!(1);
    assert!(
        e.replace_resources(BTreeMap::from([(RELATIONSHIPS.into(), bad)]))
            .is_err()
    );
    assert_eq!(before, e.checkpoint().unwrap());
}
