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
    ffi::{OsStr, OsString},
    fs,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// Environment names of the upload key (release-pipeline "Signing").
pub const UPLOAD_VARIABLES: [&str; 4] = [
    "ENGINE_ANDROID_UPLOAD_KEYSTORE",
    "ENGINE_ANDROID_UPLOAD_STORE_PASSWORD",
    "ENGINE_ANDROID_UPLOAD_KEY_ALIAS",
    "ENGINE_ANDROID_UPLOAD_KEY_PASSWORD",
];
const LAB_KEYSTORE_VARIABLE: &str = "ENGINE_ANDROID_LAB_KEYSTORE";

pub struct Outputs {
    pub bundle: PathBuf,
    /// The universal APK of the same bundle (lab only).
    pub apk: Option<PathBuf>,
}

/// Names the first upload-key variable the `internal` channel lacks. Only the name
/// is reported, never a value.
pub fn missing_signing_variable(
    channel: ReleaseChannel,
    is_set: impl Fn(&str) -> bool,
) -> Option<&'static str> {
    if channel == ReleaseChannel::Lab {
        return None;
    }
    UPLOAD_VARIABLES.into_iter().find(|name| !is_set(name))
}

/// Fails with `signing_unavailable` before any process starts.
pub fn require_signing(channel: ReleaseChannel) -> Result<(), CliError> {
    check_signing(channel, |name| {
        std::env::var_os(name).is_some_and(|value| !value.is_empty())
    })
}

