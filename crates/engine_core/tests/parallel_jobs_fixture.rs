#[path = "../examples/support/parallel_jobs.rs"]
mod fixture;
#[test]
fn execution_policies_preserve_checkpoints_lifecycle_and_atomic_failure() {
    let result = fixture::run().unwrap();
    assert_eq!(result["passed"], true);
    assert_eq!(result["serial_parallel_exact"], true);
    assert_eq!(result["failure"]["no_partial_publication"], true);
    assert_eq!(result["tape"].as_array().unwrap().len(), 10);
}
