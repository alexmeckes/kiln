//! Shared engine-only proof, run unchanged on native and Wasm.
use engine_core::{
    Engine, EngineBuilder, InputState, Transform,
    deferred_commands::DeferredCommandsPlugin,
    time::{PausePolicy, TimeDomain, TimePlugin, TimerCancellation, TimerOutcome},
};
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub const OWNER: &str = "ce000000-0000-4000-8000-000000000001";
pub fn entity() -> EntityDef {
    EntityDef {
        label: "Timer owner".into(),
        parent: None,
        components: BTreeMap::from([("engine.transform3d@1".into(), json!(Transform::default()))]),
    }
}
pub fn scene() -> Scene {
    let mut scene = engine_legacy::sample_scene();
    scene.entities = BTreeMap::from([(OWNER.into(), entity())]);
    scene
}
pub fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.enable_player_controls("pause").unwrap();
    b.add_plugin(DeferredCommandsPlugin).unwrap();
    b.add_plugin(TimePlugin {
        domains: vec![
            TimeDomain {
                name: "game".into(),
                pause_policy: PausePolicy::FollowPlayer,
                scale: 512,
            },
            TimeDomain {
                name: "independent".into(),
                pause_policy: PausePolicy::Independent,
                scale: 1024,
            },
        ],
    })
    .unwrap();
    b
}
pub fn engine() -> Engine {
    builder().build(scene(), 7).unwrap()
}
pub fn edit(
    e: &mut Engine,
    change: impl FnOnce(&mut engine_core::EngineWorld) -> Result<(), String>,
) {
    *e = e.edited_candidate(change).unwrap();
}
pub fn step(e: &mut Engine) {
    e.step(InputState::default()).unwrap();
}
fn record(e: &mut Engine, label: &str, tape: &mut Vec<Value>) {
    let cp = e.checkpoint().unwrap();
    let mut restored = builder()
        .restore_checkpoint(scene(), serde_json::from_value(json!(cp)).unwrap())
        .unwrap();
    assert_eq!(restored.checkpoint().unwrap(), cp);
    let snapshot = e.snapshot().unwrap();
    // Also compare every continued tick, not only the restored starting point.
    for _ in 0..6 {
        step(e);
        step(&mut restored);
        assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
    tape.push(json!({"label":label,"checkpoint":cp,"continuation":restored.checkpoint().unwrap(),"snapshot":snapshot}));
    // Return the live branch to this observation for the next scripted operation.
    e.restore(cp).unwrap();
}
pub fn run() -> Value {
    let mut e = engine();
    let owner = e.world().entity_lifetime(OWNER).unwrap();
    let mut ids = Vec::new();
    edit(&mut e, |w| {
        ids.push(w.start_timer("game", 2, None, Some(&owner))?);
        ids.push(w.start_timer("independent", 1, Some(2), None)?);
        ids.push(w.start_timer("game", 10, None, Some(&owner))?);
        Ok(())
    });
    let mut tape = Vec::new();
    record(&mut e, "queued", &mut tape);
    step(&mut e);
    assert_eq!(
        e.world().domain_clock("game").unwrap().elapsed_subticks,
        512
    );
    assert_eq!(e.world().timer(ids[1]).unwrap().pending_firings, 1);
    record(&mut e, "fractional_clock_and_unread_firing", &mut tape);
    e.step(InputState {
        actions: BTreeMap::from([("pause".into(), 1.)]),
        ..Default::default()
    })
    .unwrap();
    let tick = e.tick();
    e.advance(
        3,
        InputState {
            actions: BTreeMap::from([("pause".into(), 1.)]),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(e.tick(), tick);
    assert_eq!(
        e.world().domain_clock("game").unwrap().elapsed_subticks,
        512
    );
    assert_eq!(e.world().timer(ids[1]).unwrap().pending_firings, 3);
    record(&mut e, "paused_with_held_pause_edge", &mut tape);
    edit(&mut e, |w| {
        w.set_domain_paused("independent", true)?;
        assert!(w.cancel_timer(ids[2]));
        Ok(())
    });
    let before = e.checkpoint().unwrap();
    e.advance(
        3,
        InputState {
            actions: BTreeMap::from([("pause".into(), 1.)]),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(before, e.checkpoint().unwrap());
    record(&mut e, "local_pause_and_explicit_cancellation", &mut tape);
    step(&mut e); // release pause edge, without advancing either domain
    e.step(InputState {
        actions: BTreeMap::from([("pause".into(), 1.)]),
        ..Default::default()
    })
    .unwrap();
    edit(&mut e, |w| {
        w.set_domain_scale("game", 2048)?;
        Ok(())
    });
    step(&mut e);
    assert_eq!(
        e.world().timer(ids[0]).unwrap().outcome,
        TimerOutcome::Completed
    );
    record(&mut e, "resumed_and_completed", &mut tape);
    edit(&mut e, |w| {
        assert_eq!(w.take_timer_observation(ids[0]).unwrap().pending_firings, 1);
        assert!(w.take_timer_observation(ids[0]).is_none());
        assert_eq!(w.take_timer_observation(ids[1]).unwrap().pending_firings, 3);
        w.take_timer_observation(ids[2]).unwrap();
        w.set_domain_paused("independent", false)?;
        w.set_domain_scale("independent", 8192)?;
        ids.push(w.start_timer("game", 1, None, Some(&owner))?);
        w.defer_entity_batch(
            &owner,
            engine_core::EntityBatch {
                despawn: [OWNER.into()].into(),
                ..Default::default()
            },
        )?;
        Ok(())
    });
    record(&mut e, "acknowledged_and_destruction_queued", &mut tape);
    step(&mut e);
    assert_eq!(
        e.world().timer(ids[3]).unwrap().outcome,
        TimerOutcome::Cancelled {
            reason: TimerCancellation::OwnerExpired
        }
    );
    assert_eq!(e.world().timer(ids[1]).unwrap().pending_firings, 4);
    record(&mut e, "destruction_precedes_timer_delivery", &mut tape);
    edit(&mut e, |w| {
        w.spawn(OWNER, entity())?;
        assert!(w.start_timer("game", 1, None, Some(&owner)).is_err());
        Ok(())
    });
    record(&mut e, "recycled_uuid_cannot_revive_timer", &mut tape);
    json!({"passed":true,"tape":tape})
}
