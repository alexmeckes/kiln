#[path = "../examples/support/navigation2d_budgeted.rs"]
mod fixture;

#[test]
fn physical_budgeted_follower_complete_checkpoint_fixture() {
    let report = fixture::run().unwrap();
    assert_eq!(report["trials"].as_array().unwrap().len(), 9);
}
