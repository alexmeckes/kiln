#[allow(dead_code)]
#[path = "support/platform_rotation.rs"]
mod fixture;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_rotating_carrier() -> String {
    serde_json::to_string(&fixture::run().expect("yaw carrier proof")).unwrap()
}
fn main() {
    println!("{}", run_rotating_carrier());
}
