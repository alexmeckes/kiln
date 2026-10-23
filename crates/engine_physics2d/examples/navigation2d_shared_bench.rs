//! Same-process complete Engine::step measurements of three physical planners.
use engine_core::{
    EngineBuilder, InputState, Transform,
    jobs::{JobLimits, RUNTIME_JOBS, RuntimeJobsPlugin},
};
use engine_features::{
    FeaturesPlugin, GRID_MAP, GridMap, NAVIGATION_GRID2D, NavigationGrid2d,
    NavigationRouteResult2d, prepare_navigation_grid2d, route_navigation2d,
};
use engine_model::{EntityDef, Scene};
use engine_physics2d::*;
use serde_json::{Value, json};
use std::{collections::BTreeMap, hint::black_box, time::Instant};

const GRID: &str = "d2d31000-0000-4000-8000-000000000000";
const MODES: [&str; 3] = ["synchronous", "individual", "shared"];
fn id(index: usize) -> String {
    format!("d2d31000-0000-4000-8000-{:012x}", index + 1)
}

fn scene(size: usize, requests: usize, kind: &str, goals: &str) -> Scene {
    let mut costs = vec![1; size * size];
    if kind == "weighted" {
        for row in 0..size {
            for column in 0..size {
                costs[row * size + column] = 1 + ((row * 17 + column * 11) % 19) as u16;
            }
        }
    } else if kind == "unreachable" {
        for row in 0..size {
            costs[row * size + size / 2] = 0;
        }
    }
    let mut entities = BTreeMap::from([(
        GRID.into(),
        EntityDef {
            label: "Explicit shared-destination benchmark grid".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    GRID_MAP.into(),
                    json!(GridMap {
                        width: size as u16,
                        height: size as u16,
                        costs
                    }),
                ),
                (
                    NAVIGATION_GRID2D.into(),
                    json!(NavigationGrid2d {
                        origin: [0.; 2],
                        cell_size: [1.; 2]
                    }),
                ),
            ]),
        },
    )]);
    for index in 0..requests {
        let rows = size - 2;
        let start = [1.5 + (index / rows) as f32, 1.5 + (index % rows) as f32];
        let goal = if goals == "shared" {
            [size as f32 - 1.5; 2]
        } else {
            [
                size as f32 - 1.5 - (index / rows) as f32,
                1.5 + (index % rows) as f32,
            ]
        };
        entities.insert(
            id(index),
            EntityDef {
                label: format!("Shared benchmark physical request {index}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [start[0], start[1], 0.],
                            scale: [0.4; 3],
                            ..Default::default()
                        }),
                    ),
                    (
                        RIGID_BODY2D.into(),
                        json!(RigidBody2d {
                            kind: BodyKind2d::Kinematic,
                            lock_rotation: true,
                            ..Default::default()
                        }),
                    ),
                    (
                        COLLIDER2D.into(),
                        json!(Collider2d {
                            shape: ColliderShape2d::Circle,
                            memberships: 1,
                            filter: 2,
                            ..Default::default()
                        }),
                    ),
                    (
                        TOP_DOWN_CONTROLLER2D.into(),
                        json!(TopDownController2d::default()),
                    ),
                    (TOP_DOWN_MOTOR2D.into(), json!(TopDownMotor2d::default())),
                    (
                        NAVIGATION_AGENT2D.into(),
                        json!(NavigationAgent2d {
                            grid: GRID.into(),
                            destination: Some(goal),
                            speed: 0.01,
                            arrival_radius: 0.001,
                            blocked_timeout_ticks: 3600,
                            replan_interval_ticks: 3600,
                            max_replans: 0,
                            ..Default::default()
                        }),
                    ),
                ]),
            },
        );
    }
    Scene {
        schema_version: 1,
        id: "d2d32000-0000-4000-8000-000000000000".into(),
        label: "Shared destinations complete CPU tick benchmark".into(),
        entities,
    }
}

