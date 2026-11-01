//! Bounded work/quality checks plus busy-host CPU observations, never FPS claims.
#[path = "support/navigation_smoothing.rs"]
#[allow(dead_code)]
mod physical;
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    use engine_core::InputState;
    use engine_features::{NavigationPathSmoothing, PreparedNavigation};
    use engine_physics::{NavigationAgent, NavigationAgentState, NavigationStatus};
    use physical::pure;
    use serde_json::json;
    use std::{hint::black_box, time::Instant};
    let mut pure_reports = Vec::new();
    for size in [8, 64, 512] {
        let (mesh, request) = pure::lane(size);
        let prepared = PreparedNavigation::from_mesh(&mesh).unwrap();
        let route = prepared.route(&request).unwrap();
        let mut times = Vec::new();
        for _ in 0..25 {
            let start = Instant::now();
            black_box(
                prepared
                    .smooth_route(&route, NavigationPathSmoothing::default())
                    .unwrap(),
            );
            times.push(start.elapsed().as_nanos());
        }
        let path = prepared
            .smooth_route(&route, NavigationPathSmoothing::default())
            .unwrap();
        pure::check(&prepared, &route, &path);
        times.sort();
        assert!(path.distance < path.original_distance);
        assert!(path.corners.len() < route.waypoints.len());
        pure_reports.push(json!({"regions":size,"calls":25,"median_ns":times[12],"peak_ns":times[24],"original_waypoints":route.waypoints.len(),"physical_gates":path.waypoints.len(),"corners":path.corners.len(),"original_distance":path.original_distance,"distance":path.distance,"portal_tests":path.portal_tests,"budget_exhausted":path.budget_exhausted}));
    }
    let mut runs = Vec::new();
    for round in 0..3 {
        for enabled in if round % 2 == 0 {
            [false, true]
        } else {
            [true, false]
        } {
            let mut e = physical::start("synchronous").unwrap();
            if !enabled {
                e = e
                    .edited_candidate(|w| {
                        w.get_mut::<NavigationAgent>(&physical::actor())
                            .unwrap()
                            .smoothing = None;
                        Ok(())
                    })
                    .unwrap();
            }
            let mut times = Vec::new();
            let mut arrival = None;
            for tick in 1..=180 {
                let start = Instant::now();
                e.step(InputState::default()).unwrap();
                times.push(start.elapsed().as_nanos());
                if arrival.is_none()
                    && e.world()
                        .get::<NavigationAgentState>(&physical::actor())
                        .unwrap()
                        .status
                        == NavigationStatus::Arrived
                {
                    arrival = Some(tick);
                }
            }
            assert!(arrival.is_some());
            let start = Instant::now();
            let cp = e.checkpoint().unwrap();
            let save = serde_json::to_vec(&cp).unwrap();
            let save_ns = start.elapsed().as_nanos();
            let start = Instant::now();
            let restored = e
                .restored_candidate(serde_json::from_slice(&save).unwrap())
                .unwrap();
            let restore_ns = start.elapsed().as_nanos();
            assert_eq!(cp, restored.checkpoint().unwrap());
            runs.push(json!({"round":round,"smoothing":enabled,"ticks":180,"arrival_tick":arrival,"peak_ns":times.iter().max(),"total_ns":times.iter().sum::<u128>(),"save_ns":save_ns,"save_bytes":save.len(),"cold_restore_ns":restore_ns}));
        }
    }
    println!(
        "{}",
        json!({"passed":true,"scope":"Busy-host CPU; three alternating pairs on the same 180-tick fixture; path quality and bounded work are assertions, timings are observations. No GPU or FPS claim.","pure":pure_reports,"physical":runs})
    );
}
#[cfg(target_arch = "wasm32")]
fn main() {}
