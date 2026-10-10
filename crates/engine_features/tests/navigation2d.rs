#[path = "../examples/support/navigation2d.rs"]
mod demo;
use engine_core::EngineBuilder;
use engine_features::*;
use serde_json::json;
use std::collections::BTreeSet;

fn open_map(width: u16, height: u16) -> GridMap {
    GridMap {
        width,
        height,
        costs: vec![1; usize::from(width) * usize::from(height)],
    }
}
fn frame() -> NavigationGrid2d {
    NavigationGrid2d {
        origin: [0.; 2],
        cell_size: [1.; 2],
    }
}
fn profile() -> NavigationProfile2d {
    NavigationProfile2d {
        radius: 0.05,
        skin_width: 0.,
    }
}
fn query(start: [f32; 2], goal: [f32; 2]) -> NavigationQuery2d {
    NavigationQuery2d {
        start,
        goal,
        profile: profile(),
        excluded_cells: BTreeSet::new(),
        max_cost: MAX_NAVIGATION_COST2D,
    }
}

#[test]
fn weighted_routes_preserve_exact_links_and_deterministic_cell_ties() {
    let mut map = open_map(4, 3);
    map.costs[1] = 9;
    let mut request = query([0.2, 0.3], [3.8, 0.3]);
    request.max_cost = 5;
    let result = route_navigation2d(&map, &frame(), &request).unwrap();
    assert_eq!(result.status, NavigationRouteStatus2d::Found);
    let route = result.route.unwrap();
    assert_eq!(route.cost, 5);
    assert_eq!(
        route.cells,
        [[0, 0], [0, 1], [1, 1], [2, 1], [2, 0], [3, 0]]
    );
    assert_eq!(route.waypoints.first(), Some(&request.start));
    assert_eq!(route.waypoints.last(), Some(&request.goal));
    let prepared = prepare_navigation_grid2d(&map, &frame(), &profile(), &BTreeSet::new()).unwrap();
    for pair in route.waypoints.windows(2) {
        assert!(prepared.segment_clear(pair[0], pair[1]).unwrap());
        assert_ne!(pair[0], pair[1]);
    }
    request.max_cost = 4;
    let result = route_navigation2d(&map, &frame(), &request).unwrap();
    assert_eq!(result.status, NavigationRouteStatus2d::Unreachable);
    assert!(result.route.is_none());
}

#[test]
fn world_frame_rows_grow_positive_y_independently_of_owner_transform() {
    let map = open_map(3, 3);
    let frame = NavigationGrid2d {
        origin: [-4., 10.],
        cell_size: [2., 0.5],
    };
    let request = query([-3., 10.25], [1., 11.25]);
    let result = route_navigation2d(&map, &frame, &request).unwrap();
    let route = result.route.unwrap();
    assert_eq!(route.cells.first(), Some(&[0, 0]));
    assert_eq!(route.cells.last(), Some(&[2, 2]));
    let inspection = inspect_navigation_grid2d(&map, &frame, &profile(), &BTreeSet::new()).unwrap();
    assert_eq!(inspection.bounds, [[-4., 10.], [2., 11.5]]);
    assert_eq!(inspection.eligible_cells.len(), 9);
    let mut scene = demo::scene_with(&map, &frame);
    scene
        .entities
        .get_mut(demo::GRID)
        .unwrap()
        .components
        .insert(
            "engine.transform3d@1".into(),
            json!({"translation":[999,77,5],"rotation":[0,0,0,1],"scale":[3,3,3]}),
        );
    let run = demo::builder().unwrap().build(scene, 7).unwrap();
    let actual = route_navigation2d(
        run.world().get::<GridMap>(demo::GRID).unwrap(),
        run.world().get::<NavigationGrid2d>(demo::GRID).unwrap(),
        &request,
    )
    .unwrap();
    assert_eq!(actual.route, Some(route));
}

#[test]
fn conservative_clearance_rejects_blocked_touch_outer_touch_and_excluded_starts() {
    let mut map = open_map(5, 5);
    map.costs[2 * 5 + 2] = 0;
    let clearance = NavigationProfile2d {
        radius: 0.5,
        skin_width: 0.,
    };
    let prepared = prepare_navigation_grid2d(&map, &frame(), &clearance, &BTreeSet::new()).unwrap();
    assert!(!prepared.segment_clear([0.5, 0.5], [0.5, 0.5]).unwrap());
    assert!(!prepared.segment_clear([1.5, 2.5], [1.5, 2.5]).unwrap());
    assert!(prepared.segment_clear([1.49, 2.5], [1.49, 2.5]).unwrap());
    assert!(!prepared.segment_clear([-1., 2.], [1., 2.]).unwrap());
    assert!(prepared.segment_clear([f32::NAN, 2.], [1., 2.]).is_err());
    let exclusions = BTreeSet::from([[1, 1]]);
    let prepared = prepare_navigation_grid2d(&map, &frame(), &profile(), &exclusions).unwrap();
    assert_eq!(
        prepared.route([1.5, 1.5], [3.5, 3.5], 10).unwrap().status,
        NavigationRouteStatus2d::StartBlocked
    );
    assert_eq!(
        prepared.route([3.5, 3.5], [1.5, 1.5], 10).unwrap().status,
        NavigationRouteStatus2d::GoalBlocked
    );
    assert_eq!(
        prepared.route([1.5, 1.5], [1.5, 1.5], 0).unwrap().status,
        NavigationRouteStatus2d::StartBlocked
    );
}

