//! Exact legacy JSON and bounded last-view ownership without GPU/timing assumptions.
#[path = "../examples/support/thread_allocations.rs"]
mod allocations;
#[path = "../src/renderer_diagnostics.rs"]
mod diagnostics;
#[global_allocator]
static ALLOCATOR: allocations::Allocator = allocations::Allocator;
use diagnostics::EnvironmentDraws;
use serde_json::{Value, json};

#[test]
fn typed_reports_preserve_exact_json_nulls_order_and_owned_values() {
    let mut report = EnvironmentDraws::default();
    let owner = String::from("owner/é");
    let environment = String::from("probe");
    let lightmap = "f".repeat(64);
    let mut expected = Vec::new();
    for (probe, map) in [
        (None, None),
        (Some(environment.as_str()), None),
        (None, Some(lightmap.as_str())),
        (Some(environment.as_str()), Some(lightmap.as_str())),
        (Some(""), Some("")),
    ] {
        report.push(&owner, probe, map);
        expected.push(json!({"entity":owner,"environment":probe,"lightmap":map}));
    }
    drop((owner, environment, lightmap));
    let actual = serde_json::to_value(&report).unwrap();
    assert_eq!(actual, json!(expected));
    assert_eq!(
        serde_json::to_value(&report).unwrap(),
        actual,
        "Reading cannot consume the report"
    );
    report.begin_view();
    assert_eq!(serde_json::to_value(&report).unwrap(), json!([]));
    // A rejected draw can publish a partial current view, never a previous view.
    report.push("partial", None, Some("current"));
    assert_eq!(
        serde_json::to_value(&report).unwrap(),
        json!([{"entity":"partial","environment":null,"lightmap":"current"}])
    );
    report.begin_view();
    report.push("recovered", Some("next"), None);
    assert_eq!(
        serde_json::to_value(&report).unwrap(),
        json!([{"entity":"recovered","environment":"next","lightmap":null}])
    );
}

#[test]
fn warmed_capture_removes_json_construction_allocations() {
    let ids: Vec<_> = (0..256)
        .map(|i| format!("e7970000-0000-4000-8000-{i:012}"))
        .collect();
    let mut old = Vec::<Value>::with_capacity(ids.len());
    let mut new = EnvironmentDraws::default();
    for id in &ids {
        new.push(id, None, None);
    }
    new.begin_view();
    let (_, old_calls, old_bytes) = allocations::measure(|| {
        for id in &ids {
            old.push(json!({"entity":id,"environment":null,"lightmap":null}));
        }
    });
    let (_, new_calls, new_bytes) = allocations::measure(|| {
        for id in &ids {
            new.push(id, None, None);
        }
    });
    assert_eq!(serde_json::to_value(&new).unwrap(), json!(old));
    assert_eq!(
        new_calls, 0,
        "Warmed arena reuses string storage with zero allocations per receipt"
    );
    assert!(new_calls < old_calls && new_bytes < old_bytes);
    println!(
        "{}",
        json!({"draws":ids.len(),"old_calls":old_calls,"old_requested_bytes":old_bytes,"new_calls":new_calls,"new_requested_bytes":new_bytes,"exact_json":true})
    );
}

#[test]
fn oversized_report_is_readable_then_released_at_the_next_view() {
    let mut report = EnvironmentDraws::default();
    let mut count = 0;
    while report.capacity_bytes() <= diagnostics::RETAINED_CAPACITY_LIMIT {
        report.push("", None, None);
        count += 1;
    }
    assert_eq!(
        serde_json::to_value(&report)
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        count
    );
    report.begin_view();
    assert_eq!(report.capacity_bytes(), 0);
    assert_eq!(serde_json::to_value(&report).unwrap(), json!([]));
}
