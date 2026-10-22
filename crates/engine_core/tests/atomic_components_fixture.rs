#[path = "../examples/support/atomic_components.rs"]
mod fixture;

#[test]
fn complete_atomic_component_json_restore_fixture() {
    let report = fixture::run().unwrap();
    assert_eq!(report["trials"].as_array().unwrap().len(), 8);
    assert_eq!(report["transport_expected"]["passed"], true);
    assert_eq!(
        report["transport_expected"]["samples"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    for trial in report["trials"].as_array().unwrap() {
        assert_eq!(trial["samples"].as_array().unwrap().len(), 8);
    }
}
