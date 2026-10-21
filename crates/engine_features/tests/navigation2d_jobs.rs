use engine_core::jobs::{JobStep, RuntimeJob};
use engine_features::*;
use std::collections::BTreeSet;

fn prepare(map: &GridMap, exclusions: &BTreeSet<GridCell>) -> PreparedNavigation2d {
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
        exclusions,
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
    input: &NavigationRouteJobInput2d,
    mut progress: NavigationRouteJobProgress2d,
    round_trip: bool,
) -> (NavigationRouteJobProgress2d, NavigationRouteResult2d) {
    NavigationRouteJob2d::validate_input(input).unwrap();
    for _ in 0..2048 {
        NavigationRouteJob2d::validate_progress(input, &progress).unwrap();
        if round_trip {
            progress = serde_json::from_value(serde_json::to_value(&progress).unwrap()).unwrap();
        }
        let settled = progress.settled_cells();
        match NavigationRouteJob2d::step(input, &progress).unwrap() {
            JobStep::Continue(next) => {
                assert!(next.settled_cells() - settled <= NAVIGATION_ROUTE_JOB_WORK2D as u32);
                progress = next;
            }
            JobStep::Complete { progress, output } => {
                assert!(progress.settled_cells() - settled <= NAVIGATION_ROUTE_JOB_WORK2D as u32);
                NavigationRouteJob2d::validate_progress(input, &progress).unwrap();
                NavigationRouteJob2d::validate_output(input, &progress, &output).unwrap();
                return (progress, output);
            }
        }
    }
    panic!("Navigation2D job did not finish within its bounded graph work");
}
fn compare(prepared: &PreparedNavigation2d, start: [f32; 2], goal: [f32; 2], budget: u32) {
    let expected = prepared.route(start, goal, budget).unwrap();
    let (input, progress) = prepared.capture_route_job(start, goal, budget).unwrap();
    let input: NavigationRouteJobInput2d =
        serde_json::from_value(serde_json::to_value(input).unwrap()).unwrap();
    let (_, result) = finish(&input, progress, true);
    assert_eq!(result, expected);
}

#[test]
fn captured_jobs_match_all_synchronous_endpoint_and_budget_results() {
    let mut source = map(9, 7);
    source.costs[3] = 0;
    source.costs[9 + 2] = 9;
    let prepared = prepare(&source, &BTreeSet::from([[5, 3], [5, 4]]));
    for (start, goal, budget) in [
        ([0.2, 0.3], [8.8, 6.8], 100),
        ([0.2, 0.3], [8.8, 6.8], 0),
        ([0.2, 0.3], [0.8, 0.7], 100),
        ([0.2, 0.3], [0.2, 0.3], 0),
        ([0., 0.3], [8.5, 6.5], 100),
        ([3.5, 0.5], [8.5, 6.5], 100),
        ([0.5, 0.5], [3.5, 0.5], 100),
        ([0.5, 0.5], [9., 0.5], 100),
        ([0.5, 0.5], [8.99, 6.5], 100),
    ] {
        compare(&prepared, start, goal, budget);
    }
}

#[test]
fn weighted_and_tied_jobs_keep_old_row_major_predecessors() {
    // Independent deterministic maps exercise ties, nonuniform terrain, blockers,
    // exclusions, disconnected routes and several admitted cost cutoffs.
    for seed in 0..48usize {
        let mut source = map(11, 9);
        for (index, cost) in source.costs.iter_mut().enumerate() {
            let value = (index * 7919 + seed * 104729 + index * index * 13) % 37;
            *cost = match value {
                0..=3 => 0,
                4..=27 => 1,
                _ => (value - 25) as u16,
            };
        }
        source.costs[0] = 1;
        source.costs[98] = 1;
        let excluded = BTreeSet::from([[(seed % 9 + 1) as u16, 4]]);
        let prepared = prepare(&source, &excluded);
        for budget in [8, 25, 1000] {
            compare(&prepared, [0.3, 0.4], [10.6, 8.7], budget);
        }
    }
}

