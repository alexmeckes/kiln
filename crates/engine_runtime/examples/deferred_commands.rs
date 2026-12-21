#[path = "support/entity_lifecycle.rs"]
mod fixture;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_deferred_commands() -> String {
    serde_json::to_string(&fixture::run_deferred().expect("deferred command fixture")).unwrap()
}
fn main() {
    println!("{}", run_deferred_commands());
}
