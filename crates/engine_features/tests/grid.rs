use engine_features::*;
use std::collections::BTreeSet;
fn map() -> GridMap {
    GridMap {
        width: 4,
        height: 3,
        costs: vec![1; 12],
    }
}
#[test]
fn a_cell_that_becomes_impassable_has_no_route_without_faulting() {
    let mut grid = map();
    grid.costs[0] = 0;
    assert_eq!(
        grid.shortest_path([0, 0], [3, 0], &BTreeSet::new(), 10)
            .unwrap(),
        None
    );
    assert!(
        grid.reachable([0, 0], &BTreeSet::new(), 10)
            .unwrap()
            .is_empty()
    );
    assert!(
        grid.shortest_path([4, 0], [3, 0], &BTreeSet::new(), 10)
            .is_err()
    );
    grid.costs.pop();
    assert!(grid.reachable([0, 0], &BTreeSet::new(), 10).is_err());
}
#[test]
fn weighted_navigation_obeys_blockers_budget_and_stable_ties() {
    let mut grid = map();
    grid.costs[1] = 9;
    let path = grid
        .shortest_path([0, 0], [3, 0], &BTreeSet::new(), 5)
        .unwrap()
        .unwrap();
    assert_eq!(path.cost, 5);
    assert_eq!(
        path.cells,
        vec![[0, 0], [0, 1], [1, 1], [2, 1], [2, 0], [3, 0]]
    );
    assert!(
        grid.shortest_path([0, 0], [3, 0], &BTreeSet::new(), 4)
            .unwrap()
            .is_none()
    );
    let blocked = BTreeSet::from([[0, 1]]);
    assert!(
        grid.shortest_path([0, 0], [3, 0], &blocked, 5)
            .unwrap()
            .is_none()
    );
    assert_eq!(grid.reachable([0, 0], &blocked, 2).unwrap().len(), 1);
}
#[test]
fn visibility_is_symmetric_and_does_not_leak_through_corners() {
    let mut grid = map();
    assert!(
        grid.line_of_sight([0, 0], [3, 2], &BTreeSet::new())
            .unwrap()
    );
    grid.costs[1] = 0;
    for a in [[0, 0], [0, 2], [3, 2]] {
        for b in [[1, 1], [2, 0], [3, 0]] {
            assert_eq!(
                grid.line_of_sight(a, b, &BTreeSet::new()).unwrap(),
                grid.line_of_sight(b, a, &BTreeSet::new()).unwrap()
            );
        }
    }
    assert!(
        !grid
            .line_of_sight([0, 0], [1, 1], &BTreeSet::new())
            .unwrap()
    );
    assert!(
        !grid
            .line_of_sight([0, 2], [3, 2], &BTreeSet::from([[2, 2]]))
            .unwrap()
    );
}
#[test]
fn invalid_grid_and_query_bounds_fail_without_allocating_unbounded_search() {
    let mut grid = map();
    grid.width = 256;
    grid.height = 256;
    assert!(validate_grid(&grid).is_err());
    assert!(
        map()
            .shortest_path([0, 0], [4, 0], &BTreeSet::new(), u32::MAX)
            .is_err()
    );
    assert!(
        map()
            .reachable([0, 0], &BTreeSet::from([[99, 99]]), u32::MAX)
            .is_err()
    );
}
#[test]
fn normalized_pointer_mapping_and_responsive_anchors_match_contract() {
    let map = InputMap {
        pointer_lock: false,
        bindings: vec![InputBinding::PointerAxis {
            axis: MouseAxis::X,
            action: "x".into(),
            min: -5.,
            max: 5.,
        }],
    };
    let sample = InputSample {
        pointer_world: Some([2.5, 0.]),
        ..Default::default()
    };
    assert_eq!(map_input(&map, &sample).unwrap().action("x"), 0.5);
    let invalid = InputMap {
        pointer_lock: false,
        bindings: vec![InputBinding::PointerAxis {
            axis: MouseAxis::Wheel,
            action: "x".into(),
            min: 1.,
            max: 1.,
        }],
    };
    assert!(validate_input_map(&invalid).is_err());
    let mut ui = UiElement {
        rect: [16., 12., 480., 28.],
        fit_viewport: true,
        ..Default::default()
    };
    assert_eq!(layout_ui(&ui, [320., 640.]).unwrap(), [16., 12., 288., 28.]);
    ui.anchor = UiAnchor::TopRight;
    assert_eq!(layout_ui(&ui, [320., 640.]).unwrap(), [16., 12., 288., 28.]);
}
