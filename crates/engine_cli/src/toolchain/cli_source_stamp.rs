//! Pin the CLI path dependency to its source bytes in Cargo's native cache.
//! Cargo tracks option_env! even when the value is used only as a fingerprint.
use super::{BuildProfile, CliError, identity::BuildInputs};
use crate::store::digest;
use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    path::Path,
    process::Command,
};

const SOURCE_ENV: &str = "ENGINE_CLI_SOURCE_DIGEST";
const _: Option<&str> = option_env!("ENGINE_CLI_SOURCE_DIGEST");
const MARKER: &str = "sdk/crates/engine_cli/src/toolchain/cli_source_stamp.rs";
const PREFIX: &str = "sdk/crates/engine_cli/";

pub(super) fn from_inputs(inputs: &BuildInputs) -> Option<String> {
    from_files(&inputs.files)
}

fn from_files(files: &std::collections::BTreeMap<String, String>) -> Option<String> {
    // An older project SDK has no compiler-side reader for this variable.
    if !files.contains_key(MARKER) {
        return None;
    }
    let rows: Vec<_> = files
        .range(PREFIX.to_owned()..)
        .take_while(|(key, _)| key.starts_with(PREFIX))
        .collect();
    Some(digest(
        &serde_json::to_vec(&rows).expect("file digests serialize"),
    ))
}

pub(super) fn configure(
    command: &mut Command,
    root: &Path,
    profile: BuildProfile,
    stamp: Option<&str>,
) -> Result<(), CliError> {
    let Some(stamp) = stamp else {
        command.env_remove(SOURCE_ENV);
        return Ok(());
    };
    let target = super::target_directory(root);
    let deps = target
        .join(match profile {
            BuildProfile::Dev => "debug",
            BuildProfile::Release => "release",
        })
        .join("deps");
    if needs_migration(&deps)? {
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
        clean
            .arg(super::prerequisites::rust_selector())
            .args([
                "clean",
                "--locked",
                "--package",
                "engine_cli",
                "--profile",
                profile.name(),
            ])
            .current_dir(root);
        super::cargo::target_dir(&mut clean, &target);
        super::emit(
            serde_json::json!({"phase":"cli_cache_migration","package":"engine_cli","profile":profile}),
        );
        let status = clean
            .stderr(std::process::Stdio::inherit())
            .stdout(std::process::Stdio::null())
            .status()
            .map_err(|e| CliError::io(&target, e))?;
        if !status.success() {
            return Err(CliError::new(
                "cli_cache_migration",
                "Cargo could not retire the unstamped CLI dependency",
                serde_json::json!({"target":target,"exit_code":status.code()}),
            ));
        }
    }
    command.env(SOURCE_ENV, stamp);
    Ok(())
}

fn needs_migration(deps: &Path) -> Result<bool, CliError> {
    let files = match fs::read_dir(deps) {
        Ok(files) => files,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(CliError::io(deps, e)),
    };
    for entry in files {
        let entry = entry.map_err(|e| CliError::io(deps, e))?;
        let filename = entry.file_name();
        let Some(unit) = filename
            .to_str()
            .and_then(|name| name.strip_prefix("lib"))
            .and_then(|name| name.strip_suffix(".rlib"))
            .filter(|name| name.starts_with("engine_cli-"))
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
            line == b"# env-dep:ENGINE_CLI_SOURCE_DIGEST"
                || line.starts_with(b"# env-dep:ENGINE_CLI_SOURCE_DIGEST=")
        }) {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_cli_package_inputs_affect_its_compiler_stamp() {
        let mut files =
            std::collections::BTreeMap::from([(format!("{PREFIX}src/lib.rs"), "old".to_owned())]);
        assert!(from_files(&files).is_none());
        files.insert(MARKER.into(), "contract".into());
        let original = from_files(&files).unwrap();
        files.insert("project/game/src/lib.rs".into(), "new gameplay".into());
        files.insert("sdk/web/player.css".into(), "new style".into());
        assert_eq!(from_files(&files).unwrap(), original);
        files.insert(format!("{PREFIX}src/lib.rs"), "new".into());
        assert_ne!(from_files(&files).unwrap(), original);
        files.remove(&format!("{PREFIX}src/lib.rs"));
        assert_ne!(from_files(&files).unwrap(), original);
    }

    #[test]
    fn migration_recognizes_only_complete_compiler_env_records() {
        let root = tempfile::tempdir().unwrap();
        let deps = root.path();
        assert!(!needs_migration(deps).unwrap());
        fs::write(deps.join("libengine_cli-abc123.rlib"), b"test").unwrap();
        let info = deps.join("engine_cli-abc123.d");
        assert!(needs_migration(deps).unwrap());
        fs::write(&info, b"# env-dep:ENGINE_CLI_SOURCE_DIGEST_OTHER=1\n").unwrap();
        assert!(needs_migration(deps).unwrap());
        for suffix in ["", "=different-content"] {
            fs::write(
                &info,
                format!(
                    "{}\n# env-dep:ENGINE_CLI_SOURCE_DIGEST{suffix}\r\n",
                    "x".repeat(20000)
                ),
            )
            .unwrap();
            assert!(!needs_migration(deps).unwrap());
        }
    }
}
