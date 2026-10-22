use engine_core::{Engine, EngineBuilder, Plugin, scopes::*};
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const ACTOR: &str = "79400000-0000-4000-8000-000000000001";
const OTHER: &str = "79400000-0000-4000-8000-000000000002";
fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "79400000-0000-4000-8000-000000000000".into(),
        label: "Ownership scope kernel fixture".into(),
        entities: [ACTOR, OTHER]
            .into_iter()
            .map(|id| {
                (
                    id.into(),
                    EntityDef {
                        label: "Actor".into(),
                        parent: None,
                        components: BTreeMap::new(),
                    },
                )
            })
            .collect(),
    }
}
fn engine() -> Engine {
    let mut b = EngineBuilder::new();
    OwnershipScopesPlugin.build(&mut b).unwrap();
    b.enable_player_controls("pause").unwrap();
    b.build(scene(), 17).unwrap()
}
fn create(e: &mut Engine, parent: Option<&ScopeId>) -> ScopeId {
    let mut result = None;
    *e = e
        .edited_candidate(|w| {
            result = Some(w.create_scope(&w.entity_lifetime(ACTOR).unwrap(), parent)?);
            Ok(())
        })
        .unwrap();
    result.unwrap()
}

#[test]
fn nested_cancellation_keeps_siblings_and_does_not_destroy_the_entity() {
    let mut e = engine();
    let parent = create(&mut e, None);
    let child = create(&mut e, Some(&parent));
    let grandchild = create(&mut e, Some(&child));
    let sibling = create(&mut e, Some(&parent));
    e = e
        .edited_candidate(|w| {
            assert!(w.cancel_scope(&child)?);
            assert!(!w.cancel_scope(&child)?);
            for id in [&child, &grandchild] {
                assert_eq!(
                    w.scope_observation(id)?.unwrap().status,
                    ScopeStatus::Cancelled {
                        reason: ScopeCancellation::Explicit
                    }
                );
            }
            for id in [&parent, &sibling] {
                assert_eq!(
                    w.scope_observation(id)?.unwrap().status,
                    ScopeStatus::Active
                );
            }
            assert!(w.contains(ACTOR));
            assert!(w.release_scope(&child)?);
            assert!(w.scope_observation(&grandchild)?.is_none());
            assert!(!w.cancel_scope(&grandchild)?);
            assert!(!w.release_scope(&child)?);
            Ok(())
        })
        .unwrap();
    let next = create(&mut e, Some(&parent));
    assert_ne!(next, child);
    assert_ne!(next, grandchild);
    assert_eq!(
        e.checkpoint().unwrap(),
        e.restored_candidate(e.checkpoint().unwrap())
            .unwrap()
            .checkpoint()
            .unwrap()
    );
}

#[test]
fn capacity_depth_and_owner_mismatch_fail_without_consuming_ids() {
    let mut e = engine();
    let mut parent = create(&mut e, None);
    for _ in 1..MAX_SCOPE_DEPTH {
        parent = create(&mut e, Some(&parent));
    }
    let cp = e.checkpoint().unwrap();
    e = e
        .edited_candidate(|w| {
            assert!(
                w.create_scope(&w.entity_lifetime(ACTOR).unwrap(), Some(&parent))
                    .is_err()
            );
            assert!(
                w.create_scope(&w.entity_lifetime(OTHER).unwrap(), Some(&parent))
                    .is_err()
            );
            assert!(w.release_scope(&parent).is_err());
            Ok(())
        })
        .unwrap();
    assert_eq!(cp, e.checkpoint().unwrap());
    for _ in MAX_SCOPE_DEPTH..MAX_SCOPES {
        create(&mut e, None);
    }
    let full = e.checkpoint().unwrap();
    e = e
        .edited_candidate(|w| {
            assert!(
                w.create_scope(&w.entity_lifetime(ACTOR).unwrap(), None)
                    .is_err()
            );
            Ok(())
        })
        .unwrap();
    assert_eq!(full, e.checkpoint().unwrap());
    e = e
        .edited_candidate(|w| {
            w.cancel_scope(&parent)?;
            w.release_scope(&parent)?;
            Ok(())
        })
        .unwrap();
    let newer = create(&mut e, None);
    assert_eq!(json!(newer)["serial"], MAX_SCOPES as u64 + 1);
}

