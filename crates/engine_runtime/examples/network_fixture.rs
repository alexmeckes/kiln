#[path = "support/network_fixture.rs"]
mod fixture;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub fn run_network_fixture() -> String {
    serde_json::to_string(&fixture::run().unwrap()).unwrap()
}
fn main() {
    println!("{}", run_network_fixture());
}
