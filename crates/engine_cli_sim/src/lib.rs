#![forbid(unsafe_code)]
//! Deterministic simulation execution, scene store journaling, debugging worker,
//! causal provenance (`why`), and native CPU profiling extracted from `engine_cli`.
//!
//! Without the `full` feature, only the slim worker modules (`store` and `scenario`)
//! are compiled so `--no-default-features` game workers stay lean.

pub use engine_cli_core::{
    CliError, MAX_DOCUMENT_BYTES, runtime_error, serialization_error, wire_value,
};

#[cfg(feature = "full")]
pub mod collab_rebase;
#[cfg(feature = "full")]
pub mod debug;
#[cfg(feature = "full")]
pub mod pending_assets;
#[cfg(feature = "full")]
pub mod profile;
#[cfg(feature = "full")]
pub mod registries;
#[cfg(feature = "full")]
pub mod regression_suite;
pub mod scenario;
#[cfg(feature = "full")]
pub mod scripted;
pub mod store;
#[cfg(feature = "full")]
pub mod why;
