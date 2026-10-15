#[path = "support/perception.rs"]
#[allow(dead_code)]
mod fixture;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_perception() -> String {
    match fixture::builder().and_then(|b| fixture::run(b, fixture::scene())) {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_perception());
}
