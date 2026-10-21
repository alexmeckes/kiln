#[allow(dead_code)]
#[path = "../examples/support/navigation2d.rs"]
mod fixture;
use engine_core::jobs::{JobLimits, RUNTIME_JOBS, RuntimeJobsPlugin};
use engine_core::{EngineBuilder, InputState};
use engine_physics2d::*;
use fixture::*;
use serde_json::json;

const SECOND: &str = "d2d20000-0000-4000-8000-000000000004";
fn shared() -> EngineBuilder {
    let mut b = builder().unwrap();
    b.add_plugin(RuntimeJobsPlugin {
        limits: JobLimits {
            max_jobs: 16,
            work_units_per_tick: 1,
            max_job_bytes: 512 * 1024,
            max_total_bytes: 4 * 1024 * 1024,
        },
    })
    .unwrap();
    b.add_plugin(PhysicsNavigationShared2dPlugin).unwrap();
    b
}
fn pair() -> engine_model::Scene {
    let mut s = scene([6.5, 4.5]);
    let mut second = s.entities[ACTOR].clone();
    second.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
        json!([1.5, 2.5, 2.]);
    s.entities.insert(SECOND.into(), second);
    s
}
#[test]
fn one_grid_owned_field_survives_first_subscriber_release_and_restores_exactly() {
    let source = pair();
    let mut run = shared().build(source.clone(), 32).unwrap();
    run.step(InputState::default()).unwrap();
    let stats = inspect_navigation_shared2d(run.world()).unwrap();
    assert_eq!(stats.field_submissions, 1);
    assert_eq!(stats.subscribers, 2);
    assert_eq!(stats.running_fields, 1);
    assert_eq!(state(&run).status, NavigationStatus2d::Pending);
    assert_eq!(
        state(&run)
            .last_motion
            .as_ref()
            .unwrap()
            .applied_translation,
        [0.; 2]
    );
    run = run
        .edited_candidate(|world| release_navigation2d(world, ACTOR))
        .unwrap();
    let saved = run.checkpoint().unwrap();
    let mut restored = shared().restore_checkpoint(source, saved.clone()).unwrap();
    assert_eq!(saved, restored.checkpoint().unwrap());
    for _ in 0..30 {
        run.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
    let stats = inspect_navigation_shared2d(run.world()).unwrap();
    assert_eq!(stats.field_submissions, 1);
    assert_eq!(stats.completed_field_jobs, 1);
    assert_eq!(stats.extractions, 1);
    assert!(
        run.world()
            .get::<NavigationAgentState2d>(SECOND)
            .unwrap()
            .route
            .is_some()
    );
    assert!(
        run.checkpoint().unwrap().resources[RUNTIME_JOBS]["entries"]
            .as_object()
            .unwrap()
            .is_empty()
    );
}
#[test]
fn same_field_honors_individual_cost_limits_and_rejects_tampered_saved_labels() {
    let mut source = pair();
    source
        .entities
        .get_mut(SECOND)
        .unwrap()
        .components
        .get_mut(NAVIGATION_AGENT2D)
        .unwrap()["max_cost"] = json!(0);
    let mut run = shared().build(source.clone(), 5).unwrap();
    for _ in 0..12 {
        run.step(InputState::default()).unwrap();
    }
    assert_eq!(
        inspect_navigation_shared2d(run.world())
            .unwrap()
            .field_submissions,
        1
    );
    assert_eq!(
        run.world()
            .get::<NavigationAgentState2d>(SECOND)
            .unwrap()
            .status,
        NavigationStatus2d::Unreachable
    );
    assert!(state(&run).route.as_ref().unwrap().route.is_some());
    let saved = run.checkpoint().unwrap();
    let mut restored = shared()
        .restore_checkpoint(source.clone(), saved.clone())
        .unwrap();
    run.step(InputState::default()).unwrap();
    restored.step(InputState::default()).unwrap();
    assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
    let mut forged = saved;
    let fields = forged
        .resources
        .get_mut(NAVIGATION_SHARED_PLANNING2D)
        .unwrap()["fields"]
        .as_object_mut()
        .unwrap();
    let field = fields.values_mut().next().unwrap();
    field["completed"]["settled_cells"] = json!(0);
    forged.checksum = engine_core::canonical_hash(&(
        forged.format,
        &forged.engine,
        &forged.catalog_hash,
        &forged.scene_revision,
        forged.tick,
        forged.seed,
        &forged.scene,
        &forged.resources,
        &forged.events,
    ))
    .unwrap();
    let error = shared().restore_checkpoint(source, forged).err().unwrap();
    assert!(
        error.contains("field") || error.contains("settled"),
        "{error}"
    );
}
#[test]
fn independent_planners_are_explicitly_mutually_exclusive() {
    let mut b = shared();
    assert!(b.add_plugin(PhysicsNavigationBudgeted2dPlugin).is_err());
    let mut b = builder().unwrap();
    b.add_plugin(RuntimeJobsPlugin::default()).unwrap();
    b.add_plugin(PhysicsNavigationBudgeted2dPlugin).unwrap();
    assert!(b.add_plugin(PhysicsNavigationShared2dPlugin).is_err());
}
#[test]
fn zero_time_request_replacement_does_not_admit_or_extract() {
    let mut run = shared().build(pair(), 4).unwrap();
    run.step(InputState::default()).unwrap();
    let old = inspect_navigation_shared2d(run.world()).unwrap();
    let changed = run
        .edited_candidate(|world| {
            move_navigation2d_to(world, ACTOR, [5.5, 4.5])?;
            Ok(())
        })
        .unwrap();
    let new = inspect_navigation_shared2d(changed.world()).unwrap();
    assert_eq!(old.field_submissions, new.field_submissions);
    assert_eq!(old.extractions, new.extractions);
    assert_eq!(new.subscribers, 1);
    let saved = changed.checkpoint().unwrap();
    assert_eq!(
        saved,
        changed
            .edited_candidate(|_| Ok(()))
            .unwrap()
            .checkpoint()
            .unwrap()
    );
}

#[test]
fn inactive_member_retains_binding_while_its_active_grid_finishes_work() {
    let mut b = shared();
    b.add_plugin(engine_core::activation::ActivationPlugin)
        .unwrap();
    let mut run = b.build(scene([6.5, 4.5]), 6).unwrap();
    run.step(InputState::default()).unwrap();
    run = run
        .edited_candidate(|world| world.set_entity_active(ACTOR, false))
        .unwrap();
    for _ in 0..8 {
        run.step(InputState::default()).unwrap();
    }
    let stats = inspect_navigation_shared2d(run.world()).unwrap();
    assert_eq!(stats.completed_field_jobs, 1);
    assert_eq!(stats.extractions, 0);
    assert_eq!(stats.subscribers, 1);
    assert_eq!(state(&run).status, NavigationStatus2d::Pending);
    run = run
        .edited_candidate(|world| world.set_entity_active(ACTOR, true))
        .unwrap();
    run.step(InputState::default()).unwrap();
    assert_eq!(
        inspect_navigation_shared2d(run.world())
            .unwrap()
            .extractions,
        1
    );
    assert!(state(&run).route.is_some());
}
#[test]
fn a_ready_shared_field_limits_result_extractions_across_many_members() {
    let mut source = scene([6.5, 4.5]);
    for entity in source.entities.values_mut() {
        if let Some(collider) = entity.components.get_mut(COLLIDER2D) {
            collider["memberships"] = json!(2);
        }
    }
    let actor = source.entities.get_mut(ACTOR).unwrap();
    actor.components.get_mut(COLLIDER2D).unwrap()["memberships"] = json!(1);
    actor.components.get_mut(COLLIDER2D).unwrap()["filter"] = json!(2);
    let template = source.entities[ACTOR].clone();
    for index in 1..6 {
        let id = format!("d2d20000-0000-4000-8000-{:012x}", index + 10);
        let mut actor = template.clone();
        actor.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
            json!([1.5, 1.5 + index as f32 * 0.4, 2.]);
        source.entities.insert(id, actor);
    }
    let mut run = shared().build(source, 8).unwrap();
    let mut previous = 0;
    for _ in 0..12 {
        run.step(InputState::default()).unwrap();
        let stats = inspect_navigation_shared2d(run.world()).unwrap();
        assert!(
            stats.extractions - previous <= MAX_NAVIGATION_SHARED_EXTRACTIONS_PER_TICK2D as u64
        );
        assert_eq!(stats.field_submissions, 1);
        previous = stats.extractions;
    }
    assert_eq!(previous, 6);
}
#[test]
fn replacing_the_grid_incarnation_cancels_pending_work_even_with_identical_content() {
    let source = pair();
    let replacement = source.entities[GRID].clone();
    let mut run = shared().build(source, 11).unwrap();
    run.step(InputState::default()).unwrap();
    run = run
        .edited_candidate(|world| {
            world.despawn(GRID)?;
            world.spawn(GRID, replacement)?;
            Ok(())
        })
        .unwrap();
    let stats = inspect_navigation_shared2d(run.world()).unwrap();
    assert_eq!(stats.running_fields, 0);
    assert_eq!(stats.subscribers, 0);
    assert_eq!(stats.field_submissions, 1);
    assert_eq!(state(&run).reason, NavigationReason2d::SourceChanged);
    run.step(InputState::default()).unwrap();
    assert_eq!(
        inspect_navigation_shared2d(run.world())
            .unwrap()
            .field_submissions,
        2
    );
}
#[test]
fn forged_served_route_provenance_cannot_borrow_an_existing_route_certificate() {
    let source = scene([6.5, 4.5]);
    let mut run = shared().build(source, 12).unwrap();
    for _ in 0..8 {
        run.step(InputState::default()).unwrap();
    }
    let before = run.checkpoint().unwrap();
    let mut forged = before.resources[NAVIGATION_SHARED_PLANNING2D].clone();
    forged["routes"][ACTOR]["source"]["goal"] = json!([5.5, 4.5]);
    let error = run
        .replace_resources(std::collections::BTreeMap::from([(
            NAVIGATION_SHARED_PLANNING2D.into(),
            forged,
        )]))
        .err()
        .unwrap();
    assert!(error.contains("route"), "{error}");
    assert_eq!(run.checkpoint().unwrap(), before);
}

#[test]
fn release_cleans_served_route_provenance_before_reconciliation() {
    let source = scene([6.5, 4.5]);
    let mut run = shared().build(source.clone(), 13).unwrap();
    for _ in 0..8 {
        run.step(InputState::default()).unwrap();
    }
    assert_eq!(
        inspect_navigation_shared2d(run.world())
            .unwrap()
            .published_routes,
        1
    );
    run = run
        .edited_candidate(|world| {
            release_navigation2d(world, ACTOR)?;
            assert_eq!(
                inspect_navigation_shared2d(world).unwrap().published_routes,
                0
            );
            Ok(())
        })
        .unwrap();
    let saved = run.checkpoint().unwrap();
    assert_eq!(
        shared()
            .restore_checkpoint(source, saved.clone())
            .unwrap()
            .checkpoint()
            .unwrap(),
        saved
    );
}
