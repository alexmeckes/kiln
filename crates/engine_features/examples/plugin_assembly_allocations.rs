//! Measure the default feature plugin's registration and first tick on the UI fixture.
#[path = "../../engine_core/examples/support/allocation_counter.rs"]
mod allocation_counter;
use engine_core::{EngineBuilder, InputState};
use engine_features::FeaturesPlugin;
use engine_model::Scene;
use serde_json::json;
use std::time::Instant;

#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;

fn fixture() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    builder.register_action("dash", "Dash button", 0., 1.)?;
    builder.register_action("move_x", "Horizontal stick axis", -1., 1.)?;
    builder.register_action("move_z", "Depth stick axis", -1., 1.)?;
    Ok(builder)
}

fn main() -> Result<(), String> {
    let scene: Scene = serde_json::from_str(include_str!("../../../examples/ui.scene.json"))
        .map_err(|error| error.to_string())?;
    for _ in 0..5 {
        let started = Instant::now();
        let (builder, calls, bytes) = allocation_counter::measure(fixture);
        let assembly_us = started.elapsed().as_micros();
        let mut engine = builder?.build(scene.clone(), 31)?;
        engine.advance(1, InputState::default())?;
        let first_tick_us = started.elapsed().as_micros();
        let save = engine.checkpoint()?;
        let mut restored = engine.restored_candidate(save.clone())?;
        restored.advance(4, InputState::default())?;
        engine.advance(4, InputState::default())?;
        let continued = engine.checkpoint()?;
        assert_eq!(continued, restored.checkpoint()?);
        let sample = json!({
            "calls": calls,
            "bytes": bytes,
            "assembly_us": assembly_us,
            "first_tick_us": first_tick_us,
            "catalog": engine.catalog_hash(),
            "checkpoint": save.checksum,
            "continued": continued.checksum,
        });
        println!("{sample}");
    }
    Ok(())
}
