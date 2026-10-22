//! Exact saved GPU inputs across native/Wasm. Rendering is verified separately.
use engine_core::{EngineBuilder, InputState};
use engine_features::FeaturesPlugin;
use engine_model::Scene;
use serde_json::{Value, json};
fn report() -> Result<Value, String> {
    let scene: Scene = serde_json::from_str(include_str!(
        "../../../scripts/fixtures/gpu-particles.scene.json"
    ))
    .map_err(|e| e.to_string())?;
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    builder.enable_player_controls("pause")?;
    let mut engine = builder.build(scene, 17)?;
    engine.advance(137, InputState::default())?;
    let saved = engine.checkpoint()?;
    let presentation = engine.presentation();
    let mut restored = engine.restored_candidate(saved.clone())?;
    if restored.checkpoint()? != saved || restored.presentation() != presentation {
        return Err("GPU inputs changed on restore".into());
    }
    engine.set_player_paused(true)?;
    engine.advance(11, InputState::default())?;
    if engine.presentation() != presentation {
        return Err("Paused GPU inputs advanced".into());
    }
    engine.set_player_paused(false)?;
    engine.advance(123, InputState::default())?;
    restored.advance(123, InputState::default())?;
    if engine.checkpoint()? != restored.checkpoint()?
        || engine.presentation() != restored.presentation()
    {
        return Err("GPU input continuation diverged".into());
    }
    Ok(
        json!({"checkpoint_roundtrip":true,"pause_freezes_phase":true,"presentation":presentation,"saved":saved,"continued":engine.snapshot()?,"continued_checkpoint":engine.checkpoint()?,"continued_presentation":engine.presentation()}),
    )
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_gpu_particles() -> String {
    match report() {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_gpu_particles());
}
