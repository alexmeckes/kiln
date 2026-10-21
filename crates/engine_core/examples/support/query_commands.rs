//! Deterministic checked-query/command composition proof shared by native/Wasm.
#[path = "query_fixture.rs"]
mod source;

use engine_core::{
    Engine, EngineBuilder, EntityBatch, InputState, SystemDescriptor, Transform,
    change_tracking::{CHANGE_TRACKING, ChangeTrackingPlugin},
    deferred_commands::{
        DeferredCancellation, DeferredCommandId, DeferredCommandsPlugin, DeferredOutcome,
    },
    system_access::{COMMANDS, ENTITIES},
    typed_queries::{Exclude, OptionalRead, Read, Write},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const STATE: &str = "fixture.query_commands@1";
#[derive(Clone, Default, Serialize, Deserialize)]
struct State {
    steps: u32,
    tickets: Vec<DeferredCommandId>,
    moved: Vec<String>,
    changed: Vec<String>,
}

pub fn builder() -> Result<EngineBuilder, String> {
    let mut b = source::builder()?;
    b.add_plugin(DeferredCommandsPlugin)?;
    b.add_plugin(ChangeTrackingPlugin::default())?;
    b.register_resource(STATE, State::default(), |_| Ok(()))?;
    b.add_checked_startup_system(
        SystemDescriptor::new("fixture.query_subscribe").writes(CHANGE_TRACKING),
        |w, _| {
            w.subscribe_changes("fast")?;
            w.subscribe_changes("slow")?;
            Ok(())
        },
    )?;
    b.add_checked_system(
        SystemDescriptor::new("fixture.query_move")
            .writes("engine.transform3d@1")
            .reads(source::VELOCITY)
            .reads(source::BOOST)
            .reads(source::SLEEPING)
            .reads(ENTITIES)
            .writes(COMMANDS)
            .writes(STATE),
        |w, _| {
            let first = w.resource::<State>()?.unwrap().steps == 0;
            let mut batch = EntityBatch::default();
            let mut moved = vec![];
            w.for_each_cached_typed::<(
                Write<Transform>,
                Read<source::Velocity>,
                OptionalRead<source::Boost>,
            ), Exclude<source::Sleeping>>(|id, (transform, velocity, boost)| {
                transform.translation[0] += velocity.0 * boost.map_or(1., |b| b.0);
                moved.push(id.to_owned());
                // Build structural intent while rows are borrowed. Publication
                // is submitted only after the entire callback traversal ends.
                if first && id == source::id(8) {
                    batch.despawn.insert(id.into());
                }
                Ok(())
            })?;
            if first {
                batch.spawn.insert(source::id(40), source::entity(40));
                let owner = w.entity_lifetime(&source::id(0))?.ok_or("Missing owner")?;
                let applied = w.defer_entity_batch(&owner, batch)?;
                let cancelled = w.defer_entity_batch(
                    &owner,
                    EntityBatch {
                        spawn: BTreeMap::from([(source::id(48), source::entity(48))]),
                        ..Default::default()
                    },
                )?;
                assert!(w.cancel_deferred_command(cancelled)?);
                let expiring = w
                    .entity_lifetime(&source::id(1))?
                    .ok_or("Missing expiring owner")?;
                let expired = w.defer_entity_batch(
                    &expiring,
                    EntityBatch {
                        spawn: BTreeMap::from([(source::id(56), source::entity(56))]),
                        ..Default::default()
                    },
                )?;
                w.resource_mut::<State>()?.unwrap().tickets = vec![applied, cancelled, expired];
                assert!(w.entity_lifetime(&source::id(8))?.is_some());
                assert!(w.entity_lifetime(&source::id(40))?.is_none());
            }
            let state = w.resource_mut::<State>()?.unwrap();
            state.steps += 1;
            state.moved = moved;
            Ok(())
        },
    )?;
    b.add_checked_system(
        SystemDescriptor::new("fixture.query_consume")
            .after("fixture.query_move")
            .reads("engine.transform3d@1")
            .reads(source::VELOCITY)
            .reads(source::BOOST)
            .reads(source::SLEEPING)
            .writes(CHANGE_TRACKING)
            .writes(STATE),
        |w, _| {
            let mut changed = vec![];
            let report = w.for_each_cached_typed_changed::<(
                Read<Transform>,
                Read<source::Velocity>,
                OptionalRead<source::Boost>,
            ), Exclude<source::Sleeping>>("fast", |id, _| {
                changed.push(id.to_owned());
                Ok(())
            })?;
            w.resource_mut::<State>()?.unwrap().changed = changed;
            w.acknowledge_changes("fast", report.through_revision.ok_or("Missing boundary")?)?;
            Ok(())
        },
    )?;
    Ok(b)
}

fn observe(e: &Engine) -> Result<Value, String> {
    let w = e.world();
    Ok(json!({
        "state":w.resource::<State>().ok_or("Missing fixture state")?,
        "legacy_total":source::legacy_read(w),
        "pending":w.pending_deferred_commands(),
        "receipts":w.deferred_receipts().collect::<Vec<_>>(),
        "fast":w.read_change_cursor("fast").map_err(|e|e.to_string())?,
        "slow":w.read_change_cursor("slow").map_err(|e|e.to_string())?,
    }))
}

fn record(e: &mut Engine, label: &str, tape: &mut Vec<Value>) -> Result<(), String> {
    let checkpoint = e.checkpoint()?;
    let observation = observe(e)?;
    let mut restored = builder()?.restore_checkpoint(
        source::scene(40),
        serde_json::from_value(json!(checkpoint)).map_err(|e| e.to_string())?,
    )?;
    assert_eq!(checkpoint, restored.checkpoint()?);
    let mut continuation = vec![];
    for _ in 0..4 {
        e.step(InputState::default())?;
        restored.step(InputState::default())?;
        assert_eq!(e.checkpoint()?, restored.checkpoint()?);
        assert_eq!(e.snapshot()?, restored.snapshot()?);
        assert_eq!(observe(e)?, observe(&restored)?);
        continuation.push(json!({"checkpoint":e.checkpoint()?,"snapshot":e.snapshot()?,"observation":observe(e)?}));
    }
    tape.push(json!({"label":label,"checkpoint":checkpoint,"observation":observation,"continuation":continuation}));
    e.restore(checkpoint)?;
    Ok(())
}

pub fn run() -> Result<Value, String> {
    let mut e = builder()?.build(source::scene(40), 7)?;
    e.step(InputState::default())?;
    assert_eq!(
        e.world().resource::<State>().unwrap().moved,
        vec![source::id(8), source::id(16), source::id(24)]
    );
    assert_eq!(
        e.world()
            .get::<Transform>(&source::id(16))
            .unwrap()
            .translation[0],
        17.
    );
    // Expiration is retained as pending saved work until a real boundary.
    e = e.edited_candidate(|w| w.despawn(&source::id(1)).map(|_| ()))?;
    let mut tape = vec![];
    record(
        &mut e,
        "pending_structural_work_and_expired_owner",
        &mut tape,
    )?;

    e = e.edited_candidate(|w| {
        w.remove_component::<source::Velocity>(&source::id(16))?;
        w.insert(&source::id(3), source::Velocity(1.))?;
        w.remove_component::<source::Sleeping>(&source::id(0))?;
        w.remove_component::<source::Boost>(&source::id(16))?;
        w.insert(&source::id(24), source::Boost(2.))?;
        Ok(())
    })?;
    record(
        &mut e,
        "changed_required_optional_excluded_membership",
        &mut tape,
    )?;
    e.step(InputState::default())?;
    assert!(!e.world().contains(&source::id(8)));
    assert!(e.world().contains(&source::id(40)));
    assert!(!e.world().contains(&source::id(48)));
    assert!(!e.world().contains(&source::id(56)));
    let state = e.world().resource::<State>().unwrap();
    assert_eq!(
        state.moved,
        vec![source::id(0), source::id(3), source::id(24), source::id(40)]
    );
    assert_eq!(state.changed, state.moved);
    for (ticket, outcome) in state.tickets.iter().zip([
        DeferredOutcome::Applied,
        DeferredOutcome::Cancelled {
            reason: DeferredCancellation::Explicit,
        },
        DeferredOutcome::Cancelled {
            reason: DeferredCancellation::OwnerExpired,
        },
    ]) {
        assert_eq!(
            e.world().deferred_receipt(*ticket).unwrap().outcome,
            outcome
        );
    }
    assert!(
        e.world().read_change_cursor("slow").unwrap().records.len()
            > e.world().read_change_cursor("fast").unwrap().records.len()
    );
    record(
        &mut e,
        "applied_and_cancelled_receipts_independent_cursors",
        &mut tape,
    )?;
    Ok(json!({"passed":true,"catalog":e.catalog(),"tape":tape}))
}
