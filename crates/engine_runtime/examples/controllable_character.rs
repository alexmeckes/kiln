#[allow(dead_code)]
#[path = "support/controllable_character.rs"]
mod fixture;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_controllable_character() -> String {
    serde_json::to_string(&fixture::run().expect("Controllable character recipe")).unwrap()
}
fn main() {
    println!("{}", run_controllable_character());
}
