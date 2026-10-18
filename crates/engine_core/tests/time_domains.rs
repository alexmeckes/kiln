#[path = "../examples/support/time_domains.rs"]
mod fixture;
use engine_core::{InputState, SystemDescriptor, time::*};
use fixture::*;
use serde_json::json;

#[test]
fn combined_fixture_restores_every_pause_cancellation_and_delivery_stage() {
    assert_eq!(run()["passed"], true);
}
#[test]
fn zero_time_edits_do_not_advance_and_failed_operations_are_atomic() {
    let mut e = engine();
    let cp = e.checkpoint().unwrap();
    edit(&mut e, |w| {
        assert!(w.start_timer("missing", 1, None, None).is_err());
        assert!(w.start_timer("game", 0, None, None).is_err());
        assert!(w.start_timer("game", 1, Some(0), None).is_err());
        assert!(w.start_timer("game", u64::MAX, None, None).is_err());
        assert!(w.set_domain_scale("game", 8193).is_err());
        Ok(())
    });
    assert_eq!(cp, e.checkpoint().unwrap());
    assert!(
        e.step(InputState {
            actions: [("unknown".into(), 1.)].into(),
            ..Default::default()
        })
        .is_err()
    );
    assert_eq!(cp, e.checkpoint().unwrap());
}
#[test]
fn bounded_slots_include_unacknowledged_results_and_tickets_never_recycle() {
    let mut e = engine();
    let mut ids = Vec::new();
    edit(&mut e, |w| {
        for _ in 0..MAX_TIMERS {
            ids.push(w.start_timer("independent", 1, None, None)?);
        }
        assert!(w.start_timer("independent", 1, None, None).is_err());
        Ok(())
    });
    step(&mut e);
    edit(&mut e, |w| {
        assert!(w.start_timer("independent", 1, None, None).is_err());
        assert!(!w.cancel_timer(ids[0]));
        w.take_timer_observation(ids[0]).unwrap();
        let newer = w.start_timer("independent", 1, None, None)?;
        assert!(newer > ids[MAX_TIMERS - 1]);
        assert!(!w.cancel_timer(ids[0]));
        Ok(())
    });
}
#[test]
fn cancel_owner_is_incarnation_scoped_and_keeps_prior_firings() {
    let mut e = engine();
    let owner = e.world().entity_lifetime(OWNER).unwrap();
    let mut id = None;
    edit(&mut e, |w| {
        id = Some(w.start_timer("independent", 1, Some(1), Some(&owner))?);
        Ok(())
    });
    step(&mut e);
    edit(&mut e, |w| {
        assert_eq!(w.cancel_timers_owned(&owner), 1);
        assert_eq!(w.cancel_timers_owned(&owner), 0);
        let result = w.timer(id.unwrap()).unwrap();
        assert_eq!(result.pending_firings, 1);
        assert_eq!(
            result.outcome,
            TimerOutcome::Cancelled {
                reason: TimerCancellation::Explicit
            }
        );
        Ok(())
    });
    let cp = e.checkpoint().unwrap();
    e.restore(cp.clone()).unwrap();
    assert_eq!(cp, e.checkpoint().unwrap());
}
#[test]
fn zero_scale_preserves_fractional_time_and_resume_keeps_deadline() {
    let mut e = engine();
    let mut id = None;
    edit(&mut e, |w| {
        id = Some(w.start_timer("game", 1, None, None)?);
        Ok(())
    });
    step(&mut e);
    edit(&mut e, |w| w.set_domain_scale("game", 0));
    e.advance(20, InputState::default()).unwrap();
    assert_eq!(
        e.world().domain_clock("game").unwrap().elapsed_subticks,
        512
    );
    assert_eq!(
        e.world().timer(id.unwrap()).unwrap().outcome,
        TimerOutcome::Active
    );
    edit(&mut e, |w| w.set_domain_scale("game", 512));
    step(&mut e);
    assert_eq!(
        e.world().timer(id.unwrap()).unwrap().outcome,
        TimerOutcome::Completed
    );
}
#[test]
fn system_created_timer_waits_for_next_boundary_and_pause_runs_no_systems() {
    let mut b = builder();
    b.add_system(SystemDescriptor::new("timer.consumer"), |w, c| {
        assert_eq!(
            w.domain_clock("independent").unwrap().elapsed_subticks,
            (c.tick + 1) * 1024
        );
        if c.tick == 0 {
            w.start_timer("independent", 1, None, None)?;
        }
        Ok(())
    })
    .unwrap();
    let mut e = b.build(scene(), 7).unwrap();
    step(&mut e);
    step(&mut e);
    e.set_player_paused(true).unwrap();
    step(&mut e);
    assert_eq!(e.tick(), 2);
}
#[test]
fn domain_configuration_participates_in_checkpoint_identity() {
    let e = engine();
    let mut b = engine_core::EngineBuilder::new();
    b.enable_player_controls("pause").unwrap();
    b.add_plugin(engine_core::deferred_commands::DeferredCommandsPlugin)
        .unwrap();
    b.add_plugin(TimePlugin {
        domains: vec![
            TimeDomain {
                name: "game".into(),
                pause_policy: PausePolicy::Independent,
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
    assert!(
        b.clone()
            .restore_checkpoint(scene(), e.checkpoint().unwrap())
            .is_err()
    );
    assert!(b.add_plugin(TimePlugin { domains: vec![] }).is_err());
}
#[test]
fn malformed_saved_domains_timers_and_future_owners_are_rejected() {
    let mut e = engine();
    let owner = e.world().entity_lifetime(OWNER).unwrap();
    edit(&mut e, |w| {
        w.start_timer("game", 1, Some(1), Some(&owner))?;
        Ok(())
    });
    let state = e.world().resource_json(TIME_DOMAINS).unwrap();
    for (path, value) in [
        ("/clocks/game/scale", json!(8193)),
        ("/clocks/game/elapsed_subticks", json!(1024)),
        ("/timers/1/id", json!(2)),
        ("/timers/1/owner/generation", json!(1)),
        ("/timers/1/period_subticks", json!(0)),
        ("/timers/1/domain", json!("missing")),
    ] {
        let mut bad = state.clone();
        *bad.pointer_mut(path).unwrap() = value;
        let before = e.checkpoint().unwrap();
        assert!(
            e.replace_resources([(TIME_DOMAINS.into(), bad)].into())
                .is_err(),
            "{path}"
        );
        assert_eq!(before, e.checkpoint().unwrap());
    }
}

#[test]
fn overflow_faults_without_publishing_partial_clocks() {
    let mut e = engine();
    let mut state = e.world().resource_json(TIME_DOMAINS).unwrap();
    state["clocks"]["independent"]["elapsed_subticks"] = json!(engine_core::MAX_TICK);
    e.replace_resources([(TIME_DOMAINS.into(), state.clone())].into())
        .unwrap();
    assert!(e.step(InputState::default()).unwrap_err().contains("limit"));
    assert_eq!(e.world().resource_json(TIME_DOMAINS).unwrap(), state);
    assert_eq!(e.tick(), 0);
    assert!(e.checkpoint().is_err());
}

#[test]
fn expired_owner_cancels_even_when_its_clock_is_frozen() {
    let mut e = engine();
    let owner = e.world().entity_lifetime(OWNER).unwrap();
    let mut id = None;
    edit(&mut e, |w| {
        id = Some(w.start_timer("game", 1, None, Some(&owner))?);
        w.despawn(OWNER)?;
        Ok(())
    });
    e.set_player_paused(true).unwrap();
    // Restoring stale owners is valid; cleanup happens on a real boundary.
    e.restore(e.checkpoint().unwrap()).unwrap();
    step(&mut e);
    assert_eq!(e.world().domain_clock("game").unwrap().elapsed_subticks, 0);
    assert_eq!(
        e.world().timer(id.unwrap()).unwrap().outcome,
        TimerOutcome::Cancelled {
            reason: TimerCancellation::OwnerExpired
        }
    );
}

#[test]
fn paused_clock_changes_enforce_cross_plugin_validators_and_quarantine() {
    let mut b = builder();
    b.add_restore_validator(|w| {
        if w.domain_clock("independent").unwrap().elapsed_subticks > 0 {
            Err("test clock invariant".into())
        } else {
            Ok(())
        }
    });
    let mut e = b.build(scene(), 7).unwrap();
    e.set_player_paused(true).unwrap();
    assert!(
        e.step(InputState::default())
            .unwrap_err()
            .contains("test clock invariant")
    );
    assert!(e.checkpoint().is_err());
    assert!(
        e.step(InputState::default())
            .unwrap_err()
            .contains("faulted")
    );
}
