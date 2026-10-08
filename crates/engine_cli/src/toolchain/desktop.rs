//! Build the optional native window shell without touching application selection.

use super::{
    cargo::{CargoPhase, run_command},
    cargo_config_inputs, source_files,
};
use crate::{
    CliError,
    store::{digest, read_bounded},
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path, process::Command};

pub(crate) fn build_shell(project: &Path, sdk: &Path) -> Result<Value, CliError> {
    let sdk = fs::canonicalize(sdk).map_err(|error| CliError::io(sdk, error))?;
    let target = project.join(".engine/desktop-target");
    fs::create_dir_all(&target).map_err(|error| CliError::io(&target, error))?;
    // Parallel exports share Cargo's cache, but observation/copy also needs to
    // retain the build whose source provenance this invocation reported.
    let lock_path = project.join(".engine/desktop-build.lock");
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|error| CliError::io(&lock_path, error))?;
    fs2::FileExt::lock_exclusive(&lock).map_err(|error| CliError::io(&lock_path, error))?;
    let host = compiler_host()?;
    let before = fingerprint(&sdk, &host)?;
    let mut command = Command::new("cargo");
    command
        .arg("+1.98.1")
        .args([
            "build",
            "--locked",
            "--release",
            "-p",
            "engine_desktop",
            "--bin",
            "engine-game",
            "--features",
            "shell",
            "--message-format=json",
        ])
        .arg("--target")
        .arg(&host)
        .current_dir(&sdk)
        .env("CARGO_TARGET_DIR", &target);
    let mut diagnostics = Vec::new();
    let artifacts = run_command(command, &mut diagnostics, CargoPhase::DesktopBuild)?;
    let source_hash = fingerprint(&sdk, &host)?;
    if before != source_hash {
        return Err(CliError::new(
            "build_inputs_changed",
            "Desktop shell source changed during compilation; retry export",
            json!({"before":before,"after":source_hash,"phase":"desktop_build"}),
        ));
    }
    let executable = artifacts.desktop.ok_or_else(|| {
        CliError::new(
            "desktop_build_missing",
            "Cargo did not emit the engine-game executable",
            json!({"diagnostics":diagnostics}),
        )
    })?;
    let executable =
        fs::canonicalize(&executable).map_err(|error| CliError::io(&executable, error))?;
    let target = fs::canonicalize(&target).map_err(|error| CliError::io(&target, error))?;
    if !executable.starts_with(&target) || !executable.is_file() {
        return Err(CliError::new(
            "desktop_build_invalid",
            "Cargo desktop artifact is outside its private target directory",
            json!({"path":executable,"target":target}),
        ));
    }
    let bytes = read_bounded(&executable, 128 * 1024 * 1024)?;
    let sha256 = digest(&bytes);
    // Freeze the Cargo artifact while owning the build lock. A second export may
    // start compiling after return; its output must not replace this candidate.
    let snapshot = project.join(".engine/desktop-builds").join(&sha256);
    fs::create_dir_all(&snapshot).map_err(|error| CliError::io(&snapshot, error))?;
    let snapshot_file = snapshot.join(super::executable_name("engine-game"));
    match crate::store::atomic_write_new(&snapshot_file, &bytes) {
        Ok(()) => {}
        Err(_)
            if snapshot_file.is_file()
                && read_bounded(&snapshot_file, 128 * 1024 * 1024)
                    .is_ok_and(|existing| existing == bytes) => {}
        Err(error) => return Err(error),
    }
    Ok(json!({
        "format_version":1,"executable":snapshot_file,"sha256":sha256,"bytes":bytes.len(),
        "source_hash":source_hash,"target_os":std::env::consts::OS,"target_arch":host.split('-').next(),"target_triple":host,
        "toolchain":"1.98.1","profile":"release","features":["shell"],"cargo_target_scope":"project_private_desktop",
        "cargo_output":artifacts.report.summary(),"diagnostics":diagnostics,
        "identity_scope":"SDK shell sources, workspace manifests and lock, Cargo configuration and declared compiler environment"
    }))
}

