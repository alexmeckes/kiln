use engine_features::*;
use std::collections::{BTreeMap, BTreeSet};
fn id(n: u32) -> String {
    format!("90000000-0000-4000-8000-{n:012}")
}
fn rectangle(x0: f32, x1: f32, z0: f32, z1: f32) -> NavigationRegion {
    NavigationRegion {
        vertices: vec![[x0, 0., z0], [x0, 0., z1], [x1, 0., z1], [x1, 0., z0]],
        clearance: NavigationClearance {
            radius: 0.5,
            height: 2.,
        },
    }
}
fn portal(a: u32, b: u32, p: [[f32; 3]; 2]) -> NavigationPortal {
    NavigationPortal {
        from: id(a),
        to: id(b),
        endpoints: p,
        bidirectional: true,
    }
}
fn mesh() -> NavigationMesh {
    NavigationMesh {
        links: Default::default(),
        regions: BTreeMap::from([
            (id(1), rectangle(0., 2., 0., 4.)),
            (id(2), rectangle(2., 4., 2., 4.)),
            (id(3), rectangle(4., 6., 0., 4.)),
        ]),
        portals: BTreeMap::from([
            (id(10), portal(1, 2, [[2., 0., 2.], [2., 0., 4.]])),
            (id(11), portal(2, 3, [[4., 0., 2.], [4., 0., 4.]])),
        ]),
    }
}
fn request() -> NavigationRouteRequest {
    NavigationRouteRequest {
        traversal: None,
        excluded_links: Default::default(),
        start: [1., 0., 1.],
        goal: [5., 0., 1.],
        profile: NavigationQueryProfile {
            radius: 0.4,
            height: 1.8,
            max_slope_degrees: 45.,
        },
        max_projection_distance: 0.1,
        max_visited: MAX_NAVIGATION_VISITED,
        excluded_regions: BTreeSet::new(),
    }
}
#[test]
fn route_stays_on_convex_corridor_around_uncovered_hole() {
    let baked = bake_navigation(&mesh()).unwrap();
    let route = route_navigation(&baked, &request()).unwrap();
    assert_eq!(route.status, NavigationRouteStatus::Found);
    assert_eq!(
        route.waypoints,
        vec![[1., 0., 1.], [2., 0., 3.], [4., 0., 3.], [5., 0., 1.]]
    );
    assert_eq!(route.regions, vec![id(1), id(2), id(3)]);
    assert_eq!(route.portals, vec![id(10), id(11)]);
    assert!(route.distance > 6. && route.distance < 6.5);
    // Every interpolated segment remains on its explicitly named safe rectangle.
    for (segment, region) in route.waypoints.windows(2).zip(&route.regions) {
        let vertices = &baked.regions[region].vertices;
        for i in 0..=20 {
            let t = i as f32 / 20.;
            let p = [
                segment[0][0] + (segment[1][0] - segment[0][0]) * t,
                segment[0][2] + (segment[1][2] - segment[0][2]) * t,
            ];
            assert!(p[0] >= vertices[0][0] && p[0] <= vertices[2][0]);
            assert!(p[1] >= vertices[0][2] && p[1] <= vertices[2][2]);
        }
    }
}
#[test]
fn failed_projection_disconnection_and_budget_have_distinct_observations() {
    let baked = bake_navigation(&mesh()).unwrap();
    let mut query = request();
    query.goal = [99., 0., 1.];
    let far = route_navigation(&baked, &query).unwrap();
    assert_eq!(far.status, NavigationRouteStatus::GoalNotFound);
    assert_eq!(
        far.goal.status,
        NavigationProjectionStatus::OutsideProjectionLimit
    );
    assert!(far.goal.closest_distance.unwrap() > 90.);
    assert!(far.waypoints.is_empty());
    query = request();
    query.excluded_regions.insert(id(2));
    assert_eq!(
        route_navigation(&baked, &query).unwrap().status,
        NavigationRouteStatus::Disconnected
    );
    query = request();
    query.max_visited = 1;
    let limited = route_navigation(&baked, &query).unwrap();
    assert_eq!(limited.status, NavigationRouteStatus::BudgetExceeded);
    assert_eq!(limited.visited, 1);
    assert!(limited.waypoints.is_empty());
    query = request();
    query.profile.radius = 0.6;
    let wide = route_navigation(&baked, &query).unwrap();
    assert_eq!(
        wide.start.status,
        NavigationProjectionStatus::NoEligibleRegion
    );
}
#[test]
fn ramp_projection_slope_filter_and_shared_edge_are_geometric() {
    let mut source = NavigationMesh {
        links: Default::default(),
        regions: BTreeMap::from([
            (id(1), rectangle(0., 2., 0., 2.)),
            (id(2), rectangle(2., 4., 0., 2.)),
        ]),
        portals: BTreeMap::from([(id(10), portal(1, 2, [[2., 0., 0.], [2., 0., 2.]]))]),
    };
    for p in &mut source.regions.get_mut(&id(2)).unwrap().vertices {
        p[1] = (p[0] - 2.) * 0.5;
    }
    let baked = bake_navigation(&source).unwrap();
    let query = NavigationRouteRequest {
        goal: [3., 0.5, 1.],
        ..request()
    };
    let route = route_navigation(&baked, &query).unwrap();
    assert_eq!(route.status, NavigationRouteStatus::Found);
    assert_eq!(route.waypoints.last(), Some(&[3., 0.5, 1.]));
    let mut steep = query.clone();
    steep.profile.max_slope_degrees = 20.;
    assert_eq!(
        route_navigation(&baked, &steep).unwrap().status,
        NavigationRouteStatus::GoalNotFound
    );
    let projected = project_navigation(&baked, &query.profile, [3., 2., 1.], 3., &BTreeSet::new())
        .unwrap()
        .projection
        .unwrap();
    assert_eq!(projected.region, id(2));
    assert!((projected.point[0] - 3.6).abs() < 0.00001);
    assert!((projected.point[1] - 0.8).abs() < 0.00001);
}
#[test]
fn direction_and_equal_cost_ties_are_stable() {
    let mut source = NavigationMesh {
        links: Default::default(),
        regions: BTreeMap::from([
            (id(1), rectangle(0., 1., 0., 1.)),
            (id(2), rectangle(1., 2., 0., 1.)),
            (id(3), rectangle(0., 1., 1., 2.)),
            (id(4), rectangle(1., 2., 1., 2.)),
        ]),
        portals: BTreeMap::from([
            (id(10), portal(1, 2, [[1., 0., 0.], [1., 0., 1.]])),
            (id(11), portal(1, 3, [[0., 0., 1.], [1., 0., 1.]])),
            (id(12), portal(2, 4, [[1., 0., 1.], [2., 0., 1.]])),
            (id(13), portal(3, 4, [[1., 0., 1.], [1., 0., 2.]])),
        ]),
    };
    let query = NavigationRouteRequest {
        start: [0.5, 0., 0.5],
        goal: [1.5, 0., 1.5],
        ..request()
    };
    let route = route_navigation(&bake_navigation(&source).unwrap(), &query).unwrap();
    assert_eq!(route.portals, vec![id(10), id(12)]);
    assert_eq!(
        route,
        route_navigation(&bake_navigation(&source).unwrap(), &query).unwrap()
    );
    for p in source.portals.values_mut() {
        p.bidirectional = false;
    }
    let reversed = NavigationRouteRequest {
        start: query.goal,
        goal: query.start,
        ..query
    };
    assert_eq!(
        route_navigation(&bake_navigation(&source).unwrap(), &reversed)
            .unwrap()
            .status,
        NavigationRouteStatus::Disconnected
    );
}
#[test]
fn malformed_shapes_portals_profiles_and_budget_are_rejected() {
    for case in [
        "nonplanar",
        "concave",
        "reversed",
        "degenerate",
        "portal_gap",
        "portal_interior",
        "portal_self",
        "id",
        "clearance",
    ] {
        let mut source = mesh();
        match case {
            "nonplanar" => source.regions.get_mut(&id(1)).unwrap().vertices[0][1] = 0.1,
            "concave" => source.regions.get_mut(&id(1)).unwrap().vertices[1] = [1., 0., 1.],
            "reversed" => source.regions.get_mut(&id(1)).unwrap().vertices.reverse(),
            "degenerate" => source.regions.get_mut(&id(1)).unwrap().vertices[1] = [0., 0., 0.],
            "portal_gap" => source.portals.get_mut(&id(10)).unwrap().endpoints[0][0] += 0.1,
            "portal_interior" => {
                source.portals.get_mut(&id(10)).unwrap().endpoints = [[1., 0., 2.], [1., 0., 3.]]
            }
            "portal_self" => source.portals.get_mut(&id(10)).unwrap().to = id(1),
            "id" => {
                let v = source.regions.remove(&id(1)).unwrap();
                source.regions.insert("human label".into(), v);
            }
            "clearance" => source.regions.get_mut(&id(1)).unwrap().clearance.height = 0.1,
            _ => unreachable!(),
        }
        let bake_error = bake_navigation(&source).unwrap_err();
        assert_eq!(
            validate_navigation_mesh(&source).unwrap_err(),
            bake_error.to_string(),
            "{case}"
        );
    }
    let baked = bake_navigation(&mesh()).unwrap();
    let mut query = request();
    query.start[0] = f32::NAN;
    assert!(route_navigation(&baked, &query).is_err());
    query = request();
    query.max_visited = MAX_NAVIGATION_VISITED + 1;
    assert!(route_navigation(&baked, &query).is_err());
    query = request();
    query.excluded_regions.insert(id(999));
    assert!(route_navigation(&baked, &query).is_err());
}
#[test]
fn mesh_admission_validates_off_mesh_links_and_nonfinite_geometry() {
    let mut source = mesh();
    let link_id = id(20);
    source.links.insert(
        link_id.clone(),
        NavigationLink {
            from: id(1),
            to: id(3),
            entry: [1., 0., 1.],
            exit: [5., 0., 1.],
            kind: NavigationLinkKind::Jump,
            clearance: NavigationClearance {
                radius: 0.4,
                height: 1.8,
            },
            enabled: false,
            extra_cost: 2.,
        },
    );
    validate_navigation_mesh(&source).unwrap();
    let baked = bake_navigation(&source).unwrap();
    assert_eq!(baked.source_hash, navigation_source_hash(&source).unwrap());
    assert_eq!(baked.links, source.links);

    // Disabled links must pass the same checks as currently traversable links.
    source.links.get_mut(&link_id).unwrap().exit[1] = 0.01;
    let error = bake_navigation(&source).unwrap_err();
    assert_eq!(error.code, "link_anchor");
    assert_eq!(error.path, format!("/links/{link_id}/exit"));
    assert_eq!(validate_navigation_mesh(&source), Err(error.to_string()));

    // With multiple errors, both entry points must still diagnose regions
    // before portals, then links, in the original source order.
    source.links.get_mut(&link_id).unwrap().extra_cost = f32::INFINITY;
    let error = bake_navigation(&source).unwrap_err();
    assert_eq!(error.code, "link_bounds");
    assert_eq!(error.path, format!("/links/{link_id}"));
    assert_eq!(validate_navigation_mesh(&source), Err(error.to_string()));

    source.portals.get_mut(&id(10)).unwrap().to = id(99);
    let error = bake_navigation(&source).unwrap_err();
    assert_eq!(error.code, "portal_reference");
    assert_eq!(error.path, format!("/portals/{}/to", id(10)));
    assert_eq!(validate_navigation_mesh(&source), Err(error.to_string()));

    source.regions.get_mut(&id(1)).unwrap().vertices[0][1] = f32::NAN;
    let error = bake_navigation(&source).unwrap_err();
    assert_eq!(error.code, "point_bounds");
    assert_eq!(error.path, format!("/regions/{}/vertices/0", id(1)));
    assert_eq!(validate_navigation_mesh(&source), Err(error.to_string()));
}

