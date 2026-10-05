#[path = "support/demo.rs"]
mod demo;
use engine_core::InputState;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_feature_demo() -> String {
    let execute = || -> Result<serde_json::Value, String> {
        let builder = demo::builder()?;
        let scene = demo::scene(&builder, true)?;
        let mut run = builder.build(scene, 17)?;
        run.advance(3, InputState::default())?;
        run.step(demo::input("pause"))?;
        run.step(demo::input("seek"))?;
        run.step(demo::input("play"))?;
        run.step(demo::input("score"))?;
        let checkpoint = run.checkpoint()?;
        run.advance(17, InputState::default())?;
        let expected = run.snapshot()?;
        run.restore(checkpoint)?;
        run.advance(17, InputState::default())?;
        if run.snapshot()? != expected {
            return Err("Feature checkpoint continuation differs".into());
        }
        Ok(
            serde_json::json!({"catalog":run.catalog(),"snapshot":expected,"checkpoint_roundtrip":true}),
        )
    };
    match execute() {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_feature_demo());
}
