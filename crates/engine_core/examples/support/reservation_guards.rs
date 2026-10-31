//! Reservation authorization composed with mixed atomic effects in the existing fixture.
use super::{ACTORS, TARGET, edit, entity, scene};
use engine_core::{
    Component, Engine, EngineBuilder, EngineWorld, EntityBatch, InputState,
    atomic_commands::{AtomicCommandBatch, AtomicCommandsPlugin},
    deferred_commands::{DeferredCommandId, DeferredOutcome},
    messages::{Message, SubscriptionId},
    reservations::{ReservationId, ReservationPoolId},
    scopes::ScopeId,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
pub const EFFECT: &str = "8e5e0000-0000-4000-8000-000000000006";
pub const TALLY: &str = "fixture.reservation_tally@1";
pub const FLAG: &str = "fixture.reservation_flag@1";
#[derive(Clone, Serialize, Deserialize)]
pub struct Tally(pub u32);
#[derive(Component, Clone, Serialize, Deserialize)]
pub struct Flag(pub u32);
#[derive(Clone, Serialize, Deserialize)]
pub struct Notice(pub u32);
impl Message for Notice {
    const NAME: &'static str = "fixture.reservation_notice@1";
    fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Handles {
    pub pool: ReservationPoolId,
    pub scope: ScopeId,
    pub claim: ReservationId,
    pub waiter: ReservationId,
    pub reader: SubscriptionId,
    pub commands: Vec<DeferredCommandId>,
}
pub fn builder() -> Result<EngineBuilder, String> {
    builder_with_guards(true)
}
pub fn builder_with_guards(enabled: bool) -> Result<EngineBuilder, String> {
    let mut b = super::builder()?;
    b.add_plugin(AtomicCommandsPlugin)?;
    if enabled {
        b.enable_atomic_reservation_guards()?;
    }
    b.register_resource(TALLY, Tally(0), |_| Ok(()))?;
    b.enable_atomic_resource::<Tally>()?;
    b.register_component::<Flag>(FLAG, json!({}), |_| Ok(()))?;
    b.enable_atomic_component::<Flag>()?;
    b.register_message::<Notice>()?;
    b.enable_atomic_message::<Notice>()?;
    Ok(b)
}
pub fn setup_with(b: EngineBuilder) -> Result<(Engine, Handles), String> {
    let mut e = b.build(scene(), 17)?;
    let mut handles = None;
    edit(&mut e, |w| {
        let pool = w.create_reservation_pool(&w.entity_lifetime(TARGET).unwrap(), 1)?;
        let scope = w.create_scope(&w.entity_lifetime(ACTORS[0]).unwrap(), None)?;
        let other = w.create_scope(&w.entity_lifetime(ACTORS[1]).unwrap(), None)?;
        let claim = w.request_reservation(&pool, &scope, 1)?;
        let waiter = w.request_reservation(&pool, &other, 1)?;
        let reader = w.subscribe_messages::<Notice>(None)?;
        handles = Some(Handles {
            pool,
            scope,
            claim,
            waiter,
            reader,
            commands: vec![],
        });
        Ok(())
    })?;
    e.step(InputState::default())?;
    Ok((e, handles.unwrap()))
}
pub fn setup() -> Result<(Engine, Handles), String> {
    setup_with(builder()?)
}
pub fn mixed(w: &EngineWorld, claim: &ReservationId) -> Result<AtomicCommandBatch, String> {
    let mut batch = AtomicCommandBatch::default();
    batch.guard_reservation(w, claim)?;
    batch.entities.spawn.insert(EFFECT.into(), entity());
    batch.compare_exchange_resource(w, &w.observe_atomic_resource::<Tally>()?, Tally(1))?;
    let target = w.entity_lifetime(ACTORS[3]).unwrap();
    batch.insert_component(w, &w.observe_atomic_component::<Flag>(&target)?, Flag(1))?;
    batch.publish_message(w, Notice(1))?;
    Ok(batch)
}
pub fn enqueue(e: &mut Engine, h: &mut Handles, kind: &str) -> Result<(), String> {
    edit(e, |w| {
        let issuer = w.entity_lifetime(ACTORS[2]).unwrap();
        if kind == "deferred_pool_destroy" {
            w.defer_entity_batch(
                &issuer,
                EntityBatch {
                    despawn: [TARGET.into()].into(),
                    ..Default::default()
                },
            )?;
        }
        let batch = if kind == "guard_only" {
            let mut b = AtomicCommandBatch::default();
            b.guard_reservation(w, &h.claim)?;
            b
        } else {
            mixed(w, &h.claim)?
        };
        if kind == "scoped_cancel" {
            h.commands
                .push(w.defer_scoped_atomic_batch(&h.scope, batch)?);
        } else {
            h.commands
                .push(w.defer_atomic_batch(&issuer, batch.clone())?);
            if kind == "competing_batches" {
                h.commands.push(w.defer_atomic_batch(&issuer, batch)?);
            }
        }
        Ok(())
    })
}
fn invalidate(e: &mut Engine, h: &Handles, kind: &str) -> Result<(), String> {
    if kind == "paused_release" {
        e.set_player_paused(true)?;
    }
    edit(e, |w| {
        match kind {
            "released" | "receipt_taken" | "paused_release" => {
                w.release_reservation(&h.claim)?;
                if kind == "receipt_taken" {
                    w.take_reservation_receipt(&h.claim)?;
                }
            }
            "scope_cancel" | "scoped_cancel" => {
                w.cancel_scope(&h.scope)?;
            }
            "pool_removed" => {
                w.remove_reservation_pool(&h.pool)?;
            }
            "claimant_reuse" | "pool_reuse" => {
                let id = if kind == "claimant_reuse" {
                    ACTORS[0]
                } else {
                    TARGET
                };
                w.apply_entity_batch(EntityBatch {
                    despawn: [id.into()].into(),
                    ..Default::default()
                })?;
                w.apply_entity_batch(EntityBatch {
                    spawn: [(id.into(), entity())].into(),
                    ..Default::default()
                })?;
            }
            _ => (),
        }
        Ok(())
    })
}
fn observe(e: &Engine, h: &Handles) -> Result<Value, String> {
    Ok(
        json!({"snapshot":e.snapshot()?, "checkpoint":e.checkpoint()?,
        "messages":e.world().read_messages::<Notice>(h.reader, 8)?,
        "receipts":h.commands.iter().map(|id|e.world().deferred_receipt(*id)).collect::<Vec<_>>() }),
    )
}
fn oracle(e: &Engine, h: &Handles, kind: &str, tick: usize) -> Result<(), String> {
    let success = kind == "success" || kind == "competing_batches";
    let w = e.world();
    let messages = w.read_messages::<Notice>(h.reader, 8)?;
    if w.resource::<Tally>().unwrap().0 != u32::from(success)
        || w.entity_lifetime(EFFECT).is_some() != success
        || w.get::<Flag>(ACTORS[3]).map(|v| v.0) != success.then_some(1)
        || messages.len() != usize::from(success)
        || messages.iter().any(|v| v.payload.0 != 1)
    {
        return Err(format!("Partial or missing atomic effects in {kind}"));
    }
    for (index, id) in h.commands.iter().enumerate() {
        let receipt = w.deferred_receipt(*id);
        if kind == "paused_release" && tick < 2 {
            if receipt.is_some() {
                return Err("Paused batch executed".into());
            }
            continue;
        }
        let outcome = &receipt.ok_or("Missing atomic reservation receipt")?.outcome;
        let valid = match outcome {
            DeferredOutcome::Applied => index == 0 && (success || kind == "guard_only"),
            DeferredOutcome::Rejected { .. } => {
                kind != "scoped_cancel" && !(index == 0 && (success || kind == "guard_only"))
            }
            DeferredOutcome::Cancelled { .. } => kind == "scoped_cancel",
        };
        if !valid {
            return Err(format!("Unexpected {kind} outcome: {outcome:?}"));
        }
    }
    if matches!(kind, "success" | "guard_only" | "competing_batches")
        && !w.reservation_is_held(&h.claim)?
    {
        return Err("Read guard consumed its reservation".into());
    }
    if matches!(
        kind,
        "released"
            | "receipt_taken"
            | "paused_release"
            | "scope_cancel"
            | "claimant_reuse"
            | "scoped_cancel"
    ) && !w.reservation_is_held(&h.waiter)?
    {
        return Err("Waiting request did not progress".into());
    }
    Ok(())
}
pub fn run() -> Result<Value, String> {
    let mut trials = vec![];
    for kind in [
        "success",
        "released",
        "scope_cancel",
        "claimant_reuse",
        "pool_reuse",
        "pool_removed",
        "receipt_taken",
        "paused_release",
        "deferred_pool_destroy",
        "competing_batches",
        "guard_only",
        "scoped_cancel",
    ] {
        let (mut e, mut h) = setup()?;
        enqueue(&mut e, &mut h, kind)?;
        invalidate(&mut e, &h, kind)?;
        let before = observe(&e, &h)?;
        let cp = serde_json::from_value(json!(e.checkpoint()?)).map_err(|e| e.to_string())?;
        let saved: Handles = serde_json::from_value(json!(h)).map_err(|e| e.to_string())?;
        let mut restored = builder()?.restore_checkpoint(scene(), cp)?;
        if observe(&restored, &saved)? != before {
            return Err("Restore changed pending guarded history".into());
        }
        let mut samples = vec![];
        for tick in 0..4 {
            if kind == "paused_release" && tick == 2 {
                e.set_player_paused(false)?;
                restored.set_player_paused(false)?;
            }
            e.step(Default::default())?;
            restored.step(Default::default())?;
            oracle(&e, &h, kind, tick)?;
            let state = observe(&e, &h)?;
            if observe(&restored, &saved)? != state {
                return Err("Guarded continuation differs".into());
            }
            // Terminal receipts and taken grant history must also restore unchanged.
            let terminal = e.restored_candidate(e.checkpoint()?)?;
            if observe(&terminal, &h)? != state {
                return Err("Terminal restoration changed state".into());
            }
            samples.push(state);
        }
        trials.push(json!({"kind":kind,"pending":before,"samples":samples}));
    }
    Ok(json!({"passed":true,"trials":trials}))
}
