#[path = "support/vehicle_expansion.rs"]
mod fixture;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_vehicle_expansion() -> String {
    serde_json::to_string(&fixture::run().unwrap()).unwrap()
}
fn main() {
    println!("{}", run_vehicle_expansion());
}
