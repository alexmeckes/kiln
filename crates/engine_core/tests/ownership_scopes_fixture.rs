#[path = "../examples/support/ownership_scopes.rs"]
mod fixture;
#[test]
fn complete_owned_actions_json_restore_fixture() {
    let report = fixture::run().unwrap();
    assert_eq!(report["trials"].as_array().unwrap().len(), 8);
    for trial in report["trials"].as_array().unwrap() {
        assert_eq!(trial["samples"].as_array().unwrap().len(), 8);
    }
}
