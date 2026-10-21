//! Small complete-state proof, shared by native and actual Wasm execution.
#[path = "support/navigation2d_budgeted.rs"]
mod fixture;

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_navigation2d_budgeted_demo() -> String {
    match fixture::run() {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}

fn main() {
    println!("{}", run_navigation2d_budgeted_demo());
}
