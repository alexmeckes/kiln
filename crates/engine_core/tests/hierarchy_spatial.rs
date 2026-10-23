#[path = "../examples/support/hierarchy_spatial.rs"]
mod fixture;
#[test]
fn hierarchy_and_retained_spatial_restore_exactly() {
    let result = fixture::run().unwrap();
    assert_eq!(result["passed"], true);
    assert_eq!(result["tape"].as_array().unwrap().len(), 8);
}
