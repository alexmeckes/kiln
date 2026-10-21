//! Bounded shared-destination physical and complete-save proof on native/Wasm.
#[allow(dead_code)]
#[path = "navigation2d.rs"]
mod synchronous;

use engine_core::{
    Engine, EngineBuilder, InputState, Transform,
    jobs::{JobLimits, RUNTIME_JOBS, RuntimeJobsPlugin},
};
use engine_features::{GRID_MAP, GridMap, NavigationGrid2d, route_navigation2d};
use engine_model::Scene;
use engine_physics2d::*;
use serde_json::{Value, json};

pub use synchronous::{ACTOR, GRID};
const SECOND: &str = "d2d30000-0000-4000-8000-000000000004";
const OTHER_GRID: &str = "d2d30000-0000-4000-8000-000000000005";
const WIDTH: usize = 32;
const HEIGHT: usize = 16;
const CONTINUATION_TICKS: u32 = 96;
const CASES: [&str; 13] = [
    "submitted",
    "running",
    "publication_pending",
    "pause",
    "cancel",
    "first_subscriber_removed",
    "map_changed",
    "goal_mismatch",
    "profile_mismatch",
    "map_mismatch",
    "capacity",
    "unreachable",
    "field_eviction",
];

fn builder(max_jobs: usize) -> Result<EngineBuilder, String> {
    let mut builder = synchronous::builder()?;
    builder.add_plugin(RuntimeJobsPlugin {
        limits: JobLimits {
            max_jobs,
            work_units_per_tick: 1,
            max_job_bytes: 512 * 1024,
            max_total_bytes: 4 * 1024 * 1024,
        },
    })?;
    builder.add_plugin(PhysicsNavigationShared2dPlugin)?;
    builder.enable_player_controls("fixture.pause")?;
    Ok(builder)
}
fn scene(kind: &str) -> Scene {
    let mut source = synchronous::scene([6.5, 4.5]);
    let mut costs = vec![1; WIDTH * HEIGHT];
    for row in 0..4 {
        costs[row * WIDTH + 3] = 0;
    }
    // Weighted entered-cell costs remain positive. The field visits a genuine
    // multi-unit grid even though the physical walk is short.
    for row in [4, 5] {
        costs[row * WIDTH + 6] = 1000;
    }
    if kind == "unreachable" {
        // The reverse search must explore >256 goal-side cells before proving
        // that both start-side followers are disconnected. Isolating only the
        // goal would finish in one unit and would not test worked saves.
        for row in 0..HEIGHT {
            costs[row * WIDTH + 3] = 0;
        }
    }
    source.entities.get_mut(GRID).unwrap().components.insert(
        GRID_MAP.into(),
        json!(GridMap {
            width: WIDTH as u16,
            height: HEIGHT as u16,
            costs
        }),
    );
    source
        .entities
        .get_mut(synchronous::WALL)
        .unwrap()
        .components
        .get_mut(COLLIDER2D)
        .unwrap()["memberships"] = json!(2);
    let actor = source.entities.get_mut(ACTOR).unwrap();
    actor.components.get_mut(NAVIGATION_AGENT2D).unwrap()["speed"] = json!(12.);
    actor.components.get_mut(COLLIDER2D).unwrap()["memberships"] = json!(1);
    actor.components.get_mut(COLLIDER2D).unwrap()["filter"] = json!(2);
    let mut second = actor.clone();
    second.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
        json!([1.5, 2.5, 2.]);
    if kind == "goal_mismatch" || kind == "capacity" {
        second.components.get_mut(NAVIGATION_AGENT2D).unwrap()["destination"] = json!([6.5, 5.5]);
    }
    if kind == "profile_mismatch" {
        second.components.get_mut("engine.transform3d@1").unwrap()["scale"] =
            json!([0.3, 0.3, 0.3]);
    }
    if kind == "map_mismatch" {
        source
            .entities
            .insert(OTHER_GRID.into(), source.entities[GRID].clone());
        second.components.get_mut(NAVIGATION_AGENT2D).unwrap()["grid"] = json!(OTHER_GRID);
    }
    source.entities.insert(SECOND.into(), second);
    if kind == "field_eviction" {
        let template = source.entities[ACTOR].clone();
        for index in 0..9 {
            let owner = match index {
                0 => ACTOR.to_string(),
                1 => SECOND.to_string(),
                _ => format!("d2d30000-0000-4000-8000-{:012x}", index + 10),
            };
            let mut actor = template.clone();
            actor.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
                json!([1.5, 1.5 + index as f32 * 0.2, 2.]);
            actor.components.get_mut(NAVIGATION_AGENT2D).unwrap()["destination"] =
                json!([6.1 + index as f32 * 0.1, 4.5]);
            source.entities.insert(owner, actor);
        }
    }
    source
}
fn observe(run: &Engine) -> Result<Value, String> {
    Ok(
        json!({"snapshot":run.snapshot()?,"checkpoint":run.checkpoint()?,"jobs":run.world().resource_json(RUNTIME_JOBS)?,"shared":inspect_navigation_shared2d(run.world()).ok_or("Missing shared observation")?}),
    )
}
fn stopped_pending(run: &Engine) -> Result<(), String> {
    for owner in [ACTOR, SECOND] {
        let state = run.world().get::<NavigationAgentState2d>(owner).unwrap();
        if state.status != NavigationStatus2d::Pending
            || state.route.is_some()
            || !inspect_navigation2d_request(run.world(), owner)?.pending
            || run
                .world()
                .get::<TopDownMotor2d>(owner)
                .unwrap()
                .desired_velocity
                != [0.; 2]
            || state
                .last_motion
                .as_ref()
                .is_some_and(|motion| motion.applied_translation != [0.; 2])
        {
            return Err("Shared planning exposed a route or moved a pending follower".into());
        }
    }
    Ok(())
}
fn oracle(run: &Engine, owner: &str) -> Result<(), String> {
    let state = run.world().get::<NavigationAgentState2d>(owner).unwrap();
    let actual = state
        .route
        .as_ref()
        .ok_or("Shared follower has no result")?;
    let grid = &run.world().get::<NavigationAgent2d>(owner).unwrap().grid;
    let expected = route_navigation2d(
        run.world().get::<GridMap>(grid).unwrap(),
        run.world().get::<NavigationGrid2d>(grid).unwrap(),
        &actual.query,
    )?;
    if actual.status != expected.status
        || actual.route.as_ref().map(|r| r.cost) != expected.route.as_ref().map(|r| r.cost)
    {
        return Err("Shared route differs from legacy optimal cost/status".into());
    }
    if actual.route.as_ref().is_some_and(|route| {
        route.waypoints.first() != Some(&actual.query.start)
            || route.waypoints.last() != Some(&actual.query.goal)
    }) {
        return Err("Shared route changed exact physical endpoints".into());
    }
    Ok(())
}

