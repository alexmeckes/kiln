#[path = "../examples/support/jobs_volumes.rs"]
mod fixture;

#[test]
fn captured_volume_graph_work_restores_across_publication_and_lifecycle_boundaries() {
    let result = fixture::run().unwrap();
    assert_eq!(result["passed"], true);
    let tape = result["tape"].as_array().unwrap();
    assert_eq!(tape.len(), 6);
    for phase in tape {
        assert_eq!(phase["continuation"].as_array().unwrap().len(), 4);
    }
    assert_eq!(result["oracle"], true);
    assert_eq!(result["stale_revision_rejected"], true);
    assert_eq!(result["recycled_owner_cancelled"], true);
    assert_eq!(result["pause_and_inactivity_froze_work"], true);
    assert_eq!(result["dormancy"]["rebased_without_work"], true);
    assert_eq!(
        result["dormancy"]["continuation"].as_array().unwrap().len(),
        4
    );
}
