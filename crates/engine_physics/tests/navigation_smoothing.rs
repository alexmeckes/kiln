#[path = "../examples/support/navigation_smoothing.rs"]
mod fixture;
use engine_core::InputState;
use engine_physics::*;

navigation_cases!(
    physical_following_all_planners_obstacles_pause_cancel_and_saved_continuation,
    fixture::CASES,
    run_case,
    synchronous,
    budgeted,
    shared,
    moving_blocker,
    pause,
    cancel,
    jump,
    drop,
);
#[test]
fn forged_path_is_rejected_on_cold_restore_without_mutating_live_state() {
    let mut e = fixture::start("synchronous").unwrap();
    e.advance(3, InputState::default()).unwrap();
    let before = fixture::observe(&e).unwrap();
    for variant in 0..3 {
        let mut cp = e.checkpoint().unwrap();
        let state = &mut cp
            .scene
            .entities
            .get_mut(&fixture::actor())
            .unwrap()
            .components
            .get_mut(NAVIGATION_AGENT_STATE)
            .unwrap();
        match variant {
            0 => state["path"]["waypoints"][1][0] = serde_json::json!(99.),
            1 => state["path"]["portal_tests"] = serde_json::json!(0),
            _ => state
                .as_object_mut()
                .unwrap()
                .remove("path")
                .map(|_| ())
                .unwrap(),
        };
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
        let decoded = serde_json::from_str(&serde_json::to_string(&cp).unwrap()).unwrap();
        assert!(e.restore(decoded).is_err());
        assert_eq!(before, fixture::observe(&e).unwrap());
    }
}
#[test]
fn pending_policy_toggle_restores_old_sample_then_replans() {
    let mut e = fixture::start("synchronous").unwrap();
    e.advance(5, InputState::default()).unwrap();
    e = e
        .edited_candidate(|w| {
            w.get_mut::<NavigationAgent>(&fixture::actor())
                .unwrap()
                .smoothing = None;
            Ok(())
        })
        .unwrap();
    let cp =
        serde_json::from_str(&serde_json::to_string(&e.checkpoint().unwrap()).unwrap()).unwrap();
    let mut restored = e.restored_candidate(cp).unwrap();
    for _ in 0..5 {
        e.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(
            fixture::observe(&e).unwrap(),
            fixture::observe(&restored).unwrap()
        );
    }
    assert!(
        e.world()
            .get::<NavigationAgentState>(&fixture::actor())
            .unwrap()
            .path
            .is_none()
    );
}
