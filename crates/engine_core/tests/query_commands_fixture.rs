#[path = "../examples/support/query_commands.rs"]
mod fixture;

#[test]
fn checked_rows_saved_cursors_and_deferred_structures_continue_exactly() {
    let result = fixture::run().unwrap();
    assert_eq!(result["passed"], true);
    let tape = result["tape"].as_array().unwrap();
    assert_eq!(tape.len(), 3);
    for phase in tape {
        assert_eq!(phase["continuation"].as_array().unwrap().len(), 4);
    }
    assert_eq!(
        tape[0]["observation"]["pending"].as_array().unwrap().len(),
        2
    );
    assert_eq!(
        tape[2]["observation"]["receipts"].as_array().unwrap().len(),
        3
    );
}
