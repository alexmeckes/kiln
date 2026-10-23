#[path = "../examples/support/navigation2d_shared.rs"]
mod fixture;

#[test]
fn physical_shared_destination_complete_checkpoint_fixture() {
    let report = fixture::run().unwrap();
    assert_eq!(report["trials"].as_array().unwrap().len(), 13);
    for trial in report["trials"].as_array().unwrap() {
        assert_eq!(trial["samples"].as_array().unwrap().len(), 96);
    }
}
