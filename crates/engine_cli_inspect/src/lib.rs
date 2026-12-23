#![forbid(unsafe_code)]
//! Zero-compile project inspection, diffing, script validation, scene/asset/budget
//! auditing, performance profile patching, and static doctor diagnostics.

pub use engine_cli_core::{CliError, runtime_error, serialization_error, wire_value};

pub(crate) mod store {
    pub use engine_cli_core::{
        MAX_DOCUMENT_BYTES, atomic_write, digest, json_byte_len, json_digest_and_len, read_bounded,
    };
    pub use engine_cli_sim::store::catalog_revision;
}

pub(crate) mod project {
    pub use engine_cli_core::{confined_path, is_scene_path};
}

pub(crate) mod export {
    pub use engine_cli_core::{DesktopBackend, ExportTarget, IosPlatform};
    pub use engine_cli_package::export::platform;
}

pub(crate) mod scripted_runtime {
    pub use engine_cli_core::manifest_runtime_from_toml;
}

pub(crate) mod toolchain {
    pub use engine_cli_core::display_path;
    pub use engine_cli_toolchain::{has_manifest, manifest, prerequisites};
}

pub(crate) mod schema {
    pub use crate::registries::builtin_registries;
}

pub(crate) mod scenario {
    pub use engine_cli_sim::scenario::*;
}

pub mod asset_audit;
pub mod asset_pipeline_merge;
pub mod asset_references;
pub mod audio_assets;
pub mod bitmap_font;
pub mod budget;
pub mod changes_diff;
pub mod changes_evaluation;
pub mod context;
pub mod discovery;
pub mod doctor;
pub mod find;
pub mod health;
pub mod image_diff;
pub mod mesh_lod;
pub mod perf_fix;
pub mod platform;
pub use engine_cli_sim::registries;
pub mod scene_diff;
pub mod scene_tree;
pub mod script_check;
pub mod see;
pub mod self_teach;
pub mod terrain_assets;
pub mod tiles_schema;
pub mod validate_scenes;