pub fn run() -> Result<Value, String> {
    let mut trials = Vec::new();
    let mut metrics = Vec::new();
    for kind in CASES {
        let source = scene(kind);
        let max_jobs = if kind == "capacity" { 1 } else { 64 };
        let mut run = builder(max_jobs)?.build(source.clone(), 19)?;
        run.step(InputState::default())?;
        stopped_pending(&run)?;
        let submitted = observe(&run)?;
        let expected_groups = if kind == "field_eviction" {
            4
        } else if ["goal_mismatch", "profile_mismatch", "map_mismatch"].contains(&kind) {
            2
        } else {
            1
        };
        if inspect_navigation_shared2d(run.world())
            .unwrap()
            .field_submissions
            != expected_groups
        {
            return Err(format!(
                "Shared {kind} did not separate/group captured identities"
            ));
        }
        if kind != "submitted" {
            run.step(InputState::default())?;
            stopped_pending(&run)?;
            if !run.world().resource_json(RUNTIME_JOBS)?["entries"]
                .as_object()
                .unwrap()
                .values()
                .any(|record| {
                    record["state"]["status"] == "running"
                        && record["work_units"].as_u64().is_some_and(|work| work > 0)
                })
            {
                return Err(format!(
                    "Shared {kind} missed genuine worked search progress"
                ));
            }
        }
        if kind == "publication_pending" {
            let mut found = false;
            for _ in 0..8 {
                let queue = run.world().resource_json(RUNTIME_JOBS)?;
                if queue["entries"]
                    .as_object()
                    .unwrap()
                    .values()
                    .any(|record| record["state"]["status"] == "pending")
                {
                    found = true;
                    break;
                }
                run.step(InputState::default())?;
                stopped_pending(&run)?;
            }
            if !found {
                return Err("Shared fixture missed unpublished ready field".into());
            }
        }
        if kind == "capacity" {
            let second = run.world().get::<NavigationAgentState2d>(SECOND).unwrap();
            if second.reason != NavigationReason2d::QueueCapacity || second.route.is_some() {
                return Err("Shared capacity waiter did not stop".into());
            }
        }
        match kind {
            "pause" => {
                run.set_player_paused(true)?;
                let before = run.world().resource_json(RUNTIME_JOBS)?;
                for _ in 0..3 {
                    run.step(InputState::default())?;
                }
                if run.world().resource_json(RUNTIME_JOBS)? != before {
                    return Err("Shared pause advanced search/publication".into());
                }
                stopped_pending(&run)?;
            }
            "cancel" => {
                run =
                    run.edited_candidate(|world| cancel_navigation2d(world, ACTOR).map(|_| ()))?;
            }
            "first_subscriber_removed" => {
                run = run.edited_candidate(|world| world.despawn(ACTOR).map(|_| ()))?;
            }
            "map_changed" => {
                run = run.edited_candidate(|world| {
                    let mut map = world.get::<GridMap>(GRID).unwrap().clone();
                    map.costs[4 * WIDTH + 3] = 0;
                    world.insert(GRID, map)
                })?;
            }
            _ => {}
        }
        let midpoint = observe(&run)?;
        let checkpoint =
            serde_json::from_value(midpoint["checkpoint"].clone()).map_err(|e| e.to_string())?;
        let mut restored = builder(max_jobs)?.restore_checkpoint(source.clone(), checkpoint)?;
        if observe(&run)? != observe(&restored)? {
            return Err(format!(
                "Shared {kind} changed complete midpoint on restore"
            ));
        }
        let reconciled = run.edited_candidate(|_| Ok(()))?;
        if reconciled.checkpoint()? != run.checkpoint()? {
            return Err(format!(
                "Shared {kind} no-op reconciliation changed checkpoint"
            ));
        }
        if kind == "pause" {
            run.set_player_paused(false)?;
            restored.set_player_paused(false)?;
        }
        let mut samples = Vec::new();
        for _ in 0..CONTINUATION_TICKS {
            run.step(InputState::default())?;
            restored.step(InputState::default())?;
            let sample = observe(&run)?;
            if sample != observe(&restored)? {
                return Err(format!(
                    "Shared {kind} complete restored continuation differs at tick{}",
                    run.world().tick()
                ));
            }
            // Emit complete authoritative state at every fixed boundary. Node
            // compares these samples exactly, including the full solver bytes.
            samples.push(sample);
        }
        let owners: Vec<_> = source
            .entities
            .iter()
            .filter(|(_, entity)| entity.components.contains_key(NAVIGATION_AGENT2D))
            .map(|(owner, _)| owner.as_str())
            .collect();
        for owner in owners {
            if owner == ACTOR && kind == "first_subscriber_removed" {
                if run.world().get::<NavigationAgentState2d>(owner).is_some() {
                    return Err("Removed first subscriber retained state".into());
                }
                continue;
            }
            let state = run.world().get::<NavigationAgentState2d>(owner).unwrap();
            let expected = if owner == ACTOR && kind == "cancel" {
                NavigationStatus2d::Idle
            } else if kind == "unreachable" {
                NavigationStatus2d::Unreachable
            } else {
                NavigationStatus2d::Arrived
            };
            if state.status != expected {
                return Err(format!(
                    "Shared {kind} {owner} expected {expected:?}, got {state:?}"
                ));
            }
            if expected != NavigationStatus2d::Idle {
                oracle(&run, owner)?;
            }
            if state.last_motion.as_ref().unwrap().applied_translation != [0.; 2] {
                return Err("Completed shared follower left motion".into());
            }
        }
        let stats = inspect_navigation_shared2d(run.world()).unwrap();
        if kind == "field_eviction"
            && (stats.field_submissions != 9
                || stats.completed_field_jobs != 9
                || stats.extractions != 9
                || stats.completed_fields > 8)
        {
            return Err(
                "More-than-eight unrelated fields did not complete through eviction".into(),
            );
        }
        if ["cancel", "first_subscriber_removed"].contains(&kind)
            && (stats.field_submissions != 1 || stats.completed_field_jobs != 1)
        {
            return Err(
                "First subscriber removal restarted/cancelled surviving shared field".into(),
            );
        }
        if kind == "cancel"
            && run.world().get::<Transform>(ACTOR).unwrap().translation != [1.5, 1.5, 2.]
        {
            return Err("Cancelled pending subscriber moved".into());
        }
        if !run.world().resource_json(RUNTIME_JOBS)?["entries"]
            .as_object()
            .unwrap()
            .is_empty()
        {
            return Err("Shared fixture leaked a job receipt".into());
        }
        let all_ready = observe(&run)?;
        let mut ready_restored =
            builder(max_jobs)?.restore_checkpoint(source.clone(), run.checkpoint()?)?;
        if observe(&ready_restored)? != all_ready {
            return Err(format!(
                "Shared {kind} served-route provenance changed on restore"
            ));
        }
        let mut ready_samples = Vec::new();
        for _ in 0..4 {
            run.step(InputState::default())?;
            ready_restored.step(InputState::default())?;
            let sample = observe(&run)?;
            if sample != observe(&ready_restored)? {
                return Err(format!("Shared {kind} served-route continuation differs"));
            }
            ready_samples.push(sample);
        }
        metrics.push(json!({"kind":kind,"max_jobs":max_jobs,"checkpoint_tick":midpoint["snapshot"]["tick"],"restored_ticks":CONTINUATION_TICKS,"final_shared":stats,"secondary_position":run.world().get::<Transform>(SECOND).unwrap().translation,"complete_checkpoint_continuation":true}));
        trials.push(json!({"kind":kind,"submitted":submitted,"midpoint":midpoint,"restored_ticks":CONTINUATION_TICKS,"samples":samples,"all_ready":all_ready,"ready_samples":ready_samples}));
    }
    Ok(
        json!({"assertions":["same_goal_one_field","weighted_optimal_cost_status","exact_endpoints","stopped_pending_intent","submitted_running_ready_saves","pause_no_work","cancel_one_subscriber","remove_first_subscriber_others_continue","changed_map_replacement","goal_map_profile_separation","queue_pressure_stopped_waiter","unreachable","real_rapier_arrival","more_than_eight_unrelated_fields_evict","served_route_provenance_restore","every_tick_complete_native_wasm_state","every_tick_exact_restored_continuation","zero_delta_no_work","acknowledged_queue_empty"],"metrics":metrics,"trials":trials}),
    )
}
