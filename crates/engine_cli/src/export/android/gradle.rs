//! Runs the rendered project's Gradle wrapper and collects its outputs.
//!
//! Gradle is offline and daemon-free: an export never downloads (only the one-time
//! `warm_cache` build is online), and the caller's heavy-lock slot covers the whole
//! export. Secrets stay in the environment; the
//! signing script reads them with `System.getenv`.
use super::super::ReleaseChannel;
use crate::CliError;
use serde_json::json;
use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// Environment names of the upload key (release-pipeline "Signing").
pub(super) const UPLOAD_VARIABLES: [&str; 4] = [
    "ENGINE_ANDROID_UPLOAD_KEYSTORE",
    "ENGINE_ANDROID_UPLOAD_STORE_PASSWORD",
    "ENGINE_ANDROID_UPLOAD_KEY_ALIAS",
    "ENGINE_ANDROID_UPLOAD_KEY_PASSWORD",
];
const LAB_KEYSTORE_VARIABLE: &str = "ENGINE_ANDROID_LAB_KEYSTORE";

pub(super) struct Outputs {
    pub bundle: PathBuf,
    /// The universal APK of the same bundle (lab only).
    pub apk: Option<PathBuf>,
}

/// Names the first upload-key variable the `internal` channel lacks. Only the name
/// is reported, never a value.
pub(super) fn missing_signing_variable(
    channel: ReleaseChannel,
    is_set: impl Fn(&str) -> bool,
) -> Option<&'static str> {
    if channel != ReleaseChannel::Internal {
        return None;
    }
    UPLOAD_VARIABLES.into_iter().find(|name| !is_set(name))
}

/// Fails with `signing_unavailable` before any process starts.
pub(super) fn require_signing(channel: ReleaseChannel) -> Result<(), CliError> {
    check_signing(channel, |name| {
        std::env::var_os(name).is_some_and(|value| !value.is_empty())
    })
}

fn check_signing(channel: ReleaseChannel, is_set: impl Fn(&str) -> bool) -> Result<(), CliError> {
    match missing_signing_variable(channel, is_set) {
        Some(name) => Err(CliError::new(
            "signing_unavailable",
            format!("Set {name} to sign the internal channel"),
            json!({"variable":name,"channel":channel}),
        )),
        None => Ok(()),
    }
}

fn error(message: impl Into<String>, details: serde_json::Value) -> CliError {
    CliError::new("android_gradle", message, details)
}

