#[cfg(feature = "full-cli")]
mod audio_assets;
#[cfg(feature = "full-cli")]
mod bitmap_font;
mod entry;
#[cfg(feature = "full-cli")]
mod instance_assets;
#[cfg(feature = "full-cli")]
mod mesh_lod;
#[cfg(feature = "full-cli")]
mod terrain_assets;
#[cfg(feature = "full-cli")]
mod tile_assets;
#[cfg(feature = "full-cli")]
pub use engine_cli_inspect::asset_audit;
#[cfg(feature = "full-cli")]
pub mod asset_cook;
pub use entry::feedback_entry_with_application;
#[cfg(feature = "full-cli")]
pub use entry::{authoring_entry_with_application, main_entry, main_entry_with_application};
#[cfg(feature = "full-cli")]
pub mod asset_pipeline;
#[cfg(feature = "full-cli")]
mod asset_references;
#[cfg(feature = "full-cli")]
pub mod audio;
#[cfg(feature = "full-cli")]
mod authoring;
#[cfg(feature = "full-cli")]
pub mod behavior;
#[cfg(feature = "full-cli")]
pub use engine_cli_inspect::budget;
#[cfg(feature = "full-cli")]
pub mod branch;
#[cfg(feature = "full-cli")]
pub mod changes;
#[cfg(feature = "full-cli")]
pub mod character;
#[cfg(feature = "full-cli")]
pub mod cloud_progress;
#[cfg(feature = "full-cli")]
pub mod collab;
#[cfg(feature = "full-cli")]
pub mod collider;
#[cfg(feature = "full-cli")]
pub mod content;
#[cfg(feature = "full-cli")]
pub mod context;
#[cfg_attr(not(feature = "full-cli"), path = "debug_worker_slim.rs")]
pub mod debug;
#[cfg(feature = "full-cli")]
pub mod discovery;
#[cfg(feature = "full-cli")]
pub mod doctor;
#[cfg(feature = "full-cli")]
pub mod effects;
#[cfg(feature = "full-cli")]
pub mod export;
#[cfg(feature = "full-cli")]
pub use engine_cli_inspect::find;
#[cfg(feature = "full-cli")]
pub use engine_cli_inspect::health;
#[cfg(feature = "full-cli")]
pub mod image_diff;
#[cfg(feature = "full-cli")]
pub mod material;
#[cfg(feature = "full-cli")]
pub mod mcp;
#[cfg(feature = "full-cli")]
pub mod navigation;
#[cfg(feature = "full-cli")]
pub mod navigation2d;
#[cfg(feature = "full-cli")]
pub mod network;
#[cfg(feature = "full-cli")]
pub mod network_native;
#[cfg(feature = "full-cli")]
pub use engine_cli_inspect::perf_fix;
#[cfg(feature = "full-cli")]
pub mod platform;
#[cfg(feature = "full-cli")]
pub mod play;
#[cfg(feature = "full-cli")]
pub mod playtest;
#[cfg(feature = "full-cli")]
pub mod profile;
#[cfg(feature = "full-cli")]
pub mod progress;
#[cfg_attr(not(feature = "full-cli"), path = "project_worker.rs")]
pub mod project;
#[cfg(feature = "full-cli")]
pub mod query;
#[cfg(feature = "full-cli")]
#[doc(hidden)]
pub mod regression_suite;
#[cfg_attr(not(feature = "full-cli"), allow(dead_code))]
pub mod scenario;
#[cfg(feature = "full-cli")]
pub mod scene_diff;
#[cfg(feature = "full-cli")]
pub use engine_cli_inspect::scene_tree;
#[cfg(feature = "full-cli")]
pub mod schema;
#[cfg(feature = "full-cli")]
pub mod script_check;
#[cfg(feature = "full-cli")]
pub mod scripted_runtime;
#[cfg(feature = "full-cli")]
pub mod see;
#[cfg(feature = "full-cli")]
pub mod self_teach;
#[cfg(feature = "full-cli")]
pub mod sequence;
#[cfg(feature = "full-cli")]
pub mod service;
#[cfg(feature = "full-cli")]
pub mod set;
#[cfg(feature = "full-cli")]
pub mod sprites;
#[cfg_attr(not(feature = "full-cli"), allow(dead_code))]
pub mod store;
#[cfg(feature = "full-cli")]
pub mod texture_cli;
#[cfg(feature = "full-cli")]
pub mod tiles;
#[cfg_attr(not(feature = "full-cli"), path = "toolchain/worker.rs")]
pub mod toolchain;
#[cfg(feature = "full-cli")]
pub mod trails;
#[cfg_attr(not(feature = "full-cli"), path = "transaction_worker.rs")]
pub mod transaction;
#[cfg(feature = "full-cli")]
pub mod ui;
#[cfg(feature = "full-cli")]
pub use engine_cli_inspect::validate_scenes;
#[cfg(feature = "full-cli")]
pub mod verification;
#[cfg(feature = "full-cli")]
pub use engine_cli_package::verify_package;
#[cfg(feature = "full-cli")]
pub mod why;
pub mod world;

#[cfg(feature = "full-cli")]
mod cli;

#[cfg(feature = "full-cli")]
pub use cli::{
    Cli, CloudProgressServeArgs, Command, ImageDiffArgs, McpArgs, NetworkServeArgs,
    ReplayReleaseArgs, VerifyPackageArgs, execute, run_replay_release,
};
#[cfg(feature = "full-cli")]
pub(crate) use cli::{
    SceneInspection, request_deserialization_error_with_tool, resolve_replay_evidence_path,
};

pub use engine_cli_core::CliError;
#[cfg(feature = "full-cli")]
#[doc(hidden)]
pub use engine_cli_core::wire_value;
pub(crate) use engine_cli_core::{runtime_error, serialization_error};
