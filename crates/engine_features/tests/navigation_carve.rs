use engine_features::*;
use std::collections::BTreeMap;
fn id(n: u32) -> String {
    format!("90000000-0000-4000-8000-{n:012}")
}
fn region(x0: f32, x1: f32) -> NavigationRegion {
    NavigationRegion {
        vertices: vec![[x0, 0., -4.], [x0, 0., 4.], [x1, 0., 4.], [x1, 0., -4.]],
        clearance: NavigationClearance {
            radius: 0.5,
            height: 2.,
        },
    }
}
fn source() -> NavigationBake {
    bake_navigation(&NavigationMesh {
        regions: BTreeMap::from([(id(1), region(-5., 0.)), (id(2), region(0., 5.))]),
        portals: BTreeMap::from([(
            id(3),
            NavigationPortal {
                from: id(1),
                to: id(2),
                endpoints: [[0., 0., -3.], [0., 0., 3.]],
                bidirectional: false,
            },
        )]),
        links: Default::default(),
    })
    .unwrap()
}
fn query() -> NavigationRouteRequest {
    NavigationRouteRequest {
        start: [-4., 0., 0.],
        goal: [4., 0., 0.],
        profile: NavigationQueryProfile {
            radius: 0.4,
            height: 1.8,
            max_slope_degrees: 45.,
        },
        max_projection_distance: 0.05,
        max_visited: MAX_NAVIGATION_VISITED,
        excluded_regions: Default::default(),
        excluded_links: Default::default(),
        traversal: None,
    }
}
#[test]
fn prepared_carving_matches_checked_api_and_keeps_request_validation() {
    let source = source();
    let prepared = PreparedNavigation::from_bake(source.clone()).unwrap();
    for boxes in [
        vec![],
        vec![NavigationCarveBox {
            min: [-1., -1., -1.],
            max: [1., 2., 1.],
        }],
        vec![NavigationCarveBox {
            min: [-10., -1., -10.],
            max: [10., 3., 10.],
        }],
        vec![NavigationCarveBox {
            min: [1., 0., 0.],
            max: [0., 1., 1.],
        }],
    ] {
        assert_eq!(
            prepared.carve(query().profile, &boxes),
            carve_navigation(&source, query().profile, &boxes)
        );
    }
    let bad_profile = NavigationQueryProfile {
        radius: -1.,
        ..query().profile
    };
    assert!(prepared.carve(bad_profile, &[]).is_err());
    let mut tampered = source.clone();
    tampered.source_hash = "0".repeat(64);
    assert!(PreparedNavigation::from_bake(tampered).is_err());
    assert_eq!(prepared.bake(), &source);
}
#[test]
fn carves_connected_corridor_without_inventing_reverse_portal() {
    let source = source();
    let query = query();
    let result = carve_navigation(
        &source,
        query.profile,
        &[NavigationCarveBox {
            min: [-1., -1., -1.],
            max: [1., 2., 1.],
        }],
    )
    .unwrap();
    let bake = result.bake.unwrap();
    let route = route_navigation(&bake, &query).unwrap();
    assert_eq!(route.status, NavigationRouteStatus::Found);
    for segment in route.waypoints.windows(2) {
        for i in 0..=100 {
            let t = i as f32 / 100.;
            let x = segment[0][0] + (segment[1][0] - segment[0][0]) * t;
            let z = segment[0][2] + (segment[1][2] - segment[0][2]) * t;
            assert!(x.abs() >= 1.3999 || z.abs() >= 1.3999, "{x},{z}");
        }
    }
    let mut reverse = query;
    std::mem::swap(&mut reverse.start, &mut reverse.goal);
    assert_eq!(
        route_navigation(&bake, &reverse).unwrap().status,
        NavigationRouteStatus::Disconnected
    );
    assert_eq!(source, self::source());
}
#[test]
fn remote_and_overhead_boxes_preserve_source_and_full_cover_is_explicit() {
    let source = source();
    for b in [
        NavigationCarveBox {
            min: [30., -1., -1.],
            max: [31., 1., 1.],
        },
        NavigationCarveBox {
            min: [-10., 3., -10.],
            max: [10., 4., 10.],
        },
    ] {
        assert_eq!(
            carve_navigation(&source, query().profile, &[b])
                .unwrap()
                .bake,
            Some(source.clone())
        );
    }
    let result = carve_navigation(
        &source,
        query().profile,
        &[NavigationCarveBox {
            min: [-10., -1., -10.],
            max: [10., 3., 10.],
        }],
    )
    .unwrap();
    assert!(result.bake.is_none());
    assert!(result.descendants.values().all(|ids| ids.is_empty()));
}
#[test]
fn disconnected_original_regions_remain_disconnected_and_capacity_is_bounded() {
    let mut source = source();
    source.portals.clear();
    let mesh = NavigationMesh {
        regions: source
            .regions
            .iter()
            .map(|(id, r)| {
                (
                    id.clone(),
                    NavigationRegion {
                        vertices: r.vertices.clone(),
                        clearance: r.clearance,
                    },
                )
            })
            .collect(),
        portals: Default::default(),
        links: Default::default(),
    };
    let source = bake_navigation(&mesh).unwrap();
    let b = NavigationCarveBox {
        min: [-1., -1., -1.],
        max: [1., 2., 1.],
    };
    let bake = carve_navigation(&source, query().profile, std::slice::from_ref(&b))
        .unwrap()
        .bake
        .unwrap();
    assert_eq!(
        route_navigation(&bake, &query()).unwrap().status,
        NavigationRouteStatus::Disconnected
    );
    assert!(carve_navigation(&source, query().profile, &vec![b; 129]).is_err());
}
