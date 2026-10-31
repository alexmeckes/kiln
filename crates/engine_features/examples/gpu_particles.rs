//! Exact saved GPU inputs across native/Wasm. Rendering is verified separately.
use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_features::FeaturesPlugin;
use engine_features::gpu_particles::*;
use engine_model::Scene;
use serde_json::{Value, json};
#[path = "support/gpu_controls.rs"]
mod controls;
const ID: &str = "dd100000-0000-4000-8000-000000000001";
fn finite_report(space: GpuParticleSpace, shape: Option<Value>) -> Result<Value, String> {
    let mut scene: Scene = serde_json::from_str(include_str!(
        "../../../scripts/fixtures/gpu-particles.scene.json"
    ))
    .map_err(|e| e.to_string())?;
    let value = scene
        .entities
        .get_mut(ID)
        .unwrap()
        .components
        .get_mut(GPU_PARTICLE_EMITTER)
        .unwrap();
    if let Some(shape) = shape {
        value["billboard"] = json!({"aspect_ratio":0.25,"velocity_aligned":true,"stretch_seconds":0.3,"max_length":2});
        value["shape"] = shape;
        value["position_extent"] = json!([0, 0, 0]);
        value["velocity_min"] = json!([0, 0, 0]);
        value["velocity_max"] = json!([0, 0, 0]);
        value["velocity_shape"] =
            json!({"kind":"cone","axis":[0.3,1,0.2],"half_angle_radians":0.7,"speed":[0.1,2]});
    }
    value["soft_distance"] = json!(0.75);
    value["count"] = json!(12);
    value["lifetime_ticks"] = json!(20);
    value["emission"] = json!({"space":space,"burst":4,"rate_per_second":60,"autoplay":true});
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    builder.enable_player_controls("pause")?;
    builder.add_system(
        SystemDescriptor::new("gpu_fixture.move").before("features.gpu_particles"),
        |world, context| {
            if context.dt != 0.
                && let Some(t) = world.get::<Transform>(ID)
            {
                let mut t = t.clone();
                t.translation[0] += 0.25;
                world.insert(ID, t)?;
            }
            Ok(())
        },
    )?;
    let mut engine = builder.build(scene, 17)?;
    engine.advance(10, InputState::default())?;
    engine = engine.edited_candidate(|w| emit_gpu_particles(w, ID, 2))?;
    if space == GpuParticleSpace::World {
        engine = engine.edited_candidate(|w| {
            let state = w
                .get_mut::<GpuParticleState>(ID)
                .unwrap()
                .0
                .stream
                .as_mut()
                .unwrap();
            let base = u64::from(u32::MAX) - 2;
            for batch in &mut state.batches {
                batch.first_serial += base;
            }
            state.next_serial += base;
            state.dropped += base;
            Ok(())
        })?;
    }
    let saved = engine.checkpoint()?;
    let before = engine.presentation();
    let mut restored = engine.restored_candidate(saved.clone())?;
    engine.set_player_paused(true)?;
    engine.advance(7, InputState::default())?;
    if before != engine.presentation() {
        return Err("Finite GPU pause changed inputs".into());
    }
    engine.restore(saved.clone())?;
    engine.advance(23, InputState::default())?;
    restored.advance(23, InputState::default())?;
    if engine.checkpoint()? != restored.checkpoint()? {
        return Err("Finite GPU save continuation diverged".into());
    }
    let continued = engine.checkpoint()?;
    engine = engine.edited_candidate(|w| drain_gpu_particles(w, ID))?;
    engine.advance(20, InputState::default())?;
    if !gpu_particles_finished(engine.world(), ID)? {
        return Err("Finite GPU drain did not finish".into());
    }
    let drained = engine.checkpoint()?;
    engine = engine.edited_candidate(|w| restart_gpu_particles(w, ID))?;
    engine.advance(1, InputState::default())?;
    let restarted = engine.checkpoint()?;
    let mut stopped = engine.edited_candidate(|w| stop_gpu_particles(w, ID))?;
    stopped.advance(5, InputState::default())?;
    if !gpu_particles_finished(stopped.world(), ID)? {
        return Err("GPU stop did not cancel".into());
    }
    let stopped = stopped.checkpoint()?;
    engine = engine.edited_candidate(|w| w.despawn(ID).map(|_| ()))?;
    engine.advance(2, InputState::default())?;
    if engine.world().get::<GpuParticleState>(ID).is_some() {
        return Err("Destroyed owner retained GPU history".into());
    }
    let destroyed = engine.checkpoint()?;
    engine.restore(restarted.clone())?;
    if engine.checkpoint()? != restarted {
        return Err("Destroyed GPU effect did not restore exactly".into());
    }
    Ok(
        json!({"space":space,"saved":saved,"continued":continued,"drained":drained,"restarted":restarted,"stopped":stopped,"destroyed":destroyed,"restored":engine.checkpoint()?}),
    )
}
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
    let shaped_local = finite_report(
        GpuParticleSpace::Local,
        Some(json!({"kind":"disk","inner_radius":0.2,"outer_radius":1})),
    )?;
    let shaped_world = finite_report(
        GpuParticleSpace::World,
        Some(json!({"kind":"sphere","inner_radius":0.5,"outer_radius":1})),
    )?;
    Ok(json!({
        "shapes": [shaped_local, shaped_world],
        "controls": controls::report()?,
        "finite": [
            finite_report(GpuParticleSpace::Local, None)?,
            finite_report(GpuParticleSpace::World, None)?
        ],
        "checkpoint_roundtrip": true,
        "pause_freezes_phase": true,
        "presentation": presentation,
        "saved": saved,
        "continued": engine.snapshot()?,
        "continued_checkpoint": engine.checkpoint()?,
        "continued_presentation": engine.presentation()
    }))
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
