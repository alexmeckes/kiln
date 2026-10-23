//! Shared native/Wasm proof with no game project or device setup.
#[path = "support/jobs_volumes.rs"]
mod fixture;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_jobs_volumes() -> String {
    match fixture::run() {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_jobs_volumes());
}
