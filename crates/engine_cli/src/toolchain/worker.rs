//! Minimal toolchain surface for slim `engine-feedback-worker` builds (`not(feature = "full-cli")`).
pub mod feedback;

#[allow(unused_imports)]
use engine_cli_toolchain::source_inputs::{
    cargo_config_inputs, check_source_count, manifest_input, source_file_key, source_files,
    visit_source_files, walk_source_files,
};
pub use engine_cli_toolchain::{
    BuildProfile, BuildSettings, Manifest, ManifestRuntime, has_manifest, identity, manifest,
    mini_toml,
};

use crate::CliError;
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
};

#[allow(dead_code)]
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

#[allow(dead_code)]
mod prerequisites {
    pub(crate) fn rust_channel() -> &'static str {
        engine_cli_toolchain::prerequisites::rust_channel()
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
