//! Android cross-build preserves the selected factory and its dependency graph.
use super::{
    cargo::{CargoPhase, run_command},
    desktop,
};
use crate::{
    CliError,
    store::{digest, read_bounded},
};
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};
const TRIPLE: &str = "aarch64-linux-android";
/// Play requires 16 KB page-aligned native libraries for API 35+ targets.
const PAGE_SIZE_LINK_ARG: &str = "-C link-arg=-Wl,-z,max-page-size=16384";
/// Rust flags of every Android build: the caller's target flags plus the 16 KB link
/// argument (added once).
fn android_rustflags(existing: Option<&str>) -> String {
    let existing = existing.map(str::trim).unwrap_or_default();
    if existing.contains("max-page-size=16384") {
        existing.to_string()
    } else if existing.is_empty() {
        PAGE_SIZE_LINK_ARG.to_string()
    } else {
        format!("{existing} {PAGE_SIZE_LINK_ARG}")
    }
}
fn error(message: impl Into<String>) -> CliError {
    CliError::new("android_build", message, json!({}))
}

fn android_manifest(native: &str) -> Result<String, CliError> {
    let mut manifest: toml::Value = toml::from_str(native).map_err(|e| error(e.to_string()))?;
    let table = manifest
        .as_table_mut()
        .ok_or_else(|| error("Invalid wrapper manifest"))?;
    table.remove("bin");
    table.insert(
        "lib".into(),
        toml::from_str::<toml::Value>(
            "name='engine_android'\npath='src/lib.rs'\ncrate-type=['cdylib']",
        )
        .map_err(|e| error(e.to_string()))?,
    );
    manifest["dependencies"]["engine_desktop"]["features"] =
        toml::Value::Array(vec![toml::Value::String("mobile".into())]);
    toml::to_string(&manifest).map_err(|e| error(e.to_string()))
}

