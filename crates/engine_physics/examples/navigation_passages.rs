#[path = "support/navigation_passage_fixture.rs"]
mod fixture;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_navigation_passages(kind: &str) -> String {
    match fixture::run(kind) {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    let kind = std::env::args().nth(1).unwrap_or_else(|| "fifo".into());
    if kind == "--benchmark" {
        println!("{}", fixture::benchmark().unwrap());
    } else {
        println!("{}", run_navigation_passages(&kind));
    }
}
