use engine_core::{
    Engine, EngineBuilder, EntityBatch, InputState, SystemDescriptor, Transform,
    deferred_commands::{
        DEFERRED_COMMANDS, DeferredCancellation, DeferredCommandId, DeferredCommandsPlugin,
        DeferredOutcome, MAX_DEFERRED_COMMANDS,
    },
};
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
const OWNER: &str = "df000000-0000-4000-8000-000000000001";
const TARGET: &str = "df000000-0000-4000-8000-000000000002";
const CHILD: &str = "df000000-0000-4000-8000-000000000003";
fn entity(parent: Option<&str>) -> EntityDef {
    EntityDef {
        label: "Deferred probe".into(),
        parent: parent.map(str::to_owned),
        components: BTreeMap::from([("engine.transform3d@1".into(), json!(Transform::default()))]),
    }
}
fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "df000000-0000-4000-8000-000000000000".into(),
        label: "Deferred fixture".into(),
        entities: BTreeMap::from([(OWNER.into(), entity(None)), (TARGET.into(), entity(None))]),
    }
}
fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.add_plugin(DeferredCommandsPlugin).unwrap();
    b.enable_player_controls("pause").unwrap();
    b
}
fn engine() -> Engine {
    builder().build(scene(), 7).unwrap()
}
fn spawn() -> EntityBatch {
    EntityBatch {
        spawn: BTreeMap::from([(CHILD.into(), entity(None))]),
        ..Default::default()
    }
}
fn destroy(id: &str) -> EntityBatch {
    EntityBatch {
        despawn: BTreeSet::from([id.into()]),
        ..Default::default()
    }
}
fn enqueue(e: &mut Engine, batch: EntityBatch) -> DeferredCommandId {
    let mut id = None;
    *e = e
        .edited_candidate(|w| {
            id = Some(w.defer_entity_batch(&w.entity_lifetime(OWNER).unwrap(), batch)?);
            Ok(())
        })
        .unwrap();
    id.unwrap()
}
fn step(e: &mut Engine) {
    e.step(InputState::default()).unwrap();
}
fn cancelled(e: &Engine, id: DeferredCommandId, reason: DeferredCancellation) {
    assert_eq!(
        e.world().deferred_receipt(id).unwrap().outcome,
        DeferredOutcome::Cancelled { reason }
    );
}
#[test]
fn enqueue_does_not_publish_and_restore_continues_exactly_once() {
    let mut e = engine();
    let id = enqueue(&mut e, spawn());
    assert!(!e.world().contains(CHILD));
    let cp = e.checkpoint().unwrap();
    let mut restored = builder()
        .restore_checkpoint(scene(), serde_json::from_value(json!(cp)).unwrap())
        .unwrap();
    assert_eq!(restored.checkpoint().unwrap(), cp);
    for _ in 0..3 {
        step(&mut e);
        step(&mut restored);
        assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
    assert_eq!(e.world().entity_generation(CHILD), Some(1));
    assert_eq!(
        e.world().deferred_receipt(id).unwrap().outcome,
        DeferredOutcome::Applied
    );
}
#[test]
fn system_submission_waits_until_next_tick_and_precedes_all_systems() {
    let mut b = builder();
    b.add_system(SystemDescriptor::new("aaa.probe"), |w, c| {
        if c.tick == 0 {
            w.defer_entity_batch(&w.entity_lifetime(OWNER).unwrap(), spawn())?;
            assert!(!w.contains(CHILD));
        } else {
            assert!(w.contains(CHILD));
        }
        Ok(())
    })
    .unwrap();
    let mut e = b.build(scene(), 7).unwrap();
    step(&mut e);
    assert!(!e.world().contains(CHILD));
    step(&mut e);
    assert!(e.world().contains(CHILD));
}
#[test]
fn paused_ticks_and_zero_time_edits_do_not_flush() {
    let mut e = engine();
    let id = enqueue(&mut e, spawn());
    e.set_player_paused(true).unwrap();
    let cp = e.checkpoint().unwrap();
    step(&mut e);
    assert_eq!(e.checkpoint().unwrap(), cp);
    e = e.edited_candidate(|_| Ok(())).unwrap();
    assert!(!e.world().contains(CHILD));
    e.set_player_paused(false).unwrap();
    step(&mut e);
    assert_eq!(
        e.world().deferred_receipt(id).unwrap().outcome,
        DeferredOutcome::Applied
    );
}
#[test]
fn explicit_cancel_is_idempotent_and_receipt_acknowledgement_releases_capacity() {
    let mut e = engine();
    let id = enqueue(&mut e, spawn());
    e = e
        .edited_candidate(|w| {
            assert!(w.cancel_deferred_command(id));
            assert!(!w.cancel_deferred_command(id));
            Ok(())
        })
        .unwrap();
    let mut restored = e.restored_candidate(e.checkpoint().unwrap()).unwrap();
    step(&mut restored);
    assert!(!restored.world().contains(CHILD));
    cancelled(&restored, id, DeferredCancellation::Explicit);
    restored = restored
        .edited_candidate(|w| {
            assert!(w.take_deferred_receipt(id).is_some());
            assert!(w.take_deferred_receipt(id).is_none());
            Ok(())
        })
        .unwrap();
    assert!(restored.world().deferred_receipt(id).is_none());
    let next = enqueue(&mut restored, spawn());
    assert!(next > id);
}
#[test]
fn owner_recycle_cancels_old_work_and_rejects_stale_submission() {
    let mut e = engine();
    let old = e.world().entity_lifetime(OWNER).unwrap();
    let id = enqueue(&mut e, spawn());
    e = e
        .edited_candidate(|w| {
            w.despawn(OWNER)?;
            w.spawn(OWNER, entity(None))?;
            assert!(w.defer_entity_batch(&old, spawn()).is_err());
            assert_eq!(
                w.cancel_deferred_owned(&w.entity_lifetime(OWNER).unwrap()),
                0
            );
            Ok(())
        })
        .unwrap();
    let mut restored = e.restored_candidate(e.checkpoint().unwrap()).unwrap();
    step(&mut e);
    step(&mut restored);
    assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
    assert!(!e.world().contains(CHILD));
    cancelled(&e, id, DeferredCancellation::OwnerExpired);
}
#[test]
fn ordered_destruction_cancels_later_owner_work() {
    let mut e = engine();
    let first = enqueue(&mut e, destroy(OWNER));
    let second = enqueue(&mut e, spawn());
    step(&mut e);
    assert!(!e.world().contains(OWNER));
    assert!(!e.world().contains(CHILD));
    assert_eq!(
        e.world().deferred_receipt(first).unwrap().outcome,
        DeferredOutcome::Applied
    );
    cancelled(&e, second, DeferredCancellation::OwnerExpired);
}
#[test]
fn target_recycle_cannot_destroy_a_new_incarnation() {
    let mut e = engine();
    let id = enqueue(&mut e, destroy(TARGET));
    e = e
        .edited_candidate(|w| {
            w.despawn(TARGET)?;
            w.spawn(TARGET, entity(None))
        })
        .unwrap();
    step(&mut e);
    assert!(e.world().contains(TARGET));
    cancelled(&e, id, DeferredCancellation::TargetExpired);
}
#[test]
fn external_parent_is_pinned_and_new_children_are_not_swept_into_removal() {
    let mut e = engine();
    let id = enqueue(
        &mut e,
        EntityBatch {
            spawn: BTreeMap::from([(CHILD.into(), entity(Some(TARGET)))]),
            ..Default::default()
        },
    );
    e = e
        .edited_candidate(|w| {
            w.despawn(TARGET)?;
            w.spawn(TARGET, entity(None))
        })
        .unwrap();
    step(&mut e);
    cancelled(&e, id, DeferredCancellation::TargetExpired);
    let id = enqueue(&mut e, destroy(TARGET));
    e = e
        .edited_candidate(|w| w.spawn(CHILD, entity(Some(TARGET))))
        .unwrap();
    step(&mut e);
    assert!(e.world().contains(TARGET));
    assert!(e.world().contains(CHILD));
    assert!(
        matches!(&e.world().deferred_receipt(id).unwrap().outcome,DeferredOutcome::Rejected{error} if error.contains("subtree changed"))
    );
}
#[test]
fn conflicting_batches_reject_atomically_without_faulting_or_blocking_later_work() {
    let mut e = engine();
    let first = enqueue(&mut e, spawn());
    let second = enqueue(&mut e, spawn());
    let last = enqueue(&mut e, destroy(TARGET));
    step(&mut e);
    assert!(e.world().contains(CHILD));
    assert!(!e.world().contains(TARGET));
    assert_eq!(e.world().entity_generation(CHILD), Some(1));
    assert_eq!(
        e.world().deferred_receipt(first).unwrap().outcome,
        DeferredOutcome::Applied
    );
    assert!(matches!(
        e.world().deferred_receipt(second).unwrap().outcome,
        DeferredOutcome::Rejected { .. }
    ));
    assert_eq!(
        e.world().deferred_receipt(last).unwrap().outcome,
        DeferredOutcome::Applied
    );
    e.checkpoint().unwrap();
}
#[test]
fn invalid_enqueue_and_full_capacity_leave_serial_and_state_unchanged() {
    let mut e = engine();
    e = e
        .edited_candidate(|w| {
            let before = w.resource_json(DEFERRED_COMMANDS)?;
            assert!(
                w.defer_entity_batch(&w.entity_lifetime(OWNER).unwrap(), destroy("missing"))
                    .is_err()
            );
            assert_eq!(w.resource_json(DEFERRED_COMMANDS)?, before);
            for _ in 0..MAX_DEFERRED_COMMANDS {
                w.defer_entity_batch(&w.entity_lifetime(OWNER).unwrap(), EntityBatch::default())?;
            }
            let before = w.resource_json(DEFERRED_COMMANDS)?;
            assert!(
                w.defer_entity_batch(&w.entity_lifetime(OWNER).unwrap(), spawn())
                    .is_err()
            );
            assert_eq!(w.resource_json(DEFERRED_COMMANDS)?, before);
            assert_eq!(
                w.cancel_deferred_owned(&w.entity_lifetime(OWNER).unwrap()),
                MAX_DEFERRED_COMMANDS
            );
            assert!(
                w.defer_entity_batch(&w.entity_lifetime(OWNER).unwrap(), spawn())
                    .is_err()
            );
            Ok(())
        })
        .unwrap();
    e.checkpoint().unwrap();
}
#[test]
fn malformed_saved_queue_is_rejected_without_changing_live_runtime() {
    let mut e = engine();
    enqueue(&mut e, destroy(TARGET));
    let cp = e.checkpoint().unwrap();
    for path in ["serial", "guard", "owner", "component", "duplicate"] {
        let mut value = cp.resources[DEFERRED_COMMANDS].clone();
        match path {
            "serial" => value["serial"] = json!(0),
            "guard" => value["pending"]["1"]["guards"] = json!({}),
            "owner" => value["pending"]["1"]["owner"]["generation"] = json!(99),
            "component" => {
                value["pending"]["1"]["batch"]["spawn"][CHILD] =
                    json!({"label":"Bad", "parent":null,"components":{"unknown.component@1":{}}});
            }
            _ => {
                value["receipts"]["1"] = json!({"id":1,"owner":{"entity_id":OWNER,"generation":0},"outcome":{"status":"applied"}})
            }
        }
        assert!(
            e.replace_resources(BTreeMap::from([(DEFERRED_COMMANDS.into(), value)]))
                .is_err(),
            "{path}"
        );
        assert_eq!(e.checkpoint().unwrap(), cp);
    }
}

#[test]
fn declared_reference_endpoints_are_pinned_and_late_references_reject_removal() {
    #[derive(engine_core::Component, Clone, serde::Serialize, serde::Deserialize)]
    struct Link {
        target: Option<String>,
    }
    let mut b = builder();
    b.register_component::<Link>(
        "test.link@1",
        json!({"entity_references":["/target"]}),
        |_| Ok(()),
    )
    .unwrap();
    let mut e = b.build(scene(), 7).unwrap();
    let mut child = entity(None);
    child
        .components
        .insert("test.link@1".into(), json!({"target":TARGET}));
    let id = enqueue(
        &mut e,
        EntityBatch {
            spawn: BTreeMap::from([(CHILD.into(), child)]),
            ..Default::default()
        },
    );
    e = e
        .edited_candidate(|w| {
            w.despawn(TARGET)?;
            w.spawn(TARGET, entity(None))
        })
        .unwrap();
    step(&mut e);
    cancelled(&e, id, DeferredCancellation::TargetExpired);
    assert!(!e.world().contains(CHILD));
    let remove = enqueue(&mut e, destroy(TARGET));
    e = e
        .edited_candidate(|w| {
            w.insert(
                OWNER,
                Link {
                    target: Some(TARGET.into()),
                },
            )
        })
        .unwrap();
    step(&mut e);
    assert!(e.world().contains(TARGET));
    assert!(
        matches!(&e.world().deferred_receipt(remove).unwrap().outcome,DeferredOutcome::Rejected{error} if error.contains("Surviving reference"))
    );
}

#[test]
fn oversized_queue_payload_rejects_without_consuming_ticket() {
    #[derive(engine_core::Component, Clone, serde::Serialize, serde::Deserialize)]
    struct Payload(String);
    let mut b = builder();
    b.register_component::<Payload>("test.payload@1", json!({}), |_| Ok(()))
        .unwrap();
    let e = b.build(scene(), 7).unwrap();
    let before = e.checkpoint().unwrap();
    let after = e
        .edited_candidate(|w| {
            let mut child = entity(None);
            child.components.insert(
                "test.payload@1".into(),
                json!("x".repeat(engine_core::deferred_commands::MAX_DEFERRED_BYTES)),
            );
            let error = w
                .defer_entity_batch(
                    &w.entity_lifetime(OWNER).unwrap(),
                    EntityBatch {
                        spawn: BTreeMap::from([(CHILD.into(), child)]),
                        ..Default::default()
                    },
                )
                .unwrap_err();
            assert!(error.contains("capacity"), "{error}");
            Ok(())
        })
        .unwrap();
    assert_eq!(before, after.checkpoint().unwrap());
}