pub(crate) fn build_android_player(project: &Path, sdk: &Path) -> Result<Value, CliError> {
    let project = fs::canonicalize(project).map_err(|e| CliError::io(project, e))?;
    let sdk = fs::canonicalize(sdk).map_err(|e| CliError::io(sdk, e))?;
    let ndk = std::env::var_os("ANDROID_NDK_HOME")
        .ok_or_else(|| error("Set ANDROID_NDK_HOME to Android NDK 29"))?;
    let platform = match std::env::consts::OS {
        "macos" => "darwin-x86_64",
        "linux" => "linux-x86_64",
        _ => return Err(error("Initial Android export requires macOS or Linux")),
    };
    let bin = Path::new(&ndk)
        .join("toolchains/llvm/prebuilt")
        .join(platform)
        .join("bin");
    let linker = bin.join("aarch64-linux-android26-clang");
    if !linker.is_file() {
        return Err(error("Missing Android API 26 arm64 NDK linker"));
    }
    fs::create_dir_all(project.join(".engine")).map_err(|e| CliError::io(&project, e))?;
    // Android and desktop share this project's device-player cache. Use the
    // same lock as desktop compilation and offline cache maintenance.
    let lock_path = project.join(".engine/desktop-build.lock");
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|e| CliError::io(&lock_path, e))?;
    fs2::FileExt::lock_exclusive(&lock).map_err(|e| CliError::io(&lock_path, e))?;
    let independent = super::has_manifest(&project);
    let settings = super::BuildSettings::for_project(&project)?;
    let before = desktop::native_sdk_inputs(&sdk, settings)?;
    let status = if independent {
        super::status(&project)?
    } else {
        Value::Null
    };
    let release = &status["retained_profiles"]["release"];
    if independent && (release["status"] != "ready" || release["stale"] != false) {
        return Err(error(
            "Build the project's matching release application before Android export",
        ));
    }
    let directory = if independent {
        let manifest = android_manifest(&desktop::native_wrapper_manifest(&project, &sdk)?)?;
        let directory = project.join(".engine/android-player");
        fs::create_dir_all(directory.join("src")).map_err(|e| CliError::io(&directory, e))?;
        crate::store::atomic_write(&directory.join("Cargo.toml"), manifest.as_bytes())?;
        crate::store::atomic_write(&directory.join("src/lib.rs"),b"#[unsafe(no_mangle)]\nfn android_main(app:engine_desktop::native::mobile::AndroidApp){engine_desktop::native::mobile::android_entry(app,Some(game::application));}\n")?;
        let original = read_bounded(&project.join("Cargo.lock"), 4 * 1024 * 1024)?;
        crate::store::atomic_write(&directory.join("Cargo.lock"), &original)?;
        let mut metadata = Command::new("cargo");
        metadata
            .args([
                crate::toolchain::prerequisites::rust_selector(),
                "metadata",
                "--format-version=1",
                "--filter-platform",
                TRIPLE,
            ])
            .current_dir(&directory);
        settings.apply(&mut metadata);
        run_command(metadata, &mut Vec::new(), CargoPhase::DesktopBuild)?;
        desktop::validate_native_lock(
            &original,
            &read_bounded(&directory.join("Cargo.lock"), 4 * 1024 * 1024)?,
        )?;
        directory
    } else {
        sdk.clone()
    };
    let target = if independent {
        project.join(".engine/desktop-target")
    } else {
        sdk.join("target")
    };
    let mut command = Command::new("cargo");
    command.args([
        crate::toolchain::prerequisites::rust_selector(),
        "build",
        "--locked",
        "--release",
        "--lib",
        "--target",
        TRIPLE,
        "--message-format=json",
    ]);
    if !independent {
        command.args(["-p", "engine_android"]);
    }
    command
        .current_dir(&directory)
        .env(
            "ENGINE_PROJECT_BUILD_ID",
            release["identities"]["simulation"].as_str().unwrap_or(""),
        )
        .env(
            "ENGINE_PROJECT_AUTHORING_ID",
            release["identities"]["authoring"].as_str().unwrap_or(""),
        )
        .env("CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER", &linker)
        .env("CC_aarch64_linux_android", &linker)
        .env(
            "CXX_aarch64_linux_android",
            bin.join("aarch64-linux-android26-clang++"),
        )
        .env("AR_aarch64_linux_android", bin.join("llvm-ar"))
        .env(
            "CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS",
            android_rustflags(
                std::env::var("CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS")
                    .ok()
                    .as_deref(),
            ),
        );
    super::cargo::target_dir(&mut command, &target);
    settings.apply(&mut command);
    let mut diagnostics = Vec::new();
    let artifacts = run_command(command, &mut diagnostics, CargoPhase::DesktopBuild)?;
    let path = desktop::confined_executable(
        &artifacts
            .android
            .ok_or_else(|| error("Cargo returned no Android library"))?,
        &target,
    )?;
    if before != desktop::native_sdk_inputs(&sdk, super::BuildSettings::for_project(&project)?)? {
        return Err(error("SDK inputs changed during Android compilation"));
    }
    if independent
        && release["current_source_hash"]
            != super::status(&project)?["retained_profiles"]["release"]["current_source_hash"]
    {
        return Err(error("Project inputs changed during Android compilation"));
    }
    let bytes = read_bounded(&path, 128 * 1024 * 1024)?;
    Ok(
        json!({"library":path,"sha256":digest(&bytes),"bytes":bytes.len(),"target":TRIPLE,"runtime":"native","profile":"release","application_source_hash":release["source_hash"],"simulation_identity":release["identities"]["simulation"],"source_hash":digest(&serde_json::to_vec(&before).map_err(crate::serialization_error)?),"diagnostics":diagnostics,"cargo_output":artifacts.report.summary()}),
    )
}
pub(crate) fn package_android_apk(
    sdk: &Path,
    project: &Path,
    output: &Path,
    library: &Path,
    orientation: Option<&str>,
    icon: Option<&Path>,
) -> Result<(), CliError> {
    let mut command = Command::new("python3");
    command
        .arg(sdk.join("scripts/package-android.py"))
        .arg("--resources")
        .arg(output.join("resources"))
        .arg("--library")
        .arg(library)
        .arg("--output")
        .arg(output.join("game.apk"))
        .arg("--keystore")
        .arg(project.join(".engine/android-debug.keystore"));
    if let Some(orientation) = orientation {
        command.args(["--orientation", orientation]);
    }
    if let Some(icon) = icon {
        command.arg("--icon").arg(icon);
    }
    run_command(command, &mut Vec::new(), CargoPhase::DesktopBuild)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sixteen_kb_link_argument_merges_with_existing_target_flags() {
        assert_eq!(android_rustflags(None), PAGE_SIZE_LINK_ARG);
        assert_eq!(
            android_rustflags(Some("-C opt-level=3 ")),
            format!("-C opt-level=3 {PAGE_SIZE_LINK_ARG}")
        );
        let merged = android_rustflags(Some("-C opt-level=3"));
        assert_eq!(android_rustflags(Some(&merged)), merged);
    }
    #[test]
    fn android_wrapper_preserves_game_features_profiles_and_patches() {
        let native = r#"
[package]
name="engine_native_application"
version="0.1.0"
autolib=false
[[bin]]
name="engine-native"
path="src/main.rs"
[workspace]
resolver="3"
[dependencies]
game={path="/selected/game",default-features=false,features=["movement"]}
engine_desktop={path="/sdk/crates/engine_desktop",features=["native"],default-features=false}
[features]
default=["game/extra"]
[profile.release]
opt-level=2
[patch.crates-io]
patched={path="/selected/patched"}
"#;
        let before: toml::Value = toml::from_str(native).unwrap();
        let after: toml::Value = toml::from_str(&android_manifest(native).unwrap()).unwrap();
        assert!(after.get("bin").is_none());
        assert_eq!(after["lib"]["name"].as_str(), Some("engine_android"));
        assert_eq!(
            after["lib"]["crate-type"].as_array().unwrap()[0].as_str(),
            Some("cdylib")
        );
        assert_eq!(
            after["dependencies"]["game"],
            before["dependencies"]["game"]
        );
        for key in ["workspace", "features", "profile", "patch"] {
            assert_eq!(after[key], before[key]);
        }
        assert_eq!(
            after["dependencies"]["engine_desktop"]["features"]
                .as_array()
                .unwrap()[0]
                .as_str(),
            Some("mobile")
        );
    }
}
