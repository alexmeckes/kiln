#[path = "../examples/support/spatial_overlaps.rs"]
mod fixture;

#[test]
fn complete_overlap_checkpoints_continue_exactly_across_delivery_and_lifetime_edges() {
    let result = fixture::run().unwrap();
    assert_eq!(result["passed"], true);
    assert_eq!(result["exact_saved_membership"], true);
    assert_eq!(result["next_boundary_delivery"], true);
    assert_eq!(result["incarnation_safe"], true);
    let tape = result["tape"].as_array().unwrap();
    assert_eq!(tape.len(), 9);
    for phase in tape {
        assert_eq!(phase["continuation"].as_array().unwrap().len(), 4);
    }
}
