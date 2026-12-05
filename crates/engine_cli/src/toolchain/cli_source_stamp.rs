//! Pin selected SDK path dependencies to their observed source bytes in each Cargo target.
//! Cargo tracks option_env! even when the value is used only as a fingerprint.
use super::{BuildProfile, CliError, identity::BuildInputs};
use crate::store::digest;
use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    path::Path,
    process::Command,
};

// Keep this module path and env name stable: older coordinators discover the CLI reader here.
const _: Option<&str> = option_env!("ENGINE_CLI_SOURCE_DIGEST");

pub(super) struct PackageStamp {
    package: &'static str,
    variable: &'static str,
    marker: &'static str,
}

pub(super) const CLI: PackageStamp = PackageStamp {
    package: "engine_cli",
    variable: "ENGINE_CLI_SOURCE_DIGEST",
    marker: "sdk/crates/engine_cli/src/toolchain/cli_source_stamp.rs",
};
pub(super) const RENDERER: PackageStamp = PackageStamp {
    package: "engine_render",
    variable: "ENGINE_RENDER_SOURCE_DIGEST",
    marker: "sdk/crates/engine_render/src/source_stamp.rs",
};

impl PackageStamp {
    pub(super) fn for_inputs(&self, inputs: &BuildInputs) -> Option<String> {
        self.file_digest(&inputs.files)
    }

    fn file_digest(&self, files: &std::collections::BTreeMap<String, String>) -> Option<String> {
        // Earlier SDKs cannot consume the stamp.
        if !files.contains_key(self.marker) {
            return None;
        }
        let prefix = format!("sdk/crates/{}/", self.package);
        let rows: Vec<_> = files
            .range(prefix.clone()..)
            .take_while(|(key, _)| key.starts_with(&prefix))
            .collect();
        Some(digest(
            &serde_json::to_vec(&rows).expect("file digests serialize"),
        ))
    }

    pub(super) fn configure(
        &self,
        command: &mut Command,
        root: &Path,
        profile: BuildProfile,
        stamp: Option<&str>,
        triple: Option<&str>,
    ) -> Result<(), CliError> {
        let Some(stamp) = stamp else {
            command.env_remove(self.variable);
            return Ok(());
        };
        let mut target = super::target_directory(root);
        if let Some(triple) = triple {
            target.push(triple);
        }
        let deps = target
            .join(match profile {
                BuildProfile::Dev => "debug",
                BuildProfile::Release => "release",
            })
            .join("deps");
        if self.needs_migration(&deps)? {
            // Cargo's package-scoped clean handles fingerprints, incremental units
            // and dependents. Limit cleanup to this project's ordinary private target.
            if fs::canonicalize(&deps).map_err(|e| CliError::io(&deps, e))? != deps {
                return Err(CliError::new(
                    "unsafe_build_cache",
                    "The project compiler cache resolves outside its expected path",
                    serde_json::json!({"path":deps}),
                ));
            }
            let mut clean = Command::new("cargo");
            clean.arg(super::prerequisites::rust_selector()).args([
                "clean",
                "--locked",
                "--package",
                self.package,
                "--profile",
                profile.name(),
            ]);
            if let Some(triple) = triple {
                clean.args(["--target", triple]);
            }
            super::cargo::project_target_dir(&mut clean, root);
            super::emit(
                serde_json::json!({"phase":"cli_cache_migration","package":self.package,"profile":profile}),
            );
            let status = clean
                .stderr(std::process::Stdio::inherit())
                .stdout(std::process::Stdio::null())
                .status()
                .map_err(|e| CliError::io(&target, e))?;
            if !status.success() {
                return Err(CliError::new(
                    "cli_cache_migration",
                    "Cargo could not retire the unstamped SDK dependency",
                    serde_json::json!({"target":target,"exit_code":status.code()}),
                ));
            }
        }
        command.env(self.variable, stamp);
        Ok(())
    }

