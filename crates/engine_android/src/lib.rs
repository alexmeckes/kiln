//! Bundled Android library: the Engine Embedding ABI plus `JNI_OnLoad` over the bundled sample.
//! Independent exports link their own game factory through the same macro (W2).
// The dependency is Android-only (Cargo.toml), so the exports exist only there; host workspace builds
// compile this crate empty (EI-711). On Android, `engine_host_exports!` expands C ABI FFI symbols.
#![cfg_attr(not(target_os = "android"), forbid(unsafe_code))]
#[cfg(target_os = "android")]
engine_desktop::engine_host_exports!(None);