/// An explicit target wins over CARGO_BUILD_TARGET and configured defaults.
/// Desktop export intentionally builds for this machine; foreign binaries must
/// never be labeled as a runnable local package.
fn compiler_host() -> Result<String, CliError> {
    let output = Command::new("rustc")
        .args(["+1.98.1", "-vV"])
        .output()
        .map_err(|error| CliError::new("rustc_missing", error.to_string(), json!({})))?;
    if !output.status.success() {
        return Err(CliError::new(
            "rustc_version",
            "Could not discover the pinned compiler host",
            json!({"exit_code":output.status.code()}),
        ));
    }
    parse_compiler_host(&String::from_utf8_lossy(&output.stdout))
}

fn parse_compiler_host(version: &str) -> Result<String, CliError> {
    let host = version
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .filter(|host| {
            !host.is_empty()
                && host
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        })
        .ok_or_else(|| {
            CliError::new(
                "rustc_version",
                "Pinned compiler did not report a valid host triple",
                json!({}),
            )
        })?;
    Ok(host.into())
}

fn fingerprint(sdk: &Path, host: &str) -> Result<String, CliError> {
    let mut files = BTreeMap::new();
    for name in ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml"] {
        let path = sdk.join(name);
        files.insert(
            name.to_owned(),
            digest(&read_bounded(&path, 16 * 1024 * 1024)?),
        );
    }
    source_files(
        sdk,
        &sdk.join("crates/engine_desktop"),
        &mut files,
        "sdk",
        false,
    )?;
    cargo_config_inputs(sdk, &mut files)?;
    let environment: BTreeMap<String, String> = std::env::vars()
        .filter(|(name, _)| {
            name.starts_with("CARGO_PROFILE_")
                || name.starts_with("CARGO_BUILD_")
                || name.starts_with("CARGO_TARGET_")
                || [
                    "RUSTFLAGS",
                    "CARGO_ENCODED_RUSTFLAGS",
                    "RUSTC_WRAPPER",
                    "RUSTC_WORKSPACE_WRAPPER",
                    "CARGO_INCREMENTAL",
                    "MACOSX_DEPLOYMENT_TARGET",
                ]
                .contains(&name.as_str())
        })
        .collect();
    Ok(digest(&serde_json::to_vec(&json!({"files":files,"environment":environment,"toolchain":"1.98.1","target_os":std::env::consts::OS,"target_triple":host,"profile":"release","features":["shell"]})).map_err(crate::serialization_error)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiler_host_is_taken_from_the_pinned_compiler_not_target_environment() {
        assert_eq!(
            parse_compiler_host("rustc 1.98.1\nhost: aarch64-apple-darwin\nrelease: 1.98.1")
                .unwrap(),
            "aarch64-apple-darwin"
        );
        assert_eq!(
            parse_compiler_host("host: x86_64-pc-windows-msvc\n").unwrap(),
            "x86_64-pc-windows-msvc"
        );
        assert!(parse_compiler_host("host: ../../invalid").is_err());
        assert!(parse_compiler_host("release: 1.98.1").is_err());
    }

    #[test]
    fn shell_fingerprint_observes_source_lock_and_compiler_inputs() {
        let root = tempfile::tempdir().unwrap();
        let sdk = root.path();
        fs::create_dir_all(sdk.join("crates/engine_desktop/src")).unwrap();
        for name in ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml"] {
            fs::write(sdk.join(name), name).unwrap();
        }
        let source = sdk.join("crates/engine_desktop/src/lib.rs");
        fs::write(&source, "pub fn one() {}").unwrap();
        let before = fingerprint(sdk, "test-host-triple").unwrap();
        fs::write(&source, "pub fn two() {}").unwrap();
        assert_ne!(before, fingerprint(sdk, "test-host-triple").unwrap());
        let edited = fingerprint(sdk, "test-host-triple").unwrap();
        fs::write(sdk.join("Cargo.lock"), "changed dependencies").unwrap();
        assert_ne!(edited, fingerprint(sdk, "test-host-triple").unwrap());
    }
}