fn builder(mode: &str, quota: u32) -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(Physics2dPlugin)?;
    builder.add_plugin(FeaturesPlugin)?;
    builder.add_plugin(PhysicsNavigation2dPlugin)?;
    if mode != "synchronous" {
        builder.add_plugin(RuntimeJobsPlugin {
            limits: JobLimits {
                work_units_per_tick: quota,
                max_job_bytes: 512 * 1024,
                max_total_bytes: 4 * 1024 * 1024,
                ..Default::default()
            },
        })?;
        if mode == "shared" {
            builder.add_plugin(PhysicsNavigationShared2dPlugin)?;
        } else {
            builder.add_plugin(PhysicsNavigationBudgeted2dPlugin)?;
        }
    }
    Ok(builder)
}

/// Tied optimal paths are allowed across algorithms. Check physical clearance,
/// endpoints, adjacency and actual entered weights as well as the legacy cost.
fn check_route(
    map: &GridMap,
    frame: &NavigationGrid2d,
    actual: &NavigationRouteResult2d,
) -> Result<(), String> {
    let oracle = route_navigation2d(map, frame, &actual.query)?;
    // These bounded benchmark layouts intentionally exclude the 512-cell tie
    // boundary. Pure field tests cover routes whose equally optimal geometry
    // reaches that bound differently; such a case is not a fair status oracle.
    if actual.status == engine_features::NavigationRouteStatus2d::RouteLimit
        || oracle.status == engine_features::NavigationRouteStatus2d::RouteLimit
    {
        return Err("Benchmark workload unexpectedly crossed the route-limit tie boundary".into());
    }
    if actual.status != oracle.status
        || actual.route.as_ref().map(|r| r.cost) != oracle.route.as_ref().map(|r| r.cost)
    {
        return Err("Shared benchmark differs from legacy optimal status/cost".into());
    }
    if let Some(route) = &actual.route {
        let eligible = prepare_navigation_grid2d(
            map,
            frame,
            &actual.query.profile,
            &actual.query.excluded_cells,
        )?
        .inspect()
        .eligible_cells;
        if route.waypoints.first() != Some(&actual.query.start)
            || route.waypoints.last() != Some(&actual.query.goal)
            || route.cells.iter().any(|cell| !eligible.contains(cell))
            || route
                .cells
                .windows(2)
                .any(|pair| pair[0][0].abs_diff(pair[1][0]) + pair[0][1].abs_diff(pair[1][1]) != 1)
            || route
                .cells
                .iter()
                .skip(1)
                .map(|cell| {
                    u32::from(
                        map.costs
                            [usize::from(cell[1]) * usize::from(map.width) + usize::from(cell[0])],
                    )
                })
                .sum::<u32>()
                != route.cost
        {
            return Err(
                "Shared benchmark route has invalid endpoints, clearance or entered-cell cost"
                    .into(),
            );
        }
    }
    Ok(())
}