#[test]
fn full_grid_and_long_route_match_reference_without_reducing_capacity() {
    let mut source = map(128, 128);
    for (index, cost) in source.costs.iter_mut().enumerate() {
        *cost = (index % 1000 + 1) as u16;
    }
    let prepared = prepare(&source, &BTreeSet::new());
    compare(&prepared, [0.5, 0.5], [127.5, 127.5], MAX_NAVIGATION_COST2D);

    let mut source = map(128, 128);
    for y in (1..128usize).step_by(2) {
        for x in 0..128usize {
            let connector = if (y / 2) % 2 == 0 { 127 } else { 0 };
            if x != connector {
                source.costs[y * 128 + x] = 0;
            }
        }
    }
    let prepared = prepare(&source, &BTreeSet::new());
    assert_eq!(
        prepared
            .route([0.5, 0.5], [0.5, 126.5], MAX_NAVIGATION_COST2D)
            .unwrap()
            .status,
        NavigationRouteStatus2d::RouteLimit
    );
    compare(&prepared, [0.5, 0.5], [0.5, 126.5], MAX_NAVIGATION_COST2D);
}

#[test]
fn every_chunk_continues_identically_after_serialization() {
    let source = map(24, 19);
    let prepared = prepare(&source, &BTreeSet::new());
    let (input, mut progress) = prepared
        .capture_route_job([0.2, 0.3], [23.7, 18.6], 100)
        .unwrap();
    for _ in 0..32 {
        let restored: NavigationRouteJobProgress2d =
            serde_json::from_value(serde_json::to_value(&progress).unwrap()).unwrap();
        let original_next = NavigationRouteJob2d::step(&input, &progress).unwrap();
        let restored_next = NavigationRouteJob2d::step(&input, &restored).unwrap();
        match (original_next, restored_next) {
            (JobStep::Continue(next), JobStep::Continue(replayed)) => {
                assert_eq!(next, replayed);
                progress = next;
            }
            (
                JobStep::Complete { progress, output },
                JobStep::Complete {
                    progress: replayed,
                    output: replayed_output,
                },
            ) => {
                assert_eq!(progress, replayed);
                assert_eq!(output, replayed_output);
                return;
            }
            _ => panic!("Restoration changed completion timing"),
        }
    }
    panic!("Expected route to complete");
}

#[test]
fn packed_and_typed_admission_reject_invalid_saved_continuations() {
    let prepared = prepare(&map(9, 9), &BTreeSet::new());
    let (input, progress) = prepared
        .capture_route_job([0.5, 0.5], [8.5, 8.5], 100)
        .unwrap();
    let mut wire = serde_json::to_value(&progress).unwrap();
    wire["distances"] = serde_json::json!("!!!");
    assert!(serde_json::from_value::<NavigationRouteJobProgress2d>(wire).is_err());
    let mut wire = serde_json::to_value(&progress).unwrap();
    wire["previous"] = serde_json::json!("AAAA"); // Three decoded bytes: no whole u16s.
    assert!(serde_json::from_value::<NavigationRouteJobProgress2d>(wire).is_err());
    let mut wire = serde_json::to_value(&progress).unwrap();
    wire["settled_cells"] = serde_json::json!(9);
    let invalid = serde_json::from_value(wire).unwrap();
    assert!(NavigationRouteJob2d::validate_progress(&input, &invalid).is_err());
    let mut wire = serde_json::to_value(&input).unwrap();
    wire["start_cell"] = serde_json::json!(80);
    assert!(NavigationRouteJob2d::validate_input(&serde_json::from_value(wire).unwrap()).is_err());
    let mut wire = serde_json::to_value(&input).unwrap();
    wire["source_hash"] = serde_json::json!("invalid");
    assert!(NavigationRouteJob2d::validate_input(&serde_json::from_value(wire).unwrap()).is_err());
}

