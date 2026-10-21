//! Physical followers wait for captured jobs, then consume ordinary motor receipts.
#[allow(dead_code)]
#[path = "navigation2d.rs"]
mod synchronous;

use engine_core::{
    Engine, EngineBuilder, InputState, Transform,
    jobs::{JobLimits, RUNTIME_JOBS, RuntimeJobsPlugin},
};
use engine_features::{GridMap, NavigationGrid2d, route_navigation2d};
use engine_model::Scene;
use engine_physics2d::*;
use serde_json::{Value, json};

pub use synchronous::{ACTOR, GRID};
const SECOND: &str = "d2d20000-0000-4000-8000-000000000004";
const WIDTH: usize = 32;
const HEIGHT: usize = 16;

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
    builder.add_plugin(PhysicsNavigationBudgeted2dPlugin)?;
    builder.enable_player_controls("fixture.pause")?;
    Ok(builder)
}

pub fn scene() -> Scene {
    let mut source = synchronous::scene([6.5, 4.5]);
    let mut costs = vec![1; WIDTH * HEIGHT];
    for row in 0..4 {
        costs[row * WIDTH + 3] = 0;
    }
    // Nearby physical destinations keep the continuation short. Expensive entry
    // weights make Dijkstra visit more than one work unit's worth of other cells.
    for row in [4, 5] {
        costs[row * WIDTH + 6] = 1000;
    }
    source.entities.get_mut(GRID).unwrap().components.insert(
        engine_features::GRID_MAP.into(),
        json!(GridMap {
            width: WIDTH as u16,
            height: HEIGHT as u16,
            costs,
        }),
    );
    source
}

fn pending(run: &Engine) -> Result<(), String> {
    let state = synchronous::state(run);
    if state.status != NavigationStatus2d::Pending
        || state.route.is_some()
        || !inspect_navigation2d_request(run.world(), ACTOR)?.pending
        || run.world().get::<Transform>(ACTOR).unwrap().translation != [1.5, 1.5, 2.]
        || run
            .world()
            .get::<TopDownMotor2d>(ACTOR)
            .unwrap()
            .desired_velocity
            != [0.; 2]
    {
        return Err("Budgeted planning moved, exposed a route, or lost pending identity".into());
    }
    Ok(())
}

fn observe(run: &Engine) -> Result<Value, String> {
    Ok(json!({
        "snapshot":run.snapshot()?,"checkpoint":run.checkpoint()?,
        "jobs":run.world().resource_json(RUNTIME_JOBS)?
    }))
}

fn check_oracle(run: &Engine, owner: &str) -> Result<(), String> {
    let state = run.world().get::<NavigationAgentState2d>(owner).unwrap();
    let Some(route) = &state.route else {
        return Err("Budgeted physical follower did not publish a route".into());
    };
    let expected = route_navigation2d(
        run.world().get::<GridMap>(GRID).unwrap(),
        run.world().get::<NavigationGrid2d>(GRID).unwrap(),
        &route.query,
    )?;
    if *route != expected {
        return Err("Budgeted follower route differs from synchronous exact oracle".into());
    }
    Ok(())
}

