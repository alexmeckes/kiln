//! CPU burst measurements for the synchronous prepared Navigation2D oracle.
//! Run in release mode. This executable never starts a game or opens a device.
use engine_core::jobs::{JobStep, RuntimeJob};
use engine_features::{
    GridMap, MAX_NAVIGATION_COST2D, NavigationGrid2d, NavigationProfile2d, NavigationRouteJob2d,
    NavigationRouteStatus2d, PreparedNavigation2d, prepare_navigation_grid2d,
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, hint::black_box, time::Instant};

fn source(kind: &str) -> GridMap {
    let mut map = GridMap {
        width: 128,
        height: 128,
        costs: vec![1; 128 * 128],
    };
    match kind {
        "open" => {}
        "maze" => {
            // Two alternating wall gaps retain a route below the 512-cell limit.
            for (column, gap) in [(42, 125), (84, 2)] {
                for row in 0..128 {
                    if row != gap {
                        map.costs[row * 128 + column] = 0;
                    }
                }
            }
        }
        "unreachable" => {
            for row in 0..128 {
                map.costs[row * 128 + 64] = 0;
            }
        }
        _ => unreachable!(),
    }
    map
}

fn run() -> Result<Value, String> {
    let paired = std::env::args().any(|argument| argument == "--paired");
    let frame = NavigationGrid2d {
        origin: [0.; 2],
        cell_size: [1.; 2],
    };
    let profile = NavigationProfile2d {
        radius: 0.2,
        skin_width: 0.02,
    };
    let mut trials = Vec::new();
    for kind in ["open", "maze", "unreachable"] {
        let map = source(kind);
        for requests in [8, 32, 64] {
            for trial in 0..3 {
                let started = Instant::now();
                let prepared = prepare_navigation_grid2d(&map, &frame, &profile, &BTreeSet::new())?;
                let prepare_ms = started.elapsed().as_secs_f64() * 1000.;
                let mut found = 0;
                let mut unreachable = 0;
                let mut route_cells = 0;
                let mut expected = Vec::new();
                let started = Instant::now();
                for request in 0..requests {
                    let offset = (request % 4) as f32;
                    let result = prepared.route(
                        [1.5, 1.5 + offset],
                        [126.5, 126.5 - offset],
                        MAX_NAVIGATION_COST2D,
                    )?;
                    match result.status {
                        NavigationRouteStatus2d::Found => found += 1,
                        NavigationRouteStatus2d::Unreachable => unreachable += 1,
                        status => return Err(format!("Unexpected {kind} outcome: {status:?}")),
                    }
                    route_cells += result.route.as_ref().map_or(0, |route| route.cells.len());
                    if paired {
                        black_box(&result);
                        expected.push(result);
                    } else {
                        black_box(result);
                    }
                }
                let prepared_burst_ms = started.elapsed().as_secs_f64() * 1000.;
                if found != if kind == "unreachable" { 0 } else { requests }
                    || unreachable != if kind == "unreachable" { requests } else { 0 }
                {
                    return Err(format!("Unexpected {kind} outcomes"));
                }
                let mut observation = json!({
                    "kind":kind,"requests":requests,"trial":trial,"cells":16384,
                    "prepare_once_ms":prepare_ms,"prepared_route_burst_ms":prepared_burst_ms,
                    "prepare_plus_burst_ms":prepare_ms + prepared_burst_ms,
                    "found":found,"unreachable":unreachable,"returned_path_cells":route_cells
                });
                if paired {
                    observation["captured_job"] = measure_jobs(&prepared, &expected)?;
                }
                trials.push(observation);
            }
        }
    }
    Ok(json!({
        "passed":true,"mode":if paired { "synchronous_and_captured_job" } else { "synchronous_prepared_oracle" },
        "scope":"Three trials per workload/request count in one release process. Source preparation includes validation, hashes and eligibility tables. Prepared route bursts include exact endpoint checks, synchronous Dijkstra search and result construction. Bursts represent simultaneous requests serviced serially at one consumer boundary; this is not a complete engine tick measurement. Optional --paired runs each captured job directly to the same exact result and reports capture, trusted validation callbacks, actual search/reconstruction step callbacks, declared units and settled cells separately. Those direct callbacks exclude JSON queue serialization, scheduling and boundary publication; use the physical integration benchmark for complete tick cost. No rendering, checkpoints, game startup or project compilation is timed.",
        "trials":trials
    }))
}

fn measure_jobs(
    prepared: &PreparedNavigation2d,
    expected: &[engine_features::NavigationRouteResult2d],
) -> Result<Value, String> {
    let mut capture_ms = 0.;
    let mut step_ms = 0.;
    let mut validation_ms = 0.;
    let mut peak_step_ms: f64 = 0.;
    let mut units = 0_u64;
    let mut settled = 0_u64;
    for oracle in expected {
        let started = Instant::now();
        let (input, mut progress) = prepared.capture_route_job(
            oracle.query.start,
            oracle.query.goal,
            oracle.query.max_cost,
        )?;
        capture_ms += started.elapsed().as_secs_f64() * 1000.;
        let started = Instant::now();
        NavigationRouteJob2d::validate_input(&input)?;
        NavigationRouteJob2d::validate_progress(&input, &progress)?;
        validation_ms += started.elapsed().as_secs_f64() * 1000.;
        loop {
            let started = Instant::now();
            let next = NavigationRouteJob2d::step(&input, &progress)?;
            let elapsed = started.elapsed().as_secs_f64() * 1000.;
            step_ms += elapsed;
            peak_step_ms = peak_step_ms.max(elapsed);
            units += 1;
            let started = Instant::now();
            match next {
                JobStep::Continue(next) => {
                    NavigationRouteJob2d::validate_progress(&input, &next)?;
                    progress = next;
                }
                JobStep::Complete { progress, output } => {
                    NavigationRouteJob2d::validate_progress(&input, &progress)?;
                    NavigationRouteJob2d::validate_output(&input, &progress, &output)?;
                    validation_ms += started.elapsed().as_secs_f64() * 1000.;
                    if output != *oracle {
                        return Err("Captured job benchmark differs from synchronous oracle".into());
                    }
                    settled += u64::from(progress.settled_cells());
                    break;
                }
            }
            validation_ms += started.elapsed().as_secs_f64() * 1000.;
        }
    }
    Ok(json!({
        "capture_ms":capture_ms,"step_callbacks_ms":step_ms,
        "validation_callbacks_ms":validation_ms,"peak_step_callback_ms":peak_step_ms,
        "declared_work_units":units,"settled_search_cells":settled,
        "exact_synchronous_results":true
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
