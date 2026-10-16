#[path = "../../engine_core/examples/support/time_domains.rs"]
mod fixture;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_time_domains() -> String {
    serde_json::to_string(&fixture::run()).unwrap()
}
fn main() {
    println!("{}", run_time_domains());
}