fn trial(
    source: &Scene,
    requests: usize,
    mode: &str,
    quota: u32,
    horizon: Option<usize>,
) -> Result<Value, String> {
    let started = Instant::now();
    let mut run = builder(mode, quota)?.build(source.clone(), 19)?;
    let admission_ms = started.elapsed().as_secs_f64() * 1000.;
    let mut tick_ms = Vec::new();
    let mut completion_ticks = BTreeMap::new();
    let mut routes = BTreeMap::new();
    let mut job_work: BTreeMap<String, u64> = BTreeMap::new();
    let mut peak_capacity_waiters = 0;
    let mut capacity_waiter_ticks = 0;
    let mut peak_groups = 0;
    let mut planning_ticks = None;
    let mut time_to_all_results_ms = None;
    for _ in 0..100_000 {
        let started = Instant::now();
        run.step(InputState::default())?;
        tick_ms.push(started.elapsed().as_secs_f64() * 1000.);
        // All validation and inspection deliberately happen outside tick timing.
        if mode != "synchronous" {
            let jobs = run.world().resource_json(RUNTIME_JOBS)?;
            for (ticket, record) in jobs["entries"].as_object().ok_or("Missing job entries")? {
                let units = record["work_units"]
                    .as_u64()
                    .ok_or("Missing work counter")?;
                job_work
                    .entry(ticket.clone())
                    .and_modify(|previous| *previous = (*previous).max(units))
                    .or_insert(units);
            }
        }
        if mode == "shared" {
            let shared =
                inspect_navigation_shared2d(run.world()).ok_or("Missing shared planner")?;
            peak_groups = peak_groups.max(shared.running_fields + shared.completed_fields);
        }
        let mut capacity_waiters = 0;
        for index in 0..requests {
            let owner = id(index);
            if completion_ticks.contains_key(&owner) {
                continue;
            }
            let state = run.world().get::<NavigationAgentState2d>(&owner).unwrap();
            if state.status == NavigationStatus2d::Pending
                && state.reason == NavigationReason2d::QueueCapacity
            {
                capacity_waiters += 1;
            }
            if let Some(route) = &state.route {
                check_route(
                    run.world().get::<GridMap>(GRID).unwrap(),
                    run.world().get::<NavigationGrid2d>(GRID).unwrap(),
                    route,
                )?;
                completion_ticks.insert(owner.clone(), run.world().tick());
                routes.insert(owner, route.clone());
            }
        }
        peak_capacity_waiters = peak_capacity_waiters.max(capacity_waiters);
        capacity_waiter_ticks += capacity_waiters;
        black_box(run.world());
        if completion_ticks.len() == requests {
            let planning_ticks = *planning_ticks.get_or_insert(tick_ms.len());
            let all_results_ms =
                *time_to_all_results_ms.get_or_insert_with(|| tick_ms.iter().sum::<f64>());
            if horizon.is_some_and(|horizon| tick_ms.len() < horizon) {
                continue;
            }
            let jobs_left = if mode == "synchronous" {
                0
            } else {
                run.world().resource_json(RUNTIME_JOBS)?["entries"]
                    .as_object()
                    .unwrap()
                    .len()
            };
            if jobs_left != 0 {
                return Err("Initial result publication left outstanding jobs".into());
            }
            let shared = inspect_navigation_shared2d(run.world());
            let checkpoint = run.checkpoint()?;
            let checkpoint_bytes = serde_json::to_vec(&checkpoint)
                .map_err(|error| error.to_string())?
                .len();
            let restore_builder = builder(mode, quota)?;
            let restore_started = Instant::now();
            let restored = restore_builder.restore_checkpoint(source.clone(), checkpoint)?;
            let all_ready_restore_ms = restore_started.elapsed().as_secs_f64() * 1000.;
            if restored.checkpoint()? != run.checkpoint()?
                || restored.snapshot()? != run.snapshot()?
            {
                return Err("Benchmark all-ready complete state changed on restore".into());
            }
            return Ok(json!({
                "mode":mode,"quota":if mode == "synchronous" {None} else {Some(quota)},
                "admission_ms":admission_ms,"planning_ticks":planning_ticks,"measured_ticks":tick_ms.len(),
                "time_to_all_results_cpu_tick_ms":all_results_ms,
                "first_tick_ms":tick_ms[0],"peak_tick_ms":tick_ms.iter().copied().fold(0.,f64::max),
                "total_tick_ms":tick_ms.iter().sum::<f64>(),"tick_ms":tick_ms,
                "completed_job_count":job_work.len(),"search_work_units":job_work.values().sum::<u64>(),
                "search_work_units_by_ticket":job_work,"peak_shared_groups":peak_groups,
                "shared_counters":shared,
                "all_ready_checkpoint_bytes":checkpoint_bytes,"all_ready_restore_ms":all_ready_restore_ms,
                "peak_capacity_waiters":peak_capacity_waiters,"capacity_waiter_ticks":capacity_waiter_ticks,
                "completion_ticks":completion_ticks,"routes":routes
            }));
        }
    }
    Err(format!(
        "{mode} benchmark did not complete within 100000 ticks"
    ))
}

