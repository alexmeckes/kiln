#[path = "../examples/support/atomic_commands.rs"]
mod fixture;

#[test]
fn complete_atomic_command_json_restore_fixture() {
    let report = fixture::run().unwrap();
    assert_eq!(report["trials"].as_array().unwrap().len(), 8);
    for trial in report["trials"].as_array().unwrap() {
        assert_eq!(trial["samples"].as_array().unwrap().len(), 8);
    }
}
