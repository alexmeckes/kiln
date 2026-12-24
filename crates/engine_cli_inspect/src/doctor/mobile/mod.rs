//! Zero-config mobile environment discovery (Android SDK/NDK/JDK/adb/emulator
//! and iOS Xcode/SDKs/Simulators), bounded read-only probes, and structured
//! `mobile_readiness` reporting for `kiln doctor --target android|ios`.

mod android;
mod android_discovery;
mod ios;
#[cfg(test)]
mod tests;

pub(super) use android::check_android;
pub use android::{
    AdbDevice, AndroidReadinessInputs, build_android_readiness, jdk_install_fix_command,
    parse_adb_devices_output, parse_emulator_avds_output,
};

#[cfg(test)]
pub(super) use android_discovery::android_sdk_choice_for_os;
pub(super) use android_discovery::{
    ANDROID_MIN_BUILD_TOOLS, ANDROID_MIN_JDK_MAJOR, ANDROID_MIN_PLATFORM, ANDROID_RECOMMENDED_NDK,
    android_build_tool_path,
};
pub use android_discovery::{
    AndroidDiscoveryEnv, AndroidDiscoveryResult, DiscoveredJdk, discover_android_env,
    discover_android_ndk, discover_android_sdk, discover_jdk, ndk_clang_path,
    ndk_clang_relative_paths, parse_java_major_version, standard_android_sdk_candidates,
    standard_jdk_candidates,
};

pub(super) use ios::{IosCheckContext, check_ios};
pub use ios::{
    IosReadinessInputs, IosSimulator, IosSimulatorsSummary, XcodeVersion, build_ios_readiness,
    parse_simctl_devices_json, parse_xcodebuild_version,
};

use serde_json::{Value, json};
use std::{
    ffi::OsStr,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_PROBE_BYTES: u64 = 1024 * 1024;
const MAX_SIMULATORS_REPORTED: usize = 64;
const MAX_DEVICES_REPORTED: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostOs {
    Macos,
    Linux,
    Windows,
    Other,
}

impl HostOs {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Macos
        } else if cfg!(target_os = "linux") {
            Self::Linux
        } else if cfg!(target_os = "windows") {
            Self::Windows
        } else {
            Self::Other
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiscoverySource {
    Env(&'static str),
    Auto,
    Path,
}

impl DiscoverySource {
    pub fn label(&self) -> String {
        match self {
            Self::Env(name) => format!("env:{name}"),
            Self::Auto => "auto".into(),
            Self::Path => "path".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredPath {
    pub path: PathBuf,
    pub source: DiscoverySource,
}

impl DiscoveredPath {
    pub fn to_json(&self) -> Value {
        json!({
            "path": self.path,
            "source": self.source.label(),
        })
    }
}

/// `36.1.0` becomes `[36, 1, 0]`; anything with a non-numeric part (`36.0.0-rc1`) is not a release.
pub(super) fn version_key(name: &str) -> Option<Vec<u64>> {
    name.split('.')
        .map(|part| {
            (!part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
                .then(|| part.parse().ok())
                .flatten()
        })
        .collect()
}

/// Highest numerically named child of `dir` (after `prefix`) at or above `minimum` that satisfies `usable`.
pub(super) fn highest_installed(
    dir: &Path,
    prefix: &str,
    minimum: &[u64],
    usable: impl Fn(&Path) -> bool,
) -> Option<String> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .take(256)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let key = version_key(name.strip_prefix(prefix)?)?;
            (key.as_slice() >= minimum && usable(&entry.path())).then_some((key, name))
        })
        .max()
        .map(|(_, name)| name)
}

pub fn rust_target_fix_command(target: &str, channel: &str) -> String {
    if channel.is_empty() {
        format!("rustup target add {target}")
    } else {
        format!("rustup target add {target} --toolchain {channel}")
    }
}

#[derive(Debug)]
struct CommandOutput {
    success: bool,
    status_code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn run_command_bounded(
    program: &OsStr,
    args: &[&str],
    timeout: Duration,
) -> Result<CommandOutput, String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn {}: {e}", program.to_string_lossy()))?;

    let stdout_handle = child.stdout.take().map(|mut reader| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = reader.by_ref().take(MAX_PROBE_BYTES).read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).into_owned()
        })
    });
    let stderr_handle = child.stderr.take().map(|mut reader| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = reader.by_ref().take(MAX_PROBE_BYTES).read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).into_owned()
        })
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_handle.map(|h| h.join());
                    let _ = stderr_handle.map(|h| h.join());
                    return Err(format!(
                        "{} timed out after {}s",
                        program.to_string_lossy(),
                        timeout.as_secs()
                    ));
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "failed waiting on {}: {e}",
                    program.to_string_lossy()
                ));
            }
        }
    };

    let stdout = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    Ok(CommandOutput {
        success: status.success(),
        status_code: status.code(),
        stdout,
        stderr,
    })
}

fn non_empty_env_path(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn non_empty_env_string(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.is_empty())
}

fn first_non_empty_line(primary: &str, fallback: &str) -> Option<String> {
    primary
        .lines()
        .chain(fallback.lines())
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| line.chars().take(240).collect())
}
