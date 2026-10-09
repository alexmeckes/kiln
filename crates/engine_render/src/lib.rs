//! Read-only scene rendering behind a one-way crate boundary.
//!
//! Hosts supply sampled presentation data. This crate cannot access their runtime,
//! input routing, application factory, checkpoint store, or simulation stepping.
//! Its source can therefore change independently of simulation compatibility.

#[cfg(target_arch = "wasm32")]
mod renderer;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod renderer_tests;

#[cfg(target_arch = "wasm32")]
pub use renderer::SceneRenderer;

#[cfg(target_arch = "wasm32")]
fn error(message: impl ToString) -> wasm_bindgen::JsValue {
    wasm_bindgen::JsValue::from_str(&message.to_string())
}