#[test]
fn identical_endpoints_do_not_visit_center_but_distinct_same_cell_links_are_checked() {
    let map = open_map(3, 3);
    let start = [1.2, 1.3];
    let same = route_navigation2d(&map, &frame(), &query(start, start)).unwrap();
    assert_eq!(same.route.unwrap().waypoints, [start]);
    let distinct = route_navigation2d(&map, &frame(), &query(start, [1.8, 1.7])).unwrap();
    let route = distinct.route.unwrap();
    assert_eq!(route.cells, [[1, 1]]);
    assert_eq!(route.cost, 0);
    assert_eq!(route.waypoints, [start, [1.5, 1.5], [1.8, 1.7]]);

    // Unequal cell axes make two individually clear endpoint squares insufficient
    // to prove their rectangular link. The missing corner is blocked here.
    let mut map = open_map(4, 4);
    map.costs[2 * 4] = 0;
    let frame = NavigationGrid2d {
        origin: [0.; 2],
        cell_size: [1., 2.],
    };
    let profile = NavigationProfile2d {
        radius: 0.6,
        skin_width: 0.,
    };
    let prepared = prepare_navigation_grid2d(&map, &frame, &profile, &BTreeSet::new()).unwrap();
    let start = [1.9, 3.9];
    assert!(prepared.segment_clear(start, start).unwrap());
    assert!(prepared.segment_clear([1.5, 3.], [1.5, 3.]).unwrap());
    assert!(!prepared.segment_clear(start, [1.5, 3.]).unwrap());
    let blocked = prepared.route(start, [1.2, 2.2], 10).unwrap();
    assert_eq!(blocked.status, NavigationRouteStatus2d::StartBlocked);
    assert!(blocked.reason.contains("link"));
    assert_eq!(
        prepared
            .route(start, start, 0)
            .unwrap()
            .route
            .unwrap()
            .waypoints,
        [start]
    );
}

#[test]
fn route_limit_is_explicit_and_never_returns_a_partial_success() {
    let mut map = open_map(256, 5);
    map.costs.fill(0);
    for y in [0, 2, 4] {
        for x in 0..256 {
            map.costs[y * 256 + x] = 1;
        }
    }
    map.costs[256 + 255] = 1;
    map.costs[3 * 256] = 1;
    let result = route_navigation2d(&map, &frame(), &query([0.5, 0.5], [255.5, 4.5])).unwrap();
    assert_eq!(result.status, NavigationRouteStatus2d::RouteLimit);
    assert!(result.route.is_none());
}

#[test]
fn source_and_preparation_hashes_separate_geometry_from_policy() {
    let mut map = open_map(4, 4);
    let frame = frame();
    let base = prepare_navigation_grid2d(&map, &frame, &profile(), &BTreeSet::new()).unwrap();
    let excluded =
        prepare_navigation_grid2d(&map, &frame, &profile(), &BTreeSet::from([[1, 1]])).unwrap();
    assert_eq!(base.source_hash(), excluded.source_hash());
    assert_ne!(base.preparation_hash(), excluded.preparation_hash());
    let wide = prepare_navigation_grid2d(
        &map,
        &frame,
        &NavigationProfile2d {
            radius: 0.2,
            ..profile()
        },
        &BTreeSet::new(),
    )
    .unwrap();
    assert_ne!(base.preparation_hash(), wide.preparation_hash());
    let signed = NavigationGrid2d {
        origin: [-0., 0.],
        ..frame
    };
    assert_eq!(
        base.source_hash(),
        navigation_grid2d_source_hash(&map, &signed).unwrap()
    );
    map.costs[3] += 1;
    assert_ne!(
        base.source_hash(),
        navigation_grid2d_source_hash(&map, &frame).unwrap()
    );
}

