#[path = "support/chunked_tiles.rs"]
mod fixture;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_chunked_tiles() -> String {
    serde_json::to_string(&fixture::conformance().expect("chunk conformance")).unwrap()
}
fn main() {
    println!("{}", run_chunked_tiles());
}
