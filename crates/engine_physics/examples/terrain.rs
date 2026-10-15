#[path = "support/terrain.rs"]
mod fixture;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_terrain() -> String {
    serde_json::to_string(&fixture::run().expect("terrain proof")).unwrap()
}
fn main() {
    println!("{}", run_terrain());
}
