#[cfg(not(target_arch = "wasm32"))]
#[path = "support/hierarchy_spatial_bench.rs"]
mod bench;
#[path = "support/hierarchy_spatial.rs"]
mod fixture;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_hierarchy_spatial() -> String {
    match fixture::run() {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    #[cfg(not(target_arch = "wasm32"))]
    if std::env::args().any(|arg| arg == "--bench") {
        println!(
            "{}",
            bench::run().expect("hierarchy/spatial measurement failed")
        );
        return;
    }
    println!("{}", run_hierarchy_spatial());
}
