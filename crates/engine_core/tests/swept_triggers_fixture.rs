#[path = "../examples/support/swept_triggers.rs"]
mod fixture;
#[test]
fn saved_baselines_and_pending_intervals_continue_exactly() {
    let result = fixture::run().unwrap();
    assert_eq!(result["passed"], true);
    assert_eq!(result["exact_saved_baseline"], true);
    assert_eq!(result["next_boundary_delivery"], true);
    assert_eq!(result["incarnation_safe"], true);
    let tape = result["tape"].as_array().unwrap();
    assert_eq!(tape.len(), 12);
    for phase in tape {
        assert_eq!(phase["continuation"].as_array().unwrap().len(), 3);
    }
}
