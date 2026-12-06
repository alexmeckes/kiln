//! Measure scene revision and pretty JSON on authored scenes supplied as paths.
#[path = "../../engine_core/examples/support/allocation_counter.rs"]
mod allocation_counter;

use engine_model::Scene;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{fs, time::Instant};

#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut paths = std::env::args().skip(1).peekable();
    if paths.peek().is_none() {
        return Err("Pass at least one authored scene path".into());
    }
    for path in paths {
        let scene: Scene = serde_json::from_slice(&fs::read(&path)?)?;
        let (revision, revision_calls, revision_bytes) =
            allocation_counter::measure(|| scene.revision());
        let (pretty, pretty_calls, pretty_bytes) =
            allocation_counter::measure(|| scene.to_pretty_json());
        let pretty = pretty?;
        let round_trip: Scene = serde_json::from_str(&pretty)?;
        assert_eq!(round_trip.revision(), revision);
        let mut samples = Vec::new();
        for _ in 0..15 {
            let start = Instant::now();
            let actual = scene.revision();
            samples.push(start.elapsed().as_nanos());
            assert_eq!(actual, revision);
        }
        samples.sort_unstable();
        let result = json!({
            "scene": path, "revision": revision,
            "pretty_hash": format!("{:x}", Sha256::digest(pretty.as_bytes())),
            "pretty_length": pretty.len(),
            "revision_calls": revision_calls, "revision_bytes": revision_bytes,
            "pretty_calls": pretty_calls, "pretty_bytes": pretty_bytes,
            "median_revision_ns": samples[samples.len()/2],
        });
        println!("{result}");
    }
    Ok(())
}
