#[path = "support/navigation2d.rs"]
mod demo;
use serde_json::json;

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_navigation2d_demo() -> String {
    match demo::report() {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_navigation2d_demo());
}
