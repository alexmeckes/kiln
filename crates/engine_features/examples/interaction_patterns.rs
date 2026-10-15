#[path = "support/interaction.rs"]
mod fixture;
use serde_json::json;

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_interaction_patterns() -> String {
    match fixture::acceptance() {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_interaction_patterns());
}
