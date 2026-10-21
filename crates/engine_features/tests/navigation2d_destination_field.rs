use base64::{Engine as _, engine::general_purpose::STANDARD};
use engine_core::jobs::{JobStep, RuntimeJob};
use engine_features::*;
use std::collections::BTreeSet;

fn prepare(map: &GridMap, excluded: &BTreeSet<GridCell>) -> PreparedNavigation2d {
    prepare_navigation_grid2d(
        map,
        &NavigationGrid2d {
            origin: [0.; 2],
            cell_size: [1.; 2],
        },
        &NavigationProfile2d {
            radius: 0.05,
            skin_width: 0.,
        },
        excluded,
    )
    .unwrap()
}
fn map(width: u16, height: u16) -> GridMap {
    GridMap {
        width,
        height,
        costs: vec![1; usize::from(width) * usize::from(height)],
    }
}
fn finish(
    input: &NavigationDestinationFieldJobInput2d,
    mut progress: NavigationDestinationFieldJobProgress2d,
) -> (
    NavigationDestinationFieldJobProgress2d,
    NavigationDestinationField2d,
) {
    NavigationDestinationFieldJob2d::validate_input(input).unwrap();
    let reservation = NavigationDestinationFieldJob2d::reserved_bytes(input).unwrap();
    assert!(reservation <= 512 * 1024);
    let size = |value: serde_json::Value| serde_json::to_vec(&value).unwrap().len();
    let input_size = size(serde_json::to_value(input).unwrap());
    for _ in 0..128 {
        NavigationDestinationFieldJob2d::validate_progress(input, &progress).unwrap();
        let restored = serde_json::from_value(serde_json::to_value(&progress).unwrap()).unwrap();
        let previous = progress.settled_cells();
        let original = NavigationDestinationFieldJob2d::step(input, &progress).unwrap();
        let replay = NavigationDestinationFieldJob2d::step(input, &restored).unwrap();
        match (original, replay) {
            (JobStep::Continue(next), JobStep::Continue(restored)) => {
                assert_eq!(next, restored);
                assert!(
                    next.settled_cells() - previous
                        <= NAVIGATION_DESTINATION_FIELD_JOB_WORK2D as u32
                );
                assert!(
                    input_size + size(serde_json::to_value(&next).unwrap()) + 4096 < reservation
                );
                progress = next;
            }
            (
                JobStep::Complete { progress, output },
                JobStep::Complete {
                    progress: restored,
                    output: replay,
                },
            ) => {
                assert_eq!(progress, restored);
                assert_eq!(output, replay);
                assert!(
                    progress.settled_cells() - previous
                        <= NAVIGATION_DESTINATION_FIELD_JOB_WORK2D as u32
                );
                NavigationDestinationFieldJob2d::validate_progress(input, &progress).unwrap();
                NavigationDestinationFieldJob2d::validate_output(input, &progress, &output)
                    .unwrap();
                assert!(
                    input_size
                        + size(serde_json::to_value(&progress).unwrap())
                        + size(serde_json::to_value(&output).unwrap())
                        + 4096
                        < reservation
                );
                return (progress, output);
            }
            _ => panic!("Restoration changed field completion timing"),
        }
    }
    panic!("Field exceeded bounded work");
}
fn certify(
    prepared: &PreparedNavigation2d,
    goal: [f32; 2],
) -> ValidatedNavigationDestinationField2d {
    let (input, progress) = prepared.capture_destination_field_job(goal).unwrap();
    let input = serde_json::from_value(serde_json::to_value(input).unwrap()).unwrap();
    let (_, output) = finish(&input, progress);
    prepared.certify_destination_field(&input, &output).unwrap()
}
fn compare(
    prepared: &PreparedNavigation2d,
    field: &ValidatedNavigationDestinationField2d,
    start: [f32; 2],
    goal: [f32; 2],
    budget: u32,
) {
    let expected = prepared.route(start, goal, budget).unwrap();
    let result = field.route(prepared, start, budget).unwrap();
    assert_eq!(
        result.status, expected.status,
        "start {start:?} goal {goal:?} budget {budget}"
    );
    assert_eq!(result.query, expected.query);
    assert_eq!(
        result.route.as_ref().map(|r| r.cost),
        expected.route.as_ref().map(|r| r.cost)
    );
    if let Some(route) = result.route {
        assert_eq!(route.waypoints.first(), Some(&start));
        assert_eq!(route.waypoints.last(), Some(&goal));
        assert!(route.cells.len() <= MAX_NAVIGATION_PATH_CELLS2D);
        assert!(
            route
                .cells
                .windows(2)
                .all(|pair| GridMap::distance(pair[0], pair[1]) == 1)
        );
    }
}

