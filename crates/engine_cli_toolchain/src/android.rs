//! Android cross-build preserves the selected factory and its dependency graph.
use super::{
    cargo::{CargoPhase, run_command},
    desktop,
};
use crate::{
    CliError,
    export::{PackageKind, ReleaseChannel},
    store::{bounded_file_digest, json_digest, read_bounded},
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
const TRIPLE: &str = "aarch64-linux-android";

/// Optional resolved Android toolchain directories supplied by zero-config
/// discovery (or left empty to fall back to process environment variables).
#[derive(Clone, Debug, Default)]
pub struct AndroidToolchainPaths {
    pub android_home: Option<PathBuf>,
    pub android_ndk_home: Option<PathBuf>,
    pub java_home: Option<PathBuf>,
}

fn find_ndk_bin(ndk: &Path) -> Result<(PathBuf, PathBuf), CliError> {
    let host_tags: &[&str] = match std::env::consts::OS {
        "macos" => &["darwin-x86_64", "darwin-arm64"],
        "linux" => &["linux-x86_64"],
        _ => return Err(error("Initial Android export requires macOS or Linux")),
    };
    for tag in host_tags {
        let bin = ndk.join("toolchains/llvm/prebuilt").join(tag).join("bin");
        let linker = bin.join("aarch64-linux-android26-clang");
        if linker.is_file() {
            return Ok((bin, linker));
        }
    }
    Err(error("Missing Android API 26 arm64 NDK linker"))
}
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

/// W2: the generated wrapper's whole source. The macro defines the twenty `engine_host_*` symbols
/// and `JNI_OnLoad` (and, while the winit host exists, the `android_main` of the development APK).
const WRAPPER_SOURCE: &str = "engine_desktop::engine_host_exports!(Some(game::application));\n";

/// The `engine_desktop` features of an Android library: the development package
/// and a lab-channel template package carry the `lab` feature; every other channel compiles the
/// lab and the D1 report out. `--package project` follows its `--channel`: the one library serves
/// both rendered variants.
pub fn features(package: PackageKind, channel: ReleaseChannel) -> &'static [&'static str] {
    if package == PackageKind::Dev || channel == ReleaseChannel::Lab {
        &["mobile", "lab"]
    } else {
        &["mobile"]
    }
}

fn android_manifest(native: &str, features: &[&str]) -> Result<String, CliError> {
    let mut manifest: toml::Value = toml::from_str(native).map_err(|e| error(e.to_string()))?;
    // W3, A11: a Rust panic must become the ABI's `panic` fault, so the profile keeps unwinding.
    // Export refuses `abort` and never rewrites the profile.
    let panic = manifest
        .get("profile")
        .and_then(|profile| profile.get("release"))
        .and_then(|release| release.get("panic"))
        .and_then(toml::Value::as_str);
    if panic == Some("abort") {
        return Err(CliError::new(
            "android_panic_abort",
            "The release profile sets panic = \"abort\"; the Android host needs panic = \"unwind\" to report faults",
            json!({"profile":"release","panic":"abort"}),
        ));
    }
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
    desktop::use_mobile_host(&mut manifest)?;
    if features.contains(&"lab") {
        manifest["dependencies"]["engine_desktop"]["features"]
            .as_array_mut()
            .unwrap()
            .push("lab".into());
    }
    toml::to_string(&manifest).map_err(|e| error(e.to_string()))
}

