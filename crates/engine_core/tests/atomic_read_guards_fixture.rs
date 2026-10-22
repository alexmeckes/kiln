#[path = "../examples/support/atomic_read_guards.rs"]
mod fixture;

#[test]
fn complete_atomic_read_guard_json_restore_fixture() {
    let report = fixture::run().unwrap();
    assert_eq!(report["trials"].as_array().unwrap().len(), 8);
    assert_eq!(report["transport_expected"]["passed"], true);
    assert_eq!(report["timed_gate"]["passed"], true);
    assert_eq!(report["timed_gate"]["trials"].as_array().unwrap().len(), 6);
    assert_eq!(report["timed_gate"]["open_gameplay_boundaries"], 6);
    for trial in report["timed_gate"]["trials"].as_array().unwrap() {
        assert!(trial["samples"].as_array().unwrap().len() >= 10);
    }
    assert_eq!(
        report["timed_gate"]["edge_trials"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let stress = report["timed_gate"]["stress"].as_array().unwrap();
    assert_eq!(stress.len(), 2);
    for trial in stress {
        assert_eq!(trial["passed"], true);
        assert_eq!(trial["activations"], 300);
        assert_eq!(trial["scopes_retired"], 300);
        assert_eq!(trial["timers_retired"], 300);
        assert_eq!(trial["history_entries"], 8);
        assert!(trial["boundary_hashes"].as_array().unwrap().len() >= 900);
    }
    assert_eq!(stress[1]["command_receipts_acknowledged"], 300);
    assert_eq!(
        report["transport_expected"]["samples"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    for trial in report["trials"].as_array().unwrap() {
        assert_eq!(trial["samples"].as_array().unwrap().len(), 6);
    }
}