/// The development key of the exporting project, created on first use exactly as
/// the development APK route does (`scripts/package-android.py`).
fn ensure_lab_keystore(keystore: &Path) -> Result<(), CliError> {
    if keystore.exists() {
        return Ok(());
    }
    let parent = keystore.parent().expect("keystore path has a parent");
    fs::create_dir_all(parent).map_err(|e| CliError::io(parent, e))?;
    let java =
        std::env::var_os("JAVA_HOME").ok_or_else(|| error("Set JAVA_HOME to JDK 17", json!({})))?;
    let status = Command::new(Path::new(&java).join("bin/keytool"))
        .args(["-genkeypair", "-keystore"])
        .arg(keystore)
        .args([
            "-storepass",
            "android",
            "-keypass",
            "android",
            "-alias",
            "androiddebugkey",
            "-keyalg",
            "RSA",
            "-keysize",
            "2048",
            "-validity",
            "3650",
            "-dname",
            "CN=Engine Development,O=Development,C=US",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| error(format!("Could not start keytool: {e}"), json!({})))?;
    if !status.success() {
        return Err(error(
            "keytool could not create the development key",
            json!({}),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(keystore, fs::Permissions::from_mode(0o600))
            .map_err(|e| CliError::io(keystore, e))?;
    }
    Ok(())
}

fn tail(path: &Path, bytes: u64) -> String {
    let Ok(mut file) = fs::File::open(path) else {
        return String::new();
    };
    let length = file.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = file.seek(SeekFrom::Start(length.saturating_sub(bytes)));
    let mut text = Vec::new();
    let _ = file.take(bytes).read_to_end(&mut text);
    String::from_utf8_lossy(&text).into_owned()
}

/// Where AGP writes the outputs of `variant` under `app/build/outputs`: the bundle,
/// and for lab the universal APK, which `package<Variant>UniversalApk` registers as
/// `SingleArtifact.APK_FROM_BUNDLE` (`apk_from_bundle/<variant>/<project>-<variant>-universal.apk`).
fn output_paths(built: &Path, channel: ReleaseChannel, variant: &str) -> Outputs {
    Outputs {
        bundle: built.join(format!("bundle/{variant}/app-{variant}.aab")),
        apk: (channel == ReleaseChannel::Lab).then(|| {
            built.join(format!(
                "apk_from_bundle/{variant}/app-{variant}-universal.apk"
            ))
        }),
    }
}

/// Builds the bundle (and, on lab, its universal APK) of the rendered `project`.
/// Gradle's output goes to `log`; the project's `build/` and `.gradle/` stay under
/// `project` for the caller to remove. An export runs `--offline`; only the
/// one-time cache warm-up passes `offline: false`.
pub(super) fn run(
    project: &Path,
    channel: ReleaseChannel,
    lab_keystore: &Path,
    log: &Path,
    offline: bool,
) -> Result<Outputs, CliError> {
    let (variant, tasks): (&str, &[&str]) = match channel {
        ReleaseChannel::Lab => ("lab", &[":app:bundleLab", ":app:packageLabUniversalApk"]),
        ReleaseChannel::Internal => ("internal", &[":app:bundleInternal"]),
        _ => {
            return Err(error(
                "Template packages serve the lab and internal channels",
                json!({}),
            ));
        }
    };
    let sdk = std::env::var_os("ANDROID_HOME")
        .ok_or_else(|| error("Set ANDROID_HOME to the Android SDK", json!({})))?;
    let mut command = Command::new(project.join("gradlew"));
    command.args(["--no-daemon", "--console=plain"]);
    if offline {
        command.arg("--offline");
    }
    command
        .args(tasks)
        .current_dir(project)
        .env("ANDROID_HOME", sdk);
    if channel == ReleaseChannel::Lab {
        ensure_lab_keystore(lab_keystore)?;
        command.env(LAB_KEYSTORE_VARIABLE, lab_keystore);
    }
    let output = fs::File::create(log).map_err(|e| CliError::io(log, e))?;
    let status = command
        .stdin(Stdio::null())
        .stdout(output.try_clone().map_err(|e| CliError::io(log, e))?)
        .stderr(output)
        .status()
        .map_err(|e| {
            error(
                format!("Could not start the Gradle wrapper: {e}"),
                json!({}),
            )
        })?;
    if !status.success() {
        return Err(error(
            "Gradle build failed",
            json!({"exit_code":status.code(),"tasks":tasks,"log_tail":tail(log, 6000)}),
        ));
    }
    let outputs = output_paths(&project.join("app/build/outputs"), channel, variant);
    for expected in std::iter::once(&outputs.bundle).chain(outputs.apk.as_ref()) {
        if !expected.is_file() {
            return Err(error(
                "Gradle produced no output at the expected path",
                json!({"path":expected}),
            ));
        }
    }
    Ok(outputs)
}

/// Removes the build directories Gradle created inside the rendered project.
pub(super) fn clean(project: &Path) -> Result<(), CliError> {
    for name in ["build", "app/build", ".gradle"] {
        let path = project.join(name);
        if path.exists() {
            fs::remove_dir_all(&path).map_err(|e| CliError::io(&path, e))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outputs_are_where_agp_writes_them() {
        let built = Path::new("app/build/outputs");
        let lab = output_paths(built, ReleaseChannel::Lab, "lab");
        assert_eq!(lab.bundle, built.join("bundle/lab/app-lab.aab"));
        assert_eq!(
            lab.apk.unwrap(),
            built.join("apk_from_bundle/lab/app-lab-universal.apk")
        );
        let internal = output_paths(built, ReleaseChannel::Internal, "internal");
        assert_eq!(
            internal.bundle,
            built.join("bundle/internal/app-internal.aab")
        );
        assert!(internal.apk.is_none());
    }

    #[test]
    fn internal_signing_names_the_first_missing_variable_only() {
        let none = |_: &str| false;
        let refused = check_signing(ReleaseChannel::Internal, |name| {
            name == "ENGINE_ANDROID_UPLOAD_KEYSTORE"
        })
        .unwrap_err();
        assert_eq!(refused.code, "signing_unavailable");
        assert!(
            refused
                .message
                .contains("ENGINE_ANDROID_UPLOAD_STORE_PASSWORD")
        );
        assert!(check_signing(ReleaseChannel::Lab, none).is_ok());
        assert_eq!(
            missing_signing_variable(ReleaseChannel::Internal, none),
            Some("ENGINE_ANDROID_UPLOAD_KEYSTORE")
        );
        let all_but_alias = |name: &str| name != "ENGINE_ANDROID_UPLOAD_KEY_ALIAS";
        assert_eq!(
            missing_signing_variable(ReleaseChannel::Internal, all_but_alias),
            Some("ENGINE_ANDROID_UPLOAD_KEY_ALIAS")
        );
        assert_eq!(
            missing_signing_variable(ReleaseChannel::Internal, |_| true),
            None
        );
        assert_eq!(missing_signing_variable(ReleaseChannel::Lab, none), None);
    }
}
