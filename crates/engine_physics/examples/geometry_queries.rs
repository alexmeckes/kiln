#[path = "support/geometry_queries.rs"]
mod fixture;
fn execute() -> String {
    match fixture::run_conformance() {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    println!("{}", execute());
}
#[cfg(target_arch = "wasm32")]
fn main() {}
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn run_geometry_queries() -> String {
    execute()
}
