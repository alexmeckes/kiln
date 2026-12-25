#![forbid(unsafe_code)]
//! Deterministic Kiln SDK build system, source/domain identity hashing, Cargo/Wasm/Desktop/
//! Android/iOS toolchain orchestration, cache seeding, and project scaffolding.
//!
//! With `default-features = false` (used by slim `engine_cli --no-default-features`
//! feedback workers), only the zero-heavy-dependency manifest/identity/settings/source-input
//! core is compiled. With `feature = "full"`, the complete toolchain compiles in parallel
//! with `engine_core`, `engine_features`, `engine_runtime`, and `engine_desktop`.

pub use engine_cli_core::{
    CliError, ManifestRuntime, atomic_write, atomic_write_new, confined_path, digest, display_path,
    read_bounded, serialization_error,
};

pub(crate) mod store {
    #[cfg(feature = "full")]
    pub use engine_cli_core::{
        atomic_write, atomic_write_new, file_digest, json_byte_len, json_digest,
    };
    pub use engine_cli_core::{bounded_file_digest, digest, read_bounded};
}

#[cfg(feature = "full")]
pub(crate) mod export {
    pub use engine_cli_core::{IosPlatform, PackageKind, ReleaseChannel};
}

#[cfg(feature = "full")]
pub(crate) mod scripted_runtime {
    pub use engine_cli_core::is_scripted_project;
}

pub mod identity;
pub mod limits;
pub mod mini_toml;
pub mod settings;
pub mod source_inputs;

#[cfg(feature = "full")]
pub mod android;
#[cfg(feature = "full")]
pub mod build_ops;
#[cfg(feature = "full")]
pub mod cache_gc;
#[cfg(feature = "full")]
pub mod cache_seed;
#[cfg(feature = "full")]
pub mod cargo;
#[cfg(feature = "full")]
pub mod cli_source_stamp;
#[cfg(feature = "full")]
pub mod desktop;
#[cfg(feature = "full")]
pub mod dylib;
#[cfg(feature = "full")]
pub mod ios;
#[cfg(feature = "full")]
pub mod native_build;
#[cfg(feature = "full")]
pub mod output;
#[cfg(feature = "full")]
pub mod packaging;
#[cfg(feature = "full")]
pub mod physics_selection;
#[cfg(feature = "full")]
pub mod prerequisites;
#[cfg(feature = "full")]
pub mod progress;
#[cfg(feature = "full")]
pub mod publication;
#[cfg(feature = "full")]
pub mod scaffold;
#[cfg(feature = "full")]
pub mod scripted_scaffold;
#[cfg(feature = "full")]
pub mod service_process;
#[cfg(feature = "full")]
pub mod verification;
#[cfg(feature = "full")]
pub mod wasm_opt;

#[cfg(not(feature = "full"))]
pub mod prerequisites {
    use super::mini_toml;
    use std::sync::OnceLock;

    pub fn rust_channel() -> &'static str {
        static CHANNEL: OnceLock<String> = OnceLock::new();
        CHANNEL.get_or_init(|| {
            mini_toml::parse_rust_channel(include_str!("../../../rust-toolchain.toml"))
                .expect("SDK toolchain pin must be valid TOML with [toolchain].channel")
        })
    }
}

pub use limits::{LimitsPreset, LimitsSettings, ResolvedLimits};
pub use settings::BuildSettings;
#[cfg(feature = "full")]
pub use source_inputs::{
    BuildObservations, fingerprint, input_changes, input_difference, metadata_path,
    published_inputs, refresh_status_from_inputs, save_failed_status, save_profile_status,
    save_status, saved_profile_status, saved_status, status, status_from_sources,
    verify_web_binding_input,
};
pub use source_inputs::{
    cargo_config_inputs, check_source_count, manifest_input, source_file_key, source_files,
    visit_source_files, walk_source_files,
};

#[cfg(feature = "full")]
pub use android::{
    AndroidToolchainPaths, build_android_player, features as android_features, package_android_apk,
};
#[cfg(feature = "full")]
pub use build_ops::{
    BuildSelectionGuard, MAX_HISTORICAL_BUILD_SCAN, artifact_path, bindgen_args, bindgen_package,
    build_profile_with_verifier, canonical_or_raw, copy_tree, find_historical_native_publication,
    find_historical_publication, guard_build_selection, manifest, native_only_publication_identity,
    observe_current_build, observe_current_native_build, publication_identity, require_source_hash,
    require_unchanged_inputs, selected_web, target_directory, validate_dependency_roots,
    verified_build, verified_native_build, verify_bridge, verify_current_status,
    verify_current_status_inner, verify_publication, verify_publication_metadata,
    web_build_prerequisite_missing,
};
#[cfg(feature = "full")]
pub use desktop::{build_native_player, build_shell, executable_limit};
#[cfg(feature = "full")]
pub use ios::{build_ios_player, package_ios_app};
#[cfg(feature = "full")]
pub use progress::{PhaseProgress, emit};
#[cfg(feature = "full")]
pub use scaffold::{
    ScaffoldOptions, ScaffoldTemplate, resolve_sdk_root_from, scaffold, scaffold_with_options,
    scaffold_with_template,
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(feature = "full")]
use uuid::Uuid;

