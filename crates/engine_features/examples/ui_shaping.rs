#[path = "support/ui_shaping.rs"]
mod fixture;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_ui_shaping() -> String {
    serde_json::to_string(&fixture::conformance().expect("shaped text conformance")).unwrap()
}
fn main() {
    println!("{}", run_ui_shaping());
}
