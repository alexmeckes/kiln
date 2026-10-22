#[path = "../examples/support/value_modifiers.rs"]
mod fixture;
#[test]
fn complete_scoped_scalar_json_restore_fixture() {
    let report = fixture::run().unwrap();
    assert_eq!(report["trials"].as_array().unwrap().len(), 8);
    for trial in report["trials"].as_array().unwrap() {
        assert_eq!(trial["samples"].as_array().unwrap().len(), 8);
    }
}
