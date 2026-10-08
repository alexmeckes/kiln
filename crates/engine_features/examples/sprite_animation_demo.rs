#[path = "support/sprite_animation.rs"]
mod demo;
use engine_core::InputState;
use engine_features::*;
use serde_json::{Value, json};
fn run() -> Result<Value, String> {
    let mut run = demo::builder()?.build(demo::scene(), 7)?;
    let mut frames = vec![run.snapshot()?];
    for action in [
        "", "", "flip", "pause", "seek", "play", "walk", "attack", "", "", "restart", "walk",
    ] {
        run.step(if action.is_empty() {
            InputState::default()
        } else {
            demo::input(action)
        })?;
        frames.push(run.snapshot()?);
    }
    let checkpoint = run.checkpoint()?;
    let before = run.snapshot()?;
    for _ in 0..4 {
        run.world().presentation()?;
        sprite_frame(
            run.world().get::<SpriteAnimation>(demo::ACTOR).unwrap(),
            run.world()
                .get::<SpriteAnimationState>(demo::ACTOR)
                .unwrap(),
        )?;
    }
    if run.snapshot()? != before {
        return Err("Sprite observation changed authoritative state".into());
    }
    run.advance(29, InputState::default())?;
    let expected = run.snapshot()?;
    run.restore(checkpoint.clone())?;
    run.advance(29, InputState::default())?;
    if run.snapshot()? != expected {
        return Err("Sprite checkpoint continuation changed".into());
    }
    run.step(demo::input("pause"))?;
    let paused_checkpoint = run.checkpoint()?;
    run.advance(5, InputState::default())?;
    let paused = run.snapshot()?;
    run.restore(paused_checkpoint.clone())?;
    run.advance(5, InputState::default())?;
    if run.snapshot()? != paused {
        return Err("Paused sprite continuation changed".into());
    }
    let preview = preview_sprite_animation(&demo::scene(), demo::ACTOR, Some("attack"), 2)?;
    Ok(
        json!({"catalog":run.catalog(),"frames":frames,"checkpoint":checkpoint,"after":expected,"paused_checkpoint":paused_checkpoint,"paused":paused,"preview":preview,"observation_read_only":true,"checkpoint_roundtrip":true}),
    )
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_sprite_animation_demo() -> String {
    match run() {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_sprite_animation_demo());
}
