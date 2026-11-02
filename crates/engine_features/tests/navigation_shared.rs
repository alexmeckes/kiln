use engine_core::jobs::{JobStep, RuntimeJob};
use engine_features::*;
#[path = "../examples/support/navigation_job_fixture.rs"]
mod fixture;
fn complete(
    p: &PreparedNavigation,
    q: &NavigationRouteRequest,
) -> (NavigationDestinationFieldInput, NavigationDestinationField) {
    let (input, mut progress) = p.capture_destination_field(q).unwrap();
    NavigationDestinationFieldJob::validate_input(&input).unwrap();
    for _ in 0..40000 {
        NavigationDestinationFieldJob::validate_progress(&input, &progress).unwrap();
        let copy = serde_json::from_str(&serde_json::to_string(&progress).unwrap()).unwrap();
        assert_eq!(progress, copy);
        match NavigationDestinationFieldJob::step(&input, &copy).unwrap() {
            JobStep::Continue(next) => progress = next,
            JobStep::Complete { progress, output } => {
                NavigationDestinationFieldJob::validate_progress(&input, &progress).unwrap();
                NavigationDestinationFieldJob::validate_output(&input, &progress, &output).unwrap();
                return (input, output);
            }
        }
    }
    panic!("Field failed to converge")
}
#[test]
fn different_starts_share_one_capture_and_extract_valid_corridors() {
    for size in [2, 8, 16] {
        let p = PreparedNavigation::from_mesh(&fixture::grid(size, size)).unwrap();
        let q = fixture::queries(size, size)[0].clone();
        let (input, field) = complete(&p, &q);
        let proof = p.certify_destination_field(&input, &field).unwrap();
        for x in 0..size {
            let mut q = q.clone();
            q.start = [x as f32 + 0.5, 0., 0.5];
            assert_eq!(p.capture_destination_field(&q).unwrap().0, input);
            let route = proof.route(&p, &q).unwrap();
            assert_eq!(route.status, NavigationRouteStatus::Found);
            assert_eq!(route.waypoints.first().copied(), Some(q.start));
            assert_eq!(route.waypoints.last().copied(), Some(q.goal));
            assert_eq!(route.regions.len() + 1, route.waypoints.len());
            assert!((route.distance - p.route(&q).unwrap().distance).abs() < 0.0001);
            let again = p
                .certify_destination_field(
                    &input,
                    &serde_json::from_str(&serde_json::to_string(&field).unwrap()).unwrap(),
                )
                .unwrap();
            assert_eq!(again.route(&p, &q).unwrap(), route);
        }
    }
}
#[test]
fn goal_profile_and_geometry_are_strict_sharing_boundaries() {
    let mesh = fixture::grid(4, 4);
    let p = PreparedNavigation::from_mesh(&mesh).unwrap();
    let q = fixture::queries(4, 4)[0].clone();
    let (i, f) = complete(&p, &q);
    let proof = p.certify_destination_field(&i, &f).unwrap();
    let mut other = q.clone();
    other.goal = [2.5, 0., 2.5];
    assert!(proof.route(&p, &other).is_err());
    other = q.clone();
    other.profile.radius = 0.1;
    assert!(proof.route(&p, &other).is_err());
    let mut mesh = mesh;
    mesh.portals.pop_first();
    let changed = PreparedNavigation::from_mesh(&mesh).unwrap();
    assert!(changed.certify_destination_field(&i, &f).is_err());
    assert!(proof.route(&changed, &q).is_err());
}
#[test]
fn malformed_labels_cycles_and_capture_are_rejected() {
    let p = PreparedNavigation::from_mesh(&fixture::grid(4, 4)).unwrap();
    let q = fixture::queries(4, 4)[0].clone();
    let (i, f) = complete(&p, &q);
    let value = serde_json::to_value(&f).unwrap();
    let node = value["labels"]
        .as_array()
        .unwrap()
        .iter()
        .position(|v| !v.is_null())
        .unwrap();
    for edit in [0, 1, 2] {
        let mut v = value.clone();
        match edit {
            0 => v["labels"][node] = serde_json::json!([1234, 0]),
            1 => v["next"][node] = serde_json::json!(node),
            _ => v["settled"] = serde_json::json!(0),
        }
        let bad = serde_json::from_value(v).unwrap();
        assert!(p.certify_destination_field(&i, &bad).is_err());
    }
    let mut v = serde_json::to_value(&i).unwrap();
    v["origins"] = serde_json::json!([]);
    assert!(
        NavigationDestinationFieldJob::validate_input(&serde_json::from_value(v).unwrap()).is_err()
    );
}
#[test]
fn directed_links_and_extraction_budget_have_explicit_semantics() {
    let mut mesh = fixture::grid(2, 1);
    mesh.portals.clear();
    let ids: Vec<_> = mesh.regions.keys().cloned().collect();
    let link = "ef200000-0000-4000-8000-000000000001".to_string();
    mesh.links.insert(
        link.clone(),
        NavigationLink {
            from: ids[0].clone(),
            to: ids[1].clone(),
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
    let p = PreparedNavigation::from_mesh(&mesh).unwrap();
    let mut q = fixture::queries(2, 1)[0].clone();
    q.traversal = Some(NavigationTraversalCapabilities {
        speed: 3.,
        jump_speed: 4.,
        gravity: 10.,
        max_drop: 3.,
    });
    let (i, f) = complete(&p, &q);
    let proof = p.certify_destination_field(&i, &f).unwrap();
    let route = proof.route(&p, &q).unwrap();
    assert_eq!(route.status, NavigationRouteStatus::Found);
    assert_eq!(route.traversals.values().collect::<Vec<_>>(), vec![&link]);
    assert_eq!(route.distance, p.route(&q).unwrap().distance);
    q.max_visited = 1;
    assert_eq!(
        proof.route(&p, &q).unwrap().status,
        NavigationRouteStatus::BudgetExceeded
    );
    q.max_visited = MAX_NAVIGATION_VISITED;
    q.excluded_links.insert(link);
    let (i, f) = complete(&p, &q);
    assert_eq!(
        p.certify_destination_field(&i, &f)
            .unwrap()
            .route(&p, &q)
            .unwrap()
            .status,
        NavigationRouteStatus::Disconnected
    );
    std::mem::swap(&mut q.start, &mut q.goal);
    q.excluded_links.clear();
    let (i, f) = complete(&p, &q);
    assert_eq!(
        p.certify_destination_field(&i, &f)
            .unwrap()
            .route(&p, &q)
            .unwrap()
            .status,
        NavigationRouteStatus::Disconnected
    );
}
#[test]
fn high_degree_reverse_expansion_yields_and_zero_length_cycles_terminate() {
    let mut mesh = fixture::grid(2, 1);
    let portal = mesh.portals.values().next().unwrap().clone();
    for i in 0..300 {
        mesh.portals
            .insert(format!("ef000000-0000-4000-8000-{i:012x}"), portal.clone());
    }
    let p = PreparedNavigation::from_mesh(&mesh).unwrap();
    let q = fixture::queries(2, 1)[0].clone();
    let (i, s) = p.capture_destination_field(&q).unwrap();
    let JobStep::Continue(next) = NavigationDestinationFieldJob::step(&i, &s).unwrap() else {
        panic!("Must yield");
    };
    NavigationDestinationFieldJob::validate_progress(&i, &next).unwrap();
    let (_, f) = complete(&p, &q);
    assert!(f.operations > 256);
    let route = p
        .certify_destination_field(&i, &f)
        .unwrap()
        .route(&p, &q)
        .unwrap();
    assert_eq!(route.status, NavigationRouteStatus::Found);
    assert_eq!(route.portals.len(), 1);
}
#[test]
fn maximum_grid_fits_the_reserved_envelope() {
    let p = PreparedNavigation::from_mesh(&fixture::grid(32, 16)).unwrap();
    let q = fixture::queries(32, 16)[0].clone();
    let (i, mut progress) = p.capture_destination_field(&q).unwrap();
    let bound = NavigationDestinationFieldJob::reserved_bytes(&i).unwrap();
    assert!(bound <= 512 * 1024, "{bound}");
    loop {
        let (next, out) = match NavigationDestinationFieldJob::step(&i, &progress).unwrap() {
            JobStep::Continue(next) => (next, None),
            JobStep::Complete { progress, output } => (progress, Some(output)),
        };
        NavigationDestinationFieldJob::validate_progress(&i, &next).unwrap();
        assert!(
            serde_json::to_vec(&serde_json::json!({"input":i,"progress":next,"output":out}))
                .unwrap()
                .len()
                + 4096
                <= bound
        );
        if out.is_some() {
            break;
        }
        progress = next;
    }
}
