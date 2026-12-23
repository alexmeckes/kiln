#![forbid(unsafe_code)]
//! Shared authoring, storage, and export primitives for Kiln CLI crates.
//!
//! Kept free of heavy runtime, rendering, and HTTP dependencies so both slim
//! worker builds (`engine_cli --no-default-features`) and parallel authoring
//! sub-crates can build against one canonical set of error, I/O, and type
//! definitions.

pub mod error;
pub mod export_types;
pub mod fs;
pub mod helpers;
pub mod runtime_kind;

pub use error::{CliError, runtime_error, serialization_error, wire_value};
#[cfg(feature = "clap")]
pub use export_types::ExportOptions;
pub use export_types::{
    DesktopBackend, ExportTarget, IosPlatform, MAX_BUILD_NUMBER, Orientation, PackageKind,
    ReleaseChannel, RestoreOption, WebShell,
};
pub use fs::{
    MAX_DOCUMENT_BYTES, MAX_EXPORT_BYTES, atomic_copy_and_hash_new, atomic_write,
    atomic_write_json_bounded, atomic_write_new, atomic_write_with, bounded_file_digest,
    confined_path, create_durable_directory, digest, display_path, file_digest,
    history_file_exists, is_scene_path, json_byte_len, json_digest, json_digest_and_len,
    read_bounded, relative_string, sync_directory, sync_file,
};
pub use helpers::{
    batch_worker_count, input_frames_schema, parse_json_value, read_request_bytes, suggest_names,
};
pub use runtime_kind::ManifestRuntime;
#[cfg(feature = "toml")]
pub use runtime_kind::{is_scripted_project, manifest_runtime_from_toml};

/// Optimistic concurrency guard for a project-confined scene or prefab document.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentGuard {
    pub document_id: String,
    /// Null means this path must be absent, including when undo deletes a creation.
    pub revision: Option<String>,
}