#[test]
fn reverse_entering_costs_match_forward_oracle_for_many_starts_and_budgets() {
    for seed in 0..24usize {
        let mut source = map(11, 9);
        for (index, cost) in source.costs.iter_mut().enumerate() {
            let value = (index * 7919 + seed * 104729 + index * index * 13) % 37;
            *cost = match value {
                0..=3 => 0,
                4..=27 => 1,
                _ => (value - 25) as u16,
            };
        }
        source.costs[98] = 13;
        let prepared = prepare(&source, &BTreeSet::from([[(seed % 9 + 1) as u16, 4]]));
        let goal = [10.6, 8.7];
        let field = certify(&prepared, goal);
        for index in 0..99 {
            let start = [(index % 11) as f32 + 0.3, (index / 11) as f32 + 0.4];
            for budget in [0, 8, 25, MAX_NAVIGATION_COST2D] {
                compare(&prepared, &field, start, goal, budget);
            }
        }
    }
}

#[test]
fn reverse_frontier_decreases_a_label_discovered_via_expensive_terrain() {
    // Goal at lower-right. Its upper neighbor settles first with distance1 but
    // weight100; left neighbor settles at distance1 with weight1. The upper-left
    // cell is initially labelled101, then must decrease to2.
    let source = GridMap {
        width: 2,
        height: 2,
        costs: vec![1, 100, 1, 1],
    };
    let prepared = prepare(&source, &BTreeSet::new());
    let field = certify(&prepared, [1.5, 1.5]);
    let route = field
        .route(&prepared, [0.5, 0.5], 2)
        .unwrap()
        .route
        .unwrap();
    assert_eq!(route.cost, 2);
    assert_eq!(route.cells, vec![[0, 0], [0, 1], [1, 1]]);
}

#[test]
fn canonical_ties_choose_row_major_optimal_successors() {
    let prepared = prepare(&map(4, 4), &BTreeSet::new());
    let field = certify(&prepared, [3.5, 3.5]);
    let result = field.route(&prepared, [0.5, 0.5], 100).unwrap();
    assert_eq!(
        result.route.unwrap().cells,
        vec![[0, 0], [1, 0], [2, 0], [3, 0], [3, 1], [3, 2], [3, 3]]
    );
    let second = certify(&prepared, [3.5, 3.5]);
    assert_eq!(
        field.route(&prepared, [0.5, 0.5], 100).unwrap(),
        second.route(&prepared, [0.5, 0.5], 100).unwrap()
    );
}

#[test]
fn blocked_identical_same_cell_outside_and_unreachable_endpoints_keep_semantics() {
    let mut source = map(9, 7);
    source.costs[3] = 0;
    for y in 0..7 {
        source.costs[y * 9 + 5] = 0;
    }
    let prepared = prepare(&source, &BTreeSet::new());
    for goal in [[8.8, 6.8], [0.2, 0.3], [3.5, 0.5], [9., 0.5], [8.99, 6.5]] {
        let field = certify(&prepared, goal);
        for start in [[0.2, 0.3], goal, [0., 0.3], [3.5, 0.5], [8.5, 6.5]] {
            for budget in [0, 100] {
                compare(&prepared, &field, start, goal, budget);
            }
        }
    }
}

