#[path = "support/prefab_composition.rs"]
mod fixture;
use serde_json::json;

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_prefab_composition_demo() -> String {
    let run = || -> Result<_, String> {
        let planar = fixture::run_case(true)?;
        let spatial = fixture::run_case(false)?;
        let full = fixture::run_moving_part(false)?;
        let focused = fixture::run_moving_part(true)?;
        if full["scene"] != focused["scene"] || full["events"] != focused["events"] {
            return Err("Focused prefab composition changed nested playback".into());
        }
        Ok(
            json!({"cases":{"2d":planar,"3d":spatial},"moving_part":{"full":full,"focused":focused}}),
        )
    };
    match run() {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}

fn main() {
    println!("{}", run_prefab_composition_demo());
}
