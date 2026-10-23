use engine_core::{
    EngineBuilder, EntityBatch, InputState, SystemDescriptor, Transform,
    change_tracking::{CHANGE_TRACKING, ChangeTrackingPlugin},
    deferred_commands::{
        DeferredCancellation, DeferredCommandId, DeferredCommandsPlugin, DeferredOutcome,
        EntityLifetime, MAX_DEFERRED_COMMANDS,
    },
    system_access::{COMMANDS, ENTITIES},
};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

const OWNER: &str = "cc000000-0000-4000-8000-000000000001";
const TARGET: &str = "cc000000-0000-4000-8000-000000000002";
const CHILD: &str = "cc000000-0000-4000-8000-000000000003";
const NEW: &str = "cc000000-0000-4000-8000-000000000004";
const STATE: &str = "test.checked_commands@1";

#[derive(Clone, Default, Serialize, Deserialize)]
struct State {
    phase: u32,
    tickets: Vec<DeferredCommandId>,
    owner: Option<EntityLifetime>,
}

fn entity(parent: Option<&str>) -> EntityDef {
    EntityDef {
        label: "Checked command fixture".into(),
        parent: parent.map(str::to_owned),
        components: BTreeMap::from([("engine.transform3d@1".into(), json!(Transform::default()))]),
    }
}

fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "cc000000-0000-4000-8000-000000000000".into(),
        label: "Checked commands".into(),
        entities: BTreeMap::from([
            (OWNER.into(), entity(None)),
            (TARGET.into(), entity(None)),
            (CHILD.into(), entity(Some(TARGET))),
        ]),
    }
}

fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.add_plugin(DeferredCommandsPlugin).unwrap();
    b.register_resource(STATE, State::default(), |_| Ok(()))
        .unwrap();
    b
}

fn spawn() -> EntityBatch {
    EntityBatch {
        spawn: BTreeMap::from([(NEW.into(), entity(Some(OWNER)))]),
        ..Default::default()
    }
}

fn descriptor(name: &str) -> SystemDescriptor {
    SystemDescriptor::new(name)
        .reads(ENTITIES)
        .writes(COMMANDS)
        .writes(STATE)
}

#[test]
fn queue_capability_requires_plugin_and_is_catalog_visible_with_serial_conflicts() {
    let mut absent = EngineBuilder::new();
    absent
        .add_checked_system(SystemDescriptor::new("queue").writes(COMMANDS), |_, _| {
            Ok(())
        })
        .unwrap();
    assert!(
        absent
            .system_access_plan()
            .unwrap_err()
            .contains("DeferredCommandsPlugin")
    );
    assert!(absent.build(scene(), 1).is_err());

    let mut b = builder();
    b.add_checked_system(SystemDescriptor::new("inspect").reads(COMMANDS), |_, _| {
        Ok(())
    })
    .unwrap();
    b.add_checked_system(SystemDescriptor::new("queue").writes(COMMANDS), |_, _| {
        Ok(())
    })
    .unwrap();
    let plan = b.system_access_plan().unwrap();
    assert_eq!(plan["execution"], "serial");
    assert_eq!(
        plan["tick"]["declared_conflicts"][0]["targets"],
        json!([COMMANDS])
    );
    let e = b.build(scene(), 1).unwrap();
    assert!(e.catalog().to_string().contains(COMMANDS));
}

#[test]
fn undeclared_queue_methods_latch_errors_without_exposing_results_or_mutating_work() {
    let mut b = builder();
    b.add_checked_system(
        SystemDescriptor::new("denied").reads(ENTITIES).reads(STATE),
        |w, _| {
            let ticket = w.resource::<State>()?.unwrap().tickets[0];
            let owner = w.entity_lifetime(OWNER)?.unwrap();
            assert!(w.pending_deferred_commands().is_err());
            assert!(w.deferred_receipts().is_err());
            assert!(w.deferred_receipt(ticket).is_err());
            assert!(w.take_deferred_receipt(ticket).is_err());
            assert!(w.cancel_deferred_command(ticket).is_err());
            assert!(w.cancel_deferred_owned(&owner).is_err());
            assert!(w.defer_entity_batch(&owner, spawn()).is_err());
            Ok(())
        },
    )
    .unwrap();
    let mut e = b.build(scene(), 1).unwrap();
    e = e
        .edited_candidate(|w| {
            let ticket = w.defer_entity_batch(&w.entity_lifetime(OWNER).unwrap(), spawn())?;
            w.resource_mut::<State>().unwrap().tickets.push(ticket);
            Ok(())
        })
        .unwrap();
    assert!(
        e.step(InputState::default())
            .unwrap_err()
            .contains("undeclared read of $commands")
    );
    let ticket = e.world().resource::<State>().unwrap().tickets[0];
    assert_eq!(
        e.world().deferred_receipt(ticket).unwrap().outcome,
        DeferredOutcome::Applied
    );
    assert!(e.world().pending_deferred_commands().is_empty());
}

