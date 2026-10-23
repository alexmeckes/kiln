//! Same-process complete-CPU-tick comparison; no renderer or game project.
use engine_core::{
    EngineBuilder, InputState, Transform,
    jobs::{JobLimits, RuntimeJobsPlugin},
};
use engine_features::{
    FeaturesPlugin, GRID_MAP, GridMap, NAVIGATION_GRID2D, NavigationGrid2d, route_navigation2d,
};
use engine_model::{EntityDef, Scene};
use engine_physics2d::*;
use serde_json::{Value, json};
use std::{collections::BTreeMap, hint::black_box, time::Instant};

const GRID: &str = "d2d21000-0000-4000-8000-000000000000";

fn id(index: usize) -> String {
    format!("d2d21000-0000-4000-8000-{:012x}", index + 1)
}

fn scene(size: usize, requests: usize, kind: &str) -> Scene {
    let mut map = GridMap {
        width: size as u16,
        height: size as u16,
        costs: vec![1; size * size],
    };
    match kind {
        "open" => {}
        "maze" => {
            for (column, gap) in [(size / 3, size - 3), (2 * size / 3, 2)] {
                for row in 0..size {
                    if row != gap {
                        map.costs[row * size + column] = 0;
                    }
                }
            }
        }
        "unreachable" => {
            for row in 0..size {
                map.costs[row * size + size / 2] = 0;
            }
        }
        _ => unreachable!(),
    }
    let mut entities = BTreeMap::from([(
        GRID.into(),
        EntityDef {
            label: "Explicit navigation benchmark source".into(),
            parent: None,
            components: BTreeMap::from([
                (GRID_MAP.into(), json!(map)),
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
        // Multiple columns keep all 64 starts distinct on the 32x32 source.
        let rows = size - 2;
        let x = 1.5 + (index / rows) as f32;
        let y = 1.5 + (index % rows) as f32;
        entities.insert(
            id(index),
            EntityDef {
                label: format!("Navigation benchmark request {index}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [x, y, 0.],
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
                            destination: Some([size as f32 - 1.5, size as f32 - 1.5]),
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
        id: "d2d22000-0000-4000-8000-000000000000".into(),
        label: "Simultaneous physical Navigation2D planning".into(),
        entities,
    }
}

fn builder(budgeted: bool, quota: u32) -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(Physics2dPlugin)?;
    builder.add_plugin(FeaturesPlugin)?;
    builder.add_plugin(PhysicsNavigation2dPlugin)?;
    if budgeted {
        builder.add_plugin(RuntimeJobsPlugin {
            limits: JobLimits {
                work_units_per_tick: quota,
                max_job_bytes: 512 * 1024,
                max_total_bytes: 4 * 1024 * 1024,
                ..JobLimits::default()
            },
        })?;
        builder.add_plugin(PhysicsNavigationBudgeted2dPlugin)?;
    }
    Ok(builder)
}

fn trial(
    source: &Scene,
    requests: usize,
    budgeted: bool,
    quota: u32,
    measured_horizon: Option<usize>,
) -> Result<Value, String> {
    let started = Instant::now();
    let mut run = builder(budgeted, quota)?.build(source.clone(), 19)?;
    let admission_ms = started.elapsed().as_secs_f64() * 1000.;
    let mut tick_ms = Vec::new();
    let mut completion_ticks = BTreeMap::new();
    let mut routes = BTreeMap::new();
    let mut peak_capacity_waiters = 0;
    let mut capacity_waiter_ticks = 0;
    let mut planning_ticks = None;
    for _ in 0..100_000 {
        let started = Instant::now();
        run.step(InputState::default())?;
        let elapsed = started.elapsed().as_secs_f64() * 1000.;
        tick_ms.push(elapsed);
        let mut capacity_waiters = 0;
        // Observations and oracle equivalence are deliberately outside tick timing.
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
                let oracle = route_navigation2d(
                    run.world().get::<GridMap>(GRID).unwrap(),
                    run.world().get::<NavigationGrid2d>(GRID).unwrap(),
                    &route.query,
                )?;
                if *route != oracle {
                    return Err("Integrated benchmark differs from synchronous oracle".into());
                }
                completion_ticks.insert(owner.clone(), run.world().tick());
                routes.insert(owner, route.clone());
            }
        }
        peak_capacity_waiters = peak_capacity_waiters.max(capacity_waiters);
        capacity_waiter_ticks += capacity_waiters;
        black_box(run.world());
        if completion_ticks.len() == requests {
            let planning_ticks = *planning_ticks.get_or_insert(tick_ms.len());
            if measured_horizon.is_some_and(|horizon| tick_ms.len() < horizon) {
                continue;
            }
            let peak_tick_ms = tick_ms.iter().copied().fold(0., f64::max);
            let total_tick_ms: f64 = tick_ms.iter().sum();
            return Ok(json!({
                "mode":if budgeted { "budgeted" } else { "synchronous" },
                "quota":if budgeted { Some(quota) } else { None },
                "admission_ms":admission_ms,"planning_ticks":planning_ticks,
                "measured_ticks":tick_ms.len(),
                "first_tick_ms":tick_ms[0],"peak_tick_ms":peak_tick_ms,
                "total_tick_ms":total_tick_ms,"tick_ms":tick_ms,
                "peak_capacity_waiters":peak_capacity_waiters,
                "capacity_waiter_ticks":capacity_waiter_ticks,
                "completion_ticks":completion_ticks,"routes":routes
            }));
        }
    }
    Err("Integrated benchmark did not complete within 100000 ticks".into())
}

fn option(name: &str, default: usize) -> Result<usize, String> {
    match option_text(name)? {
        Some(value) => value.parse().map_err(|_| format!("Invalid {name}")),
        None => Ok(default),
    }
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

fn run() -> Result<Value, String> {
    let size = option("--size", 32)?;
    let quota = option("--quota", 16)?;
    let trials = option("--trials", 1)?;
    let request_counts = match option_text("--requests")? {
        Some(value) => {
            let requests = value.parse().map_err(|_| "Invalid --requests")?;
            if ![8, 32, 64].contains(&requests) {
                return Err("Require --requests 8, 32 or 64".into());
            }
            vec![requests]
        }
        None => vec![8, 32, 64],
    };
    let kinds = match option_text("--kind")? {
        Some(kind) => {
            if !["open", "maze", "unreachable"].contains(&kind.as_str()) {
                return Err("Require --kind open, maze or unreachable".into());
            }
            vec![kind]
        }
        None => ["open", "maze", "unreachable"].map(str::to_owned).to_vec(),
    };
    if !(32..=128).contains(&size) || quota == 0 || quota > 4096 || !(1..=10).contains(&trials) {
        return Err("Require --size 32..128, --quota 1..4096, --trials 1..10".into());
    }
    let mut observations = Vec::new();
    for kind in kinds {
        for &requests in &request_counts {
            let source = scene(size, requests, &kind);
            for sample in 0..trials {
                let mut paired = Vec::new();
                // Alternate order across trials to reduce systematic warmup bias.
                for budgeted in if sample % 2 == 0 {
                    [false, true]
                } else {
                    [true, false]
                } {
                    paired.push(trial(&source, requests, budgeted, quota as u32, None)?);
                }
                if paired[0]["routes"] != paired[1]["routes"] {
                    return Err("Paired synchronous/budgeted routes differ".into());
                }
                let budgeted = paired
                    .iter()
                    .find(|result| result["mode"] == "budgeted")
                    .unwrap();
                let horizon = budgeted["planning_ticks"].as_u64().unwrap() as usize;
                let mut matched_synchronous =
                    trial(&source, requests, false, quota as u32, Some(horizon))?;
                if matched_synchronous["routes"] != paired[0]["routes"] {
                    return Err(
                        "Matched-horizon synchronous routes differ from paired routes".into(),
                    );
                }
                if matched_synchronous["measured_ticks"].as_u64() != Some(horizon as u64) {
                    return Err(
                        "Matched-horizon synchronous run did not measure the exact horizon".into(),
                    );
                }
                matched_synchronous
                    .as_object_mut()
                    .unwrap()
                    .remove("routes");
                let matched_horizon = json!({
                    "ticks":horizon,
                    "synchronous":matched_synchronous,
                    "budgeted_total_tick_ms":budgeted["total_tick_ms"],
                    "budgeted_peak_tick_ms":budgeted["peak_tick_ms"],
                    "scope":"A separate synchronous run executes exactly the budgeted planning horizon. Both totals include complete physics/world ticks; movement and route-availability timing may differ. Initial routes match both paired modes and the synchronous oracle. This is not pure routing cost."
                });
                for result in &mut paired {
                    result.as_object_mut().unwrap().remove("routes");
                }
                observations.push(json!({
                    "kind":kind,"requests":requests,"size":size,"cells":size*size,
                    "trial":sample,"paired":paired,"matched_horizon":matched_horizon
                }));
            }
        }
    }
    Ok(json!({
        "passed":true,
        "scope":"Same process paired synchronous/budgeted physical followers. Admission includes builder and source/candidate validation/cache preparation, reported separately. Every timed sample is one complete Engine::step, including job serialization/validation, navigation and real Rapier2D movement. Original paired measurements stop once all initial requests have a published route, so their until-ready totals may cover different tick counts. A separate matched-horizon synchronous run executes exactly the budgeted planning tick count; compare its total/peak with the matched budgeted values to compare equal tick counts. These totals include all physics/world work, not pure routing cost. Planning latency includes fair scheduling, next-boundary publication and any queue backpressure. Complete initial-route equivalence is checked outside timing for all three runs. Very slow physical motion avoids arrival/replan work during planning. No rendering or device time, no standalone search speedup claim.",
        "quota":quota,"observations":observations
    }))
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
