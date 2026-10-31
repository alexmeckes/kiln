#[path = "../examples/support/reservations.rs"]
mod fixture;
#[test]
fn complete_reservation_contention_and_saved_continuation() {
    let report = fixture::run().unwrap();
    assert_eq!(report["trials"].as_array().unwrap().len(), 8);
    for trial in report["trials"].as_array().unwrap() {
        assert_eq!(trial["samples"].as_array().unwrap().len(), 8);
    }
}

use engine_core::system_access::SystemWorld;
use engine_core::{
    Engine, EngineBuilder, InputState, SystemDescriptor, TickContext, reservations::*,
    scopes::OwnershipScopesPlugin,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[test]
fn admission_failures_preserve_serials_and_complete_state() {
    let (mut e, h) = fixture::setup("fifo_release").unwrap();
    let before = e.checkpoint().unwrap();
    fixture::edit(&mut e, |w| {
        let owner = w.entity_lifetime(fixture::TARGET).unwrap();
        for capacity in [0, MAX_POOL_CAPACITY + 1] {
            assert!(w.create_reservation_pool(&owner, capacity).is_err());
        }
        for units in [0, 3, MAX_POOL_CAPACITY + 1] {
            assert!(w.request_reservation(&h.pool, &h.scopes[0], units).is_err());
        }
        let mut foreign = json!(h.pool);
        foreign["scene_id"] = json!("8e5e0000-0000-4000-8000-000000000099");
        let foreign: ReservationPoolId = serde_json::from_value(foreign).unwrap();
        assert!(w.reservation_pool(&foreign).is_err());
        assert!(w.remove_reservation_pool(&foreign).is_err());
        assert!(w.request_reservation(&foreign, &h.scopes[0], 1).is_err());
        assert!(w.take_reservation_receipt(&h.claims[0]).is_err());
        Ok(())
    })
    .unwrap();
    assert_eq!(before, e.checkpoint().unwrap());
    fixture::edit(&mut e, |w| {
        w.cancel_scope(&h.scopes[0])?;
        let before = w.resource_json(RESERVATIONS).unwrap();
        assert!(w.request_reservation(&h.pool, &h.scopes[0], 1).is_err());
        assert_eq!(before, w.resource_json(RESERVATIONS).unwrap());
        Ok(())
    })
    .unwrap();
}

#[test]
fn bounded_ledgers_and_terminal_acknowledgement_do_not_recycle_handles() {
    let (mut e, h) = fixture::setup("fifo_release").unwrap();
    fixture::edit(&mut e, |w| {
        let owner = w.entity_lifetime(fixture::TARGET).unwrap();
        let mut pools = vec![h.pool.clone()];
        for _ in 1..MAX_RESERVATION_POOLS {
            pools.push(w.create_reservation_pool(&owner, 1)?);
        }
        let before = w.resource_json(RESERVATIONS).unwrap();
        assert!(w.create_reservation_pool(&owner, 1).is_err());
        assert_eq!(before, w.resource_json(RESERVATIONS).unwrap());
        w.remove_reservation_pool(pools.last().unwrap())?;
        let fresh = w.create_reservation_pool(&owner, 1)?;
        assert_ne!(&fresh, pools.last().unwrap());
        let mut requests = h.claims.clone();
        for _ in requests.len()..MAX_RESERVATIONS {
            requests.push(w.request_reservation(&h.pool, &h.scopes[0], 1)?);
        }
        let before = w.resource_json(RESERVATIONS).unwrap();
        assert!(w.request_reservation(&h.pool, &h.scopes[0], 1).is_err());
        assert_eq!(before, w.resource_json(RESERVATIONS).unwrap());
        assert!(w.release_reservation(&requests[0])?);
        assert!(!w.release_reservation(&requests[0])?);
        // Releasing capacity does not silently erase a terminal outcome.
        assert!(w.request_reservation(&h.pool, &h.scopes[0], 1).is_err());
        assert_eq!(
            w.take_reservation_receipt(&requests[0])?.unwrap().status,
            ReservationStatus::Released
        );
        assert!(w.take_reservation_receipt(&requests[0])?.is_none());
        assert_ne!(
            w.request_reservation(&h.pool, &h.scopes[0], 1)?,
            requests[0]
        );
        assert!(w.reservation_observation(&requests[0])?.is_none());
        Ok(())
    })
    .unwrap();
}

#[test]
fn pool_removal_cancels_waiters_and_grants_without_pinning_scopes() {
    let (mut e, h) = fixture::setup("fifo_release").unwrap();
    e.step(InputState::default()).unwrap();
    fixture::edit(&mut e, |w| {
        assert!(w.remove_reservation_pool(&h.pool)?);
        assert!(!w.remove_reservation_pool(&h.pool)?);
        for (id, scope) in h.claims.iter().zip(&h.scopes) {
            let r = w.reservation_observation(id)?.unwrap();
            assert_eq!(
                r.status,
                ReservationStatus::Cancelled {
                    reason: ReservationCancellation::PoolRemoved
                }
            );
            assert!(r.scope.is_none());
            assert!(!w.reservation_is_held(id)?);
            w.cancel_scope(scope)?;
            assert!(w.release_scope(scope)?);
        }
        Ok(())
    })
    .unwrap();
    let cp = e.checkpoint().unwrap();
    assert_eq!(
        cp,
        e.restored_candidate(cp.clone())
            .unwrap()
            .checkpoint()
            .unwrap()
    );
}

#[test]
fn repeated_request_retirement_stays_bounded() {
    let (mut e, h) = fixture::setup("fifo_release").unwrap();
    fixture::edit(&mut e, |w| {
        for id in &h.claims {
            w.release_reservation(id)?;
            w.take_reservation_receipt(id)?;
        }
        let mut last = None;
        for _ in 0..MAX_RESERVATIONS + 8 {
            let id = w.request_reservation(&h.pool, &h.scopes[0], 1)?;
            assert_ne!(Some(&id), last.as_ref());
            w.release_reservation(&id)?;
            w.take_reservation_receipt(&id)?;
            last = Some(id);
        }
        let ledger = w.resource_json(RESERVATIONS).unwrap();
        assert!(ledger["requests"].as_object().unwrap().is_empty());
        Ok(())
    })
    .unwrap();
}
fn rehash(cp: &mut engine_core::Checkpoint) {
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
fn rehashed_corrupt_capacity_queue_binding_and_history_are_rejected() {
    let (mut e, _) = fixture::setup("fifo_release").unwrap();
    e.step(InputState::default()).unwrap();
    let original = e.checkpoint().unwrap();
    let mutations: Vec<fn(&mut Value)> = vec![
        |v| v["pools"]["1"]["capacity"] = json!(0),
        |v| v["requests"]["3"]["status"] = json!({"status":"granted"}),
        |v| {
            v["requests"]["2"]["status"] = json!({"status":"waiting"});
            v["requests"]["3"]["status"] = json!({"status":"granted"});
        },
        |v| v["requests"]["1"]["scope"] = Value::Null,
        |v| v["requests"]["1"]["scope"]["serial"] = json!(100),
        |v| v["requests"]["1"]["scope"] = v["requests"]["2"]["scope"].clone(),
        |v| v["requests"]["1"]["pool"]["serial"] = json!(2),
        |v| v["requests"]["1"]["units"] = json!(0),
        |v| v["requests"]["1"]["owner"]["generation"] = json!(100),
        |v| v["pools"]["1"]["owner"]["generation"] = json!(100),
        |v| v["request_serial"] = json!(3),
        |v| v["requests"]["1"]["status"] = json!({"status":"released"}),
        |v| {
            v["pools"].as_object_mut().unwrap().clear();
        },
    ];
    for mutation in mutations {
        let mut cp = original.clone();
        mutation(cp.resources.get_mut(RESERVATIONS).unwrap());
        rehash(&mut cp);
        assert!(e.restored_candidate(cp).is_err());
        assert_eq!(original, e.checkpoint().unwrap());
    }
    let mut cp = original.clone();
    cp.resources
        .get_mut(engine_core::scopes::OWNERSHIP_SCOPES)
        .unwrap()["entries"]["1"]["status"] = json!({"status":"cancelled","reason":"explicit"});
    rehash(&mut cp);
    assert!(e.restored_candidate(cp).is_err());
}

const HANDLES: &str = "fixture.reservation_handles@1";
#[derive(Clone, Default, Serialize, Deserialize)]
struct CheckedHandles {
    pool: Option<ReservationPoolId>,
    scope: Option<engine_core::scopes::ScopeId>,
    claim: Option<ReservationId>,
}
fn checked_builder() -> EngineBuilder {
    let mut b = fixture::builder().unwrap();
    b.register_resource(HANDLES, CheckedHandles::default(), |_| Ok(()))
        .unwrap();
    b
}
fn checked_engine(b: EngineBuilder) -> Engine {
    let mut e = b.build(fixture::scene(), 17).unwrap();
    fixture::edit(&mut e, |w| {
        let owner = w.entity_lifetime(fixture::TARGET).unwrap();
        let pool = w.create_reservation_pool(&owner, 1)?;
        let scope = w.create_scope(&owner, None)?;
        *w.resource_mut::<CheckedHandles>().unwrap() = CheckedHandles {
            pool: Some(pool),
            scope: Some(scope),
            claim: None,
        };
        Ok(())
    })
    .unwrap();
    e
}
#[test]
fn checked_capabilities_admit_read_release_and_acknowledge() {
    use engine_core::system_access::{ENTITIES, RESERVATIONS as ACCESS, SCOPES};
    let mut b = checked_builder();
    b.add_checked_system(
        SystemDescriptor::new("reservation.checked")
            .writes(ACCESS)
            .reads(SCOPES)
            .reads(ENTITIES)
            .writes(HANDLES),
        |w, ctx| {
            let h = w.resource::<CheckedHandles>()?.unwrap().clone();
            match ctx.tick {
                0 => {
                    let id = w.request_reservation(
                        h.pool.as_ref().unwrap(),
                        h.scope.as_ref().unwrap(),
                        1,
                    )?;
                    w.resource_mut::<CheckedHandles>()?.unwrap().claim = Some(id);
                }
                1 => {
                    let id = h.claim.as_ref().unwrap();
                    assert!(w.reservation_is_held(id)?);
                    assert_eq!(
                        w.reservation_pool(h.pool.as_ref().unwrap())?
                            .unwrap()
                            .held_units,
                        1
                    );
                    w.release_reservation(id)?;
                }
                2 => {
                    let id = h.claim.as_ref().unwrap();
                    assert_eq!(
                        w.reservation_observation(id)?.unwrap().status,
                        ReservationStatus::Released
                    );
                    assert!(w.take_reservation_receipt(id)?.is_some());
                    w.remove_reservation_pool(h.pool.as_ref().unwrap())?;
                }
                _ => (),
            }
            Ok(())
        },
    )
    .unwrap();
    let mut e = checked_engine(b);
    for _ in 0..3 {
        e.step(Default::default()).unwrap();
    }
    let cp = e.checkpoint().unwrap();
    assert_eq!(
        cp,
        e.restored_candidate(cp.clone())
            .unwrap()
            .checkpoint()
            .unwrap()
    );
}
#[test]
fn denied_checked_access_latches_before_mutation() {
    use engine_core::system_access::{ENTITIES, RESERVATIONS as ACCESS, SCOPES};
    type Callback = fn(&mut SystemWorld<'_>, &TickContext) -> Result<(), String>;
    let request: Callback = |w, _| {
        let h = w.resource::<CheckedHandles>()?.unwrap().clone();
        let _ = w.request_reservation(h.pool.as_ref().unwrap(), h.scope.as_ref().unwrap(), 1);
        Ok(())
    };
    let mut cases: Vec<(SystemDescriptor, Callback, &str)> = vec![
        (
            SystemDescriptor::new("no.scope")
                .writes(ACCESS)
                .reads(ENTITIES)
                .reads(HANDLES),
            request,
            "undeclared read of $scopes",
        ),
        (
            SystemDescriptor::new("no.entities")
                .writes(ACCESS)
                .reads(SCOPES)
                .reads(HANDLES),
            request,
            "undeclared read of $entities",
        ),
        (
            SystemDescriptor::new("no.write")
                .reads(ACCESS)
                .reads(SCOPES)
                .reads(ENTITIES)
                .reads(HANDLES),
            request,
            "undeclared write of $reservations",
        ),
        (
            SystemDescriptor::new("raw.resource")
                .writes(RESERVATIONS)
                .reads(SCOPES)
                .reads(ENTITIES)
                .reads(HANDLES),
            request,
            "undeclared write of $reservations",
        ),
    ];
    cases.push((
        SystemDescriptor::new("no.read").reads(HANDLES),
        |w, _| {
            let h = w.resource::<CheckedHandles>()?.unwrap().clone();
            let _ = w.reservation_pool(h.pool.as_ref().unwrap());
            Ok(())
        },
        "undeclared read of $reservations",
    ));
    for (descriptor, callback, message) in cases {
        let mut b = checked_builder();
        b.add_checked_system(descriptor, callback).unwrap();
        let mut e = checked_engine(b);
        let before = e.world().resource_json(RESERVATIONS).unwrap();
        let error = e.step(Default::default()).unwrap_err();
        assert!(error.contains(message), "{error}");
        assert_eq!(before, e.world().resource_json(RESERVATIONS).unwrap());
        assert!(e.checkpoint().is_err());
    }
}
#[test]
fn checked_declarations_and_plugin_dependencies_are_explicit() {
    assert!(EngineBuilder::new().add_plugin(ReservationsPlugin).is_err());
    let mut b = EngineBuilder::new();
    b.add_plugin(OwnershipScopesPlugin).unwrap();
    b.add_checked_system(
        SystemDescriptor::new("missing.plugin").reads(engine_core::system_access::RESERVATIONS),
        |_, _| Ok(()),
    )
    .unwrap();
    assert!(
        b.build(fixture::scene(), 1)
            .err()
            .unwrap()
            .contains("ReservationsPlugin")
    );
    let b = fixture::builder().unwrap();
    assert_eq!(
        b.resource_scope(RESERVATIONS),
        Some(engine_core::ResourceScope::Scene)
    );
    assert_eq!(
        b.catalog()["resources"][RESERVATIONS]["reservation_contract"]["max_requests_including_receipts"],
        256
    );
    let e = b.build(fixture::scene(), 1).unwrap();
    assert_eq!(
        e.world().resource_json(RESERVATIONS).unwrap()["requests"],
        json!({})
    );
}

#[test]
fn invalid_input_does_not_expire_or_grant_and_paused_boundary_does() {
    let (mut e, _) = fixture::setup("fifo_release").unwrap();
    e.set_player_paused(true).unwrap();
    fixture::edit(&mut e, |w| {
        w.despawn(fixture::ACTORS[0])?;
        Ok(())
    })
    .unwrap();
    let ledger = e.world().resource_json(RESERVATIONS).unwrap();
    let input = InputState {
        actions: std::collections::BTreeMap::from([("pause".into(), f32::NAN)]),
        ..Default::default()
    };
    assert!(e.step(input).is_err());
    assert_eq!(ledger, e.world().resource_json(RESERVATIONS).unwrap());
    // Invalid input may quarantine the session; a saved pre-call state must
    // still restore its historical queue without an eager grant or expiry.
    let (mut clean, handles) = fixture::setup("fifo_release").unwrap();
    clean.set_player_paused(true).unwrap();
    fixture::edit(&mut clean, |w| {
        w.despawn(fixture::ACTORS[0])?;
        Ok(())
    })
    .unwrap();
    let cp = clean.checkpoint().unwrap();
    let mut restored = clean.restored_candidate(cp.clone()).unwrap();
    assert_eq!(cp, restored.checkpoint().unwrap());
    restored.step(Default::default()).unwrap();
    assert_eq!(restored.tick(), 0);
    assert_eq!(
        restored
            .world()
            .reservation_observation(&handles.claims[0])
            .unwrap()
            .unwrap()
            .status,
        ReservationStatus::Cancelled {
            reason: ReservationCancellation::OwnerExpired
        }
    );
    assert!(
        restored
            .world()
            .reservation_is_held(&handles.claims[1])
            .unwrap()
    );
}
#[test]
fn deferred_pool_destruction_precedes_grants() {
    let (mut e, h) = fixture::setup("fifo_release").unwrap();
    fixture::edit(&mut e, |w| {
        w.defer_entity_batch(
            &w.entity_lifetime(fixture::ACTORS[0]).unwrap(),
            engine_core::EntityBatch {
                despawn: std::collections::BTreeSet::from([fixture::TARGET.into()]),
                ..Default::default()
            },
        )?;
        Ok(())
    })
    .unwrap();
    e.step(Default::default()).unwrap();
    for id in &h.claims {
        assert_eq!(
            e.world()
                .reservation_observation(id)
                .unwrap()
                .unwrap()
                .status,
            ReservationStatus::Cancelled {
                reason: ReservationCancellation::PoolExpired
            }
        );
        assert!(!e.world().reservation_is_held(id).unwrap());
    }
}
#[test]
fn scope_write_cancels_without_individual_reservation_access() {
    let mut b = checked_builder();
    b.add_checked_system(
        SystemDescriptor::new("scope.cancel")
            .reads(HANDLES)
            .writes(engine_core::system_access::SCOPES),
        |w, _| {
            let h = w.resource::<CheckedHandles>()?.unwrap().clone();
            w.cancel_scope(h.scope.as_ref().unwrap())?;
            Ok(())
        },
    )
    .unwrap();
    let mut e = checked_engine(b);
    let mut claim = None;
    fixture::edit(&mut e, |w| {
        let h = w.resource::<CheckedHandles>().unwrap().clone();
        claim =
            Some(w.request_reservation(h.pool.as_ref().unwrap(), h.scope.as_ref().unwrap(), 1)?);
        Ok(())
    })
    .unwrap();
    e.step(Default::default()).unwrap();
    assert_eq!(
        e.world()
            .reservation_observation(claim.as_ref().unwrap())
            .unwrap()
            .unwrap()
            .status,
        ReservationStatus::Cancelled {
            reason: ReservationCancellation::ScopeCancelled
        }
    );
}

#[test]
fn independent_pools_and_sibling_actions_on_one_actor_do_not_block_or_cancel_each_other() {
    let (mut e, h) = fixture::setup("fifo_release").unwrap();
    let mut independent = None;
    fixture::edit(&mut e, |w| {
        let pool = w.create_reservation_pool(&w.entity_lifetime(fixture::TARGET).unwrap(), 1)?;
        let sibling = w.create_scope(&w.entity_lifetime(fixture::ACTORS[0]).unwrap(), None)?;
        independent = Some(w.request_reservation(&pool, &sibling, 1)?);
        Ok(())
    })
    .unwrap();
    let independent = independent.unwrap();
    e.step(Default::default()).unwrap();
    assert!(e.world().reservation_is_held(&independent).unwrap());
    assert!(!e.world().reservation_is_held(&h.claims[2]).unwrap());
    fixture::edit(&mut e, |w| {
        w.cancel_scope(&h.scopes[0])?;
        w.release_scope(&h.scopes[0])?;
        Ok(())
    })
    .unwrap();
    assert!(e.world().reservation_is_held(&independent).unwrap());
    assert!(!e.world().reservation_is_held(&h.claims[2]).unwrap());
    e.step(Default::default()).unwrap();
    assert!(e.world().reservation_is_held(&h.claims[2]).unwrap());
    assert!(e.world().reservation_is_held(&independent).unwrap());
}

#[test]
fn reservation_guard_admission_is_atomic_and_requires_a_live_grant() {
    use engine_core::atomic_commands::AtomicCommandBatch;
    use engine_core::deferred_commands::DEFERRED_COMMANDS;
    let (mut e, h) = fixture::atomic::setup().unwrap();
    let mut batch = AtomicCommandBatch::default();
    let empty = json!(batch);
    assert!(batch.guard_reservation(e.world(), &h.waiter).is_err());
    assert_eq!(json!(batch), empty);
    batch.guard_reservation(e.world(), &h.claim).unwrap();
    let captured = json!(batch);
    assert!(batch.guard_reservation(e.world(), &h.claim).is_err());
    assert_eq!(json!(batch), captured);
    fixture::edit(&mut e, |w| {
        w.release_reservation(&h.claim)?;
        let before = w.resource_json(DEFERRED_COMMANDS)?;
        let owner = w.entity_lifetime(fixture::ACTORS[2]).unwrap();
        assert!(w.defer_atomic_batch(&owner, batch.clone()).is_err());
        assert!(
            w.defer_scoped_atomic_batch(&h.scope, batch.clone())
                .is_err()
        );
        assert_eq!(w.resource_json(DEFERRED_COMMANDS)?, before);
        assert!(
            AtomicCommandBatch::default()
                .guard_reservation(w, &h.claim)
                .is_err()
        );
        Ok(())
    })
    .unwrap();
}

#[test]
fn reservation_guards_bound_distinct_requests_and_preserve_failed_capture() {
    use engine_core::atomic_commands::{AtomicCommandBatch, MAX_ATOMIC_RESERVATION_GUARDS};
    let (mut e, h) = fixture::atomic::setup().unwrap();
    let mut claims = vec![];
    fixture::edit(&mut e, |w| {
        let pool = w.create_reservation_pool(&w.entity_lifetime(fixture::TARGET).unwrap(), 64)?;
        for _ in 0..=MAX_ATOMIC_RESERVATION_GUARDS {
            claims.push(w.request_reservation(&pool, &h.scope, 1)?);
        }
        Ok(())
    })
    .unwrap();
    e.step(Default::default()).unwrap();
    let mut batch = AtomicCommandBatch::default();
    for claim in &claims[..MAX_ATOMIC_RESERVATION_GUARDS] {
        batch.guard_reservation(e.world(), claim).unwrap();
    }
    let before = json!(batch);
    assert!(
        batch
            .guard_reservation(e.world(), claims.last().unwrap())
            .is_err()
    );
    assert_eq!(json!(batch), before);
    fixture::edit(&mut e, |w| {
        w.defer_atomic_batch(
            &w.entity_lifetime(fixture::ACTORS[2]).unwrap(),
            batch.clone(),
        )?;
        Ok(())
    })
    .unwrap();
    e.step(Default::default()).unwrap();
}

#[test]
fn corrupt_saved_reservation_guards_reject_but_taken_history_restores() {
    use engine_core::deferred_commands::DEFERRED_COMMANDS;
    let (mut e, mut h) = fixture::atomic::setup().unwrap();
    fixture::atomic::enqueue(&mut e, &mut h, "success").unwrap();
    let saved = e.checkpoint().unwrap();
    let original = json!(h.claim);
    let mut invalid = vec![];
    invalid.push(json!([original.clone(), original.clone()]));
    invalid.push(json!(vec![original.clone(); 33]));
    for (field, value) in [
        ("serial", json!(0)),
        ("serial", json!(999)),
        ("scene_id", json!("bad")),
        ("scene_id", json!("8e5e0000-0000-4000-8000-000000000099")),
    ] {
        let mut id = original.clone();
        id[field] = value;
        invalid.push(json!([id]));
    }
    for value in invalid {
        let mut bad = saved.clone();
        bad.resources.get_mut(DEFERRED_COMMANDS).unwrap()["pending"]["1"]["atomic"]["reservation_guards"] =
            value;
        rehash(&mut bad);
        assert!(e.restored_candidate(bad).is_err());
        assert_eq!(e.checkpoint().unwrap(), saved);
    }
    fixture::edit(&mut e, |w| {
        w.release_reservation(&h.claim)?;
        w.take_reservation_receipt(&h.claim)?;
        Ok(())
    })
    .unwrap();
    let stale = e.checkpoint().unwrap();
    assert_eq!(
        e.restored_candidate(stale.clone())
            .unwrap()
            .checkpoint()
            .unwrap(),
        stale
    );
}

#[test]
fn reservation_guard_opt_in_is_explicit_and_wire_cannot_bypass_it() {
    use engine_core::atomic_commands::{AtomicCommandBatch, AtomicCommandsPlugin};
    assert!(
        EngineBuilder::new()
            .enable_atomic_reservation_guards()
            .is_err()
    );
    let mut b = EngineBuilder::new();
    b.add_plugin(engine_core::deferred_commands::DeferredCommandsPlugin)
        .unwrap();
    b.add_plugin(AtomicCommandsPlugin).unwrap();
    assert!(b.enable_atomic_reservation_guards().is_err());
    b.add_plugin(OwnershipScopesPlugin).unwrap();
    b.add_plugin(ReservationsPlugin).unwrap();
    let original = b.catalog();
    assert!(
        original["atomic_commands"]
            .get("reservation_guards")
            .is_none()
    );
    b.enable_atomic_reservation_guards().unwrap();
    assert_eq!(
        b.catalog()["atomic_commands"]["reservation_guards"]["max_guards"],
        32
    );
    assert!(b.enable_atomic_reservation_guards().is_err());
    let (e, h) = fixture::atomic::setup().unwrap();
    let mut batch = AtomicCommandBatch::default();
    batch.guard_reservation(e.world(), &h.claim).unwrap();
    let without = fixture::atomic::builder_with_guards(false).unwrap();
    let (mut other, _) = fixture::atomic::setup_with(without).unwrap();
    fixture::edit(&mut other, |w| {
        assert!(batch.guard_reservation(w, &h.waiter).is_err());
        let wire: AtomicCommandBatch = serde_json::from_value(json!(batch)).unwrap();
        assert!(
            w.defer_atomic_batch(&w.entity_lifetime(fixture::ACTORS[2]).unwrap(), wire)
                .is_err()
        );
        Ok(())
    })
    .unwrap();
}

#[derive(Clone, Serialize, Deserialize)]
struct GuardInput {
    mode: String,
    owner: engine_core::deferred_commands::EntityLifetime,
    claim: ReservationId,
    batch: engine_core::atomic_commands::AtomicCommandBatch,
    scope: engine_core::scopes::ScopeId,
}
#[test]
fn checked_reservation_guards_recheck_prebuilt_batches_and_latch_denials() {
    use engine_core::system_access::{COMMANDS, ENTITIES, RESERVATIONS as ACCESS, SCOPES};
    const INPUT: &str = "test.reservation_guard_input@1";
    for mode in ["capture", "submit", "scoped"] {
        for missing in [ACCESS, SCOPES, ENTITIES, "none"] {
            let mut b = fixture::atomic::builder().unwrap();
            b.register_resource(INPUT, None::<GuardInput>, |_| Ok(()))
                .unwrap();
            let mut descriptor = SystemDescriptor::new("test.guard_access")
                .reads(INPUT)
                .writes(COMMANDS);
            for name in [ACCESS, SCOPES, ENTITIES] {
                if name != missing {
                    descriptor = descriptor.reads(name);
                }
            }
            b.add_checked_system(descriptor, |w, _| {
                let Some(input) = w.resource::<Option<GuardInput>>()?.unwrap().clone() else {
                    return Ok(());
                };
                match input.mode.as_str() {
                    "capture" => {
                        let mut batch = Default::default();
                        let _ = w.guard_atomic_reservation(&mut batch, &input.claim);
                    }
                    "submit" => {
                        // Prebuilt batches must not evade read checks.
                        let _ = w.defer_atomic_batch(&input.owner, input.batch);
                    }
                    _ => {
                        let _ = w.defer_scoped_atomic_batch(&input.scope, input.batch);
                    }
                }
                Ok(())
            })
            .unwrap();
            let (mut e, h) = fixture::atomic::setup_with(b).unwrap();
            fixture::edit(&mut e, |w| {
                let mut batch = engine_core::atomic_commands::AtomicCommandBatch::default();
                batch.guard_reservation(w, &h.claim)?;
                *w.resource_mut::<Option<GuardInput>>().unwrap() = Some(GuardInput {
                    mode: mode.into(),
                    owner: w.entity_lifetime(fixture::ACTORS[2]).unwrap(),
                    claim: h.claim.clone(),
                    batch,
                    scope: h.scope.clone(),
                });
                Ok(())
            })
            .unwrap();
            let queue = e
                .world()
                .resource_json(engine_core::deferred_commands::DEFERRED_COMMANDS)
                .unwrap();
            let result = e.step(Default::default());
            if missing == "none" {
                result.unwrap();
                if mode != "capture" {
                    assert_eq!(e.world().pending_deferred_commands().len(), 1);
                }
            } else {
                assert!(
                    result
                        .unwrap_err()
                        .contains(&format!("undeclared read of {missing}"))
                );
                assert_eq!(
                    e.world()
                        .resource_json(engine_core::deferred_commands::DEFERRED_COMMANDS)
                        .unwrap(),
                    queue
                );
                assert!(e.checkpoint().is_err());
            }
        }
    }
}

#[test]
fn every_guard_must_hold_and_same_batch_destruction_uses_prestate() {
    use engine_core::{
        EntityBatch, atomic_commands::AtomicCommandBatch, deferred_commands::DeferredOutcome,
    };
    for release_second in [false, true] {
        let (mut e, h) = fixture::atomic::setup().unwrap();
        let mut second = None;
        fixture::edit(&mut e, |w| {
            let pool =
                w.create_reservation_pool(&w.entity_lifetime(fixture::TARGET).unwrap(), 1)?;
            second = Some(w.request_reservation(&pool, &h.scope, 1)?);
            Ok(())
        })
        .unwrap();
        e.step(Default::default()).unwrap();
        let second = second.unwrap();
        let mut ticket = None;
        fixture::edit(&mut e, |w| {
            let mut batch = AtomicCommandBatch::new(EntityBatch {
                despawn: [fixture::TARGET.into()].into(),
                ..Default::default()
            });
            batch.guard_reservation(w, &h.claim)?;
            batch.guard_reservation(w, &second)?;
            ticket =
                Some(w.defer_atomic_batch(&w.entity_lifetime(fixture::ACTORS[2]).unwrap(), batch)?);
            if release_second {
                w.release_reservation(&second)?;
            }
            Ok(())
        })
        .unwrap();
        e.step(Default::default()).unwrap();
        let receipt = e.world().deferred_receipt(ticket.unwrap()).unwrap();
        assert_eq!(
            matches!(receipt.outcome, DeferredOutcome::Applied),
            !release_second
        );
        assert_eq!(
            matches!(receipt.outcome, DeferredOutcome::Rejected { .. }),
            release_second
        );
        assert_eq!(
            e.world().entity_lifetime(fixture::TARGET).is_some(),
            release_second
        );
    }
}
