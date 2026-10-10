#[path = "support/prefab_composition.rs"]
mod fixture;
use serde_json::json;

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_prefab_composition_demo() -> String {
    match fixture::run_case(true).and_then(|planar| {
        fixture::run_case(false).map(|spatial| json!({"cases":{"2d":planar,"3d":spatial}}))
    }) {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}

fn main() {
    println!("{}", run_prefab_composition_demo());
}
