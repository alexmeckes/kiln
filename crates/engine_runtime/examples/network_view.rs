#[path = "support/network_view_fixture.rs"]
mod fixture;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_network_view() -> String {
    serde_json::to_string(&fixture::run().unwrap()).unwrap()
}
fn main() {
    println!("{}", run_network_view());
}
