//! Complete CPU tick latency and planning delay on the same warmed scene.
#[path = "support/navigation_budgeted.rs"]
#[allow(dead_code)]
mod fixture;
#[cfg(not(target_arch = "wasm32"))]
fn trial(budgeted: bool, horizon: Option<usize>, quota: u32) -> serde_json::Value {
    use engine_core::InputState;
    use engine_physics::{NavigationAgentState, navigation_planning_work};
    use std::collections::BTreeMap;
    let mut e = fixture::start(budgeted, 16, 16, quota, 32).unwrap();
    let mut first_routes = BTreeMap::new();
    let mut elapsed = Vec::new();
    let mut ready = None;
    let mut max_admissions = 0;
    let mut max_completions = 0;
    for tick in 0..1000 {
        let started = std::time::Instant::now();
        e.step(InputState::default()).unwrap();
        elapsed.push(started.elapsed().as_nanos() as u64);
        for i in 0..16 {
            let id = fixture::actor(i);
            if !first_routes.contains_key(&id)
                && let Some(route) = e
                    .world()
                    .get::<NavigationAgentState>(&id)
                    .unwrap()
                    .route
                    .as_ref()
            {
                first_routes.insert(id, route.clone());
            }
        }
        if let Some(w) = navigation_planning_work(e.world()) {
            max_admissions = max_admissions.max(w.admissions);
            max_completions = max_completions.max(w.completions);
        }
        if first_routes.len() == 16 && ready.is_none() {
            ready = Some(tick + 1);
        }
        if horizon.is_some_and(|n| tick + 1 >= n) || (horizon.is_none() && ready.is_some()) {
            break;
        }
    }
    assert!(ready.is_some(), "Planning did not converge");
    serde_json::json!({"ready_ticks":ready.unwrap(),"elapsed_ns":elapsed,"peak_ns":elapsed.iter().max(),
        "total_ns":elapsed.iter().sum::<u64>(),"first_routes":first_routes,
        "max_admissions":max_admissions,"max_completions":max_completions})
}
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    assert!(
        args.len() <= 1,
        "Usage: navigation_budgeted_bench [WORK_UNITS]"
    );
    let quota = args
        .first()
        .map_or(16, |v| v.parse::<u32>().expect("Integer work quota"));
    assert!(quota > 0 && quota <= 256, "Work quota must be 1..256");
    let mut pairs = Vec::new();
    for round in 0..3 {
        let (sync, budgeted) = if round % 2 == 0 {
            (trial(false, None, quota), trial(true, None, quota))
        } else {
            let b = trial(true, None, quota);
            (trial(false, None, quota), b)
        };
        assert_eq!(sync["first_routes"], budgeted["first_routes"]);
        let matched = trial(
            false,
            Some(budgeted["ready_ticks"].as_u64().unwrap() as usize),
            quota,
        );
        assert_eq!(sync["first_routes"], matched["first_routes"]);
        pairs.push(serde_json::json!({"synchronous":sync,"budgeted":budgeted,"synchronous_equal_horizon":matched}));
    }
    println!(
        "{}",
        serde_json::json!({"passed":true,"regions":256,"actors":16,"quota":quota,"pairs":pairs,
        "scope":"Busy-host complete CPU ticks; same warmed scene and exact first-route reports; alternating until-ready order. Rendering excluded; latency/total work and peak reported separately."})
    );
}
#[cfg(target_arch = "wasm32")]
fn main() {}
