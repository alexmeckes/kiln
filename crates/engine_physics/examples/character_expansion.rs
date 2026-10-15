#[path = "support/locomotion_expansion.rs"]
mod locomotion;
#[path = "support/ragdoll_expansion.rs"]
mod ragdoll;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_character_expansion() -> String {
    let result = (|| -> Result<serde_json::Value, String> {
        Ok(serde_json::json!({"locomotion":locomotion::run()?,"ragdoll":ragdoll::run()?}))
    })();
    match result {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_character_expansion());
}
