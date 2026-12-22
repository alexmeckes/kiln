#![forbid(unsafe_code)]
//! Opt-in dynamic library facade for fast native dev linking (`crate-type = ["dylib"]`).
//!
//! Native development builds can dynamically link against `engine_dylib` to avoid
//! statically re-linking the shared engine crates on every gameplay edit. Release
//! and Wasm targets remain statically linked.

pub use engine_core;
pub use engine_features;
pub use engine_model;
pub use engine_runtime;
