use engine_core::jobs::{JobStep, RuntimeJob};
use engine_features::*;
#[path = "../examples/support/navigation_job_fixture.rs"]
mod fixture;

#[test]
fn resumable_queries_match_all_canonical_reports_and_survive_every_unit_save() {
    for size in [2, 8, 16] {
        let prepared = PreparedNavigation::from_mesh(&fixture::grid(size, size)).unwrap();
        for query in fixture::queries(size, size) {
            let expected = prepared.route(&query).unwrap();
            let (input, mut progress) = prepared.capture_route_job(&query).unwrap();
            NavigationRouteJob::validate_input(&input).unwrap();
            NavigationRouteJob::validate_progress(&input, &progress).unwrap();
            let mut units = 0;
            loop {
                let before = progress.operations();
                let copied =
                    serde_json::from_str(&serde_json::to_string(&progress).unwrap()).unwrap();
                assert_eq!(progress, copied);
                let step = NavigationRouteJob::step(&input, &copied).unwrap();
                units += 1;
                match step {
                    JobStep::Continue(next) => {
                        assert!(next.operations() - before <= NAVIGATION_ROUTE_JOB_WORK as u64);
                        NavigationRouteJob::validate_progress(&input, &next).unwrap();
                        progress = next;
                    }
                    JobStep::Complete {
                        progress: next,
                        output,
                    } => {
                        NavigationRouteJob::validate_progress(&input, &next).unwrap();
                        NavigationRouteJob::validate_output(&input, &next, &output).unwrap();
                        assert_eq!(input.report(&output).unwrap(), expected);
                        break;
                    }
                }
                assert!(units < 1000);
            }
        }
    }
}
#[test]
fn malformed_capture_and_continuation_are_rejected_without_search() {
    let prepared = PreparedNavigation::from_mesh(&fixture::grid(8, 8)).unwrap();
    let (input, p) = prepared
        .capture_route_job(&fixture::queries(8, 8)[0])
        .unwrap();
    for field in ["nodes", "exits", "regions"] {
        let mut value = serde_json::to_value(&input).unwrap();
        value[field] = serde_json::json!([]);
        let bad = serde_json::from_value(value).unwrap();
        assert!(NavigationRouteJob::validate_input(&bad).is_err());
    }
    let mut value = serde_json::to_value(&p).unwrap();
    value["search"]["predecessors"][0] = serde_json::json!(999999);
    assert!(
        NavigationRouteJob::validate_progress(&input, &serde_json::from_value(value).unwrap())
            .is_err()
    );
}

#[test]
fn high_degree_regions_yield_inside_an_expansion() {
    let mut mesh = fixture::grid(2, 1);
    let portal = mesh.portals.values().next().unwrap().clone();
    for i in 0..300 {
        mesh.portals
            .insert(format!("ef000000-0000-4000-8000-{i:012x}"), portal.clone());
    }
    let prepared = PreparedNavigation::from_mesh(&mesh).unwrap();
    let (input, progress) = prepared
        .capture_route_job(&fixture::queries(2, 1)[0])
        .unwrap();
    let JobStep::Continue(next) = NavigationRouteJob::step(&input, &progress).unwrap() else {
        panic!("High-degree expansion did not yield");
    };
    assert_eq!(next.operations(), NAVIGATION_ROUTE_JOB_WORK as u64);
    assert_eq!(next.visited(), 1);
    NavigationRouteJob::validate_progress(&input, &next).unwrap();
    let restored = serde_json::from_str(&serde_json::to_string(&next).unwrap()).unwrap();
    NavigationRouteJob::validate_progress(&input, &restored).unwrap();
}
#[test]
fn maximum_grid_capture_fits_reserved_job_envelope() {
    let prepared = PreparedNavigation::from_mesh(&fixture::grid(32, 16)).unwrap();
    let (input, mut progress) = prepared
        .capture_route_job(&fixture::queries(32, 16)[0])
        .unwrap();
    let bound = NavigationRouteJob::reserved_bytes(&input).unwrap();
    assert!(bound <= 512 * 1024);
    loop {
        let step = NavigationRouteJob::step(&input, &progress).unwrap();
        let (next, output) = match step {
            JobStep::Continue(next) => (next, None),
            JobStep::Complete { progress, output } => (progress, Some(output)),
        };
        NavigationRouteJob::validate_progress(&input, &next).unwrap();
        assert!(
            serde_json::to_vec(&serde_json::json!({"input":input,"progress":next,"output":output}))
                .unwrap()
                .len()
                + 4096
                <= bound
        );
        if let Some(output) = output {
            assert_eq!(
                input.report(&output).unwrap(),
                prepared.route(input.request()).unwrap()
            );
            break;
        }
        progress = next;
    }
}

#[test]
fn directed_traversal_costs_and_exclusions_match_synchronous_search() {
    let mut mesh = fixture::grid(2, 1);
    mesh.portals.clear();
    let link = "ef200000-0000-4000-8000-000000000001".to_string();
    let regions: Vec<_> = mesh.regions.keys().cloned().collect();
    mesh.links.insert(
        link.clone(),
        NavigationLink {
            from: regions[0].clone(),
            to: regions[1].clone(),
            entry: [0.5, 0., 0.5],
            exit: [1.5, 0., 0.5],
            kind: NavigationLinkKind::Jump,
            clearance: NavigationClearance {
                radius: 0.5,
                height: 2.,
            },
            enabled: true,
            extra_cost: 2.25,
        },
    );
    let prepared = PreparedNavigation::from_mesh(&mesh).unwrap();
    let base = fixture::queries(2, 1)[0].clone();
    let mut traversal = base.clone();
    traversal.traversal = Some(NavigationTraversalCapabilities {
        speed: 3.,
        jump_speed: 4.,
        gravity: 10.,
        max_drop: 3.,
    });
    let mut excluded = traversal.clone();
    excluded.excluded_links.insert(link);
    let reverse = NavigationRouteRequest {
        start: traversal.goal,
        goal: traversal.start,
        ..traversal.clone()
    };
    for request in [base, traversal, excluded, reverse] {
        let (input, progress) = prepared.capture_route_job(&request).unwrap();
        NavigationRouteJob::validate_input(&input).unwrap();
        let JobStep::Complete { progress, output } =
            NavigationRouteJob::step(&input, &progress).unwrap()
        else {
            panic!("Small link fixture did not complete");
        };
        NavigationRouteJob::validate_progress(&input, &progress).unwrap();
        assert_eq!(
            input.report(&output).unwrap(),
            prepared.route(&request).unwrap()
        );
    }
}
