//! Shared-destination physical fixture, identical on native and actual Wasm.
#[path = "support/navigation2d_shared.rs"]
mod fixture;

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_navigation2d_shared_demo() -> String {
    match fixture::run() {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_navigation2d_shared_demo());
}