pub fn run() -> Result<Value, String> {
    let mut trials = Vec::new();
    let mut metrics = Vec::new();
    for kind in [
        "arrival",
        "goal_changed",
        "map_changed",
        "cancel",
        "owner_removed",
        "pause",
        "publication_pending",
        "unreachable",
        "capacity",
    ] {
        let mut source = scene();
        let max_jobs = if kind == "capacity" { 1 } else { 64 };
        if kind == "unreachable" {
            let costs = &mut source
                .entities
                .get_mut(GRID)
                .unwrap()
                .components
                .get_mut(engine_features::GRID_MAP)
                .unwrap()["costs"];
            // Isolate the clear goal center while leaving the larger source
            // connected, so unreachable also retains genuine partial progress.
            for [column, row] in [[5, 4], [7, 4], [6, 3], [6, 5]] {
                costs[row * WIDTH + column] = json!(0);
            }
        }
        if kind == "capacity" {
            let mut second = source.entities[ACTOR].clone();
            second.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
                json!([1.5, 5.5, 2.]);
            second.components.get_mut(NAVIGATION_AGENT2D).unwrap()["destination"] =
                json!([6.5, 5.5]);
            source.entities.insert(SECOND.into(), second);
        }
        let mut run = builder(max_jobs)?.build(source.clone(), 19)?;
        run.advance(2, InputState::default())?;
        pending(&run)?;
        if kind == "capacity" {
            let second = run.world().get::<NavigationAgentState2d>(SECOND).unwrap();
            if second.status != NavigationStatus2d::Pending
                || second.reason != NavigationReason2d::QueueCapacity
                || second.route.is_some()
                || second.last_motion.as_ref().unwrap().applied_translation != [0.; 2]
                || run.world().resource_json(RUNTIME_JOBS)?["entries"]
                    .as_object()
                    .unwrap()
                    .len()
                    != 1
            {
                return Err("Budgeted fixture did not exercise a stopped capacity waiter".into());
            }
        }
        let before_edit = observe(&run)?;
        if !before_edit["jobs"]["entries"]
            .as_object()
            .unwrap()
            .values()
            .any(|record| {
                record["state"]["status"] == "running"
                    && record["work_units"].as_u64().is_some_and(|units| units > 0)
            })
        {
            return Err(format!(
                "Budgeted {kind} fixture did not retain worked partial search progress"
            ));
        }
        match kind {
            "goal_changed" => {
                run = run.edited_candidate(|world| {
                    move_navigation2d_to(world, ACTOR, [6.5, 5.5]).map(|_| ())
                })?;
            }
            "map_changed" => {
                run = run.edited_candidate(|world| {
                    let mut map = world.get::<GridMap>(GRID).unwrap().clone();
                    map.costs[4 * WIDTH + 3] = 0;
                    world.insert(GRID, map)
                })?;
            }
            "cancel" => {
                run =
                    run.edited_candidate(|world| cancel_navigation2d(world, ACTOR).map(|_| ()))?;
            }
            "owner_removed" => {
                run = run.edited_candidate(|world| world.despawn(ACTOR).map(|_| ()))?;
            }
            "pause" => {
                run.set_player_paused(true)?;
                let queue = run.world().resource_json(RUNTIME_JOBS)?;
                for _ in 0..4 {
                    run.step(InputState::default())?;
                }
                if run.world().resource_json(RUNTIME_JOBS)? != queue {
                    return Err("Paused budgeted follower advanced captured computation".into());
                }
                pending(&run)?;
            }
            "publication_pending" => {
                let mut found = false;
                for _ in 0..20 {
                    let queue = run.world().resource_json(RUNTIME_JOBS)?;
                    if queue["entries"].as_object().is_some_and(|entries| {
                        entries
                            .values()
                            .any(|record| record["state"]["status"] == "pending")
                    }) {
                        found = true;
                        break;
                    }
                    run.step(InputState::default())?;
                    pending(&run)?;
                }
                if !found {
                    return Err(
                        "Budgeted fixture never observed output waiting for publication".into(),
                    );
                }
            }
            _ => {}
        }
        let midpoint = observe(&run)?;
        let checkpoint = serde_json::from_value(midpoint["checkpoint"].clone())
            .map_err(|error| error.to_string())?;
        let mut restored = builder(max_jobs)?.restore_checkpoint(source, checkpoint)?;
        if run.snapshot()? != restored.snapshot()? || run.checkpoint()? != restored.checkpoint()? {
            return Err(format!("Budgeted {kind} checkpoint changed on restore"));
        }
        let reconciled = run.edited_candidate(|_| Ok(()))?;
        if reconciled.checkpoint()? != run.checkpoint()? {
            return Err(format!(
                "Budgeted {kind} no-op admission changed complete checkpoint"
            ));
        }
        if kind == "pause" {
            run.set_player_paused(false)?;
            restored.set_player_paused(false)?;
        }
        let mut first_route = None;
        for _ in 0..240 {
            run.step(InputState::default())?;
            restored.step(InputState::default())?;
            if run.snapshot()? != restored.snapshot()?
                || run.checkpoint()? != restored.checkpoint()?
            {
                return Err(format!(
                    "Budgeted {kind} complete restored continuation differs"
                ));
            }
            if kind != "owner_removed"
                && first_route.is_none()
                && synchronous::state(&run).route.is_some()
            {
                check_oracle(&run, ACTOR)?;
                first_route = Some(observe(&run)?);
            }
        }
        if kind == "owner_removed" {
            if run.world().get::<NavigationAgentState2d>(ACTOR).is_some() {
                return Err("Expired budgeted owner retained navigation state".into());
            }
        } else {
            let state = synchronous::state(&run);
            let expected = match kind {
                "cancel" => NavigationStatus2d::Idle,
                "unreachable" => NavigationStatus2d::Unreachable,
                _ => NavigationStatus2d::Arrived,
            };
            if state.status != expected {
                return Err(format!(
                    "Budgeted {kind} expected {expected:?}, got {state:?}"
                ));
            }
            if kind == "goal_changed" && state.route.as_ref().unwrap().query.goal != [6.5, 5.5] {
                return Err("Budgeted stale goal result reached movement".into());
            }
            if kind == "cancel"
                && run.world().get::<Transform>(ACTOR).unwrap().translation != [1.5, 1.5, 2.]
            {
                return Err("Cancelled pending follower moved".into());
            }
            if kind != "cancel" {
                check_oracle(&run, ACTOR)?;
            }
        }
        if kind == "capacity" {
            let second = run.world().get::<NavigationAgentState2d>(SECOND).unwrap();
            if second.status != NavigationStatus2d::Arrived || second.replan_count != 0 {
                return Err(
                    "Budgeted capacity waiter failed to arrive without replan charges".into(),
                );
            }
            check_oracle(&run, SECOND)?;
        }
        if !run.world().resource_json(RUNTIME_JOBS)?["entries"]
            .as_object()
            .ok_or("Missing captured queue entries")?
            .is_empty()
        {
            return Err(format!("Budgeted {kind} leaked an unacknowledged job"));
        }
        let midpoint_entries = midpoint["jobs"]["entries"].as_object().unwrap();
        let midpoint_job_work_units: u64 = midpoint_entries
            .values()
            .filter_map(|record| record["work_units"].as_u64())
            .sum();
        let midpoint_job_phases: Vec<_> = midpoint_entries
            .values()
            .map(|record| record["state"]["status"].clone())
            .collect();
        metrics.push(json!({
            "kind":kind,"checkpoint_tick":midpoint["snapshot"]["tick"],
            "checkpoint_jobs":midpoint_entries.len(),
            "max_jobs":max_jobs,
            "checkpoint_job_phases":midpoint_job_phases,
            "checkpoint_job_work_units":midpoint_job_work_units,
            "first_route_tick":first_route.as_ref().map(|sample: &Value| &sample["snapshot"]["tick"]),
            "final_tick":run.world().tick(),"restored_ticks":240,
            "final_status":run.world().get::<NavigationAgentState2d>(ACTOR).map(|state| state.status),
            "final_position":run.world().get::<Transform>(ACTOR).map(|transform| transform.translation),
            "secondary_status":run.world().get::<NavigationAgentState2d>(SECOND).map(|state| state.status),
            "secondary_position":run.world().get::<Transform>(SECOND).map(|transform| transform.translation),
            "final_jobs":0,"complete_checkpoint_continuation":true
        }));
        trials.push(json!({
            "kind":kind,"before_edit":before_edit,"midpoint":midpoint,
            "first_route":first_route,"restored_ticks":240,"final":observe(&run)?
        }));
    }
    Ok(json!({
        "assertions":["pending_no_movement","goal_replacement","map_replacement","pending_cancel","owner_expiry","pause_no_work","exact_running_restore","exact_pending_publication_restore","zero_delta_no_work","synchronous_route_equivalence","physical_arrival","unreachable_result","multi_owner_capacity_wait_restore","complete_solver_continuation","acknowledged_queue_empty"],
        "metrics":metrics,"trials":trials
    }))
}