    fn needs_migration(&self, deps: &Path) -> Result<bool, CliError> {
        let files = match fs::read_dir(deps) {
            Ok(files) => files,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(CliError::io(deps, e)),
        };
        let unit_prefix = format!("{}-", self.package);
        let env_record = format!("# env-dep:{}", self.variable);
        for entry in files {
            let entry = entry.map_err(|e| CliError::io(deps, e))?;
            let filename = entry.file_name();
            let Some(unit) = filename
                .to_str()
                .and_then(|name| name.strip_prefix("lib"))
                .and_then(|name| name.strip_suffix(".rlib"))
                .filter(|name| name.starts_with(&unit_prefix))
            else {
                continue;
            };
            let path = deps.join(format!("{unit}.d"));
            let mut dep_info = match fs::File::open(&path) {
                Ok(file) => file,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(true),
                Err(e) => return Err(CliError::io(&path, e)),
            };
            // The pinned rustc appends env-dep lines to its Makefile dep-info. A
            // missing record gets a conservative one-package rebuild. Its value may
            // differ: Cargo itself invalidates a unit that tracks this variable.
            let len = dep_info
                .metadata()
                .map_err(|e| CliError::io(&path, e))?
                .len();
            dep_info
                .seek(SeekFrom::Start(len.saturating_sub(16 * 1024)))
                .map_err(|e| CliError::io(&path, e))?;
            let mut tail = Vec::new();
            dep_info
                .take(16 * 1024)
                .read_to_end(&mut tail)
                .map_err(|e| CliError::io(&path, e))?;
            if !tail.split(|b| *b == b'\n').any(|line| {
                let line = line.strip_suffix(b"\r").unwrap_or(line);
                line.strip_prefix(env_record.as_bytes())
                    .is_some_and(|suffix| suffix.is_empty() || suffix.first() == Some(&b'='))
            }) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_cli_package_inputs_affect_its_compiler_stamp() {
        const PREFIX: &str = "sdk/crates/engine_cli/";
        let mut files =
            std::collections::BTreeMap::from([(format!("{PREFIX}src/lib.rs"), "old".to_owned())]);
        assert!(CLI.file_digest(&files).is_none());
        files.insert(CLI.marker.into(), "contract".into());
        let original = CLI.file_digest(&files).unwrap();
        files.insert("project/game/src/lib.rs".into(), "new gameplay".into());
        files.insert("sdk/web/player.css".into(), "new style".into());
        assert_eq!(CLI.file_digest(&files).unwrap(), original);
        files.insert(format!("{PREFIX}src/lib.rs"), "new".into());
        assert_ne!(CLI.file_digest(&files).unwrap(), original);
        files.remove(&format!("{PREFIX}src/lib.rs"));
        assert_ne!(CLI.file_digest(&files).unwrap(), original);
    }

    #[test]
    fn renderer_stamp_tracks_shader_bytes_independently_of_the_cli() {
        let mut files = std::collections::BTreeMap::from([
            (CLI.marker.to_owned(), "cli".to_owned()),
            (
                "sdk/crates/engine_render/src/arena.wgsl".to_owned(),
                "old".to_owned(),
            ),
        ]);
        assert!(RENDERER.file_digest(&files).is_none());
        files.insert(RENDERER.marker.into(), "reader".into());
        let renderer = RENDERER.file_digest(&files).unwrap();
        let cli = CLI.file_digest(&files).unwrap();
        files.insert("sdk/web/player.css".into(), "style".into());
        assert_eq!(RENDERER.file_digest(&files).unwrap(), renderer);
        files.insert(
            "sdk/crates/engine_render/src/arena.wgsl".into(),
            "new".into(),
        );
        assert_ne!(RENDERER.file_digest(&files).unwrap(), renderer);
        assert_eq!(CLI.file_digest(&files).unwrap(), cli);
    }

    #[test]
    fn renderer_migration_checks_its_own_library_and_compiler_record() {
        let root = tempfile::tempdir().unwrap();
        let deps = root.path();
        fs::write(deps.join("libengine_cli-old.rlib"), b"old").unwrap();
        assert!(!RENDERER.needs_migration(deps).unwrap());
        fs::write(deps.join("libengine_render-abc.rlib"), b"renderer").unwrap();
        let record = deps.join("engine_render-abc.d");
        fs::write(&record, b"# env-dep:ENGINE_CLI_SOURCE_DIGEST=some-value\n").unwrap();
        assert!(RENDERER.needs_migration(deps).unwrap());
        fs::write(
            &record,
            b"# env-dep:ENGINE_RENDER_SOURCE_DIGEST=some-value\n",
        )
        .unwrap();
        assert!(!RENDERER.needs_migration(deps).unwrap());
        assert!(CLI.needs_migration(deps).unwrap());
    }

    #[test]
    fn migration_recognizes_only_complete_compiler_env_records() {
        let root = tempfile::tempdir().unwrap();
        let deps = root.path();
        assert!(!CLI.needs_migration(deps).unwrap());
        fs::write(deps.join("libengine_cli-abc123.rlib"), b"test").unwrap();
        let info = deps.join("engine_cli-abc123.d");
        assert!(CLI.needs_migration(deps).unwrap());
        fs::write(&info, b"# env-dep:ENGINE_CLI_SOURCE_DIGEST_OTHER=1\n").unwrap();
        assert!(CLI.needs_migration(deps).unwrap());
        for suffix in ["", "=different-content"] {
            fs::write(
                &info,
                format!(
                    "{}\n# env-dep:ENGINE_CLI_SOURCE_DIGEST{suffix}\r\n",
                    "x".repeat(20000)
                ),
            )
            .unwrap();
            assert!(!CLI.needs_migration(deps).unwrap());
        }
    }
}