#[test]
fn read_only_queue_and_component_writes_do_not_authorize_enqueue() {
    let mut b = builder();
    b.add_checked_system(
        SystemDescriptor::new("read_only")
            .reads(COMMANDS)
            .reads(ENTITIES)
            .writes("engine.transform3d@1"),
        |w, _| {
            assert!(w.pending_deferred_commands()?.is_empty());
            let owner = w.entity_lifetime(OWNER)?.unwrap();
            let _ = w.defer_entity_batch(&owner, spawn());
            Ok(())
        },
    )
    .unwrap();
    let mut e = b.build(scene(), 1).unwrap();
    assert!(
        e.step(InputState::default())
            .unwrap_err()
            .contains("undeclared write of $commands")
    );
    assert!(!e.world().contains(NEW));
    assert!(e.world().pending_deferred_commands().is_empty());
}

#[test]
fn enqueue_and_owner_inspection_require_entity_access_even_with_captured_owner() {
    let mut b = builder();
    b.add_checked_system(
        SystemDescriptor::new("no_entities")
            .writes(COMMANDS)
            .reads(STATE),
        |w, _| {
            let owner = w.resource::<State>()?.unwrap().owner.clone().unwrap();
            assert!(w.entity_lifetime(OWNER).is_err());
            assert!(w.defer_entity_batch(&owner, spawn()).is_err());
            Ok(())
        },
    )
    .unwrap();
    let mut e = b.build(scene(), 1).unwrap();
    e = e
        .edited_candidate(|w| {
            w.resource_mut::<State>().unwrap().owner = w.entity_lifetime(OWNER);
            Ok(())
        })
        .unwrap();
    assert!(
        e.step(InputState::default())
            .unwrap_err()
            .contains("undeclared read of $entities")
    );
    assert!(e.world().pending_deferred_commands().is_empty());
}

