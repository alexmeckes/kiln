#[path = "../examples/support/navigation_shared.rs"]
mod fixture;
use engine_core::InputState;
use engine_physics::*;

navigation_cases!(
    shared_destinations_cancellation_lifetimes_and_saved_continuation,
    fixture::CASES,
    run_case,
    burst,
    geometry,
    retarget,
    cancel,
    cancel_all,
    destroy,
    reuse,
    pause,
    inactive,
    inactive_follower,
    unrelated,
);
#[test]
fn one_field_serves_different_starts_and_is_reused_after_completion() {
    let mut e = fixture::start(true, 8, 5, 4, 8).unwrap();
    for _ in 0..30 {
        e.step(InputState::default()).unwrap();
    }
    let obs = inspect_navigation_shared(e.world()).unwrap();
    assert_eq!(obs.field_submissions, 1);
    assert_eq!(obs.completed_field_jobs, 1);
    assert_eq!(obs.subscribers, 0);
    assert_eq!(obs.published_routes, 5);
    assert_eq!(obs.extractions, 5);
    e = e
        .edited_candidate(|w| move_navigation_to(w, &fixture::actor(0), [7.5, 0., 7.5]).map(|_| ()))
        .unwrap();
    e.step(InputState::default()).unwrap();
    let obs = inspect_navigation_shared(e.world()).unwrap();
    assert_eq!(obs.field_submissions, 1);
    assert_eq!(obs.extractions, 6);
}
#[test]
fn unrelated_goals_exceed_field_capacity_without_starving_and_restore_evicted_routes() {
    let mut e = fixture::start(true, 8, 12, 16, 8).unwrap();
    e = e
        .edited_candidate(|w| {
            for i in 0..12 {
                move_navigation_to(
                    w,
                    &fixture::actor(i),
                    [7.5 - (i % 4) as f32 * 0.5, 0., 7.5 - (i / 4) as f32 * 0.5],
                )?;
            }
            Ok(())
        })
        .unwrap();
    for _ in 0..150 {
        e.step(InputState::default()).unwrap();
        fixture::check(&e).unwrap();
        if inspect_navigation_shared(e.world())
            .unwrap()
            .published_routes
            == 12
        {
            break;
        }
    }
    let obs = inspect_navigation_shared(e.world()).unwrap();
    assert_eq!(obs.field_submissions, 12);
    assert_eq!(obs.published_routes, 12);
    assert_eq!(obs.subscribers, 0);
    assert!(obs.completed_fields <= MAX_NAVIGATION_SHARED_FIELDS);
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
}
#[test]
fn no_op_reconciliation_preserves_pending_queue_and_saved_cursors() {
    let mut e = fixture::start(true, 8, 3, 1, 2).unwrap();
    e.advance(2, InputState::default()).unwrap();
    let copy = e.edited_candidate(|_| Ok(())).unwrap();
    assert_eq!(
        fixture::observe(&e).unwrap(),
        fixture::observe(&copy).unwrap()
    );
}
#[test]
fn forged_subscriber_start_is_rejected_atomically() {
    let mut e = fixture::start(true, 8, 3, 1, 2).unwrap();
    e.step(InputState::default()).unwrap();
    let before = fixture::observe(&e).unwrap();
    let mut cp = e.checkpoint().unwrap();
    cp.resources.get_mut(NAVIGATION_SHARED_PLANNING).unwrap()["members"][fixture::actor(0)]["request"]
        ["start"] = serde_json::json!([5., 0., 5.]);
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
    assert!(e.restore(cp).is_err());
    assert_eq!(before, fixture::observe(&e).unwrap());
}
#[test]
fn shared_and_individual_planners_reject_both_installation_orders() {
    let mut b = fixture::builder(true, 1, 2).unwrap();
    assert!(b.add_plugin(PhysicsNavigationBudgetedPlugin).is_err());
    let mut b = fixture::builder(false, 1, 2).unwrap();
    b.add_plugin(engine_core::jobs::RuntimeJobsPlugin::default())
        .unwrap();
    b.add_plugin(PhysicsNavigationBudgetedPlugin).unwrap();
    assert!(b.add_plugin(PhysicsNavigationSharedPlugin).is_err());
}

#[test]
fn forged_served_route_source_is_rejected_after_cold_decode() {
    let mut e = fixture::start(true, 8, 3, 8, 8).unwrap();
    e.advance(20, InputState::default()).unwrap();
    let before = fixture::observe(&e).unwrap();
    let mut cp = e.checkpoint().unwrap();
    cp.resources.get_mut(NAVIGATION_SHARED_PLANNING).unwrap()["routes"][fixture::actor(0)]["source"]
        ["base_hash"] = serde_json::json!("0".repeat(64));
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

#[test]
fn orphaned_served_route_is_rejected_after_cold_decode() {
    let mut e = fixture::start(true, 8, 3, 8, 8).unwrap();
    e.advance(20, InputState::default()).unwrap();
    let before = fixture::observe(&e).unwrap();
    let mut cp = e.checkpoint().unwrap();
    let routes = cp.resources.get_mut(NAVIGATION_SHARED_PLANNING).unwrap()["routes"]
        .as_object_mut()
        .unwrap();
    let mut orphan = routes[&fixture::actor(0)].clone();
    let absent = fixture::actor(99);
    orphan["owner"]["entity_id"] = serde_json::json!(absent);
    routes.insert(absent, orphan);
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
