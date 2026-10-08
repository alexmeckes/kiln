#[path = "support/particles.rs"]
mod demo;
use engine_core::InputState;
use engine_features::*;
use serde_json::{Value, json};
fn run() -> Result<Value, String> {
    let source = ParticleEmitter {
        autoplay: true,
        capacity: 48,
        rate_per_second: 137,
        burst: 16,
        space: ParticleSpace::Local,
        texture: Some(ParticleTexture {
            asset: "a".repeat(64),
            columns: 4,
            rows: 2,
            frame_ticks: 3,
            looped: true,
        }),
        ..Default::default()
    };
    let scene = demo::scene(source);
    let mut run = demo::builder()?.build(scene.clone(), 7)?;
    let mut frames = Vec::new();
    for action in ["", "burst", "move", "pause", "", "play", ""] {
        run.step(if action.is_empty() {
            InputState::default()
        } else {
            demo::input(action)
        })?;
        frames
            .push(json!({"snapshot":run.snapshot()?,"particles":extract_particles(run.world())?}));
    }
    run.advance(23, InputState::default())?;
    let checkpoint = run.checkpoint()?;
    let before = run.snapshot()?;
    for _ in 0..5 {
        extract_particles(run.world())?;
        particle_texture_ids(run.world());
    }
    if run.snapshot()? != before {
        return Err("Particle observation changed simulation".into());
    }
    run.advance(60, InputState::default())?;
    let expected = run.snapshot()?;
    let expected_particles = extract_particles(run.world())?;
    run.restore(checkpoint.clone())?;
    run.advance(60, InputState::default())?;
    if run.snapshot()? != expected || extract_particles(run.world())? != expected_particles {
        return Err("Particle checkpoint continuation changed".into());
    }
    let paused_checkpoint = {
        run.step(demo::input("pause"))?;
        run.checkpoint()?
    };
    run.advance(5, InputState::default())?;
    let paused = run.snapshot()?;
    run.restore(paused_checkpoint.clone())?;
    run.advance(5, InputState::default())?;
    if run.snapshot()? != paused {
        return Err("Paused particle checkpoint continuation changed".into());
    }
    let preview = preview_particles(&scene, demo::EMITTER, Some(19), 45, Some(100))?;
    Ok(
        json!({"catalog":run.catalog(),"frames":frames,"checkpoint":checkpoint,"after":expected,"particles":expected_particles,"paused_checkpoint":paused_checkpoint,"paused":paused,"preview":preview,"observation_read_only":true,"checkpoint_roundtrip":true}),
    )
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_particles_demo() -> String {
    match run() {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_particles_demo());
}