#[test]
fn complete_bellman_certificate_rejects_fabricated_unreachable_and_nonoptimal_fields() {
    let prepared = prepare(&map(8, 8), &BTreeSet::new());
    let (input, progress) = prepared.capture_destination_field_job([7.5, 7.5]).unwrap();
    let (done, output) = finish(&input, progress);
    for (index, distance) in [(0, u32::MAX), (0, 15), (63, 1)] {
        let mut wire = serde_json::to_value(&output).unwrap();
        let mut bytes = STANDARD
            .decode(wire["distances"].as_str().unwrap())
            .unwrap();
        bytes[index * 4..index * 4 + 4].copy_from_slice(&distance.to_le_bytes());
        wire["distances"] = serde_json::json!(STANDARD.encode(bytes));
        let invalid = serde_json::from_value(wire).unwrap();
        assert!(
            prepared
                .certify_destination_field(&input, &invalid)
                .is_err()
        );
        assert!(NavigationDestinationFieldJob2d::validate_output(&input, &done, &invalid).is_err());
    }
    let mut wire = serde_json::to_value(&output).unwrap();
    wire["distances"] = serde_json::json!(STANDARD.encode(vec![255; 64 * 4]));
    wire["settled_cells"] = serde_json::json!(0);
    let invalid = serde_json::from_value(wire).unwrap();
    assert!(
        prepared
            .certify_destination_field(&input, &invalid)
            .is_err()
    );
    // Tamper both progress and output together: equality alone is insufficient.
    let mut forged_done = serde_json::to_value(&done).unwrap();
    forged_done["distances"] = serde_json::json!(STANDARD.encode(vec![255; 64 * 4]));
    forged_done["settled_cells"] = serde_json::json!(0);
    let forged_done = serde_json::from_value(forged_done).unwrap();
    assert!(NavigationDestinationFieldJob2d::validate_progress(&input, &forged_done).is_err());
    assert!(
        NavigationDestinationFieldJob2d::validate_output(&input, &forged_done, &invalid).is_err()
    );

    let mut changed = map(8, 8);
    changed.costs[0] = 2;
    assert!(
        certify(&prepared, [7.5, 7.5])
            .route(&prepare(&changed, &BTreeSet::new()), [0.5, 0.5], 100)
            .is_err()
    );
}

#[test]
fn full_grid_every_chunk_restore_route_limit_and_max_exclusions_fit_job_envelope() {
    let mut source = map(128, 128);
    for (index, cost) in source.costs.iter_mut().enumerate() {
        *cost = (index % 1000 + 1) as u16;
    }
    let prepared = prepare(&source, &BTreeSet::new());
    let goal = [127.5, 127.5];
    let field = certify(&prepared, goal);
    assert_eq!(field.settled_cells(), 16384);
    for start in [[0.5, 0.5], [120.5, 2.5], [127.5, 127.5]] {
        compare(&prepared, &field, start, goal, MAX_NAVIGATION_COST2D);
    }
    let exclusions = (0..128)
        .flat_map(|y| (0..128).map(move |x| [x, y]))
        .collect();
    let blocked = prepare(&source, &exclusions);
    let field = certify(&blocked, goal);
    compare(&blocked, &field, [0.5, 0.5], goal, MAX_NAVIGATION_COST2D);
    let mut maze = map(128, 128);
    for y in (1..128usize).step_by(2) {
        for x in 0..128usize {
            if x != if (y / 2) % 2 == 0 { 127 } else { 0 } {
                maze.costs[y * 128 + x] = 0;
            }
        }
    }
    let prepared = prepare(&maze, &BTreeSet::new());
    let goal = [0.5, 126.5];
    let field = certify(&prepared, goal);
    assert_eq!(
        field
            .route(&prepared, [0.5, 0.5], MAX_NAVIGATION_COST2D)
            .unwrap()
            .status,
        NavigationRouteStatus2d::RouteLimit
    );
}

#[test]
fn packed_and_partial_continuations_reject_tampering() {
    let prepared = prepare(&map(32, 32), &BTreeSet::new());
    let (input, progress) = prepared
        .capture_destination_field_job([31.5, 31.5])
        .unwrap();
    let mut wire = serde_json::to_value(&progress).unwrap();
    wire["positions"] = serde_json::json!("AAAA");
    assert!(serde_json::from_value::<NavigationDestinationFieldJobProgress2d>(wire).is_err());
    let mut wire = serde_json::to_value(&progress).unwrap();
    wire["distances"] = serde_json::json!("!!!");
    assert!(serde_json::from_value::<NavigationDestinationFieldJobProgress2d>(wire).is_err());
    let JobStep::Continue(next) = NavigationDestinationFieldJob2d::step(&input, &progress).unwrap()
    else {
        panic!("Expected partial field");
    };
    let mut wire = serde_json::to_value(&next).unwrap();
    wire["settled_cells"] = serde_json::json!(0);
    let invalid = serde_json::from_value(wire).unwrap();
    assert!(NavigationDestinationFieldJob2d::validate_progress(&input, &invalid).is_err());
}
