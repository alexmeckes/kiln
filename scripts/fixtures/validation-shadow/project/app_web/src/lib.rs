use wasm_bindgen::prelude::*;

#[wasm_bindgen(start)]
pub fn start() -> Result<(), JsValue> {
    engine_runtime::install_application(game::application)
        .map_err(|error| JsValue::from_str(&error))?;
    engine_web::link_application();
    Ok(())
}

// Keep the public bridge linked; wasm-bindgen exports its annotated methods.
pub use engine_web::*;
