//! Run with `cargo run -p engine_core --example motion_plugin`.
//! The same exported function compiles to Wasm with no DOM or game dependency.
#[path = "support/motion.rs"]
mod motion;
use engine_core::{EngineBuilder, InputState};

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_motion_demo(ticks: u32) -> String {
    let execute = || -> Result<serde_json::Value, String> {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(motion::MotionPlugin)?;
        let scene = motion::scene(&builder)?;
        let mut engine = builder.build(scene, 7)?;
        engine.advance(ticks, InputState::default())?;
        let checkpoint = engine.checkpoint()?;
        let expected = engine.snapshot()?;
        engine.advance(3, InputState::default())?;
        engine.restore(checkpoint)?;
        if engine.snapshot()? != expected {
            return Err("Checkpoint continuation changed state".into());
        }
        Ok(
            serde_json::json!({"catalog":engine.catalog(),"snapshot":expected,"checkpoint_roundtrip":true}),
        )
    };
    match execute() {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_motion_demo(120));
}
