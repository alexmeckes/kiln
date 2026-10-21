#[allow(dead_code)]
#[path = "../examples/support/navigation2d.rs"]
mod fixture;
use engine_core::jobs::{JobLimits, RUNTIME_JOBS, RuntimeJobsPlugin};
use engine_core::{Engine, EngineBuilder, InputState, Transform, activation::ActivationPlugin};
use engine_features::GridMap;
use engine_physics2d::*;
use fixture::*;
use serde_json::json;

fn budgeted(max_jobs: usize) -> EngineBuilder {
    let mut b = builder().unwrap();
    b.add_plugin(RuntimeJobsPlugin {
        limits: JobLimits {
            max_jobs,
            work_units_per_tick: 1,
            max_job_bytes: 512 * 1024,
            max_total_bytes: 4 * 1024 * 1024,
        },
    })
    .unwrap();
    b.add_plugin(PhysicsNavigationBudgeted2dPlugin).unwrap();
    b
}
fn queued(run: &Engine) -> usize {
    run.checkpoint().unwrap().resources[RUNTIME_JOBS]["entries"]
        .as_object()
        .unwrap()
        .len()
}
fn tick_until_route(run: &mut Engine, id: &str) {
    for _ in 0..100 {
        run.step(InputState::default()).unwrap();
        if run
            .world()
            .get::<NavigationAgentState2d>(id)
            .unwrap()
            .route
            .is_some()
        {
            return;
        }
    }
    panic!("route did not publish");
}
#[test]
fn pending_has_zero_physical_intent_and_restore_does_not_spend_work() {
    let source = scene([6.5, 4.5]);
    let mut run = budgeted(64).build(source.clone(), 9).unwrap();
    let before = run.world().get::<Transform>(ACTOR).unwrap().clone();
    run.step(InputState::default()).unwrap();
    assert_eq!(state(&run).status, NavigationStatus2d::Pending);
    assert_eq!(state(&run).reason, NavigationReason2d::Planning);
    assert!(
        inspect_navigation2d_request(run.world(), ACTOR)
            .unwrap()
            .pending
    );
    assert_eq!(state(&run).sample.as_ref().unwrap().velocity, [0.; 2]);
    assert_eq!(
        state(&run)
            .last_motion
            .as_ref()
            .unwrap()
            .applied_translation,
        [0.; 2]
    );
    assert_eq!(run.world().get::<Transform>(ACTOR).unwrap(), &before);
    let saved = run.checkpoint().unwrap();
    let unchanged = run.edited_candidate(|_| Ok(())).unwrap();
    assert_eq!(unchanged.checkpoint().unwrap(), saved);
    let mut restored = budgeted(64)
        .restore_checkpoint(source, saved.clone())
        .unwrap();
    assert_eq!(restored.checkpoint().unwrap(), saved);
    for _ in 0..50 {
        run.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
    assert!(state(&run).route.is_some());
}
#[test]
fn capacity_waits_without_fallback_or_repeated_replan_charges() {
    let second = "d2d20000-0000-4000-8000-000000000004";
    let mut source = scene([6.5, 4.5]);
    let mut actor = source.entities[ACTOR].clone();
    actor.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
        json!([1.5, 2.5, 2.]);
    source.entities.insert(second.into(), actor);
    let mut run = budgeted(1).build(source.clone(), 4).unwrap();
    run.step(InputState::default()).unwrap();
    assert_eq!(queued(&run), 1);
    let waiting = run.world().get::<NavigationAgentState2d>(second).unwrap();
    assert_eq!(waiting.status, NavigationStatus2d::Pending);
    assert_eq!(waiting.reason, NavigationReason2d::QueueCapacity);
    assert_eq!(waiting.replan_count, 0);
    assert!(waiting.route.is_none());
    assert_eq!(
        waiting.last_motion.as_ref().unwrap().applied_translation,
        [0.; 2]
    );
    let mut restored = budgeted(1)
        .restore_checkpoint(source, run.checkpoint().unwrap())
        .unwrap();
    for _ in 0..10 {
        run.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
    tick_until_route(&mut run, second);
    assert_eq!(
        run.world()
            .get::<NavigationAgentState2d>(second)
            .unwrap()
            .replan_count,
        0
    );
}
#[test]
fn source_destination_profile_and_position_edits_cancel_original_capture_at_zero_time() {
    for edit in 0..4 {
        let mut run = budgeted(64).build(scene([6.5, 4.5]), 7).unwrap();
        run.step(InputState::default()).unwrap();
        assert_eq!(queued(&run), 1);
        let old = state(&run).sample.clone();
        let changed = run
            .edited_candidate(|world| {
                match edit {
                    0 => {
                        let mut m = world.get::<GridMap>(GRID).unwrap().clone();
                        m.costs[0] = 2;
                        world.insert(GRID, m)?;
                    }
                    1 => {
                        move_navigation2d_to(world, ACTOR, [5.5, 4.5])?;
                    }
                    2 => {
                        let mut c = world.get::<TopDownController2d>(ACTOR).unwrap().clone();
                        c.skin_width = 0.1;
                        world.insert(ACTOR, c)?;
                    }
                    3 => {
                        let mut t = world.get::<Transform>(ACTOR).unwrap().clone();
                        t.translation[1] = 2.5;
                        world.insert(ACTOR, t)?;
                    }
                    _ => unreachable!(),
                }
                Ok(())
            })
            .unwrap();
        assert_eq!(queued(&changed), 0, "edit {edit}");
        assert!(state(&changed).route.is_none());
        assert_eq!(state(&changed).sample, old);
        let mut changed = changed;
        changed.step(InputState::default()).unwrap();
        assert_eq!(state(&changed).status, NavigationStatus2d::Pending);
        assert_eq!(queued(&changed), 1);
    }
}
#[test]
fn cancel_release_raw_removal_and_owner_destruction_acknowledge_every_job() {
    for edit in 0..5 {
        let source = scene([6.5, 4.5]);
        let replacement = source.entities[ACTOR].clone();
        let mut run = budgeted(64).build(source, 5).unwrap();
        run.step(InputState::default()).unwrap();
        let changed = run
            .edited_candidate(|world| {
                match edit {
                    0 => {
                        cancel_navigation2d(world, ACTOR)?;
                    }
                    1 => {
                        release_navigation2d(world, ACTOR)?;
                    }
                    2 => {
                        world.remove_component::<NavigationAgent2d>(ACTOR)?;
                        world.remove_component::<NavigationAgentState2d>(ACTOR)?;
                    }
                    3 => {
                        world.despawn(ACTOR)?;
                    }
                    4 => {
                        world.despawn(ACTOR)?;
                        world.spawn(ACTOR, replacement)?;
                    }
                    _ => unreachable!(),
                }
                Ok(())
            })
            .unwrap();
        assert_eq!(queued(&changed), 0, "edit {edit}");
        let mut changed = changed;
        changed.step(InputState::default()).unwrap();
        if edit == 4 {
            assert_eq!(state(&changed).status, NavigationStatus2d::Pending);
        }
    }
}
#[test]
fn inactive_owner_retains_exact_progress_and_resumes_without_membership_fault() {
    let mut b = budgeted(64);
    b.add_plugin(ActivationPlugin).unwrap();
    let mut run = b.build(scene([6.5, 4.5]), 6).unwrap();
    run.step(InputState::default()).unwrap();
    let mut sleeping = run
        .edited_candidate(|world| world.set_entity_active(ACTOR, false))
        .unwrap();
    let queue = sleeping.checkpoint().unwrap().resources[RUNTIME_JOBS].clone();
    sleeping.advance(8, InputState::default()).unwrap();
    assert_eq!(
        sleeping.checkpoint().unwrap().resources[RUNTIME_JOBS],
        queue
    );
    let mut resumed = sleeping
        .edited_candidate(|world| world.set_entity_active(ACTOR, true))
        .unwrap();
    tick_until_route(&mut resumed, ACTOR);
    assert!(state(&resumed).route.is_some());
}
#[test]
fn disabled_pending_owner_releases_queue_capacity() {
    let mut run = budgeted(64).build(scene([6.5, 4.5]), 8).unwrap();
    run.step(InputState::default()).unwrap();
    let mut disabled = run
        .edited_candidate(|world| {
            let mut agent = world.get::<NavigationAgent2d>(ACTOR).unwrap().clone();
            agent.enabled = false;
            world.insert(ACTOR, agent)
        })
        .unwrap();
    assert_eq!(queued(&disabled), 0);
    disabled.step(InputState::default()).unwrap();
    assert_eq!(state(&disabled).status, NavigationStatus2d::Disabled);
    assert_eq!(
        state(&disabled)
            .last_motion
            .as_ref()
            .unwrap()
            .applied_translation,
        [0.; 2]
    );
}
#[test]
fn pending_checkpoint_rejects_a_different_captured_grid_even_with_original_hashes() {
    let source = scene([6.5, 4.5]);
    let mut run = budgeted(64).build(source.clone(), 11).unwrap();
    run.step(InputState::default()).unwrap();
    let saved = run.checkpoint().unwrap();
    let mut bad = saved.clone();
    let entry = bad.resources.get_mut(RUNTIME_JOBS).unwrap()["entries"]
        .as_object_mut()
        .unwrap()
        .values_mut()
        .next()
        .unwrap();
    entry["input"]["query"]["goal"] = json!([5.5, 4.5]);
    bad.checksum = engine_core::canonical_hash(&(
        bad.format,
        &bad.engine,
        &bad.catalog_hash,
        &bad.scene_revision,
        bad.tick,
        bad.seed,
        &bad.scene,
        &bad.resources,
        &bad.events,
    ))
    .unwrap();
    assert!(budgeted(64).restore_checkpoint(source, bad).is_err());
    assert_eq!(run.checkpoint().unwrap(), saved);
}

#[test]
fn initially_inactive_follower_can_restore_and_activate_after_unsampled_ticks() {
    let mut b = budgeted(64);
    b.add_plugin(ActivationPlugin).unwrap();
    let mut source = scene([6.5, 4.5]);
    source.entities.get_mut(ACTOR).unwrap().components.insert(
        engine_core::activation::ACTIVATION.into(),
        json!({"enabled":false}),
    );
    let mut run = b.build(source, 12).unwrap();
    run.advance(5, InputState::default()).unwrap();
    assert!(state(&run).sample.is_none());
    let mut enabled = run
        .edited_candidate(|world| world.set_entity_active(ACTOR, true))
        .unwrap();
    enabled.step(InputState::default()).unwrap();
    assert_eq!(state(&enabled).status, NavigationStatus2d::Pending);
}

#[test]
fn replacing_queue_input_with_same_handle_invalidates_admitted_input_identity() {
    let mut run = budgeted(64).build(scene([6.5, 4.5]), 13).unwrap();
    run.step(InputState::default()).unwrap();
    let saved = run.checkpoint().unwrap();
    let mut queue = saved.resources[RUNTIME_JOBS].clone();
    let entry = queue["entries"]
        .as_object_mut()
        .unwrap()
        .values_mut()
        .next()
        .unwrap();
    entry["input"]["source_hash"] = json!("f".repeat(64));
    assert!(
        run.replace_resources(std::collections::BTreeMap::from([(
            RUNTIME_JOBS.into(),
            queue
        )]))
        .is_err()
    );
    assert_eq!(run.checkpoint().unwrap(), saved);
}

#[test]
fn structurally_valid_truncated_frontier_cannot_publish_a_false_failed_route() {
    let source = scene([6.5, 4.5]);
    let mut run = budgeted(64).build(source.clone(), 14).unwrap();
    run.step(InputState::default()).unwrap();
    let mut saved = run.checkpoint().unwrap();
    let entry = saved.resources.get_mut(RUNTIME_JOBS).unwrap()["entries"]
        .as_object_mut()
        .unwrap()
        .values_mut()
        .next()
        .unwrap();
    // Claim the start was settled while omitting all of its outgoing neighbors.
    // Labels/counts remain structurally consistent, but this is no search proof.
    entry["progress"]["heap"] = json!("");
    entry["progress"]["settled_cells"] = json!(1);
    saved.checksum = engine_core::canonical_hash(&(
        saved.format,
        &saved.engine,
        &saved.catalog_hash,
        &saved.scene_revision,
        saved.tick,
        saved.seed,
        &saved.scene,
        &saved.resources,
        &saved.events,
    ))
    .unwrap();
    let mut restored = budgeted(64).restore_checkpoint(source, saved).unwrap();
    let mut rejected = false;
    for _ in 0..5 {
        if let Err(error) = restored.step(InputState::default()) {
            assert!(error.contains("canonical routing"), "{error}");
            rejected = true;
            break;
        }
    }
    assert!(rejected);
    assert!(restored.checkpoint().is_err());
}

#[test]
fn capture_admission_attempts_share_one_per_tick_bound_including_capacity_rejections() {
    let mut source = scene([6.5, 4.5]);
    let template = source.entities[ACTOR].clone();
    for index in 1..6 {
        let mut actor = template.clone();
        actor.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
            json!([1.5 + (index / 4) as f32, 1.5 + (index % 4) as f32, 2.]);
        source
            .entities
            .insert(format!("d2d20000-0000-4000-8000-{:012x}", index + 3), actor);
    }
    for max_jobs in [1, 64] {
        let mut run = budgeted(max_jobs).build(source.clone(), 15).unwrap();
        run.step(InputState::default()).unwrap();
        assert_eq!(
            queued(&run),
            max_jobs.min(MAX_NAVIGATION_ADMISSIONS_PER_TICK2D)
        );
        let mut admission_waiters = 0;
        let mut capacity_waiters = 0;
        for id in run.world().query::<NavigationAgentState2d>() {
            let s = run.world().get::<NavigationAgentState2d>(&id).unwrap();
            assert_eq!(s.status, NavigationStatus2d::Pending);
            assert_eq!(s.replan_count, 0);
            assert_eq!(s.last_motion.as_ref().unwrap().applied_translation, [0.; 2]);
            admission_waiters += usize::from(s.reason == NavigationReason2d::AdmissionBudget);
            capacity_waiters += usize::from(s.reason == NavigationReason2d::QueueCapacity);
        }
        assert_eq!(admission_waiters, if max_jobs == 1 { 4 } else { 2 });
        assert_eq!(capacity_waiters, if max_jobs == 1 { 1 } else { 0 });
        let mut restored = budgeted(max_jobs)
            .restore_checkpoint(source.clone(), run.checkpoint().unwrap())
            .unwrap();
        for _ in 0..4 {
            run.step(InputState::default()).unwrap();
            restored.step(InputState::default()).unwrap();
            assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
        }
    }
}

#[test]
fn swapping_cached_job_handles_between_owners_rejects_ledger_replacement_atomically() {
    let second = "d2d20000-0000-4000-8000-000000000004";
    let planning_resource = "engine.navigation_planning2d@1";
    let mut source = scene([6.5, 4.5]);
    let mut actor = source.entities[ACTOR].clone();
    actor.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
        json!([1.5, 2.5, 2.]);
    source.entities.insert(second.into(), actor);
    let mut run = budgeted(64).build(source, 16).unwrap();
    run.step(InputState::default()).unwrap();
    let saved = run.checkpoint().unwrap();
    let mut ledger = saved.resources[planning_resource].clone();
    let first_handle = ledger["requests"][ACTOR]["handle"].clone();
    let second_handle = ledger["requests"][second]["handle"].clone();
    assert_ne!(first_handle, second_handle);
    ledger["requests"][ACTOR]["handle"] = second_handle;
    ledger["requests"][second]["handle"] = first_handle;
    let error = run
        .replace_resources(std::collections::BTreeMap::from([(
            planning_resource.into(),
            ledger,
        )]))
        .unwrap_err();
    assert!(error.contains("planning job identity differs"), "{error}");
    assert_eq!(run.checkpoint().unwrap(), saved);
    run.step(InputState::default()).unwrap();
}

#[test]
fn admission_cursor_prevents_low_uuid_request_churn_from_starving_other_followers() {
    const SECOND_LAST: &str = "d2d20000-0000-4000-8000-000000000007";
    const LAST: &str = "d2d20000-0000-4000-8000-000000000008";
    const RESOURCE: &str = "engine.navigation_planning2d@1";
    fn churn_builder() -> EngineBuilder {
        let mut b = budgeted(64);
        b.add_system(
            engine_core::SystemDescriptor::new("test.churn_low_requests")
                .before("navigation2d.follow"),
            |world, _| {
                for id in [
                    ACTOR,
                    "d2d20000-0000-4000-8000-000000000004",
                    "d2d20000-0000-4000-8000-000000000005",
                    "d2d20000-0000-4000-8000-000000000006",
                ] {
                    move_navigation2d_to(world, id, [6.5, 4.5])?;
                }
                Ok(())
            },
        )
        .unwrap();
        b
    }
    let mut source = scene([6.5, 4.5]);
    let template = source.entities[ACTOR].clone();
    for index in 1..6 {
        let mut actor = template.clone();
        actor.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
            json!([1.5 + (index / 4) as f32, 1.5 + (index % 4) as f32, 2.]);
        source
            .entities
            .insert(format!("d2d20000-0000-4000-8000-{:012x}", index + 3), actor);
    }
    let mut run = churn_builder().build(source.clone(), 17).unwrap();
    run.step(InputState::default()).unwrap();
    let saved = run.checkpoint().unwrap();
    assert_eq!(
        saved.resources[RESOURCE]["admission_cursor"],
        json!("d2d20000-0000-4000-8000-000000000006")
    );
    assert_eq!(
        run.world()
            .get::<NavigationAgentState2d>(LAST)
            .unwrap()
            .reason,
        NavigationReason2d::AdmissionBudget
    );
    assert_eq!(
        run.edited_candidate(|_| Ok(()))
            .unwrap()
            .checkpoint()
            .unwrap(),
        saved
    );
    let mut restored = churn_builder()
        .restore_checkpoint(source, saved.clone())
        .unwrap();
    assert_eq!(restored.checkpoint().unwrap(), saved);
    for tick in 0..20 {
        run.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
        if tick == 0 {
            for id in [SECOND_LAST, LAST] {
                assert_eq!(
                    run.world()
                        .get::<NavigationAgentState2d>(id)
                        .unwrap()
                        .reason,
                    NavigationReason2d::Planning
                );
            }
        }
    }
    for id in [SECOND_LAST, LAST] {
        assert!(
            run.world()
                .get::<NavigationAgentState2d>(id)
                .unwrap()
                .route
                .is_some(),
            "{id} starved"
        );
    }
}

#[test]
fn removed_admission_cursor_remains_historical_and_resumes_after_its_uuid() {
    const SECOND: &str = "d2d20000-0000-4000-8000-000000000004";
    const THIRD: &str = "d2d20000-0000-4000-8000-000000000008";
    const RESOURCE: &str = "engine.navigation_planning2d@1";
    let mut source = scene([6.5, 4.5]);
    let mut other = source.entities[ACTOR].clone();
    other.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
        json!([1.5, 2.5, 2.]);
    source.entities.insert(SECOND.into(), other.clone());
    let mut run = budgeted(64).build(source, 18).unwrap();
    run.step(InputState::default()).unwrap();
    assert_eq!(
        run.checkpoint().unwrap().resources[RESOURCE]["admission_cursor"],
        json!(SECOND)
    );
    let mut changed = run
        .edited_candidate(|world| {
            world.despawn(SECOND)?;
            move_navigation2d_to(world, ACTOR, [6.5, 4.5])?;
            world.spawn(THIRD, other)?;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        changed.checkpoint().unwrap().resources[RESOURCE]["admission_cursor"],
        json!(SECOND)
    );
    changed.step(InputState::default()).unwrap();
    let saved = changed.checkpoint().unwrap();
    let requests = &saved.resources[RESOURCE]["requests"];
    assert!(
        requests[THIRD]["handle"]["ticket"].as_u64().unwrap()
            < requests[ACTOR]["handle"]["ticket"].as_u64().unwrap()
    );
    assert_eq!(saved.resources[RESOURCE]["admission_cursor"], json!(ACTOR));
}

#[test]
fn capacity_backpressure_stops_captures_but_still_consumes_later_receipts_and_restores_fairly() {
    const MIDDLE: &str = "d2d20000-0000-4000-8000-000000000004";
    const LAST: &str = "d2d20000-0000-4000-8000-000000000008";
    const RESOURCE: &str = "engine.navigation_planning2d@1";
    let mut source = scene([6.5, 4.5]);
    let template = source.entities[ACTOR].clone();
    source
        .entities
        .get_mut(ACTOR)
        .unwrap()
        .components
        .get_mut(NAVIGATION_AGENT2D)
        .unwrap()["destination"] = serde_json::Value::Null;
    for (id, y, destination) in [
        (MIDDLE, 2.5, serde_json::Value::Null),
        (LAST, 3.5, json!([6.5, 4.5])),
    ] {
        let mut actor = template.clone();
        actor.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
            json!([1.5, y, 2.]);
        actor.components.get_mut(NAVIGATION_AGENT2D).unwrap()["destination"] = destination;
        source.entities.insert(id.into(), actor);
    }
    let mut run = budgeted(1).build(source.clone(), 19).unwrap();
    run.step(InputState::default()).unwrap();
    assert_eq!(
        run.checkpoint().unwrap().resources[RESOURCE]["admission_cursor"],
        json!(LAST)
    );
    run = run
        .edited_candidate(|world| {
            move_navigation2d_to(world, ACTOR, [6.5, 4.5])?;
            move_navigation2d_to(world, MIDDLE, [6.5, 4.5])?;
            Ok(())
        })
        .unwrap();
    // The last owner's first service finishes this small search, but successful
    // output is not published yet. Only the first lower waiter attempts capture.
    run.step(InputState::default()).unwrap();
    assert_eq!(state(&run).reason, NavigationReason2d::QueueCapacity);
    assert_eq!(
        run.world()
            .get::<NavigationAgentState2d>(MIDDLE)
            .unwrap()
            .reason,
        NavigationReason2d::AdmissionBudget
    );
    let saved = run.checkpoint().unwrap();
    assert_eq!(saved.resources[RESOURCE]["admission_cursor"], json!(ACTOR));
    let mut restored = budgeted(1).restore_checkpoint(source, saved).unwrap();
    // The cursor now visits the middle waiter before the existing last owner.
    // Its capacity rejection stops captures, but must not suppress later polling
    // of the newly published receipt, which frees the queue in this same pass.
    run.step(InputState::default()).unwrap();
    restored.step(InputState::default()).unwrap();
    assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
    assert_eq!(
        run.world()
            .get::<NavigationAgentState2d>(MIDDLE)
            .unwrap()
            .reason,
        NavigationReason2d::QueueCapacity
    );
    assert!(
        run.world()
            .get::<NavigationAgentState2d>(LAST)
            .unwrap()
            .route
            .is_some()
    );
    assert_eq!(queued(&run), 0);
    assert_eq!(
        run.checkpoint().unwrap().resources[RESOURCE]["admission_cursor"],
        json!(MIDDLE)
    );
    for _ in 0..30 {
        run.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
    for id in [ACTOR, MIDDLE, LAST] {
        assert!(
            run.world()
                .get::<NavigationAgentState2d>(id)
                .unwrap()
                .route
                .is_some(),
            "{id} starved"
        );
    }
}