#[test]
fn zero_time_and_restore_retain_expired_owner_until_an_accepted_paused_boundary() {
    let mut e = engine();
    let root = create(&mut e, None);
    let child = create(&mut e, Some(&root));
    e = e
        .edited_candidate(|w| {
            w.despawn(ACTOR)?;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        e.world().scope_observation(&root).unwrap().unwrap().status,
        ScopeStatus::Active
    );
    let before = e.checkpoint().unwrap();
    let mut restored = e
        .restored_candidate(serde_json::from_value(json!(before)).unwrap())
        .unwrap();
    assert_eq!(before, restored.checkpoint().unwrap());
    let input = engine_core::InputState {
        actions: [("pause".into(), 1.)].into(),
        ..Default::default()
    };
    e.step(input.clone()).unwrap();
    restored.step(input).unwrap();
    assert_eq!(e.world().tick(), 0);
    assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
    for id in [&root, &child] {
        assert_eq!(
            e.world().scope_observation(id).unwrap().unwrap().status,
            ScopeStatus::Cancelled {
                reason: ScopeCancellation::OwnerExpired
            }
        );
    }
}

#[test]
fn malformed_scope_graphs_are_rejected_without_live_mutation() {
    let mut e = engine();
    let root = create(&mut e, None);
    let child = create(&mut e, Some(&root));
    let before = e.checkpoint().unwrap();
    let original = before.resources[OWNERSHIP_SCOPES].clone();
    let mut candidates: Vec<Value> = vec![];
    let mut missing = original.clone();
    missing["entries"]["2"]["parent"]["serial"] = json!(127);
    candidates.push(missing);
    let mut cycle = original.clone();
    cycle["entries"]["1"]["parent"] = json!(child);
    candidates.push(cycle);
    let mut owner = original.clone();
    owner["entries"]["2"]["owner"]["entity_id"] = json!(OTHER);
    candidates.push(owner);
    let mut future = original.clone();
    future["entries"]["1"]["owner"]["generation"] = json!(1);
    candidates.push(future);
    let mut closed = original.clone();
    closed["entries"]["1"]["status"] = json!({"status":"cancelled","reason":"explicit"});
    candidates.push(closed);
    let mut other_scene = original.clone();
    other_scene["entries"]["2"]["id"]["scene_id"] = json!(OTHER);
    candidates.push(other_scene);
    let mut unknown = original;
    unknown["entries"]["1"]["surprise"] = json!(true);
    candidates.push(unknown);
    for candidate in candidates {
        assert!(
            e.edited_candidate_with_resources(
                [(OWNERSHIP_SCOPES.into(), candidate)].into(),
                |_| Ok(())
            )
            .is_err()
        );
        assert_eq!(before, e.checkpoint().unwrap());
    }
}

#[test]
fn cross_scene_handles_and_closed_parent_admission_are_atomic() {
    let mut e = engine();
    let scope = create(&mut e, None);
    let mut wire = json!(scope);
    wire["scene_id"] = json!(OTHER);
    let wrong: ScopeId = serde_json::from_value(wire).unwrap();
    let before = e.checkpoint().unwrap();
    e = e
        .edited_candidate(|w| {
            assert!(w.scope_observation(&wrong).is_err());
            assert!(w.cancel_scope(&wrong).is_err());
            assert!(w.release_scope(&wrong).is_err());
            assert!(
                w.create_scope(&w.entity_lifetime(ACTOR).unwrap(), Some(&wrong))
                    .is_err()
            );
            Ok(())
        })
        .unwrap();
    assert_eq!(before, e.checkpoint().unwrap());
    e = e
        .edited_candidate(|w| {
            w.cancel_scope(&scope)?;
            Ok(())
        })
        .unwrap();
    let closed = e.checkpoint().unwrap();
    e = e
        .edited_candidate(|w| {
            assert!(
                w.create_scope(&w.entity_lifetime(ACTOR).unwrap(), Some(&scope))
                    .is_err()
            );
            Ok(())
        })
        .unwrap();
    assert_eq!(closed, e.checkpoint().unwrap());
}
