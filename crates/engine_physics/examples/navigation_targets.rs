#[path = "support/navigation_target_fixture.rs"]
mod fixture;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_navigation_targets(kind: &str) -> String {
    match fixture::run(kind) {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!(
        "{}",
        run_navigation_targets(&std::env::args().nth(1).unwrap_or_else(|| "moving".into()))
    );
}
