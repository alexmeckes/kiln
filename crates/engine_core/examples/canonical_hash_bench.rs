//! Same-process alternating allocation samples against a frozen semantic oracle.
#[path = "support/allocation_counter.rs"]
mod allocation_counter;
#[path = "support/canonical_hash_oracle.rs"]
mod oracle;
use serde_json::json;
use std::{hint::black_box, time::Instant};
#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;

fn main() {
    let mut cases = Vec::new();
    for (name, value) in [
        ("empty", json!({})),
        ("scalar", json!(42)),
        ("small", oracle::nested_objects(1, false)),
        ("nested", oracle::nested_objects(64, false)),
        ("reverse", oracle::nested_objects(64, true)),
    ] {
        let expected = oracle::reference(&value).unwrap();
        assert_eq!(engine_core::canonical_hash(&value).unwrap(), expected);
        let mut samples = Vec::new();
        for pair in 0..8 {
            let mut baseline_allocations = None;
            let mut candidate_allocations = None;
            for candidate in if pair % 2 == 0 {
                [false, true]
            } else {
                [true, false]
            } {
                let hash = || {
                    if candidate {
                        engine_core::canonical_hash(black_box(&value))
                    } else {
                        oracle::reference(black_box(&value))
                    }
                };
                for _ in 0..5 {
                    assert_eq!(hash().unwrap(), expected);
                }
                let mut times = Vec::new();
                for _ in 0..20 {
                    let started = Instant::now();
                    let result = hash().unwrap();
                    times.push(started.elapsed().as_secs_f64() * 1000.);
                    assert_eq!(result, expected);
                }
                let (result, calls, bytes) = allocation_counter::measure(hash);
                assert_eq!(result.unwrap(), expected);
                if candidate {
                    candidate_allocations = Some((calls, bytes));
                } else {
                    baseline_allocations = Some((calls, bytes));
                }
                samples.push(json!({"pair":pair,"candidate":candidate,"calls":calls,"bytes":bytes,"elapsed_ms":times}));
            }
            let (before_calls, before_bytes) = baseline_allocations.unwrap();
            let (after_calls, after_bytes) = candidate_allocations.unwrap();
            assert!(
                after_calls <= before_calls && after_bytes <= before_bytes,
                "Allocation regression in {name}"
            );
            if matches!(name, "small" | "nested" | "reverse") {
                assert!(
                    after_bytes < before_bytes,
                    "No allocation reduction in {name}"
                );
            }
        }
        cases.push(json!({"name":name,"digest":expected,"samples":samples}));
    }
    println!(
        "{}",
        json!({"passed":true,"cases":cases,"scope":"Semantic hash only; separate timing/allocation samples. Requested allocations are not live memory; no FPS claim."})
    );
}
