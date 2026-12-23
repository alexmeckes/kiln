//! Export packaging primitives shared across Android, desktop, iOS, and web exports.

pub use engine_cli_core::{
    DesktopBackend, ExportOptions, ExportTarget, IosPlatform, MAX_BUILD_NUMBER, Orientation,
    PackageKind, ReleaseChannel, RestoreOption, WebShell, digest,
};

pub mod android;
pub mod disclosures;
pub mod modules;
pub mod native_check;
pub mod notices;
pub mod platform;
pub mod release_manifest;
