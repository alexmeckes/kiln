//! Exact native and Wasm safe-job execution proof without a separate game build.
#[path = "support/parallel_jobs.rs"]
mod fixture;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_parallel_jobs() -> String {
    match fixture::run() {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    #[cfg(not(target_arch = "wasm32"))]
    if std::env::args().any(|arg| arg == "--benchmark") {
        println!("{}", fixture::benchmark().expect("benchmark failed"));
        return;
    }
    println!("{}", run_parallel_jobs());
}