#[test]
fn checked_batch_spawns_destroys_and_reparents_at_next_boundary_with_exact_restore() {
    let mut b = builder();
    b.add_checked_system(descriptor("queue"), |w, _| {
        if w.resource::<State>()?.unwrap().phase == 0 {
            let owner = w.entity_lifetime(OWNER)?.unwrap();
            let ticket = w.defer_entity_batch(
                &owner,
                EntityBatch {
                    spawn: spawn().spawn,
                    replace: BTreeMap::from([(TARGET.into(), entity(Some(OWNER)))]),
                    despawn: BTreeSet::from([CHILD.into()]),
                },
            )?;
            assert_eq!(w.entity_lifetime(NEW)?, None);
            assert!(w.entity_lifetime(CHILD)?.is_some());
            assert_eq!(w.parent(TARGET)?, None);
            assert_eq!(w.pending_deferred_commands()?, vec![ticket]);
            assert!(w.deferred_receipt(ticket)?.is_none());
            let state = w.resource_mut::<State>()?.unwrap();
            state.phase = 1;
            state.tickets.push(ticket);
        }
        Ok(())
    })
    .unwrap();
    let mut e = b.build(scene(), 1).unwrap();
    e.step(InputState::default()).unwrap();
    assert!(!e.world().contains(NEW));
    let cp = serde_json::from_value(json!(e.checkpoint().unwrap())).unwrap();
    let mut restored = e.restored_candidate(cp).unwrap();
    for _ in 0..3 {
        e.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
    assert!(e.world().contains(NEW));
    assert!(!e.world().contains(CHILD));
    assert_eq!(e.world().parent(TARGET), Some(OWNER));
    let ticket = e.world().resource::<State>().unwrap().tickets[0];
    assert_eq!(
        e.world().deferred_receipt(ticket).unwrap().outcome,
        DeferredOutcome::Applied
    );
}

#[test]
fn checked_cancellation_and_acknowledgement_release_capacity_without_publication() {
    let mut b = builder();
    b.add_checked_system(descriptor("cancel"), |w, _| {
        let owner = w.entity_lifetime(OWNER)?.unwrap();
        let first = w.defer_entity_batch(&owner, spawn())?;
        let second = w.defer_entity_batch(&owner, spawn())?;
        assert!(w.cancel_deferred_command(first)?);
        assert!(!w.cancel_deferred_command(first)?);
        assert_eq!(w.cancel_deferred_owned(&owner)?, 1);
        assert!(w.pending_deferred_commands()?.is_empty());
        assert_eq!(w.deferred_receipts()?.count(), 2);
        for ticket in [first, second] {
            assert_eq!(
                w.deferred_receipt(ticket)?.unwrap().outcome,
                DeferredOutcome::Cancelled {
                    reason: DeferredCancellation::Explicit,
                }
            );
            assert!(w.take_deferred_receipt(ticket)?.is_some());
            assert!(w.take_deferred_receipt(ticket)?.is_none());
        }
        assert_eq!(w.deferred_receipts()?.count(), 0);
        Ok(())
    })
    .unwrap();
    let mut e = b.build(scene(), 1).unwrap();
    e.advance(2, InputState::default()).unwrap();
    assert!(!e.world().contains(NEW));
}

#[test]
fn owner_expiry_cancels_checked_work_including_after_json_restore() {
    let mut b = builder();
    b.add_checked_system(descriptor("queue"), |w, _| {
        if w.resource::<State>()?.unwrap().phase == 0 {
            let owner = w.entity_lifetime(OWNER)?.unwrap();
            let ticket = w.defer_entity_batch(&owner, spawn())?;
            let state = w.resource_mut::<State>()?.unwrap();
            state.phase = 1;
            state.tickets.push(ticket);
        }
        Ok(())
    })
    .unwrap();
    let mut e = b.build(scene(), 1).unwrap();
    e.step(InputState::default()).unwrap();
    e = e
        .edited_candidate(|w| w.despawn(OWNER).map(|_| ()))
        .unwrap();
    let mut restored = e
        .restored_candidate(serde_json::from_value(json!(e.checkpoint().unwrap())).unwrap())
        .unwrap();
    e.step(InputState::default()).unwrap();
    restored.step(InputState::default()).unwrap();
    assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
    let ticket = e.world().resource::<State>().unwrap().tickets[0];
    assert_eq!(
        e.world().deferred_receipt(ticket).unwrap().outcome,
        DeferredOutcome::Cancelled {
            reason: DeferredCancellation::OwnerExpired,
        }
    );
    assert!(!e.world().contains(NEW));
}

#[test]
fn full_queue_and_invalid_batch_leave_pending_work_and_ticket_serial_unchanged() {
    let mut b = builder();
    b.add_checked_system(descriptor("fill"), |w, _| {
        let owner = w.entity_lifetime(OWNER)?.unwrap();
        let invalid = EntityBatch {
            despawn: BTreeSet::from([NEW.into()]),
            ..Default::default()
        };
        assert!(w.defer_entity_batch(&owner, invalid).is_err());
        let first = w.defer_entity_batch(&owner, spawn())?;
        assert_eq!(json!(first), json!(1));
        for _ in 1..MAX_DEFERRED_COMMANDS {
            w.defer_entity_batch(&owner, spawn())?;
        }
        let before = w.pending_deferred_commands()?;
        assert!(
            w.defer_entity_batch(&owner, spawn())
                .unwrap_err()
                .contains("capacity")
        );
        assert_eq!(w.pending_deferred_commands()?, before);
        assert_eq!(w.cancel_deferred_owned(&owner)?, MAX_DEFERRED_COMMANDS);
        assert!(w.defer_entity_batch(&owner, spawn()).is_err());
        w.take_deferred_receipt(first)?;
        let next = w.defer_entity_batch(&owner, spawn())?;
        assert_eq!(json!(next), json!(MAX_DEFERRED_COMMANDS + 1));
        Ok(())
    })
    .unwrap();
    let mut e = b.build(scene(), 1).unwrap();
    e.step(InputState::default()).unwrap();
    assert!(!e.world().contains(NEW));
    assert_eq!(e.world().pending_deferred_commands().len(), 1);
}

#[test]
fn checked_named_journal_cursors_require_declared_writes_and_save_acknowledgements() {
    let mut b = builder();
    b.add_plugin(ChangeTrackingPlugin::default()).unwrap();
    b.add_checked_startup_system(
        SystemDescriptor::new("subscribe").writes(CHANGE_TRACKING),
        |w, _| {
            w.subscribe_changes("checked")?;
            Ok(())
        },
    )
    .unwrap();
    b.add_checked_system(
        SystemDescriptor::new("consume").writes(CHANGE_TRACKING),
        |w, _| {
            let changes = w.read_change_cursor("checked")?;
            w.acknowledge_changes("checked", changes.through_revision)?;
            w.subscribe_changes("temporary")?;
            w.resync_change_cursor("temporary")?;
            assert!(w.unsubscribe_changes("temporary")?);
            Ok(())
        },
    )
    .unwrap();
    let mut e = b.build(scene(), 1).unwrap();
    e = e
        .edited_candidate(|w| {
            w.get_mut::<Transform>(TARGET).unwrap().translation[0] = 2.;
            Ok(())
        })
        .unwrap();
    e.step(InputState::default()).unwrap();
    assert!(
        e.world()
            .read_change_cursor("checked")
            .unwrap()
            .records
            .is_empty()
    );
    let restored = e
        .restored_candidate(serde_json::from_value(json!(e.checkpoint().unwrap())).unwrap())
        .unwrap();
    assert!(
        restored
            .world()
            .read_change_cursor("checked")
            .unwrap()
            .records
            .is_empty()
    );

    let mut b = builder();
    b.add_plugin(ChangeTrackingPlugin::default()).unwrap();
    b.add_checked_system(
        SystemDescriptor::new("denied").reads(CHANGE_TRACKING),
        |w, _| {
            let _ = w.subscribe_changes("forbidden");
            let _ = w.acknowledge_changes("missing", 0);
            let _ = w.resync_change_cursor("missing");
            let _ = w.unsubscribe_changes("missing");
            Ok(())
        },
    )
    .unwrap();
    let mut e = b.build(scene(), 1).unwrap();
    assert!(
        e.step(InputState::default())
            .unwrap_err()
            .contains("undeclared write")
    );
    assert!(e.world().read_change_cursor("forbidden").is_err());
}
