//! Complete engine-only effects experiments. Construction never invokes the
//! selected game's factory, startup systems, registered commands or adapters.
use crate::Simulation;
use engine_core::{EngineBuilder, InputState};
use engine_model::Scene;

/// Compose collision-aware emitters, trails, decals, audio and built-in sequence
/// targets in one disposable scene. Custom application components are rejected,
/// not stripped; an author must provide an explicit engine-only preview scene.
pub fn effects_preview(scene: Scene, ticks: u32, seed: u64) -> Result<Simulation, String> {
    if ticks > 600 || scene.entities.len() > 512 {
        return Err(
            "Combined effects preview is bounded to 512 entities and 600 initial ticks".into(),
        );
    }
    // Arbitrary authored behavior is outside this experiment's schedule contract.
    // Core/feature validation still checks the complete retained scene below.
    for entity in scene.entities.values() {
        if entity.components.keys().any(|name| {
            name.starts_with("game.")
                || name.starts_with("engine.behavior")
                || name.starts_with("engine.recipe")
        }) {
            return Err("Combined effects preview requires an engine-only scene without gameplay behaviors or recipes".into());
        }
    }
    let mut builder = EngineBuilder::new();
    builder.set_application_identity(&engine_core::canonical_hash(&"engine.effects_preview@1")?)?;
    builder.add_plugin(engine_features::FeaturesPlugin)?;
    #[cfg(feature = "physics3d")]
    builder.add_plugin(engine_physics::PhysicsPlugin)?;
    #[cfg(feature = "physics2d")]
    builder.add_plugin(engine_physics2d::Physics2dPlugin)?;
    let mut simulation = Simulation::from_builder(builder, scene, seed)?;
    simulation
        .engine_mut()
        .advance(ticks, InputState::default())?;
    Ok(simulation)
}