#[test]
fn invalid_frames_queries_and_scene_capacity_fail_before_search() {
    let map = open_map(4, 4);
    for frame in [
        NavigationGrid2d {
            origin: [f32::INFINITY, 0.],
            ..frame()
        },
        NavigationGrid2d {
            cell_size: [0.001, 1.],
            ..frame()
        },
        NavigationGrid2d {
            cell_size: [1001., 1.],
            ..frame()
        },
        NavigationGrid2d {
            origin: [99999., 0.],
            ..frame()
        },
    ] {
        assert!(validate_navigation_source2d(&map, &frame).is_err());
    }
    assert!(
        prepare_navigation_grid2d(&map, &frame(), &profile(), &BTreeSet::from([[4, 0]])).is_err()
    );
    let mut invalid = query([1.5, 1.5], [2.5, 2.5]);
    invalid.max_cost = MAX_NAVIGATION_COST2D + 1;
    assert!(route_navigation2d(&map, &frame(), &invalid).is_err());
    invalid.max_cost = 10;
    invalid.goal[0] = f32::NAN;
    assert!(route_navigation2d(&map, &frame(), &invalid).is_err());
    let mut scene = demo::scene_with(&map, &frame());
    scene
        .entities
        .get_mut(demo::GRID)
        .unwrap()
        .components
        .remove(GRID_MAP);
    assert!(demo::builder().unwrap().build(scene, 0).is_err());
    let mut scene = demo::scene_with(&map, &frame());
    let entity = scene.entities[demo::GRID].clone();
    for index in 101..=116 {
        scene.entities.insert(
            format!("d8000000-0000-4000-8000-{index:012}"),
            entity.clone(),
        );
    }
    assert!(
        demo::builder()
            .unwrap()
            .build(scene, 0)
            .err()
            .unwrap()
            .contains("16 grids")
    );
    let mut scene = demo::scene_with(&open_map(128, 128), &frame());
    let entity = demo::scene_with(&open_map(1, 1), &frame()).entities[demo::GRID].clone();
    scene
        .entities
        .insert("d8000000-0000-4000-8000-000000000001".into(), entity);
    assert!(
        demo::builder()
            .unwrap()
            .build(scene, 0)
            .err()
            .unwrap()
            .contains("16384 total")
    );
}

fn brute_clear(
    map: &GridMap,
    frame: &NavigationGrid2d,
    profile: &NavigationProfile2d,
    excluded: &BTreeSet<GridCell>,
    start: [f32; 2],
    end: [f32; 2],
) -> bool {
    let half = f64::from(profile.radius) + f64::from(profile.skin_width);
    let minimum = [0, 1].map(|axis| f64::from(start[axis].min(end[axis])) - half);
    let maximum = [0, 1].map(|axis| f64::from(start[axis].max(end[axis])) + half);
    for axis in 0..2 {
        let origin = f64::from(frame.origin[axis]);
        let extent =
            origin + f64::from([map.width, map.height][axis]) * f64::from(frame.cell_size[axis]);
        if minimum[axis] <= origin || maximum[axis] >= extent {
            return false;
        }
    }
    for y in 0..map.height {
        for x in 0..map.width {
            if map.walkable([x, y]) && !excluded.contains(&[x, y]) {
                continue;
            }
            let low = [x, y].map(f64::from);
            let intersects = (0..2).all(|axis| {
                let origin = f64::from(frame.origin[axis]);
                let size = f64::from(frame.cell_size[axis]);
                origin + low[axis] * size <= maximum[axis]
                    && origin + (low[axis] + 1.) * size >= minimum[axis]
            });
            if intersects {
                return false;
            }
        }
    }
    true
}

#[test]
fn prefix_queries_match_independent_closed_rectangle_oracle_at_boundaries_and_offsets() {
    let mut map = open_map(7, 6);
    for index in [8, 12, 18, 27, 35] {
        map.costs[index] = 0;
    }
    let excluded = BTreeSet::from([[4, 2]]);
    for frame in [
        frame(),
        NavigationGrid2d {
            origin: [-17.25, 4.125],
            cell_size: [0.3, 0.7],
        },
        NavigationGrid2d {
            origin: [90000., -99999.],
            cell_size: [0.01, 0.02],
        },
    ] {
        let profile = NavigationProfile2d {
            radius: frame.cell_size[0] * 0.125,
            skin_width: 0.,
        };
        let prepared = prepare_navigation_grid2d(&map, &frame, &profile, &excluded).unwrap();
        // Deterministic off-center and exact binary-grid-boundary samples; the
        // oracle scans all blocked rectangles rather than sharing prefix indices.
        for index in 0..512 {
            let point = |a: usize, b: usize| {
                [
                    (f64::from(frame.origin[0])
                        + (a % 113) as f64 / 16. * f64::from(frame.cell_size[0]))
                        as f32,
                    (f64::from(frame.origin[1])
                        + (b % 97) as f64 / 16. * f64::from(frame.cell_size[1]))
                        as f32,
                ]
            };
            let start = point(index * 13, index * 7);
            let end = point(index * 17 + 3, index * 11 + 5);
            assert_eq!(
                prepared.segment_clear(start, end).unwrap(),
                brute_clear(&map, &frame, &profile, &excluded, start, end),
                "{frame:?}: {start:?} -> {end:?}"
            );
        }
    }
}

#[test]
fn schemas_are_shared_and_checkpoint_observation_is_read_only() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    let report = demo::report().unwrap();
    assert_eq!(report["query_read_only"], true);
    assert_eq!(report["checkpoint_roundtrip"], true);
    assert_eq!(report["zero_delta_preserved"], true);
    assert_eq!(
        navigation_query2d_schema()["properties"]["profile"],
        navigation_profile2d_schema()
    );
    assert_eq!(
        navigation_query2d_schema()["properties"]["excluded_cells"],
        navigation_excluded_cells_schema()
    );
    assert_eq!(
        grid_map_schema()["properties"]["costs"]["maxItems"],
        MAX_GRID_CELLS
    );
}