pub fn build_android_player(
    project: &Path,
    sdk: &Path,
    features: &[&str],
    expected: Option<&desktop::ExpectedBuild>,
    paths: &AndroidToolchainPaths,
) -> Result<Value, CliError> {
    let project = fs::canonicalize(project).map_err(|e| CliError::io(project, e))?;
    let sdk = fs::canonicalize(sdk).map_err(|e| CliError::io(sdk, e))?;
    let ndk = paths
        .android_ndk_home
        .clone()
        .or_else(|| std::env::var_os("ANDROID_NDK_HOME").map(PathBuf::from))
        .or_else(|| std::env::var_os("ANDROID_NDK_ROOT").map(PathBuf::from))
        .ok_or_else(|| error("Set ANDROID_NDK_HOME to Android NDK 29"))?;
    let (bin, linker) = find_ndk_bin(&ndk)?;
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
    let independent =
        super::has_manifest(&project) && !crate::scripted_runtime::is_scripted_project(&project);
    let settings = super::BuildSettings::for_project(&project)?;
    let before = desktop::native_sdk_inputs(&sdk, settings)?;
    let selected = if independent {
        if let Some(expected) = expected {
            Some(desktop::ExpectedBuild {
                profile: expected.profile,
                source_hash: expected.source_hash.clone(),
                simulation: expected.simulation.clone(),
                authoring: expected.authoring.clone(),
            })
        } else {
            let status = super::status(&project)?;
            let release = &status["retained_profiles"]["release"];
            if release["status"] != "ready" || release["stale"] != false {
                return Err(error(
                    "Build the project's matching release application before Android export",
                ));
            }
            Some(desktop::ExpectedBuild {
                profile: super::BuildProfile::Release,
                source_hash: release["source_hash"].as_str().unwrap_or("").to_owned(),
                simulation: release["identities"]["simulation"]
                    .as_str()
                    .unwrap_or("")
                    .to_owned(),
                authoring: release["identities"]["authoring"]
                    .as_str()
                    .unwrap_or("")
                    .to_owned(),
            })
        }
    } else {
        None
    };
    let directory = if independent {
        let manifest =
            android_manifest(&desktop::native_wrapper_manifest(&project, &sdk)?, features)?;
        let directory = project.join(".engine/android-player");
        fs::create_dir_all(directory.join("src")).map_err(|e| CliError::io(&directory, e))?;
        crate::store::atomic_write(&directory.join("Cargo.toml"), manifest.as_bytes())?;
        crate::store::atomic_write(&directory.join("src/lib.rs"), WRAPPER_SOURCE.as_bytes())?;
        let original = read_bounded(&project.join("Cargo.lock"), 4 * 1024 * 1024)?;
        crate::store::atomic_write(&directory.join("Cargo.lock"), &original)?;
        let mut metadata = Command::new("cargo");
        metadata
            .args([
                crate::prerequisites::rust_selector(),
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
        crate::prerequisites::rust_selector(),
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
        if features.contains(&"lab") {
            command.args(["--features", "lab"]);
        }
    }
    command
        .current_dir(&directory)
        .env(
            "ENGINE_PROJECT_BUILD_ID",
            selected.as_ref().map_or("", |s| s.simulation.as_str()),
        )
        .env(
            "ENGINE_PROJECT_AUTHORING_ID",
            selected.as_ref().map_or("", |s| s.authoring.as_str()),
        )
        .env("ANDROID_NDK_HOME", &ndk)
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
    if independent {
        super::cargo::mobile_target_dir(&mut command, &project, &sdk, &target);
    } else {
        super::cargo::target_dir(&mut command, &target);
    }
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
    if let Some(selected) = &selected
        && super::status(&project)?["retained_profiles"][selected.profile.name()]["current_source_hash"]
            != selected.source_hash
    {
        return Err(error("Project inputs changed during Android compilation"));
    }
    let (sha256, bytes) = bounded_file_digest(&path, 128 * 1024 * 1024)?;
    Ok(
        json!({"library":path,"sha256":sha256,"bytes":bytes,"target":TRIPLE,"runtime":"native","profile":"release","application_source_hash":selected.as_ref().map(|s| s.source_hash.as_str()),"simulation_identity":selected.as_ref().map(|s| s.simulation.as_str()),"source_hash":json_digest(&before)?,"diagnostics":diagnostics,"cargo_output":artifacts.report.summary()}),
    )
}
pub fn package_android_apk(
    sdk: &Path,
    project: &Path,
    output: &Path,
    library: &Path,
    orientation: Option<&str>,
    icon: Option<&Path>,
    paths: &AndroidToolchainPaths,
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
    if let Some(android_home) = &paths.android_home {
        command.env("ANDROID_HOME", android_home);
    }
    if let Some(java_home) = &paths.java_home {
        command.env("JAVA_HOME", java_home);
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
    const ABORT_MANIFEST: &str = r#"
[package]
name="engine_native_application"
version="0.1.0"
[[bin]]
name="engine-native"
path="src/main.rs"
[dependencies]
game={path="/selected/game"}
engine_desktop={path="/sdk/crates/engine_desktop",features=["native"],default-features=false}
[profile.release]
panic="abort"
"#;

    #[test]
    fn android_wrapper_exports_abi_and_jni_onload() {
        // The wrapper source is exactly the macro call (W2); the macro emits the ABI symbols and
        // JNI_OnLoad (checked against the built library by hosts/abi/check_abi.py --library).
        assert_eq!(
            WRAPPER_SOURCE,
            "engine_desktop::engine_host_exports!(Some(game::application));\n"
        );
        let macro_source = include_str!("../../engine_desktop/src/native/mobile/ffi.rs");
        let jni_source = include_str!("../../engine_desktop/src/native/mobile/jni.rs");
        assert!(macro_source.contains("$crate::__engine_host_jni!($factory);"));
        assert!(jni_source.contains("pub extern \"system\" fn JNI_OnLoad"));
        let manifest = android_manifest(
            ABORT_MANIFEST.replace("abort", "unwind").as_str(),
            &["mobile"],
        )
        .unwrap();
        let parsed: toml::Value = toml::from_str(&manifest).unwrap();
        assert_eq!(parsed["lib"]["name"].as_str(), Some("engine_android"));
        assert_eq!(parsed["lib"]["crate-type"][0].as_str(), Some("cdylib"));
        assert_eq!(
            parsed["profile"]["release"]["panic"].as_str(),
            Some("unwind")
        );
        assert_eq!(
            parsed["dependencies"]["engine_desktop"]["features"][0].as_str(),
            Some("mobile")
        );
        // W3: panic = "abort" is refused, not rewritten.
        let refused = android_manifest(ABORT_MANIFEST, &["mobile"]).unwrap_err();
        assert_eq!(refused.code, "android_panic_abort");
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
engine_desktop={path="/sdk/crates/engine_desktop",features=["native","physics2d"],default-features=false}
[features]
default=["game/extra"]
[profile.release]
opt-level=2
[patch.crates-io]
patched={path="/selected/patched"}
"#;
        let before: toml::Value = toml::from_str(native).unwrap();
        let after: toml::Value =
            toml::from_str(&android_manifest(native, &["mobile", "lab"]).unwrap()).unwrap();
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
        let features: Vec<_> = after["dependencies"]["engine_desktop"]["features"]
            .as_array()
            .unwrap()
            .iter()
            .map(|feature| feature.as_str().unwrap())
            .collect();
        assert_eq!(features, ["mobile", "physics2d", "lab"]);
    }

    #[test]
    fn lab_feature_follows_package_and_channel() {
        use ReleaseChannel::{Internal, Lab, Panel, Store};
        let lab = &["mobile", "lab"][..];
        let store = &["mobile"][..];
        for channel in [Lab, Internal, Panel, Store] {
            assert_eq!(features(PackageKind::Dev, channel), lab, "dev {channel:?}");
        }
        for package in [PackageKind::Aab, PackageKind::Project] {
            assert_eq!(features(package, Lab), lab);
            for channel in [Internal, Panel, Store] {
                assert_eq!(features(package, channel), store, "{package:?} {channel:?}");
            }
        }
    }
}