/// Cargo artifact names gain an executable suffix on Windows, including after
/// copying into the immutable application bundle.
pub fn executable_name(stem: &str) -> String {
    format!("{stem}{}", std::env::consts::EXE_SUFFIX)
}

pub const BINDGEN_VERSION: &str = "0.2.129";
pub const MAX_SOURCE_BYTES: u64 = 16 * 1024 * 1024;

/// Native and Wasm always use the same named build profile. The profile is part
/// of application identity, so checkpoints cannot silently cross optimizations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "full", derive(clap::ValueEnum))]
#[serde(rename_all = "lowercase")]
pub enum BuildProfile {
    Dev,
    #[default]
    Release,
}

impl BuildProfile {
    pub fn name(self) -> &'static str {
        match self {
            Self::Dev => "dev",
            Self::Release => "release",
        }
    }

    pub fn environment(self) -> BTreeMap<&'static str, &'static str> {
        match self {
            // Explicit overrides avoid a project's release LTO pipeline during
            // iteration. Dependency package overrides in Cargo.toml still apply.
            Self::Dev => BTreeMap::from([
                ("CARGO_PROFILE_DEV_DEBUG", "0"),
                ("CARGO_PROFILE_DEV_OPT_LEVEL", "0"),
                ("CARGO_PROFILE_DEV_LTO", "false"),
                ("CARGO_PROFILE_DEV_CODEGEN_UNITS", "256"),
                ("CARGO_PROFILE_DEV_INCREMENTAL", "true"),
                ("CARGO_PROFILE_DEV_STRIP", "none"),
            ]),
            Self::Release => BTreeMap::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct BuildRequest {
    pub profile: BuildProfile,
    pub native_only: bool,
}

pub fn selected_profile(value: &Value) -> BuildProfile {
    match value["profile"].as_str() {
        Some("dev") => BuildProfile::Dev,
        _ => BuildProfile::Release,
    }
}

fn is_empty_path(path: &Path) -> bool {
    path.as_os_str().is_empty()
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format_version: u32,
    pub name: String,
    #[serde(default, skip_serializing_if = "ManifestRuntime::is_rust")]
    pub runtime: ManifestRuntime,
    pub entry_scene: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub game_crate: String,
    #[serde(default, skip_serializing_if = "is_empty_path")]
    pub engine_path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_git: Option<String>,
    #[serde(default)]
    pub tests: Vec<String>,
    #[serde(default)]
    pub build: BuildSettings,
    #[serde(default, skip_serializing_if = "LimitsSettings::is_default")]
    pub limits: LimitsSettings,
}

pub fn has_manifest(root: &Path) -> bool {
    root.join("engine.toml").is_file()
}

#[cfg(not(feature = "full"))]
pub fn manifest(root: &Path) -> Result<(PathBuf, Manifest), CliError> {
    let root = fs::canonicalize(root).map_err(|e| CliError::io(root, e))?;
    let file = confined_path(&root, "engine.toml", false)?;
    let text = String::from_utf8(read_bounded(&file, MAX_SOURCE_BYTES)?)
        .map_err(|e| CliError::new("invalid_manifest", e.to_string(), json!({})))?;
    let mut manifest: Manifest = mini_toml::parse_manifest(&text)
        .map_err(|e| CliError::new("invalid_manifest", e, json!({"path": file})))?;
    if manifest.format_version != 1 || manifest.name.is_empty() || manifest.tests.len() > 128 {
        return Err(CliError::new(
            "invalid_manifest",
            "Expected format_version 1, a name, and at most 128 test scenarios",
            json!({}),
        ));
    }
    manifest.build.validate()?;
    manifest.limits.validate()?;
    manifest_input(&root, "entry_scene", &manifest.entry_scene)?;
    if manifest.runtime == ManifestRuntime::Scripted {
        for (index, test) in manifest.tests.iter().enumerate() {
            manifest_input(&root, &format!("tests[{index}]"), test)?;
        }
        return Ok((root, manifest));
    }
    manifest_input(&root, "game_crate", &manifest.game_crate)?;
    if manifest.game_crate != "game" {
        return Err(CliError::new(
            "invalid_manifest",
            "This toolchain requires the game crate at game/ with package name game",
            json!({"game_crate": manifest.game_crate}),
        ));
    }
    for (index, test) in manifest.tests.iter().enumerate() {
        manifest_input(&root, &format!("tests[{index}]"), test)?;
    }
    let sdk = if manifest.engine_path.as_os_str().is_empty() {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .to_path_buf()
    } else if manifest.engine_path.is_absolute() {
        manifest.engine_path.clone()
    } else {
        root.join(&manifest.engine_path)
    };
    manifest.engine_path = fs::canonicalize(&sdk).map_err(|e| CliError::io(&sdk, e))?;
    Ok((root, manifest))
}
