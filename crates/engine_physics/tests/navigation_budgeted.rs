#[path = "../examples/support/navigation_budgeted.rs"]
mod fixture;
#[test]
fn shared_budget_cancellation_pause_and_save_continuation() {
    fixture::run().unwrap();
}

#[test]
fn completion_bursts_wait_fairly_under_one_shared_validation_slot() {
    use engine_core::InputState;
    use engine_physics::*;
    let mut run = fixture::start(true, 4, 3, 32, 4).unwrap();
    let mut waited = false;
    for _ in 0..15 {
        run.step(InputState::default()).unwrap();
        fixture::check(&run).unwrap();
        // Include completed-but-unconsumed jobs and the saved completion cursor.
        let saved =
            serde_json::from_str(&serde_json::to_string(&run.checkpoint().unwrap()).unwrap())
                .unwrap();
        let mut restored = run.restored_candidate(saved).unwrap();
        let mut original = run.restored_candidate(run.checkpoint().unwrap()).unwrap();
        restored.step(InputState::default()).unwrap();
        original.step(InputState::default()).unwrap();
        assert_eq!(
            fixture::observe(&original).unwrap(),
            fixture::observe(&restored).unwrap()
        );
        waited |= run
            .world()
            .query::<NavigationAgentState>()
            .iter()
            .any(|id| {
                run.world().get::<NavigationAgentState>(id).unwrap().reason == "completion_budget"
            });
    }
    assert!(waited);
    assert!(
        run.world()
            .query::<NavigationAgentState>()
            .iter()
            .all(|id| run
                .world()
                .get::<NavigationAgentState>(id)
                .unwrap()
                .route
                .is_some())
    );
}
#[test]
fn forged_capture_binding_rejects_atomically() {
    use engine_core::InputState;
    let mut run = fixture::start(true, 8, 3, 1, 2).unwrap();
    run.step(InputState::default()).unwrap();
    let before = fixture::observe(&run).unwrap();
    let mut cp = run.checkpoint().unwrap();
    cp.resources
        .get_mut("engine.navigation_planning3d@1")
        .unwrap()["requests"][fixture::actor(0)]["request"]["goal"] =
        serde_json::json!([1., 0., 1.]);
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
    assert!(run.restore(cp).is_err());
    assert_eq!(before, fixture::observe(&run).unwrap());
}

#[test]
fn reconciliation_does_not_restart_or_advance_pending_work() {
    use engine_core::InputState;
    let mut run = fixture::start(true, 8, 3, 1, 2).unwrap();
    run.advance(2, InputState::default()).unwrap();
    let before = fixture::observe(&run).unwrap();
    let edited = run.edited_candidate(|_| Ok(())).unwrap();
    assert_eq!(before, fixture::observe(&edited).unwrap());
}
