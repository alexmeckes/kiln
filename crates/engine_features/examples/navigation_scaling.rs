//! Repeatable CPU route workload; elapsed times are not a frame-rate guarantee.
#[cfg(not(target_arch = "wasm32"))]
#[path = "../../engine_core/examples/support/allocation_counter.rs"]
mod allocation_counter;
#[cfg(not(target_arch = "wasm32"))]
#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;

use engine_features::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn id(n: usize) -> String {
    format!("ed000000-0000-4000-8000-{n:012x}")
}

fn grid(width: usize, height: usize) -> NavigationMesh {
    let mut mesh = NavigationMesh {
        regions: BTreeMap::new(),
        portals: BTreeMap::new(),
        links: BTreeMap::new(),
    };
    let clearance = NavigationClearance {
        radius: 0.5,
        height: 2.,
    };
    for z in 0..height {
        for x in 0..width {
            let region = 1 + z * width + x;
            let (left, right, bottom, top) = (x as f32, x as f32 + 1., z as f32, z as f32 + 1.);
            mesh.regions.insert(
                id(region),
                NavigationRegion {
                    vertices: vec![
                        [left, 0., bottom],
                        [left, 0., top],
                        [right, 0., top],
                        [right, 0., bottom],
                    ],
                    clearance,
                },
            );
            for (exists, neighbor, endpoints) in [
                (
                    x + 1 < width,
                    region + 1,
                    [[right, 0., bottom], [right, 0., top]],
                ),
                (
                    z + 1 < height,
                    region + width,
                    [[left, 0., top], [right, 0., top]],
                ),
            ] {
                if exists {
                    mesh.portals.insert(
                        id(10_000 + mesh.portals.len()),
                        NavigationPortal {
                            from: id(region),
                            to: id(neighbor),
                            endpoints,
                            bidirectional: true,
                        },
                    );
                }
            }
        }
    }
    mesh
}

fn queries(width: usize, height: usize) -> Vec<NavigationRouteRequest> {
    let base = NavigationRouteRequest {
        start: [0.25, 0., 0.25],
        goal: [width as f32 - 0.25, 0., height as f32 - 0.25],
        profile: NavigationQueryProfile {
            radius: 0.4,
            height: 1.8,
            max_slope_degrees: 45.,
        },
        max_projection_distance: 0.1,
        max_visited: MAX_NAVIGATION_VISITED,
        excluded_regions: Default::default(),
        excluded_links: Default::default(),
        traversal: None,
    };
    vec![
        base.clone(),
        NavigationRouteRequest {
            start: base.goal,
            goal: base.start,
            ..base.clone()
        },
        NavigationRouteRequest {
            max_visited: 8,
            ..base.clone()
        },
        NavigationRouteRequest {
            excluded_regions: (0..height).map(|z| id(1 + z * width + width / 2)).collect(),
            ..base.clone()
        },
        NavigationRouteRequest {
            goal: [-20., 0., -20.],
            ..base
        },
    ]
}

fn run() -> Value {
    let mut cases = Vec::new();
    for (width, height) in [(4, 4), (8, 8), (16, 16), (32, 16)] {
        let mesh = grid(width, height);
        let prepared = PreparedNavigation::from_mesh(&mesh).unwrap();
        let requests = queries(width, height);
        let routes: Vec<_> = requests
            .iter()
            .map(|r| prepared.route(r).unwrap())
            .collect();
        assert_eq!(routes[0].status, NavigationRouteStatus::Found);
        assert_eq!(routes[1].status, NavigationRouteStatus::Found);
        assert_eq!(routes[2].status, NavigationRouteStatus::BudgetExceeded);
        assert_eq!(routes[3].status, NavigationRouteStatus::Disconnected);
        assert_eq!(routes[4].status, NavigationRouteStatus::GoalNotFound);
        // The saved bake is authoritative; a prepared acceleration structure is not.
        let saved = serde_json::to_string(prepared.bake()).unwrap();
        let restored =
            PreparedNavigation::from_bake(serde_json::from_str(&saved).unwrap()).unwrap();
        for (request, expected) in requests.iter().zip(&routes) {
            assert_eq!(
                route_navigation(prepared.bake(), request).unwrap(),
                *expected
            );
            assert_eq!(restored.route(request).unwrap(), *expected);
        }
        let case = json!({"regions": width * height, "portals": prepared.bake().portals.len(),
            "routes": routes, "restored_equal": true, "ordinary_equal": true});
        #[cfg(not(target_arch = "wasm32"))]
        let case = {
            let mut case = case;
            let mut timings = Vec::new();
            for _ in 0..5 {
                let start = std::time::Instant::now();
                let actual = prepared.route(&requests[0]).unwrap();
                timings.push(start.elapsed().as_nanos() as u64);
                assert_eq!(actual, routes[0]);
            }
            let (actual, calls, bytes) =
                allocation_counter::measure(|| prepared.route(&requests[0]).unwrap());
            assert_eq!(actual, routes[0]);
            let (admission, validation_calls, validation_bytes) =
                allocation_counter::measure(|| {
                    validate_navigation_mesh(std::hint::black_box(&mesh))
                });
            admission.unwrap();
            case["measurement"] = json!({"elapsed_ns": timings, "allocation_calls": calls,
                "mesh_validation": {"allocation_calls": validation_calls, "requested_bytes": validation_bytes},
                "requested_bytes": bytes, "scope": "one_warm_prepared_diagonal_route_excludes_preparation_and_serialization"});
            case
        };
        cases.push(case);
    }
    json!({"passed": true, "cases": cases})
}

fn main() {
    println!("{}", run());
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn run_navigation_scaling() -> String {
    run().to_string()
}