#[test]
fn derived_bake_tampering_and_changed_source_cannot_be_reused() {
    let source = mesh();
    let original = bake_navigation(&source).unwrap();
    for case in ["normal", "slope", "hash", "portal", "version"] {
        let mut bad = original.clone();
        match case {
            "normal" => bad.regions.get_mut(&id(1)).unwrap().normal = [0., 0., 0.],
            "slope" => bad.regions.get_mut(&id(1)).unwrap().slope_degrees = 1.,
            "hash" => bad.source_hash = "0".repeat(64),
            "portal" => bad.portals.get_mut(&id(10)).unwrap().bidirectional = false,
            "version" => bad.version = 2,
            _ => unreachable!(),
        }
        assert!(validate_navigation_bake(&source, &bad).is_err(), "{case}");
        assert!(route_navigation(&bad, &request()).is_err(), "{case}");
    }
    let mut changed = source.clone();
    changed.regions.get_mut(&id(1)).unwrap().clearance.radius = 0.45;
    assert!(validate_navigation_bake(&changed, &original).is_err());
}

#[test]
fn source_identity_survives_json_signed_zero_normalization() {
    let source = mesh();
    let mut negative = source.clone();
    negative.regions.get_mut(&id(1)).unwrap().vertices[0][1] = -0.0;
    assert_eq!(
        navigation_source_hash(&source).unwrap(),
        navigation_source_hash(&negative).unwrap()
    );
    let baked = bake_navigation(&negative).unwrap();
    validate_navigation_bake(&source, &baked).unwrap();
}

