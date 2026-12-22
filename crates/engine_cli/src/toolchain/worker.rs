//! Minimal toolchain surface for slim `engine-feedback-worker` builds (`not(feature = "full-cli")`).
pub mod feedback;
#[allow(dead_code, unused_imports)]
mod identity;
#[allow(dead_code)]
mod settings;
mod source_inputs;

pub use settings::BuildSettings;
use source_inputs::{
    cargo_config_inputs, check_source_count, manifest_input, source_file_key, source_files,
    visit_source_files, walk_source_files,
};

use crate::{
    CliError,
    project::confined_path,
    store::{digest, read_bounded},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

const BINDGEN_VERSION: &str = "0.2.129";
const MAX_SOURCE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BuildProfile {
    Dev,
    #[default]
    Release,
}

impl BuildProfile {
    fn environment(self) -> BTreeMap<&'static str, &'static str> {
        match self {
            Self::Dev => BTreeMap::from([
                ("CARGO_PROFILE_DEV_DEBUG", "0"),
                ("CARGO_PROFILE_DEV_OPT_LEVEL", "0"),
                ("CARGO_PROFILE_DEV_LTO", "false"),
                ("CARGO_PROFILE_DEV_INCREMENTAL", "true"),
                ("CARGO_PROFILE_DEV_CODEGEN_UNITS", "256"),
                ("CARGO_PROFILE_DEV_SPLIT_DEBUGINFO", "off"),
            ]),
            Self::Release => BTreeMap::new(),
        }
    }
}

fn is_empty_path(path: &Path) -> bool {
    path.as_os_str().is_empty()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ManifestRuntime {
    #[default]
    Rust,
    Scripted,
}

impl ManifestRuntime {
    pub fn is_rust(&self) -> bool {
        *self == Self::Rust
    }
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
}

pub fn has_manifest(root: &Path) -> bool {
    root.join("engine.toml").is_file()
}

pub fn manifest(root: &Path) -> Result<(PathBuf, Manifest), CliError> {
    let root = fs::canonicalize(root).map_err(|e| CliError::io(root, e))?;
    let file = confined_path(&root, "engine.toml", false)?;
    let text = String::from_utf8(read_bounded(&file, MAX_SOURCE_BYTES)?)
        .map_err(|e| CliError::new("invalid_manifest", e.to_string(), json!({})))?;
    let mut manifest: Manifest = toml::from_str(&text)
        .map_err(|e| CliError::new("invalid_manifest", e.to_string(), json!({"path": file})))?;
    if manifest.format_version != 1 || manifest.name.is_empty() || manifest.tests.len() > 128 {
        return Err(CliError::new(
            "invalid_manifest",
            "Expected format_version 1, a name, and at most 128 test scenarios",
            json!({}),
        ));
    }
    manifest.build.validate()?;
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

fn artifact_path(root: &Path, path: Option<PathBuf>, kind: &str) -> Result<PathBuf, CliError> {
    let path = path.ok_or_else(|| {
        CliError::new(
            "build_artifact_missing",
            "Cargo did not report the expected application artifact",
            json!({"kind": kind}),
        )
    })?;
    let path = fs::canonicalize(&path).map_err(|error| CliError::io(&path, error))?;
    let target =
        fs::canonicalize(root.join(".engine/target")).map_err(|error| CliError::io(root, error))?;
    if !path.starts_with(target)
        || (kind == "native"
            && path
                .extension()
                .is_some_and(|extension| extension == "wasm"))
    {
        return Err(CliError::new(
            "build_artifact_invalid",
            "Application artifacts must belong to the project-private target and native application must be executable on this host",
            json!({"kind": kind, "path": path}),
        ));
    }
    Ok(path)
}

mod prerequisites {
    use std::sync::OnceLock;

    pub(crate) fn rust_channel() -> &'static str {
        static CHANNEL: OnceLock<String> = OnceLock::new();
        CHANNEL.get_or_init(|| {
            let pin: toml::Value = toml::from_str(include_str!("../../../../rust-toolchain.toml"))
                .expect("SDK toolchain pin must be valid TOML");
            pin["toolchain"]["channel"]
                .as_str()
                .expect("SDK toolchain channel")
                .to_owned()
        })
    }
}

mod test_suite {
    use crate::{CliError, project::Project, scenario::PreparedScenario};
    use std::io::Write;

    pub(super) fn verify_sources(
        project: &Project,
        prepared: &[PreparedScenario],
    ) -> Result<(), CliError> {
        PreparedScenario::verify_batch_sources(project, prepared)
    }

    #[derive(Default)]
    pub(super) struct EvidenceBytes(usize);
    impl Write for EvidenceBytes {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(bytes.len());
            if self.0 > 96 * 1024 * 1024 {
                return Err(std::io::Error::other("suite evidence limit"));
            }
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
}

mod application_identity {
    use super::identity::Identities;
    use crate::CliError;
    use serde_json::{Value, json};

    pub(super) fn inspect() -> Result<Value, CliError> {
        let identities = engine_runtime::application_identities().map_err(crate::runtime_error)?;
        serde_json::to_value(identities).map_err(crate::serialization_error)
    }

    pub(super) fn validate(actual: &Value, expected: &Identities) -> Result<(), CliError> {
        if actual["simulation"] != expected.simulation || actual["authoring"] != expected.authoring
        {
            return Err(CliError::new(
                "application_identity_mismatch",
                "Bind both compiled identities in game::application before returning its builder",
                json!({"expected":{"simulation":expected.simulation,"authoring":expected.authoring},"actual":actual,
                    "repair":"builder.set_application_identity(env!(\"ENGINE_PROJECT_BUILD_ID\"))?; builder.set_authoring_identity(env!(\"ENGINE_PROJECT_AUTHORING_ID\"))?;"}),
            ));
        }
        Ok(())
    }
}

mod native_build {
    use crate::CliError;
    use serde_json::json;

    pub(super) fn verify_build_boundary<T>(
        warm: bool,
        sources: impl FnOnce() -> Result<T, CliError>,
        executables: impl FnOnce() -> Result<(), CliError> + Send,
    ) -> Result<T, CliError> {
        if warm {
            return independent_reads(sources, executables).map(|(value, ())| value);
        }
        let value = sources()?;
        executables()?;
        Ok(value)
    }

    pub(super) fn independent_reads<A, B: Send>(
        first: impl FnOnce() -> Result<A, CliError>,
        second: impl FnOnce() -> Result<B, CliError> + Send,
    ) -> Result<(A, B), CliError> {
        if std::thread::available_parallelism().map_or(true, |n| n.get() == 1) {
            return Ok((first()?, second()?));
        }
        std::thread::scope(|scope| {
            let worker = std::thread::Builder::new()
                .name("build-integrity".into())
                .spawn_scoped(scope, second)
                .map_err(|error| {
                    CliError::new("source_scan_failed", error.to_string(), json!({}))
                })?;
            let primary = first();
            let secondary = worker.join().map_err(|_| {
                CliError::new(
                    "source_scan_failed",
                    "Build integrity reader panicked",
                    json!({}),
                )
            });
            Ok((primary?, secondary??))
        })
    }
}
