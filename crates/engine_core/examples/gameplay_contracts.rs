//! A typed charge meter exercised by the same native and Wasm replay.
#[path = "support/gameplay_contracts.rs"]
mod fixture;

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_gameplay_contracts() -> String {
    match fixture::run() {
        Ok(result) => serde_json::json!({"ok": true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok": false,"error":error}).to_string(),
    }
}

fn main() {
    println!("{}", run_gameplay_contracts());
}