#[test]
fn prepared_queries_preserve_results_and_reject_untrusted_bakes_and_queries() {
    let source = mesh();
    let prepared = PreparedNavigation::from_mesh(&source).unwrap();
    let query = request();
    assert_eq!(
        prepared.route(&query).unwrap(),
        route_navigation(prepared.bake(), &query).unwrap()
    );
    assert_eq!(
        prepared
            .project(&query.profile, query.start, 1., &BTreeSet::new())
            .unwrap(),
        project_navigation(
            prepared.bake(),
            &query.profile,
            query.start,
            1.,
            &BTreeSet::new()
        )
        .unwrap()
    );
    let restored = PreparedNavigation::from_bake(
        serde_json::from_value(serde_json::to_value(prepared.bake()).unwrap()).unwrap(),
    )
    .unwrap();
    assert_eq!(
        restored.route(&query).unwrap(),
        prepared.route(&query).unwrap()
    );
    let mut changed = prepared.bake().clone();
    changed.regions.values_mut().next().unwrap().normal = [0.; 3];
    assert!(PreparedNavigation::from_bake(changed).is_err());
    let mut invalid = query;
    invalid.start[0] = f32::NAN;
    assert!(prepared.route(&invalid).is_err());
    invalid = request();
    invalid.max_visited = 0;
    assert!(prepared.route(&invalid).is_err());
}
