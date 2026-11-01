//! Busy-host diagnostics; deterministic work/latency checks are the assertions.
#[path = "support/navigation_shared.rs"]
#[allow(dead_code)]
mod shared;

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use engine_core::InputState;
    use engine_features::NavigationRouteStatus;
    use engine_physics::*;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::time::Instant;

    fn trial(mode: &str, common: bool, horizon: Option<usize>, quota: u32) -> Value {
        let mut b = shared::builder(mode == "shared", quota, 32).unwrap();
        if mode == "budgeted" {
            b.add_plugin(engine_core::jobs::RuntimeJobsPlugin {
                limits: engine_core::jobs::JobLimits {
                    max_jobs: 32,
                    work_units_per_tick: quota,
                    max_job_bytes: 512 * 1024,
                    max_total_bytes: 4 * 1024 * 1024,
                },
            })
            .unwrap();
            b.add_plugin(PhysicsNavigationBudgetedPlugin).unwrap();
        }
        let mut e = b.build(shared::scene(16, 16), 71).unwrap();
        e.advance(10, InputState::default()).unwrap();
        e = e
            .edited_candidate(|w| {
                for i in 0..16 {
                    let id = shared::actor(i);
                    let agent = w.get_mut::<NavigationAgent>(&id).unwrap();
                    // Hold physical positions fixed so all three planners see the
                    // same queries; this measures planning, not crowd movement.
                    agent.speed = 0.;
                    agent.blocked_ticks = 3600;
                    let goal = if common {
                        [15.5, 0., 15.5]
                    } else {
                        [15.5 - (i % 4) as f32 * 0.5, 0., 15.5 - (i / 4) as f32 * 0.5]
                    };
                    move_navigation_to(w, &id, goal)?;
                }
                Ok(())
            })
            .unwrap();
        let mut first = BTreeMap::new();
        let mut elapsed = Vec::new();
        let mut ready = None;
        let mut admissions = 0;
        let mut completions = 0;
        let mut peak_work = [0usize; 3];
        for tick in 1..=1000 {
            let start = Instant::now();
            e.step(InputState::default()).unwrap();
            elapsed.push(start.elapsed().as_nanos() as u64);
            for id in e.world().query::<NavigationAgentState>() {
                if !first.contains_key(&id)
                    && let Some(route) = &e.world().get::<NavigationAgentState>(&id).unwrap().route
                {
                    assert_eq!(route.status, NavigationRouteStatus::Found);
                    first.insert(id, route.clone());
                }
            }
            if let Some(w) = navigation_planning_work(e.world()) {
                admissions += w.admissions;
                completions += w.completions;
                peak_work[0] = peak_work[0].max(w.admissions);
                peak_work[1] = peak_work[1].max(w.completions);
            }
            if let Some(o) = inspect_navigation_shared(e.world()) {
                peak_work[0] = peak_work[0].max(o.work.admissions);
                peak_work[1] = peak_work[1].max(o.work.completions);
                peak_work[2] = peak_work[2].max(o.work.extractions);
            }
            if first.len() == 16 && ready.is_none() {
                ready = Some(tick);
            }
            if horizon.is_some_and(|h| tick >= h) || horizon.is_none() && ready.is_some() {
                break;
            }
        }
        assert!(ready.is_some(), "{mode}: planning did not converge");
        let obs = inspect_navigation_shared(e.world());
        if let Some(o) = &obs {
            assert_eq!(o.field_submissions, if common { 1 } else { 16 });
            assert_eq!(o.extractions, 16);
            assert_eq!(o.completed_field_jobs, o.field_submissions);
            assert!(
                peak_work[0] <= MAX_NAVIGATION_ADMISSIONS_PER_TICK
                    && peak_work[1] <= 1
                    && peak_work[2] <= MAX_NAVIGATION_SHARED_EXTRACTIONS_PER_TICK
            );
        }
        let started = Instant::now();
        let checkpoint = e.checkpoint().unwrap();
        let text = serde_json::to_vec(&checkpoint).unwrap();
        let save_ns = started.elapsed().as_nanos();
        let started = Instant::now();
        let decoded = serde_json::from_slice(&text).unwrap();
        let restored = e.restored_candidate(decoded).unwrap();
        let restore_ns = started.elapsed().as_nanos();
        assert_eq!(restored.checkpoint().unwrap(), checkpoint);
        json!({"mode":mode,"ready_ticks":ready,"ticks":elapsed.len(),"peak_ns":elapsed.iter().max(),
            "total_ns":elapsed.iter().sum::<u64>(),"first_routes":first,"peak_work":peak_work,
            "individual_admissions":admissions,"individual_completions":completions,"shared":obs,
            "save_bytes":text.len(),"save_ns":save_ns,"cold_restore_ns":restore_ns})
    }
    pub fn run() {
        let quota = std::env::args()
            .nth(1)
            .map_or(16, |s| s.parse::<u32>().expect("Integer quota"));
        assert!((1..=256).contains(&quota));
        let mut workloads = Vec::new();
        for common in [true, false] {
            let mut pairs = Vec::new();
            for round in 0..3 {
                let modes = if round % 2 == 0 {
                    ["synchronous", "budgeted", "shared"]
                } else {
                    ["shared", "budgeted", "synchronous"]
                };
                let first: Vec<_> = modes
                    .iter()
                    .map(|mode| trial(mode, common, None, quota))
                    .collect();
                let horizon = first
                    .iter()
                    .map(|t| t["ready_ticks"].as_u64().unwrap() as usize)
                    .max()
                    .unwrap();
                let sync =
                    &first.iter().find(|t| t["mode"] == "synchronous").unwrap()["first_routes"];
                for run in &first {
                    for (id, route) in run["first_routes"].as_object().unwrap() {
                        let reference = &sync[id];
                        assert_eq!(route["request"], reference["request"]);
                        assert!(
                            (route["distance"].as_f64().unwrap()
                                - reference["distance"].as_f64().unwrap())
                            .abs()
                                < 0.0001
                        );
                    }
                }
                let equal: Vec<_> = modes
                    .iter()
                    .map(|mode| trial(mode, common, Some(horizon), quota))
                    .collect();
                pairs.push(json!({"until_ready":first,"equal_horizon":equal,"horizon":horizon}));
            }
            workloads.push(json!({"common_goal":common,"pairs":pairs}));
        }
        println!(
            "{}",
            json!({"passed":true,"regions":256,"followers":16,"quota":quota,"workloads":workloads,
            "scope":"Complete CPU ticks on a busy host; fixed followers isolate planning. Shared reverse costs/ties are an explicit alternative; these grid distances agree within 0.1 mm. No rendering/FPS or portable wall-time threshold."})
        );
    }
}
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    native::run();
}
#[cfg(target_arch = "wasm32")]
fn main() {}
