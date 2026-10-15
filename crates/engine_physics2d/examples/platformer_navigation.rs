#[path = "support/platformer_navigation.rs"]
mod fixture;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_platformer_navigation() -> String {
    serde_json::to_string(&fixture::conformance().expect("platformer conformance")).unwrap()
}
fn main() {
    println!("{}", run_platformer_navigation());
}
