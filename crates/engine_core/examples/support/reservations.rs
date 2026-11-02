//! Complete-state contention proof, independent of any game's interaction rules.
#[path = "reservation_guards.rs"]
pub mod atomic;
use engine_core::{
    Engine, EngineBuilder, EngineWorld, EntityBatch, InputState,
    deferred_commands::DeferredCommandsPlugin,
    reservations::*,
    scopes::{OwnershipScopesPlugin, ScopeId},
};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
pub const TARGET: &str = "8e5e0000-0000-4000-8000-000000000005";
pub const ACTORS: [&str; 4] = [
    "8e5e0000-0000-4000-8000-000000000001",
    "8e5e0000-0000-4000-8000-000000000002",
    "8e5e0000-0000-4000-8000-000000000003",
    "8e5e0000-0000-4000-8000-000000000004",
];
const CASES: [&str; 8] = [
    "fifo_release",
    "scope_cancel",
    "owner_reuse",
    "pool_reuse",
    "paused",
    "withdraw_waiter",
    "weighted_fifo",
    "deferred_destroy",
];
#[derive(Clone, Serialize, Deserialize)]
pub struct Handles {
    pub pool: ReservationPoolId,
    pub scopes: Vec<ScopeId>,
    pub claims: Vec<ReservationId>,
    pub fresh_pool: Option<ReservationPoolId>,
}
pub fn entity() -> EntityDef {
    EntityDef {
        label: "Reservation fixture owner".into(),
        parent: None,
        components: BTreeMap::new(),
    }
}
pub fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "8e5e0000-0000-4000-8000-000000000000".into(),
        label: "Capacity contention".into(),
        entities: ACTORS
            .into_iter()
            .chain([TARGET])
            .map(|id| (id.into(), entity()))
            .collect(),
    }
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.add_plugin(OwnershipScopesPlugin)?;
    b.add_plugin(ReservationsPlugin)?;
    b.add_plugin(DeferredCommandsPlugin)?;
    b.enable_player_controls("pause")?;
    Ok(b)
}
pub fn edit(
    e: &mut Engine,
    f: impl FnOnce(&mut EngineWorld) -> Result<(), String>,
) -> Result<(), String> {
    *e = e.edited_candidate(f)?;
    Ok(())
}
pub fn setup(kind: &str) -> Result<(Engine, Handles), String> {
    let mut e = builder()?.build(scene(), 17)?;
    let mut handles = None;
    edit(&mut e, |w| {
        let pool = w.create_reservation_pool(&w.entity_lifetime(TARGET).unwrap(), 2)?;
        let mut scopes = Vec::new();
        for (i, actor) in ACTORS.iter().enumerate() {
            let owner = w
                .entity_lifetime(if kind == "scope_cancel" && i == 1 {
                    ACTORS[0]
                } else {
                    actor
                })
                .unwrap();
            let parent = (kind == "scope_cancel" && i == 1).then(|| &scopes[0]);
            scopes.push(w.create_scope(&owner, parent)?);
        }
        let claims = scopes
            .iter()
            .enumerate()
            .map(|(i, s)| {
                w.request_reservation(
                    &pool,
                    s,
                    if kind == "weighted_fifo" && i == 1 {
                        2
                    } else {
                        1
                    },
                )
            })
            .collect::<Result<_, _>>()?;
        handles = Some(Handles {
            pool,
            scopes,
            claims,
            fresh_pool: None,
        });
        Ok(())
    })?;
    let handles = handles.unwrap();
    expect(&e, &handles, &[], &[0, 1, 2, 3])?;
    Ok((e, handles))
}
fn expect(e: &Engine, h: &Handles, held: &[usize], waiting: &[usize]) -> Result<(), String> {
    for (i, id) in h.claims.iter().enumerate() {
        let observation = e
            .world()
            .reservation_observation(id)?
            .ok_or("Missing reservation observation")?;
        if (observation.status == ReservationStatus::Granted) != held.contains(&i)
            || (observation.status == ReservationStatus::Waiting) != waiting.contains(&i)
            || e.world().reservation_is_held(id)? != held.contains(&i)
        {
            return Err(format!(
                "Reservation {i} differs from held/waiting oracle: {:?}",
                observation.status
            ));
        }
    }
    Ok(())
}
fn observe(e: &Engine, h: &Handles) -> Result<Value, String> {
    Ok(
        json!({"snapshot":e.snapshot()?,"checkpoint":e.checkpoint()?,"pool":e.world().reservation_pool(&h.pool)?,
        "fresh_pool":h.fresh_pool.as_ref().map(|id| e.world().reservation_pool(id)).transpose()?,
        "claims":h.claims.iter().map(|id|e.world().reservation_observation(id)).collect::<Result<Vec<_>,_>>()?,
        "held":h.claims.iter().map(|id|e.world().reservation_is_held(id)).collect::<Result<Vec<_>,_>>()?}),
    )
}
fn prepare(e: &mut Engine, h: &mut Handles, kind: &str) -> Result<(), String> {
    e.step(InputState::default())?;
    if kind == "weighted_fifo" {
        expect(e, h, &[0], &[1, 2, 3])?;
    } else {
        expect(e, h, &[0, 1], &[2, 3])?;
    }
    if kind == "paused" {
        e.set_player_paused(true)?;
    }
    edit(e, |w| {
        match kind {
            "scope_cancel" | "paused" => {
                w.cancel_scope(&h.scopes[0])?;
            }
            "withdraw_waiter" => {
                w.release_reservation(&h.claims[2])?;
            }
            "owner_reuse" => {
                w.despawn(ACTORS[0])?;
                w.spawn(ACTORS[0], entity())?;
                let scope = w.create_scope(&w.entity_lifetime(ACTORS[0]).unwrap(), None)?;
                h.claims.push(w.request_reservation(&h.pool, &scope, 1)?);
                h.scopes.push(scope);
                if w.reservation_is_held(&h.claims[0])? {
                    return Err("Recreated owner inherited old grant".into());
                }
            }
            "pool_reuse" => {
                w.despawn(TARGET)?;
                w.spawn(TARGET, entity())?;
                let pool = w.create_reservation_pool(&w.entity_lifetime(TARGET).unwrap(), 2)?;
                if w.request_reservation(&h.pool, &h.scopes[0], 1).is_ok() {
                    return Err("Expired pool accepted request".into());
                }
                h.claims
                    .push(w.request_reservation(&pool, &h.scopes[0], 1)?);
                h.fresh_pool = Some(pool);
            }
            "deferred_destroy" => {
                w.defer_entity_batch(
                    &w.entity_lifetime(TARGET).unwrap(),
                    EntityBatch {
                        despawn: BTreeSet::from([ACTORS[0].into()]),
                        ..Default::default()
                    },
                )?;
            }
            _ => (),
        }
        Ok(())
    })
}
fn transition(e: &mut Engine, h: &Handles, kind: &str, tick: usize) -> Result<(), String> {
    let release = match (kind, tick) {
        ("fifo_release", 0) | ("withdraw_waiter", 0) => Some(0),
        ("fifo_release" | "owner_reuse", 2) => Some(1),
        ("fifo_release" | "owner_reuse", 4) => Some(2),
        ("fifo_release", 6) => Some(3),
        ("weighted_fifo", 1) => Some(0),
        ("weighted_fifo", 3) => Some(1),
        _ => None,
    };
    if let Some(index) = release {
        edit(e, |w| {
            w.release_reservation(&h.claims[index])?;
            Ok(())
        })?;
    }
    Ok(())
}
fn oracle(e: &Engine, h: &Handles, kind: &str, tick: usize) -> Result<(), String> {
    let (held, waiting): (&[usize], &[usize]) = match kind {
        "fifo_release" => {
            if tick < 2 {
                (&[1, 2], &[3])
            } else if tick < 4 {
                (&[2, 3], &[])
            } else if tick < 6 {
                (&[3], &[])
            } else {
                (&[], &[])
            }
        }
        "scope_cancel" => (&[2, 3], &[]),
        "owner_reuse" => {
            if tick < 2 {
                (&[1, 2], &[3, 4])
            } else if tick < 4 {
                (&[2, 3], &[4])
            } else {
                (&[3, 4], &[])
            }
        }
        "pool_reuse" => (&[4], &[]),
        "paused" | "deferred_destroy" => (&[1, 2], &[3]),
        "withdraw_waiter" => (&[1, 3], &[]),
        "weighted_fifo" => {
            if tick < 1 {
                (&[0], &[1, 2, 3])
            } else if tick < 3 {
                (&[1], &[2, 3])
            } else {
                (&[2, 3], &[])
            }
        }
        _ => unreachable!(),
    };
    expect(e, h, held, waiting)
}
pub fn run() -> Result<Value, String> {
    let mut trials = Vec::new();
    for kind in CASES {
        let (mut e, mut h) = setup(kind)?;
        prepare(&mut e, &mut h, kind)?;
        let midpoint = observe(&e, &h)?;
        let cp = serde_json::from_str(
            &serde_json::to_string(&e.checkpoint()?).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        let mut restored = builder()?.restore_checkpoint(scene(), cp)?;
        let saved_handles: Handles = serde_json::from_value(json!(h)).map_err(|e| e.to_string())?;
        if midpoint != observe(&restored, &saved_handles)?
            || midpoint != observe(&e.edited_candidate(|_| Ok(()))?, &h)?
        {
            return Err("Restore or no-op reconciliation changed reservation state".into());
        }
        let before_tick = e.tick();
        let mut samples = Vec::new();
        for tick in 0..8 {
            transition(&mut e, &h, kind, tick)?;
            transition(&mut restored, &saved_handles, kind, tick)?;
            e.step(InputState::default())?;
            restored.step(InputState::default())?;
            oracle(&e, &h, kind, tick)?;
            let sample = observe(&e, &h)?;
            if sample != observe(&restored, &saved_handles)? {
                return Err(format!("Reservation {kind} continuation differs at {tick}"));
            }
            samples.push(sample);
        }
        if kind == "paused" && e.tick() != before_tick {
            return Err("Paused grants advanced gameplay clock".into());
        }
        edit(&mut e, |w| {
            for scope in &h.scopes {
                w.cancel_scope(scope)?;
            }
            for scope in &h.scopes {
                w.release_scope(scope)?;
            }
            for claim in &h.claims {
                w.take_reservation_receipt(claim)?;
            }
            w.remove_reservation_pool(&h.pool)?;
            if let Some(pool) = &h.fresh_pool {
                w.remove_reservation_pool(pool)?;
            }
            Ok(())
        })?;
        trials.push(
            json!({"kind":kind,"midpoint":midpoint,"samples":samples,"retired":observe(&e,&h)?}),
        );
    }
    Ok(
        json!({"passed":true,"assertions":["fifo_two_slots_four_actors","weighted_head_blocks_bypass","immediate_release_boundary_grants","recursive_scope_cancel","claimant_and_pool_incarnation_reuse","paused_boundary_without_tick","withdraw_waiter","deferred_destruction_before_grants","no_restore_cleanup","terminal_receipts_do_not_pin_scopes","complete_json_restored_continuation"],"metrics":{"cases":8,"continued_boundaries_each":8},"trials":trials,"atomic_guards":atomic::run()?}),
    )
}
