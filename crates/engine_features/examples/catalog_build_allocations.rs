//! Compare startup and catalog construction with the existing controls fixture.
#[path = "../../engine_core/examples/support/allocation_counter.rs"]
mod allocation_counter;

use engine_core::{EngineBuilder, InputState};
use engine_features::FeaturesPlugin;
use engine_model::Scene;
use serde_json::json;
use std::time::Instant;

#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;

fn main() -> Result<(), String> {
    let scene: Scene = serde_json::from_str(include_str!("../../../examples/ui.scene.json"))
        .map_err(|error| error.to_string())?;
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    builder.register_action("dash", "Dash button", 0., 1.)?;
    builder.register_action("move_x", "Horizontal stick axis", -1., 1.)?;
    builder.register_action("move_z", "Depth stick axis", -1., 1.)?;
    let authoring_hash = engine_core::canonical_hash(&builder.authoring_catalog())?;
    let model_hash = engine_core::canonical_hash(&builder.model_registry().catalog())?;
    let reference = builder.catalog();
    let builder_hash = engine_core::canonical_hash(&reference)?;
    let (catalog, calls, bytes) = allocation_counter::measure(|| builder.catalog());
    assert_eq!(reference, catalog);
    let mut samples = Vec::new();
    for _ in 0..21 {
        let started = Instant::now();
        let sample = builder.catalog();
        samples.push(started.elapsed().as_nanos());
        assert_eq!(sample, reference);
    }
    samples.sort_unstable();
    let (engine, build_calls, build_bytes) =
        allocation_counter::measure(|| builder.build(scene, 31));
    let mut engine = engine?;
    let checkpoint = engine.checkpoint()?;
    engine.advance(4, InputState::default())?;
    let report = json!({
        "catalog_calls": calls, "catalog_bytes": bytes, "catalog_ns": samples[samples.len() / 2],
        "build_calls": build_calls, "build_bytes": build_bytes,
        "builder_catalog": builder_hash,
        "authoring": authoring_hash,
        "model": model_hash,
        "catalog": engine.catalog_hash(),
        "checkpoint": checkpoint.checksum,
        "continued": engine.checkpoint()?.checksum
    });
    println!("{report}");
    Ok(())
}
