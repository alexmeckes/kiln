#![allow(dead_code)]
use engine_features::*;
use std::collections::BTreeMap;
fn id(n: usize) -> String {
    format!("ed000000-0000-4000-8000-{n:012x}")
}

pub fn grid(width: usize, height: usize) -> NavigationMesh {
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

pub fn queries(width: usize, height: usize) -> Vec<NavigationRouteRequest> {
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