fn option_text(name: &str) -> Result<Option<String>, String> {
    let args: Vec<_> = std::env::args().collect();
    match args.iter().position(|argument| argument == name) {
        Some(index) => args
            .get(index + 1)
            .cloned()
            .map(Some)
            .ok_or_else(|| format!("Missing {name}")),
        None => Ok(None),
    }
}
fn option(name: &str, default: usize) -> Result<usize, String> {
    option_text(name)?
        .map(|value| value.parse().map_err(|_| format!("Invalid {name}")))
        .unwrap_or(Ok(default))
}
fn choices(name: &str, all: &[&str]) -> Result<Vec<String>, String> {
    match option_text(name)? {
        Some(value) if all.contains(&value.as_str()) => Ok(vec![value]),
        Some(_) => Err(format!("Require {name} {}", all.join("|"))),
        None => Ok(all.iter().map(|s| s.to_string()).collect()),
    }
}
fn run() -> Result<Value, String> {
    let size = option("--size", 32)?;
    let quota = option("--quota", 16)?;
    let trials = option("--trials", 1)?;
    let counts = match option_text("--requests")? {
        Some(text) => {
            let count = text.parse().map_err(|_| "Invalid --requests")?;
            if ![8, 32, 64].contains(&count) {
                return Err("Require --requests 8|32|64".into());
            }
            vec![count]
        }
        None => vec![8, 32, 64],
    };
    if !(32..=128).contains(&size) || !(1..=4096).contains(&quota) || !(1..=10).contains(&trials) {
        return Err("Require --size32..128, --quota1..4096, --trials1..10".into());
    }
    let mut observations = Vec::new();
    for goals in choices("--goals", &["shared", "unrelated"])? {
        for kind in choices("--kind", &["open", "weighted", "unreachable"])? {
            for &requests in &counts {
                let source = scene(size, requests, &kind, &goals);
                for sample in 0..trials {
                    let mut paired = Vec::new();
                    for offset in 0..3 {
                        paired.push(trial(
                            &source,
                            requests,
                            MODES[(sample + offset) % 3],
                            quota as u32,
                            None,
                        )?);
                    }
                    let shared = paired
                        .iter()
                        .find(|result| result["mode"] == "shared")
                        .unwrap();
                    let expected_fields = if goals == "shared" {
                        1
                    } else {
                        requests as u64
                    };
                    if shared["shared_counters"]["field_submissions"].as_u64()
                        != Some(expected_fields)
                        || shared["shared_counters"]["completed_field_jobs"].as_u64()
                            != Some(expected_fields)
                        || shared["shared_counters"]["extractions"].as_u64()
                            != Some(requests as u64)
                        || shared["completed_job_count"].as_u64() != Some(expected_fields)
                    {
                        return Err("Benchmark did not perform the expected genuinely shared/unrelated jobs".into());
                    }
                    let horizon = paired
                        .iter()
                        .map(|r| r["planning_ticks"].as_u64().unwrap() as usize)
                        .max()
                        .unwrap();
                    let shared_routes =
                        paired.iter().find(|r| r["mode"] == "shared").unwrap()["routes"].clone();
                    let mut matched = Vec::new();
                    for mode in MODES {
                        let mut result =
                            trial(&source, requests, mode, quota as u32, Some(horizon))?;
                        if mode == "shared" && result["routes"] != shared_routes {
                            return Err(
                                "Shared routes changed across identical complete runs".into()
                            );
                        }
                        if result["measured_ticks"].as_u64() != Some(horizon as u64) {
                            return Err("Matched horizon differs".into());
                        }
                        result.as_object_mut().unwrap().remove("routes");
                        matched.push(result);
                    }
                    for result in &mut paired {
                        result.as_object_mut().unwrap().remove("routes");
                    }
                    observations.push(json!({"kind":kind,"goals":goals,"requests":requests,"size":size,"cells":size*size,"trial":sample,"paired":paired,"matched_horizon":{"ticks":horizon,"modes":matched}}));
                }
            }
        }
    }
    Ok(
        json!({"passed":true,"quota":quota,"observations":observations,
        "scope":"Three modes in the same release process; rotated until-ready order. Every timed sample is a complete Engine::step including job validation/publication, navigation, and real Rapier2D movement. Admission is separate. Until-ready and matched-horizon totals are distinct; all three matched modes run exactly the longest planning horizon. Time to results sums only timed CPU ticks and excludes observation/oracle overhead. Routes compare legacy optimal cost/status plus clearance, entered-cell cost and exact endpoints; tied paths can differ across algorithms. Shared runs alone require exact canonical-route equality. Work counters are maximum observed per runtime-job ticket including pending-publication work; completed job counts require all initial jobs acknowledged. Unrelated goals exercise field-capacity pressure. Very slow motion avoids arrival/replans during planning. No renderer/device or pure-search speedup claim."}),
    )
}
fn main() {
    match run() {
        Ok(result) => println!("{}", json!({"ok":true,"result":result})),
        Err(error) => {
            eprintln!("{}", json!({"ok":false,"error":error}));
            std::process::exit(1);
        }
    }
}
