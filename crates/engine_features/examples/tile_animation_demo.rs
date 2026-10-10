#[path = "support/tile_animation.rs"]
mod demo;
use serde_json::json;

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_tile_animation_demo() -> String {
    match demo::report() {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_tile_animation_demo());
}