fn check_signing(channel: ReleaseChannel, is_set: impl Fn(&str) -> bool) -> Result<(), CliError> {
    match missing_signing_variable(channel, is_set) {
        Some(name) => Err(CliError::new(
            "signing_unavailable",
            format!("Set {name} to sign the {} channel", channel.name()),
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
    let java = super::env::java_home().ok_or_else(|| {
        error(
            "Set JAVA_HOME to JDK 17 (no standard JDK 17+ installation found)",
            json!({}),
        )
    })?;
    let status = Command::new(java.join("bin/keytool"))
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

/// The Android SDK that Gradle builds against (`ANDROID_HOME` or standard OS install).
pub fn android_home() -> Result<OsString, CliError> {
    super::env::android_home()
        .map(PathBuf::into_os_string)
        .ok_or_else(|| {
            error(
                "Set ANDROID_HOME to the Android SDK (no standard Android SDK installation found)",
                json!({}),
            )
        })
}

/// Creates the development key if the exporting project has none and keeps a copy inside the
/// rendered `project` (`build.gradle` falls back to it), so the retained project builds and runs its
/// instrumented tests offline by itself.
pub fn place_lab_keystore(project: &Path, lab_keystore: &Path) -> Result<(), CliError> {
    ensure_lab_keystore(lab_keystore)?;
    let copy = project.join("lab.keystore");
    fs::copy(lab_keystore, &copy).map_err(|e| CliError::io(&copy, e))?;
    Ok(())
}

/// Builds the bundle (and, on lab, its universal APK) of the rendered `project`.
/// Gradle's output goes to `log`; the project's `build/` and `.gradle/` stay under
/// `project` for the caller to remove. An export runs `--offline`; only the
/// one-time cache warm-up passes `offline: false`.
pub fn run(
    project: &Path,
    channel: ReleaseChannel,
    lab_keystore: &Path,
    log: &Path,
    offline: bool,
    android_home: &OsStr,
) -> Result<Outputs, CliError> {
    let (variant, tasks): (&str, &[&str]) = match channel {
        ReleaseChannel::Lab => ("lab", &[":app:bundleLab", ":app:packageLabUniversalApk"]),
        ReleaseChannel::Internal => ("internal", &[":app:bundleInternal"]),
        ReleaseChannel::Panel => ("panel", &[":app:bundlePanel"]),
        ReleaseChannel::Store => ("store", &[":app:bundleStore"]),
    };
    let mut command = Command::new(project.join("gradlew"));
    command.args(["--no-daemon", "--console=plain"]);
    if offline {
        command.arg("--offline");
    }
    command
        .args(tasks)
        .current_dir(project)
        .env("ANDROID_HOME", android_home);
    if let Some(java_home) = super::env::java_home() {
        command.env("JAVA_HOME", java_home);
    }
    if let Some(ndk_home) = super::env::resolve_android_ndk_home(Some(Path::new(android_home))) {
        command.env("ANDROID_NDK_HOME", ndk_home.path);
    }
    if channel == ReleaseChannel::Lab {
        place_lab_keystore(project, lab_keystore)?;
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

/// The outputs of one export build, copied out of the project before `clean`.
pub struct Staged {
    /// `staging/game.aab`.
    pub bundle: PathBuf,
    /// `staging/game.apk` (lab only).
    pub apk: Option<PathBuf>,
}

/// Runs the offline export build of `project`, copies its bundle (and lab APK)
/// into `staging` as `game.aab` and `game.apk`, then removes the build
/// directories and the log. The copies come first: `clean` deletes
/// `app/build/outputs`, where Gradle wrote them.
pub fn build_into(
    project: &Path,
    staging: &Path,
    channel: ReleaseChannel,
    lab_keystore: &Path,
    android_home: &OsStr,
) -> Result<Staged, CliError> {
    let log = staging.join("gradle.log");
    let outputs = run(project, channel, lab_keystore, &log, true, android_home)?;
    let bundle = staging.join("game.aab");
    fs::copy(&outputs.bundle, &bundle).map_err(|e| CliError::io(&outputs.bundle, e))?;
    let apk = match &outputs.apk {
        Some(universal) => {
            let apk = staging.join("game.apk");
            fs::copy(universal, &apk).map_err(|e| CliError::io(universal, e))?;
            Some(apk)
        }
        None => None,
    };
    clean(project)?;
    fs::remove_file(&log).map_err(|e| CliError::io(&log, e))?;
    Ok(Staged { bundle, apk })
}

/// Removes the build directories Gradle created inside the rendered project.
pub fn clean(project: &Path) -> Result<(), CliError> {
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
        for (channel, variant) in [
            (ReleaseChannel::Panel, "panel"),
            (ReleaseChannel::Store, "store"),
        ] {
            let outputs = output_paths(built, channel, variant);
            assert_eq!(
                outputs.bundle,
                built.join(format!("bundle/{variant}/app-{variant}.aab"))
            );
            assert!(outputs.apk.is_none());
        }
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
        for channel in [ReleaseChannel::Panel, ReleaseChannel::Store] {
            let refused = check_signing(channel, none).unwrap_err();
            assert_eq!(refused.code, "signing_unavailable");
            assert!(refused.message.contains(channel.name()));
        }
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

    /// A stand-in wrapper writes the two lab outputs where AGP does; the export
    /// must hold copies of both after the build directories are gone.
    #[cfg(unix)]
    #[test]
    fn lab_outputs_are_staged_before_the_build_directories_are_removed() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        let staging = root.path().join("staging");
        fs::create_dir_all(project.join(".gradle")).unwrap();
        fs::create_dir(&staging).unwrap();
        let wrapper = project.join("gradlew");
        fs::write(
            &wrapper,
            "#!/bin/sh\nset -e\n\
             mkdir -p app/build/outputs/bundle/lab app/build/outputs/apk_from_bundle/lab\n\
             printf 'bundle %s' \"$*\" > app/build/outputs/bundle/lab/app-lab.aab\n\
             printf 'apk %s' \"$ENGINE_ANDROID_LAB_KEYSTORE\" > app/build/outputs/apk_from_bundle/lab/app-lab-universal.apk\n",
        )
        .unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
        // An existing key, so no keytool runs.
        let keystore = root.path().join("lab.keystore");
        fs::write(&keystore, b"key").unwrap();

        let staged = build_into(
            &project,
            &staging,
            ReleaseChannel::Lab,
            &keystore,
            OsStr::new("/sdk"),
        )
        .unwrap();

        assert_eq!(staged.bundle, staging.join("game.aab"));
        assert_eq!(
            fs::read_to_string(&staged.bundle).unwrap(),
            "bundle --no-daemon --console=plain --offline :app:bundleLab :app:packageLabUniversalApk"
        );
        assert_eq!(staged.apk.as_deref(), Some(&*staging.join("game.apk")));
        assert_eq!(
            fs::read_to_string(staging.join("game.apk")).unwrap(),
            format!("apk {}", keystore.display())
        );
        for removed in ["app/build", ".gradle"] {
            assert!(!project.join(removed).exists(), "{removed}");
        }
        assert!(!staging.join("gradle.log").exists());
    }
}
