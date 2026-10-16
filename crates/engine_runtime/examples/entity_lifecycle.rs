#[path = "support/entity_lifecycle.rs"]
mod fixture;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_entity_lifecycle() -> String {
    serde_json::to_string(&fixture::run().expect("entity lifecycle fixture")).unwrap()
}
fn main() {
    println!("{}", run_entity_lifecycle());
}
