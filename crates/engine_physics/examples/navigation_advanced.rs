#[path = "support/navigation_advanced.rs"]
mod fixture;
fn execute() -> String {
    let result = (|| {
        Ok::<_, String>(serde_json::json!({
            "jump": fixture::run(false)?,
            "drop": fixture::run(true)?,
            "crowd": fixture::run_crowd()?,
            "obstacles": fixture::run_obstacles()?,
            "triangle_preparation": fixture::triangle_preparation()?
        }))
    })();
    match result {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    println!("{}", execute());
}
#[cfg(target_arch = "wasm32")]
fn main() {}
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn run_navigation_advanced() -> String {
    execute()
}
