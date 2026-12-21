//! Small authored corridor cases shared by unit, native/Wasm and benchmark checks.
#![allow(dead_code)]
use super::grid;
use engine_core::jobs::{JobStep, RuntimeJob};
use engine_features::*;
use serde_json::{Value, json};

pub fn lane(size: usize) -> (NavigationMesh, NavigationRouteRequest) {
    let mesh = grid::grid(size, 1);
    let mut request = grid::queries(size, 1)[0].clone();
    request.goal[2] = 0.25;
    (mesh, request)
}
pub fn cases() -> Vec<(&'static str, NavigationMesh, NavigationRouteRequest)> {
    let (mesh, q) = lane(4);
    let mut cases = vec![("straight", mesh.clone(), q.clone())];
    let mut narrow = mesh.clone();
    for p in narrow.portals.values_mut() {
        p.endpoints[0][2] = 0.45;
        p.endpoints[1][2] = 0.55;
    }
    cases.push(("narrow", narrow, q.clone()));
    let mut slopes = mesh;
    let height = |x: f32| (x - 1.).clamp(0., 1.) * 0.5;
    for r in slopes.regions.values_mut() {
        for p in &mut r.vertices {
            p[1] = height(p[0]);
        }
    }
    for r in slopes.portals.values_mut() {
        for p in &mut r.endpoints {
            p[1] = height(p[0]);
        }
    }
    let mut slope_q = q;
    slope_q.goal[1] = 0.5;
    cases.push(("slopes", slopes, slope_q));
    let grid_mesh = grid::grid(4, 4);
    let grid_q = grid::queries(4, 4)[0].clone();
    cases.push(("grid", grid_mesh.clone(), grid_q.clone()));
    let mut blocked = grid_q;
    blocked
        .excluded_regions
        .extend(grid_mesh.regions.keys().skip(4).take(3).cloned());
    cases.push(("corner", grid_mesh, blocked));
    for (name, kind) in [
        ("jump", NavigationLinkKind::Jump),
        ("drop", NavigationLinkKind::Drop),
        ("ride", NavigationLinkKind::Ride),
    ] {
        let (mut m, mut q) = lane(4);
        let ids: Vec<_> = m.regions.keys().cloned().collect();
        let y = if name == "drop" { -1. } else { 0. };
        for id in &ids[2..] {
            for p in &mut m.regions.get_mut(id).unwrap().vertices {
                p[0] += 0.2;
                p[1] = y;
            }
        }
        m.portals.retain(|_, p| p.from != ids[1]);
        for p in m.portals.values_mut().filter(|p| p.from == ids[2]) {
            for p in &mut p.endpoints {
                p[0] += 0.2;
                p[1] = y;
            }
        }
        m.links.insert(
            "ef000000-0000-4000-8000-000000000001".into(),
            NavigationLink {
                from: ids[1].clone(),
                to: ids[2].clone(),
                entry: [1.9, 0., 0.5],
                exit: [2.3, y, 0.5],
                kind,
                clearance: NavigationClearance {
                    radius: 0.5,
                    height: 2.,
                },
                enabled: true,
                extra_cost: 3.,
            },
        );
        q.goal[0] += 0.2;
        q.goal[1] = y;
        q.traversal = Some(NavigationTraversalCapabilities {
            speed: 4.,
            jump_speed: 7.,
            gravity: 20.,
            max_drop: 2.,
        });
        cases.push((name, m, q));
    }
    cases
}
/// Independent dense containment checks supplement the smoother's endpoint proof.
pub fn check(p: &PreparedNavigation, route: &NavigationRoute, path: &NavigationCorridorPath) {
    assert!(path.distance <= path.original_distance);
    assert_eq!(path.waypoints.len(), route.waypoints.len());
    assert_eq!(path.waypoints.first(), route.waypoints.first());
    assert_eq!(path.waypoints.last(), route.waypoints.last());
    for &i in route.traversals.keys() {
        assert_eq!(path.waypoints[i], route.waypoints[i]);
        assert_eq!(path.waypoints[i + 1], route.waypoints[i + 1]);
    }
    for (i, region) in route.regions.iter().enumerate() {
        if route.traversals.contains_key(&i) {
            continue;
        }
        let r = &p.bake().regions[region];
        let normal = glam::Vec3::from_array(r.normal);
        for t in 0..=16 {
            let point = glam::Vec3::from_array(path.waypoints[i]).lerp(
                glam::Vec3::from_array(path.waypoints[i + 1]),
                t as f32 / 16.,
            );
            assert!(
                (point - glam::Vec3::from_array(r.vertices[0]))
                    .dot(normal)
                    .abs()
                    <= 0.0001
            );
            for j in 0..r.vertices.len() {
                let a = glam::Vec3::from_array(r.vertices[j]);
                let b = glam::Vec3::from_array(r.vertices[(j + 1) % r.vertices.len()]);
                assert!((b - a).cross(point - a).dot(normal) >= -0.0001 * (b - a).length());
            }
        }
    }
}
pub fn run() -> Result<Value, String> {
    let mut reports = Vec::new();
    for (name, mesh, q) in cases() {
        let p = PreparedNavigation::from_mesh(&mesh).map_err(|e| e.to_string())?;
        let synchronous = p.route(&q).map_err(|e| e.to_string())?;
        let (input, mut progress) = p.capture_destination_field(&q).map_err(|e| e.to_string())?;
        let output = loop {
            match NavigationDestinationFieldJob::step(&input, &progress)? {
                JobStep::Continue(next) => progress = next,
                JobStep::Complete { output, .. } => break output,
            }
        };
        let shared = p
            .certify_destination_field(&input, &output)?
            .route(&p, &q)?;
        for (mode, route) in [("synchronous", synchronous), ("shared", shared)] {
            assert_eq!(route.status, NavigationRouteStatus::Found, "{name}/{mode}");
            for budget in [1, 4096] {
                let settings = NavigationPathSmoothing {
                    max_portal_tests: budget,
                    ..Default::default()
                };
                let path = p
                    .smooth_route(&route, settings)
                    .map_err(|e| e.to_string())?;
                check(&p, &route, &path);
                assert!(path.portal_tests <= budget);
                if name == "straight" && budget == 4096 {
                    assert!(path.distance < path.original_distance);
                    assert_eq!(path.corners.len(), 2);
                }
                let decoded =
                    serde_json::from_str(&serde_json::to_string(&route).unwrap()).unwrap();
                assert_eq!(path, p.smooth_route(&decoded, settings).unwrap());
                reports.push(
                    json!({"case":name,"mode":mode,"budget":budget,"route":route,"path":path}),
                );
            }
        }
    }
    Ok(json!({"passed":true,"reports":reports}))
}
