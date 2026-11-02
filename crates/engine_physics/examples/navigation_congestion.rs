//! Repeatable congestion measurements and exact native/Wasm lifecycle proof.
#[path = "support/navigation_congestion.rs"]
mod fixture;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_navigation_congestion(kind: &str) -> String {
    match fixture::conformance(kind) {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    let kind = std::env::args().nth(1).unwrap_or_else(|| "head_on".into());
    if kind == "--benchmark" {
        println!("{}", fixture::benchmark().unwrap());
    } else if kind == "--profile" {
        println!("{}", fixture::profile().unwrap());
    } else {
        println!("{}", run_navigation_congestion(&kind));
    }
}
