#[allow(dead_code)]
#[path = "support/polygon_routes.rs"]
mod fixture;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_polygon_routes() -> String {
    let result = [false, true]
        .into_iter()
        .map(fixture::run)
        .collect::<Result<Vec<_>, _>>();
    match result {
        Ok(cases) => serde_json::json!({"ok":true,"cases":cases}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_polygon_routes());
}
