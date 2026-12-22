#![forbid(unsafe_code)]
//! Zero-compile project inspection, diffing, script validation, scene/asset/budget
//! auditing, performance profile patching, and static doctor diagnostics.

pub use engine_cli_core::{CliError, runtime_error, serialization_error, wire_value};

pub(crate) mod store {
    pub use engine_cli_core::{MAX_DOCUMENT_BYTES, atomic_write, digest, read_bounded};
}

pub(crate) mod project {
    pub use engine_cli_core::{confined_path, is_scene_path};
}

pub(crate) mod export {
    pub use engine_cli_core::{DesktopBackend, ExportTarget, IosPlatform};
}

pub(crate) mod scripted_runtime {
    pub use engine_cli_core::manifest_runtime_from_toml;
}

pub(crate) mod toolchain {
    pub use engine_cli_core::display_path;
}

pub(crate) mod schema {
    pub use crate::registries::builtin_registries;
}

pub(crate) mod scenario {
    use serde_json::Value;

    pub(crate) fn semantic_equal(actual: &Value, expected: &Value) -> bool {
        actual == expected
            || engine_core::canonical_hash(actual)
                .ok()
                .zip(engine_core::canonical_hash(expected).ok())
                .is_some_and(|(actual, expected)| actual == expected)
    }

    pub(crate) mod response {
        use crate::CliError;
        use serde_json::Value;

        pub(crate) fn encoded_bytes(value: &Value) -> Result<usize, CliError> {
            engine_cli_core::json_byte_len(value)
        }
    }
}

pub mod asset_audit;
pub mod budget;
pub mod context;
pub mod doctor;
pub mod find;
pub mod health;
pub mod image_diff;
pub mod perf_fix;
pub mod registries;
pub mod scene_diff;
pub mod scene_tree;
pub mod script_check;
pub mod validate_scenes;
