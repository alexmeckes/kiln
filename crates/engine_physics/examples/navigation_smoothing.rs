#[path = "support/navigation_smoothing.rs"]
mod fixture;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_navigation_smoothing(kind: &str) -> String {
    match fixture::run_case(kind) {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!(
        "{}",
        run_navigation_smoothing(&std::env::args().nth(1).unwrap_or_else(|| "pure".into()))
    );
}
