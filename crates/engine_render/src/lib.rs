//! Read-only scene rendering behind a one-way crate boundary.
//!
//! Hosts supply sampled presentation data. This crate cannot access their runtime,
//! input routing, application factory, checkpoint store, or simulation stepping.
//! Its source can therefore change independently of simulation compatibility.

mod source_stamp;

#[cfg(any(target_arch = "wasm32", feature = "native"))]
mod platform;
#[cfg(any(target_arch = "wasm32", feature = "native"))]
mod renderer;
#[cfg(all(test, not(target_arch = "wasm32"), not(feature = "native")))]
mod renderer_tests;

#[cfg(any(target_arch = "wasm32", feature = "native"))]
pub use platform::{Admission, RenderError};
#[cfg(any(target_arch = "wasm32", feature = "native"))]
pub use renderer::{
    PreparedMesh, PreparedTexture, RenderAssetRefs, RenderFrameStats, RenderStatus, SceneRenderer,
    UiUploadMode, UploadProgress,
};

#[cfg(target_arch = "wasm32")]
fn error(message: impl ToString) -> wasm_bindgen::JsValue {
    wasm_bindgen::JsValue::from_str(&message.to_string())
}

#[cfg(all(not(target_arch = "wasm32"), feature = "native"))]
fn error(message: impl ToString) -> String {
    message.to_string()
}

#[cfg(all(not(target_arch = "wasm32"), feature = "native"))]
pub use renderer::{CapturedFrame, MAX_CAPTURE_PIXELS, MAX_CAPTURE_SIDE, OutlinePrepass};

#[cfg(feature = "allocation-tracing")]
pub mod allocation_probe;