#[test]
fn full_capacity_reservations_cover_running_and_terminal_payload_growth() {
    fn check(
        input: &NavigationRouteJobInput2d,
        progress: &NavigationRouteJobProgress2d,
        output: Option<&NavigationRouteResult2d>,
    ) {
        let reserved = NavigationRouteJob2d::reserved_bytes(input).unwrap();
        assert!(
            reserved <= 512 * 1024,
            "Full supported grid must fit the explicit job envelope"
        );
        // Runtime jobs store serde_json::Value, whose f32 numbers widen before
        // final serialization; size that actual transport representation.
        let wire_len = |value: serde_json::Value| serde_json::to_vec(&value).unwrap().len();
        let actual = wire_len(serde_json::to_value(input).unwrap())
            + wire_len(serde_json::to_value(progress).unwrap())
            + output
                .map(|value| wire_len(serde_json::to_value(value).unwrap()))
                .unwrap_or(0)
            + 4096; // More than the runtime record's bounded owner/clock/status envelope.
        assert!(
            actual < reserved,
            "{actual} actual bytes exceed {reserved} reserved"
        );
    }
    let source = map(128, 128);
    let prepared = prepare(&source, &BTreeSet::new());
    let (input, progress) = prepared
        .capture_route_job([0.25, 0.3], [127.75, 127.7], MAX_NAVIGATION_COST2D)
        .unwrap();
    check(&input, &progress, None);
    let (completed, result) = finish(&input, progress, false);
    check(&input, &completed, Some(&result));

    let exclusions = (0..128)
        .flat_map(|y| (0..128).map(move |x| [x, y]))
        .collect();
    let prepared = prepare(&source, &exclusions);
    let (input, progress) = prepared
        .capture_route_job([0.25, 0.3], [127.75, 127.7], MAX_NAVIGATION_COST2D)
        .unwrap();
    check(&input, &progress, None);
    let (completed, result) = finish(&input, progress, false);
    check(&input, &completed, Some(&result));

    // Largest successful route, including both distinct exact endpoint links.
    let mut source = map(256, 64);
    source.costs.fill(0);
    source.costs[..256].fill(1);
    source.costs[511] = 1;
    source.costs[512..768].fill(1);
    let prepared = prepare(&source, &BTreeSet::new());
    let (input, progress) = prepared
        .capture_route_job([0.25, 0.3], [1.75, 2.7], MAX_NAVIGATION_COST2D)
        .unwrap();
    let (completed, result) = finish(&input, progress, false);
    let route = result.route.as_ref().unwrap();
    assert_eq!(route.cells.len(), MAX_NAVIGATION_PATH_CELLS2D);
    assert_eq!(route.waypoints.len(), MAX_NAVIGATION_WAYPOINTS2D);
    check(&input, &completed, Some(&result));
}

#[test]
fn captured_decimal_distant_frames_preserve_rounded_centers() {
    let source = map(13, 11);
    for frame in [
        NavigationGrid2d {
            origin: [-3000.25, 12345.5],
            cell_size: [0.3, 0.2],
        },
        NavigationGrid2d {
            origin: [99980., -99990.],
            cell_size: [0.75, 0.125],
        },
    ] {
        let prepared = prepare_navigation_grid2d(
            &source,
            &frame,
            &NavigationProfile2d {
                radius: 0.01,
                skin_width: 0.,
            },
            &BTreeSet::new(),
        )
        .unwrap();
        let point = |cell: GridCell, offset: [f64; 2]| {
            [0, 1].map(|axis| {
                (f64::from(frame.origin[axis])
                    + (f64::from(cell[axis]) + offset[axis]) * f64::from(frame.cell_size[axis]))
                    as f32
            })
        };
        compare(
            &prepared,
            point([0, 0], [0.3, 0.4]),
            point([12, 10], [0.6, 0.7]),
            MAX_NAVIGATION_COST2D,
        );
    }
}
