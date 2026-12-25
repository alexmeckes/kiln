//! iOS cross-build preserves the selected factory and its dependency graph.
use super::{
    cargo::{CargoPhase, run_command},
    desktop,
};
use crate::export::IosPlatform;
use crate::{
    CliError,
    store::{bounded_file_digest, json_digest, read_bounded},
};
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};
fn error(message: impl Into<String>) -> CliError {
    CliError::new("ios_build", message, json!({}))
}

fn ios_manifest(native: &str) -> Result<String, CliError> {
    let mut manifest: toml::Value = toml::from_str(native).map_err(|e| error(e.to_string()))?;
    let table = manifest
        .as_table_mut()
        .ok_or_else(|| error("Invalid wrapper manifest"))?;
    table.remove("lib");
    table.insert(
        "bin".into(),
        toml::Value::Array(vec![
            toml::from_str::<toml::Value>("name='engine-ios'\npath='src/main.rs'")
                .map_err(|e| error(e.to_string()))?,
        ]),
    );
    // Preserve runtime capabilities and the lab policy while switching adapters.
    desktop::use_mobile_host(&mut manifest)?;
    manifest["dependencies"]["engine_desktop"]["features"]
        .as_array_mut()
        .unwrap()
        .push("lab".into());
    toml::to_string(&manifest).map_err(|e| error(e.to_string()))
}

pub fn build_ios_player(
    project: &Path,
    sdk: &Path,
    platform: IosPlatform,
    expected: Option<&desktop::ExpectedBuild>,
) -> Result<Value, CliError> {
    let project = fs::canonicalize(project).map_err(|e| CliError::io(project, e))?;
    let sdk = fs::canonicalize(sdk).map_err(|e| CliError::io(sdk, e))?;
    if std::env::consts::OS != "macos" {
        return Err(error("iOS export requires macOS and Xcode"));
    }
    let triple = platform.triple();
    fs::create_dir_all(project.join(".engine")).map_err(|e| CliError::io(&project, e))?;
    // iOS and desktop share this project's device-player cache. Use the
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
                    "Build the project's matching release application before iOS export",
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
        let manifest = ios_manifest(&desktop::native_wrapper_manifest(&project, &sdk)?)?;
        let directory = project.join(".engine/ios-player");
        fs::create_dir_all(directory.join("src")).map_err(|e| CliError::io(&directory, e))?;
        crate::store::atomic_write(&directory.join("Cargo.toml"), manifest.as_bytes())?;
        crate::store::atomic_write(
            &directory.join("src/main.rs"),
            b"fn main() { engine_desktop::native::mobile::ios_entry(Some(game::application)); }\n",
        )?;
        let original = read_bounded(&project.join("Cargo.lock"), 4 * 1024 * 1024)?;
        crate::store::atomic_write(&directory.join("Cargo.lock"), &original)?;
        let mut metadata = Command::new("cargo");
        metadata
            .args([
                crate::prerequisites::rust_selector(),
                "metadata",
                "--format-version=1",
                "--filter-platform",
                triple,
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
        "--bin",
        "engine-ios",
        "--target",
        triple,
        "--message-format=json",
    ]);
    if !independent {
        command.args(["-p", "engine_ios", "--features", "lab"]);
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
        .env("IPHONEOS_DEPLOYMENT_TARGET", "16.0");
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
            .ios
            .ok_or_else(|| error("Cargo returned no iOS executable"))?,
        &target,
    )?;
    if before != desktop::native_sdk_inputs(&sdk, super::BuildSettings::for_project(&project)?)? {
        return Err(error("SDK inputs changed during iOS compilation"));
    }
    if let Some(selected) = &selected
        && super::status(&project)?["retained_profiles"][selected.profile.name()]["current_source_hash"]
            != selected.source_hash
    {
        return Err(error("Project inputs changed during iOS compilation"));
    }
    let (sha256, bytes) = bounded_file_digest(&path, 128 * 1024 * 1024)?;
    Ok(
        json!({"executable":path,"sha256":sha256,"bytes":bytes,"target":triple,"runtime":"native","profile":"release","application_source_hash":selected.as_ref().map(|s| s.source_hash.as_str()),"simulation_identity":selected.as_ref().map(|s| s.simulation.as_str()),"source_hash":json_digest(&before)?,"diagnostics":diagnostics,"cargo_output":artifacts.report.summary()}),
    )
}
pub fn package_ios_app(
    sdk: &Path,
    output: &Path,
    executable: &Path,
    platform: IosPlatform,
) -> Result<(), CliError> {
    let mut command = Command::new("python3");
    command
        .arg(sdk.join("scripts/package-ios.py"))
        .arg("--resources")
        .arg(output.join("resources"))
        .arg("--executable")
        .arg(executable)
        .arg("--output")
        .arg(output.join("Game.app"))
        .arg("--sdk")
        .arg(platform.sdk());
    run_command(command, &mut Vec::new(), CargoPhase::DesktopBuild)?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ios_wrapper_preserves_custom_factory_dependency_and_profile() {
        let source = "[package]\nname='wrapper'\nversion='0.1.0'\n[[bin]]\nname='engine-native'\npath='src/main.rs'\n[dependencies]\ngame={path='/game', default-features=false,features=['custom']}\nengine_desktop={path='/sdk',features=['native','physics2d']}\n[profile.release]\nopt-level=2\n[patch.crates-io]\ncustom={path='/patched'}\n[workspace]\nresolver='3'";
        let original: toml::Value = toml::from_str(source).unwrap();
        let result: toml::Value = toml::from_str(&ios_manifest(source).unwrap()).unwrap();
        assert_eq!(
            result["dependencies"]["game"],
            original["dependencies"]["game"]
        );
        for key in ["profile", "patch", "workspace"] {
            assert_eq!(result[key], original[key]);
        }
        assert_eq!(result["bin"][0]["name"].as_str(), Some("engine-ios"));
        assert_eq!(
            result["dependencies"]["engine_desktop"]["features"],
            toml::Value::Array(vec!["mobile".into(), "physics2d".into(), "lab".into()])
        );
        assert_eq!(
            result["dependencies"]["engine_desktop"]["features"][1].as_str(),
            Some("physics2d")
        );
        assert_ne!(
            IosPlatform::Simulator.triple(),
            IosPlatform::Device.triple()
        );
    }
}
