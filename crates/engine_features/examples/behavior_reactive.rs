#[allow(dead_code)]
#[path = "support/behavior_reactive.rs"]
mod fixture;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_behavior_reactive() -> String {
    serde_json::to_string(&fixture::run().expect("reactive behavior proof")).unwrap()
}
fn main() {
    println!("{}", run_behavior_reactive());
}
