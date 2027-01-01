//! The same fixed input tapes and checkpoint checks run on native and Node/Wasm.
#![forbid(unsafe_code)]

#[path = "support/determinism_replays.rs"]
mod replays;

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_determinism_replays() -> String {
    match replays::run() {
        Ok(result) => serde_json::json!({"ok":true,"result":result}),
        Err(error) => serde_json::json!({"ok":false,"error":error}),
    }
    .to_string()
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    println!("{}", run_determinism_replays());
}

// Node invokes the export once. Avoid another run during module initialization.
#[cfg(target_arch = "wasm32")]
fn main() {}
