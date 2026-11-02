#[path = "../examples/support/navigation_job_fixture.rs"]
#[allow(dead_code)]
mod grid;
use engine_features::*;
#[path = "../examples/support/navigation_smoothing.rs"]
mod fixture;
#[test]
fn corridors_slopes_clearance_traversal_and_bounded_fallback() {
    fixture::run().unwrap();
}
#[test]
fn rejects_tampered_corridors_and_invalid_settings() {
    let (mesh, q) = fixture::lane(4);
    let p = PreparedNavigation::from_mesh(&mesh).unwrap();
    let route = p.route(&q).unwrap();
    let settings = NavigationPathSmoothing::default();
    for kind in 0..5 {
        let mut r = route.clone();
        match kind {
            0 => r.source_hash = "0".repeat(64),
            1 => r.waypoints[1][2] = 3.,
            2 => r.portals.swap(0, 1),
            3 => r.regions.swap(0, 1),
            _ => r.request.profile.radius = 0.9,
        }
        assert!(p.smooth_route(&r, settings).is_err());
    }
    assert!(
        p.smooth_route(
            &route,
            NavigationPathSmoothing {
                max_portal_tests: 0,
                ..settings
            }
        )
        .is_err()
    );
    let (_, m, q) = fixture::cases()
        .into_iter()
        .find(|c| c.0 == "jump")
        .unwrap();
    let p = PreparedNavigation::from_mesh(&m).unwrap();
    let mut route = p.route(&q).unwrap();
    let (_, id) = route.traversals.pop_first().unwrap();
    route.traversals.insert(usize::MAX, id);
    assert!(p.smooth_route(&route, settings).is_err());
}
#[test]
fn large_corridor_respects_work_bound_and_preserves_legacy_report() {
    let (mesh, q) = fixture::lane(512);
    let p = PreparedNavigation::from_mesh(&mesh).unwrap();
    let r = p.route(&q).unwrap();
    let before = r.clone();
    let path = p
        .smooth_route(
            &r,
            NavigationPathSmoothing {
                max_portal_tests: 8,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(r, before);
    assert!(path.budget_exhausted);
    assert_eq!(path.portal_tests, 8);
    fixture::check(&p, &r, &path);
}
