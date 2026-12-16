//! Re-exports the shared zero-dependency persistent `ParallelPool` from `engine_assets`.
//!
//! Sharing a single pool across `engine_assets` and `engine_render` avoids spawning
//! duplicate OS worker threads while giving `engine_render` direct access to
//! `crate::parallel::*` (and a one-line future alias to `engine_model::parallel`).
pub use engine_assets::parallel::*;
