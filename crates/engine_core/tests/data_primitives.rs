#[path = "../examples/support/data_primitives.rs"]
mod fixture;
#[test]
fn checked_writes_journal_relationships_and_spatial_restore_compose() {
    let result = fixture::run().unwrap();
    assert_eq!(result["passed"], true);
    let tape = result["tape"].as_array().unwrap();
    assert_eq!(tape.len(), 4);
    for phase in tape {
        assert_eq!(phase["continuation"].as_array().unwrap().len(), 4);
    }
    assert_eq!(result["negative_access"]["faulted"], true);
}
