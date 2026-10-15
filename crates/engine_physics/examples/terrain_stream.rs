#[path = "support/terrain_stream.rs"]
mod fixture;
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    println!("{}", fixture::run().unwrap());
}
#[cfg(target_arch = "wasm32")]
fn main() {}
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn run_terrain_stream() -> String {
    fixture::run().unwrap().to_string()
}
