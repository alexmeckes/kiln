#![forbid(unsafe_code)]
//! Scene and content authoring subsystems for Kiln CLI, HTTP, and MCP transports.
//!
//! All authoring operations execute against [`authoring::AuthoringHost`] (implemented
//! by `engine_cli::project::Project`), keeping this crate free of cyclic dependencies
//! on CLI dispatch, HTTP/MCP servers, or OS syscall wrappers.

pub mod asset_format;
pub mod audio;
pub mod authoring;
pub mod behavior;
pub mod character;
pub mod collider;
pub mod content;
pub mod effects;
pub mod instance_assets;
pub mod material;
pub mod navigation;
pub mod navigation2d;
pub mod sequence;
pub mod sprites;
pub mod tile_assets;
pub mod tiles;
pub mod trails;
pub mod ui;
pub mod world_helpers;

pub use authoring::{AuthoringHost, AuthoringObservation, component_change_operations};
pub use engine_cli_core::{
    CliError, MAX_DOCUMENT_BYTES, runtime_error, serialization_error, wire_value,
};
pub use engine_cli_inspect::{asset_references, audio_assets};
pub use engine_cli_sim::store;
pub use engine_cli_sim::store::catalog_revision;
