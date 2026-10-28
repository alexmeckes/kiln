//! Exact saved GPU inputs across native/Wasm. Rendering is verified separately.
use engine_core::{Engine, EngineBuilder, InputState};
use engine_features::{
    FeaturesPlugin,
    gpu_particles::{GPU_PARTICLE_EMITTER, GpuParticleBurst, emit_gpu_particle_burst},
};
use engine_model::Scene;
use serde_json::{Value, json};
const FIXTURE: &str = include_str!("../../../scripts/fixtures/gpu-particles.scene.json");
const EMITTER: &str = "dd100000-0000-4000-8000-000000000001";
fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    builder.enable_player_controls("pause")?;
    Ok(builder)
}
fn emit(engine: &Engine, count: u32, origin: Option<[f32; 3]>) -> Result<(Engine, u32), String> {
    let mut emitted = 0;
    let next = engine.edited_candidate(|world| {
        emitted = emit_gpu_particle_burst(world, EMITTER, GpuParticleBurst { count, origin })?;
        Ok(())
    })?;
    Ok((next, emitted))
}
fn live(engine: &Engine) -> Result<(usize, u32), String> {
    let presentation = engine.presentation();
    let state = presentation[0]
        .gpu_particle_state
        .as_ref()
        .ok_or("GPU particle state missing")?;
    Ok((state.bursts.len(), state.live()))
}
/// The 512-capacity fixture emitter in burst mode: two 256-particle bursts 20
/// ticks apart, a third clipped away, a mid-burst save, then exact retirement.
fn burst_report() -> Result<Value, String> {
    let mut scene: Value = serde_json::from_str(FIXTURE).map_err(|e| e.to_string())?;
    scene["entities"][EMITTER]["components"][GPU_PARTICLE_EMITTER]["mode"] = json!("burst");
    let scene: Scene = serde_json::from_value(scene).map_err(|e| e.to_string())?;
    let mut engine = builder()?.build(scene, 17)?;
    engine.advance(5, InputState::default())?;
    let (next, first) = emit(&engine, 256, Some([1., 0., 0.]))?;
    engine = next;
    engine.advance(20, InputState::default())?;
    let (next, second) = emit(&engine, 256, None)?;
    engine = next;
    let (next, clipped) = emit(&engine, 64, None)?;
    engine = next;
    engine.advance(10, InputState::default())?;
    let emitted = [first, second, clipped];
    let saved = engine.checkpoint()?;
    let presentation = engine.presentation();
    let mut restored = engine.restored_candidate(saved.clone())?;
    if restored.checkpoint()? != saved || restored.presentation() != presentation {
        return Err("Mid-burst GPU inputs changed on restore".into());
    }
    engine.set_player_paused(true)?;
    engine.advance(11, InputState::default())?;
    if engine.presentation() != presentation {
        return Err("Paused bursts aged".into());
    }
    engine.set_player_paused(false)?;
    // Lifetime is 120: the first burst is 30 ticks old at the save, the second 10.
    let mut live_counts = vec![live(&engine)?];
    for ticks in [89, 1, 20, 1] {
        engine.advance(ticks, InputState::default())?;
        restored.advance(ticks, InputState::default())?;
        if engine.checkpoint()? != restored.checkpoint()?
            || engine.presentation() != restored.presentation()
        {
            return Err("Burst continuation diverged".into());
        }
        live_counts.push(live(&engine)?);
    }
    Ok(
        json!({"emitted":emitted,"live_counts":live_counts,"saved":saved,"presentation":presentation,"continued_checkpoint":engine.checkpoint()?,"continued_presentation":engine.presentation()}),
    )
}
fn report() -> Result<Value, String> {
    let scene: Scene = serde_json::from_str(FIXTURE).map_err(|e| e.to_string())?;
    let mut engine = builder()?.build(scene, 17)?;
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
        json!({"checkpoint_roundtrip":true,"pause_freezes_phase":true,"presentation":presentation,"saved":saved,"continued":engine.snapshot()?,"continued_checkpoint":engine.checkpoint()?,"continued_presentation":engine.presentation(),"burst":burst_report()?}),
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
