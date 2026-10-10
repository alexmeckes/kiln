use engine_features::*;
use std::collections::{BTreeMap, BTreeSet};
fn id(n: u32) -> String {
    format!("81000000-0000-4000-8000-{n:012}")
}
fn surface(min: [f32; 2], max: [f32; 2], elevation: [f32; 3]) -> NavigationSurfacePatch {
    NavigationSurfacePatch {
        min,
        max,
        elevation,
    }
}
fn recipe() -> NavigationSurfaceRecipe {
    NavigationSurfaceRecipe {
        profile: NavigationQueryProfile {
            radius: 0.5,
            height: 2.,
            max_slope_degrees: 45.,
        },
        surfaces: BTreeMap::from([(id(1), surface([-8., -8.], [8., 8.], [0.; 3]))]),
        blockers: BTreeMap::from([(
            id(10),
            NavigationBlocker {
                min: [-0.5, 0., -4.],
                max: [0.5, 3., 4.],
            },
        )]),
    }
}
fn route(prepared: &NavigationPreparation, start: [f32; 3], goal: [f32; 3]) -> NavigationRoute {
    route_navigation(
        &prepared.bake,
        &NavigationRouteRequest {
            traversal: None,
            excluded_links: Default::default(),
            start,
            goal,
            profile: NavigationQueryProfile {
                radius: 0.4,
                height: 1.8,
                max_slope_degrees: 45.,
            },
            max_projection_distance: 0.1,
            max_visited: MAX_NAVIGATION_VISITED,
            excluded_regions: BTreeSet::new(),
        },
    )
    .unwrap()
}
#[test]
fn raw_floors_generate_a_clear_corridor_around_expanded_obstacles() {
    let input = recipe();
    let prepared = prepare_navigation(&input).unwrap();
    assert!(prepared.mesh.regions.len() > 1);
    let routed = route(&prepared, [-5., 0., 0.], [5., 0., 0.]);
    assert_eq!(routed.status, NavigationRouteStatus::Found);
    assert!(routed.waypoints.iter().any(|p| p[2].abs() >= 4.5));
    for segment in routed.waypoints.windows(2) {
        for sample in 0..=100 {
            let t = sample as f32 / 100.;
            let x = segment[0][0] + (segment[1][0] - segment[0][0]) * t;
            let z = segment[0][2] + (segment[1][2] - segment[0][2]) * t;
            assert!(x.abs() <= 7.5 && z.abs() <= 7.5);
            assert!(x.abs() >= 1. || z.abs() >= 4.5, "Unsafe center {x},{z}");
        }
    }
    assert_eq!(prepared, prepare_navigation(&input).unwrap());
}
#[test]
fn ramp_and_floor_keep_shared_seams_but_real_gaps_stay_disconnected() {
    let input = NavigationSurfaceRecipe {
        profile: recipe().profile,
        blockers: BTreeMap::new(),
        surfaces: BTreeMap::from([
            (id(1), surface([-4., -2.], [0., 2.], [0.; 3])),
            (id(2), surface([0., -2.], [4., 2.], [0., 0.5, 0.])),
            (id(3), surface([4., -2.], [8., 2.], [2., 0., 0.])),
            (id(4), surface([10., -2.], [14., 2.], [2., 0., 0.])),
        ]),
    };
    let prepared = prepare_navigation(&input).unwrap();
    assert_eq!(
        route(&prepared, [-2., 0., 0.], [6., 2., 0.]).status,
        NavigationRouteStatus::Found
    );
    assert_eq!(
        route(&prepared, [-2., 0., 0.], [12., 2., 0.]).status,
        NavigationRouteStatus::Disconnected
    );
    let mut steep = input;
    steep.profile.max_slope_degrees = 20.;
    assert_eq!(
        prepare_navigation(&steep).unwrap_err().code,
        "navigation_surface_slope"
    );
}
#[test]
fn overhead_blockers_and_narrow_passages_remove_unsafe_floor() {
    let mut input = recipe();
    input.blockers = BTreeMap::from([(
        id(10),
        NavigationBlocker {
            min: [-1., 1.5, -8.],
            max: [1., 2.5, 8.],
        },
    )]);
    let prepared = prepare_navigation(&input).unwrap();
    assert_eq!(
        route(&prepared, [-5., 0., 0.], [5., 0., 0.]).status,
        NavigationRouteStatus::Disconnected
    );
    input.blockers.get_mut(&id(10)).unwrap().min[1] = 2.1;
    let prepared = prepare_navigation(&input).unwrap();
    assert_eq!(
        route(&prepared, [-5., 0., 0.], [5., 0., 0.]).status,
        NavigationRouteStatus::Found
    );
    input.surfaces = BTreeMap::from([(id(1), surface([0., 0.], [0.9, 5.], [0.; 3]))]);
    input.blockers.clear();
    assert!(
        prepare_navigation(&input).is_err(),
        "No capsule center fits a floor narrower than its diameter"
    );
}
#[test]
fn disconnected_high_floors_do_not_certify_clearance_over_ledge() {
    let input = NavigationSurfaceRecipe {
        profile: recipe().profile,
        blockers: BTreeMap::new(),
        surfaces: BTreeMap::from([
            (id(1), surface([-4., -4.], [4., 4.], [0.; 3])),
            (id(2), surface([4., -4.], [8., 4.], [5., 0., 0.])),
        ]),
    };
    let prepared = prepare_navigation(&input).unwrap();
    assert_eq!(
        route(&prepared, [0., 0., 0.], [6., 5., 0.]).status,
        NavigationRouteStatus::Disconnected
    );
    for region in prepared.mesh.regions.values() {
        for p in &region.vertices {
            if p[1] == 0. {
                assert!(p[0] <= 3.5);
            } else {
                assert!(p[0] >= 4.5);
            }
        }
    }
}
#[test]
fn signed_zero_roundtrip_preserves_generated_ids_and_bake_identity() {
    let mut input = recipe();
    input.blockers.clear();
    input.surfaces.get_mut(&id(1)).unwrap().elevation = [-0., 0., -0.];
    let before = prepare_navigation(&input).unwrap();
    input.surfaces.get_mut(&id(1)).unwrap().elevation = [0., -0., 0.];
    assert_eq!(before, prepare_navigation(&input).unwrap());
}
#[test]
fn overlap_and_work_budgets_fail_with_structured_diagnostics() {
    let mut input = recipe();
    input.surfaces.insert(id(2), input.surfaces[&id(1)].clone());
    assert_eq!(
        prepare_navigation(&input).unwrap_err().code,
        "navigation_surface_overlap"
    );
    input.surfaces.remove(&id(2));
    for n in 0..129 {
        input.blockers.insert(
            id(100 + n),
            NavigationBlocker {
                min: [0., 0., 0.],
                max: [1., 1., 1.],
            },
        );
    }
    assert_eq!(
        prepare_navigation(&input).unwrap_err().code,
        "navigation_recipe_bounds"
    );
}
