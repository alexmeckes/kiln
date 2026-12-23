#![forbid(unsafe_code)]
//! Static package verification (`kiln verify-package`) and export packaging
//! support (Android Gradle templates, launcher icons, resources, module merger,
//! third-party notices, data-safety disclosures, release manifests, platform
//! bindings, and native startup check runner).

pub use engine_cli_core::{CliError, serialization_error};

pub(crate) mod store {
    pub use engine_cli_core::{
        atomic_write_new, bounded_file_digest, digest, file_digest, json_digest, read_bounded,
    };
}

pub(crate) mod project {
    pub use engine_cli_core::{MAX_EXPORT_BYTES, confined_path};
}

pub mod export;
pub mod verify_package;
