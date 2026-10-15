#[allow(dead_code)]
#[path = "support/navigation_advanced.rs"]
mod fixture;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_navigation_expansion() -> String {
    let result = (|| {
        Ok::<_, String>(
            serde_json::json!({"velocity_edit":fixture::run_carrier_velocity_edit()?,"carving":fixture::run_carving()?,"lift":fixture::run_carrier(false)?,"blocked_lift":fixture::run_carrier(true)?,"ferry":fixture::run_carrier_case(false,true)?,"jump":fixture::run(false)?,"drop":fixture::run(true)?}),
        )
    })();
    match result {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_navigation_expansion());
}
