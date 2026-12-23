//! Zero-config mobile environment discovery (Android SDK/NDK/JDK/adb/emulator
//! and iOS Xcode/SDKs/Simulators), bounded read-only probes, and structured
//! `mobile_readiness` reporting for `kiln doctor --target android|ios`.

use super::report::Report;
use crate::export::IosPlatform;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

/// Lowest Android build-tools and platform the packager accepts (`targetSdkVersion` 35).
pub(super) const ANDROID_MIN_BUILD_TOOLS: &str = "35.0.0";
pub(super) const ANDROID_MIN_PLATFORM: u64 = 35;
pub(super) const ANDROID_RECOMMENDED_NDK: &str = "29.0.14206865";
pub(super) const ANDROID_MIN_JDK_MAJOR: u32 = 17;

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

/// Pure, injectable environment snapshot for offline, thread-safe discovery tests.
#[derive(Clone, Debug, Default)]
pub struct AndroidDiscoveryEnv {
    pub host_os: Option<HostOs>,
    pub android_home: Option<PathBuf>,
    pub android_sdk_root: Option<PathBuf>,
    pub android_ndk_home: Option<PathBuf>,
    pub android_ndk_root: Option<PathBuf>,
    pub java_home: Option<PathBuf>,
    pub home_dir: Option<PathBuf>,
    pub local_app_data: Option<PathBuf>,
    pub program_files: Option<PathBuf>,
    pub engine_build_tools: Option<String>,
    pub engine_platform: Option<String>,
    /// Extra SDK candidates (used by tests to inject synthetic roots).
    pub extra_sdk_candidates: Vec<PathBuf>,
    /// Extra JDK candidates (e.g., `/usr/libexec/java_home -v 17` on macOS or test paths).
    pub extra_jdk_candidates: Vec<PathBuf>,
    /// Extra JVM parent directories to scan (e.g., `/usr/lib/jvm` on Linux or test dirs).
    pub extra_jvm_scan_dirs: Vec<PathBuf>,
    /// When true, skip default system directories (for isolated temp-dir unit tests).
    pub isolate_system_dirs: bool,
}

impl AndroidDiscoveryEnv {
    pub fn from_host() -> Self {
        let os = HostOs::current();
        let mut extra_jdk_candidates = Vec::new();
        if os == HostOs::Macos
            && let Some(path) = probe_macos_java_home()
        {
            extra_jdk_candidates.push(path);
        }
        Self {
            host_os: Some(os),
            android_home: non_empty_env_path("ANDROID_HOME"),
            android_sdk_root: non_empty_env_path("ANDROID_SDK_ROOT"),
            android_ndk_home: non_empty_env_path("ANDROID_NDK_HOME"),
            android_ndk_root: non_empty_env_path("ANDROID_NDK_ROOT"),
            java_home: non_empty_env_path("JAVA_HOME"),
            home_dir: non_empty_env_path("HOME").or_else(|| non_empty_env_path("USERPROFILE")),
            local_app_data: non_empty_env_path("LOCALAPPDATA"),
            program_files: non_empty_env_path("ProgramFiles"),
            engine_build_tools: non_empty_env_string("ENGINE_ANDROID_BUILD_TOOLS"),
            engine_platform: non_empty_env_string("ENGINE_ANDROID_PLATFORM"),
            extra_sdk_candidates: Vec::new(),
            extra_jdk_candidates,
            extra_jvm_scan_dirs: Vec::new(),
            isolate_system_dirs: false,
        }
    }

    fn os(&self) -> HostOs {
        self.host_os.unwrap_or_else(HostOs::current)
    }
}

#[derive(Clone, Debug)]
pub struct DiscoveredJdk {
    pub location: DiscoveredPath,
    pub major_version: Option<u32>,
    pub java_path: Option<PathBuf>,
    pub keytool_path: Option<PathBuf>,
}

impl DiscoveredJdk {
    pub fn is_valid_17_plus(&self) -> bool {
        self.java_path.is_some()
            && self.keytool_path.is_some()
            && self
                .major_version
                .is_none_or(|v| v >= ANDROID_MIN_JDK_MAJOR)
    }
}

#[derive(Clone, Debug)]
pub struct AndroidDiscoveryResult {
    pub sdk: Option<DiscoveredPath>,
    pub ndk: Option<DiscoveredPath>,
    pub ndk_clang: Option<PathBuf>,
    pub ndk_version: Option<String>,
    pub jdk: Option<DiscoveredJdk>,
    pub build_tools: Option<String>,
    pub platform: Option<String>,
    pub adb: Option<DiscoveredPath>,
    pub emulator: Option<DiscoveredPath>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AdbDevice {
    pub serial: String,
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub product: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transport_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct IosSimulator {
    pub name: String,
    pub udid: String,
    pub runtime: String,
    pub state: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IosSimulatorsSummary {
    pub available: Vec<IosSimulator>,
    pub booted: Vec<IosSimulator>,
    pub recommended: Option<IosSimulator>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XcodeVersion {
    pub version: String,
    pub build: Option<String>,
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

pub(super) fn android_build_tool_path(dir: &Path, name: &str, os: HostOs) -> Option<PathBuf> {
    let candidates: Vec<String> = match os {
        HostOs::Windows => vec![format!("{name}.exe"), format!("{name}.bat"), name.into()],
        _ => vec![name.into()],
    };
    candidates
        .into_iter()
        .map(|file| dir.join(file))
        .find(|path| path.is_file())
}

fn exe_tool_path(dir: &Path, name: &str, os: HostOs) -> Option<PathBuf> {
    let candidates: Vec<String> = match os {
        HostOs::Windows => vec![format!("{name}.exe"), name.into()],
        _ => vec![name.into()],
    };
    candidates
        .into_iter()
        .map(|file| dir.join(file))
        .find(|path| path.is_file())
}

/// The build-tools and platform directory names to use, matching `scripts/mobile/android_sdk.py`.
pub(super) fn android_sdk_choice_for_os(
    sdk: Option<&Path>,
    build_tools: Option<&str>,
    platform: Option<&str>,
    os: HostOs,
) -> (Option<String>, Option<String>) {
    let pick = |over: Option<&str>, found: &dyn Fn(&Path) -> Option<String>| match over {
        Some(name) if !name.is_empty() => Some(name.to_string()),
        _ => sdk.and_then(found),
    };
    (
        pick(build_tools, &|sdk| {
            let minimum = version_key(ANDROID_MIN_BUILD_TOOLS).unwrap_or_default();
            highest_installed(&sdk.join("build-tools"), "", &minimum, |dir| {
                ["aapt", "zipalign", "apksigner"]
                    .iter()
                    .all(|tool| android_build_tool_path(dir, tool, os).is_some())
            })
        }),
        pick(platform, &|sdk| {
            highest_installed(
                &sdk.join("platforms"),
                "android-",
                &[ANDROID_MIN_PLATFORM],
                |dir| dir.join("android.jar").is_file(),
            )
        }),
    )
}

pub fn ndk_clang_relative_paths(os: HostOs) -> &'static [&'static str] {
    match os {
        HostOs::Macos => &[
            "toolchains/llvm/prebuilt/darwin-x86_64/bin/aarch64-linux-android26-clang",
            "toolchains/llvm/prebuilt/darwin-arm64/bin/aarch64-linux-android26-clang",
        ],
        HostOs::Linux | HostOs::Other => {
            &["toolchains/llvm/prebuilt/linux-x86_64/bin/aarch64-linux-android26-clang"]
        }
        HostOs::Windows => &[
            "toolchains/llvm/prebuilt/windows-x86_64/bin/aarch64-linux-android26-clang.cmd",
            "toolchains/llvm/prebuilt/windows-x86_64/bin/aarch64-linux-android26-clang.exe",
            "toolchains/llvm/prebuilt/windows-x86_64/bin/aarch64-linux-android26-clang",
        ],
    }
}

pub fn ndk_clang_path(ndk_dir: &Path, os: HostOs) -> Option<PathBuf> {
    ndk_clang_relative_paths(os)
        .iter()
        .map(|rel| ndk_dir.join(rel))
        .find(|path| path.is_file())
}

pub fn standard_android_sdk_candidates(
    os: HostOs,
    home: Option<&Path>,
    local_app_data: Option<&Path>,
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    match os {
        HostOs::Macos => {
            if let Some(h) = home {
                out.push(h.join("Library/Android/sdk"));
            }
            out.push(PathBuf::from(
                "/opt/homebrew/share/android-commandlinetools",
            ));
            out.push(PathBuf::from("/usr/local/share/android-commandlinetools"));
        }
        HostOs::Linux => {
            if let Some(h) = home {
                out.push(h.join("Android/Sdk"));
            }
            out.push(PathBuf::from(
                "/opt/homebrew/share/android-commandlinetools",
            ));
            out.push(PathBuf::from("/usr/local/share/android-commandlinetools"));
        }
        HostOs::Windows => {
            if let Some(local) = local_app_data {
                out.push(local.join("Android").join("Sdk"));
            }
            if let Some(h) = home {
                out.push(h.join("AppData").join("Local").join("Android").join("Sdk"));
            }
        }
        HostOs::Other => {
            if let Some(h) = home {
                out.push(h.join("Android/Sdk"));
            }
        }
    }
    out
}

fn looks_like_android_sdk(dir: &Path) -> bool {
    [
        "platforms",
        "build-tools",
        "platform-tools",
        "cmdline-tools",
        "ndk",
        "ndk-bundle",
    ]
    .iter()
    .any(|sub| dir.join(sub).is_dir())
}

pub fn discover_android_sdk(env: &AndroidDiscoveryEnv) -> Option<DiscoveredPath> {
    if let Some(path) = env.android_home.as_ref().filter(|p| p.is_dir()) {
        return Some(DiscoveredPath {
            path: path.clone(),
            source: DiscoverySource::Env("ANDROID_HOME"),
        });
    }
    if let Some(path) = env.android_sdk_root.as_ref().filter(|p| p.is_dir()) {
        return Some(DiscoveredPath {
            path: path.clone(),
            source: DiscoverySource::Env("ANDROID_SDK_ROOT"),
        });
    }
    let mut candidates = env.extra_sdk_candidates.clone();
    if !env.isolate_system_dirs {
        candidates.extend(standard_android_sdk_candidates(
            env.os(),
            env.home_dir.as_deref(),
            env.local_app_data.as_deref(),
        ));
    }
    let existing: Vec<PathBuf> = candidates.into_iter().filter(|p| p.is_dir()).collect();
    let best = existing
        .iter()
        .find(|dir| looks_like_android_sdk(dir))
        .or_else(|| existing.first())?;
    Some(DiscoveredPath {
        path: best.clone(),
        source: DiscoverySource::Auto,
    })
}

pub fn discover_android_ndk(
    env: &AndroidDiscoveryEnv,
    sdk: Option<&Path>,
) -> Option<DiscoveredPath> {
    let os = env.os();
    if let Some(path) = env.android_ndk_home.as_ref().filter(|p| p.is_dir()) {
        return Some(DiscoveredPath {
            path: path.clone(),
            source: DiscoverySource::Env("ANDROID_NDK_HOME"),
        });
    }
    if let Some(path) = env.android_ndk_root.as_ref().filter(|p| p.is_dir()) {
        return Some(DiscoveredPath {
            path: path.clone(),
            source: DiscoverySource::Env("ANDROID_NDK_ROOT"),
        });
    }
    let sdk = sdk?;
    let ndk_root = sdk.join("ndk");
    if let Some(best_valid) =
        highest_installed(&ndk_root, "", &[1], |dir| ndk_clang_path(dir, os).is_some())
    {
        return Some(DiscoveredPath {
            path: ndk_root.join(best_valid),
            source: DiscoverySource::Auto,
        });
    }
    let bundle = sdk.join("ndk-bundle");
    if ndk_clang_path(&bundle, os).is_some() {
        return Some(DiscoveredPath {
            path: bundle,
            source: DiscoverySource::Auto,
        });
    }
    if let Some(best_dir) = highest_installed(&ndk_root, "", &[1], |dir| dir.is_dir()) {
        return Some(DiscoveredPath {
            path: ndk_root.join(best_dir),
            source: DiscoverySource::Auto,
        });
    }
    if bundle.is_dir() {
        return Some(DiscoveredPath {
            path: bundle,
            source: DiscoverySource::Auto,
        });
    }
    None
}

/// Parse Java major version from either a `<jdk>/release` file (`JAVA_VERSION="17.0.12"`)
/// or `java -version` output (`openjdk version "17.0.12"` / `java version "1.8.0_402"`).
pub fn parse_java_major_version(text: &str) -> Option<u32> {
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("JAVA_VERSION=")
            && let Some(major) = parse_java_version_token(rest.trim_matches('"'))
        {
            return Some(major);
        }
        if let Some(idx) = trimmed.find('"') {
            let after = &trimmed[idx + 1..];
            if let Some(end) = after.find('"')
                && let Some(major) = parse_java_version_token(&after[..end])
            {
                return Some(major);
            }
        }
        let mut words = trimmed.split_whitespace();
        if let (Some(first), Some(second)) = (words.next(), words.next())
            && (first.eq_ignore_ascii_case("openjdk") || first.eq_ignore_ascii_case("java"))
            && let Some(major) = parse_java_version_token(second)
        {
            return Some(major);
        }
    }
    None
}

fn parse_java_version_token(token: &str) -> Option<u32> {
    let core = token.split(['-', '+', '_']).next()?;
    let mut parts = core.split('.');
    let first: u32 = parts.next()?.parse().ok()?;
    if first == 1 {
        parts.next()?.parse().ok()
    } else if first >= 5 {
        Some(first)
    } else {
        None
    }
}

fn read_jdk_release_major(jdk_dir: &Path) -> Option<u32> {
    let release = jdk_dir.join("release");
    let file = std::fs::File::open(release).ok()?;
    let mut text = String::new();
    file.take(16 * 1024).read_to_string(&mut text).ok()?;
    parse_java_major_version(&text)
}

fn inspect_jdk_dir(
    dir: &Path,
    source: DiscoverySource,
    os: HostOs,
    probe_subprocess: bool,
) -> Option<DiscoveredJdk> {
    if !dir.is_dir() {
        return None;
    }
    let bin = dir.join("bin");
    let java_path = exe_tool_path(&bin, "java", os);
    let keytool_path = exe_tool_path(&bin, "keytool", os);
    let mut major_version = read_jdk_release_major(dir);
    if major_version.is_none()
        && probe_subprocess
        && let Some(java) = &java_path
        && let Ok(output) =
            run_command_bounded(java.as_os_str(), &["-version"], Duration::from_secs(3))
    {
        let combined = format!("{}\n{}", output.stdout, output.stderr);
        major_version = parse_java_major_version(&combined);
    }
    Some(DiscoveredJdk {
        location: DiscoveredPath {
            path: dir.to_path_buf(),
            source,
        },
        major_version,
        java_path,
        keytool_path,
    })
}

pub fn standard_jdk_candidates(
    os: HostOs,
    home: Option<&Path>,
    program_files: Option<&Path>,
) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut direct = Vec::new();
    let mut scan_dirs = Vec::new();
    match os {
        HostOs::Macos => {
            direct.push(PathBuf::from(
                "/opt/homebrew/opt/openjdk@17/libexec/openjdk.jdk/Contents/Home",
            ));
            direct.push(PathBuf::from(
                "/usr/local/opt/openjdk@17/libexec/openjdk.jdk/Contents/Home",
            ));
            direct.push(PathBuf::from(
                "/Applications/Android Studio.app/Contents/jbr/Contents/Home",
            ));
            if let Some(h) = home {
                scan_dirs.push(h.join("Library/Java/JavaVirtualMachines"));
            }
            scan_dirs.push(PathBuf::from("/Library/Java/JavaVirtualMachines"));
        }
        HostOs::Linux => {
            scan_dirs.push(PathBuf::from("/usr/lib/jvm"));
        }
        HostOs::Windows => {
            if let Some(pf) = program_files {
                direct.push(pf.join("Android").join("Android Studio").join("jbr"));
                scan_dirs.push(pf.join("Java"));
                scan_dirs.push(pf.join("Eclipse Adoptium"));
            }
        }
        HostOs::Other => {}
    }
    (direct, scan_dirs)
}

fn expand_jvm_scan_dir(scan_dir: &Path, os: HostOs) -> Vec<PathBuf> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(scan_dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .take(128)
        .map(|entry| {
            let path = entry.path();
            if os == HostOs::Macos {
                let contents_home = path.join("Contents/Home");
                if contents_home.is_dir() {
                    return contents_home;
                }
            }
            path
        })
        .filter(|path| path.is_dir())
        .collect();
    // Prefer `java-17-openjdk*` / `jdk-17*` before arbitrary entries, with deterministic order.
    entries.sort_by(|a, b| {
        let rank = |p: &Path| {
            let text = p.to_string_lossy();
            if text.contains("java-17-openjdk") || text.contains("jdk-17") {
                0u8
            } else if text.contains("17") {
                1u8
            } else {
                2u8
            }
        };
        rank(a).cmp(&rank(b)).then_with(|| a.cmp(b))
    });
    entries
}

pub fn discover_jdk(env: &AndroidDiscoveryEnv, probe_subprocess: bool) -> Option<DiscoveredJdk> {
    let os = env.os();
    let env_jdk = env.java_home.as_deref().and_then(|path| {
        inspect_jdk_dir(
            path,
            DiscoverySource::Env("JAVA_HOME"),
            os,
            probe_subprocess,
        )
    });
    if let Some(jdk) = &env_jdk
        && jdk.is_valid_17_plus()
    {
        return Some(jdk.clone());
    }

    let mut direct = env.extra_jdk_candidates.clone();
    let mut scan_dirs = env.extra_jvm_scan_dirs.clone();
    if !env.isolate_system_dirs {
        let (std_direct, std_scans) =
            standard_jdk_candidates(os, env.home_dir.as_deref(), env.program_files.as_deref());
        direct.extend(std_direct);
        scan_dirs.extend(std_scans);
    }
    for dir in scan_dirs {
        direct.extend(expand_jvm_scan_dir(&dir, os));
    }

    let mut seen = BTreeSet::new();
    for candidate in direct {
        if !seen.insert(candidate.clone()) {
            continue;
        }
        if let Some(jdk) = inspect_jdk_dir(&candidate, DiscoverySource::Auto, os, probe_subprocess)
            && jdk.is_valid_17_plus()
        {
            return Some(jdk);
        }
    }
    // If JAVA_HOME was explicitly set (e.g. older JDK or missing keytool), return it so the
    // doctor reports the exact issue with the configured path.
    env_jdk
}

pub fn discover_android_env(
    env: &AndroidDiscoveryEnv,
    probe_subprocess: bool,
    path_lookup: impl Fn(&str) -> Option<PathBuf>,
) -> AndroidDiscoveryResult {
    let os = env.os();
    let sdk = discover_android_sdk(env);
    let ndk = discover_android_ndk(env, sdk.as_ref().map(|d| d.path.as_path()));
    let ndk_clang = ndk.as_ref().and_then(|d| ndk_clang_path(&d.path, os));
    let ndk_version = ndk
        .as_ref()
        .and_then(|d| d.path.file_name().map(|n| n.to_string_lossy().into_owned()));
    let jdk = discover_jdk(env, probe_subprocess);
    let (build_tools, platform) = android_sdk_choice_for_os(
        sdk.as_ref().map(|d| d.path.as_path()),
        env.engine_build_tools.as_deref(),
        env.engine_platform.as_deref(),
        os,
    );
    let adb = sdk
        .as_ref()
        .and_then(|d| {
            exe_tool_path(&d.path.join("platform-tools"), "adb", os).map(|path| DiscoveredPath {
                path,
                source: d.source.clone(),
            })
        })
        .or_else(|| {
            path_lookup("adb").map(|path| DiscoveredPath {
                path,
                source: DiscoverySource::Path,
            })
        });
    let emulator = sdk
        .as_ref()
        .and_then(|d| {
            exe_tool_path(&d.path.join("emulator"), "emulator", os).map(|path| DiscoveredPath {
                path,
                source: d.source.clone(),
            })
        })
        .or_else(|| {
            path_lookup("emulator").map(|path| DiscoveredPath {
                path,
                source: DiscoverySource::Path,
            })
        });

    AndroidDiscoveryResult {
        sdk,
        ndk,
        ndk_clang,
        ndk_version,
        jdk,
        build_tools,
        platform,
        adb,
        emulator,
    }
}

/// Parse `adb devices -l` output into structured devices.
pub fn parse_adb_devices_output(output: &str) -> Vec<AdbDevice> {
    let mut devices = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with('*')
            || trimmed.starts_with("List of devices attached")
        {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let (Some(serial), Some(state)) = (parts.next(), parts.next()) else {
            continue;
        };
        let mut model = None;
        let mut product = None;
        let mut device = None;
        let mut transport_id = None;
        for token in parts {
            if let Some((key, value)) = token.split_once(':') {
                match key {
                    "model" => model = Some(value.to_string()),
                    "product" => product = Some(value.to_string()),
                    "device" => device = Some(value.to_string()),
                    "transport_id" => transport_id = Some(value.to_string()),
                    _ => {}
                }
            }
        }
        devices.push(AdbDevice {
            serial: serial.to_string(),
            state: state.to_string(),
            model,
            product,
            device,
            transport_id,
        });
        if devices.len() >= MAX_DEVICES_REPORTED {
            break;
        }
    }
    devices
}

/// Parse `emulator -list-avds` output into AVD names, ignoring emulator log noise.
pub fn parse_emulator_avds_output(output: &str) -> Vec<String> {
    let mut avds = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.contains(" | ") {
            continue;
        }
        if (trimmed.starts_with("INFO")
            || trimmed.starts_with("WARNING")
            || trimmed.starts_with("ERROR"))
            && (trimmed.contains(':') || trimmed.contains('|'))
        {
            continue;
        }
        avds.push(trimmed.to_string());
        if avds.len() >= MAX_DEVICES_REPORTED {
            break;
        }
    }
    avds
}

/// Parse `xcodebuild -version` output (`Xcode 27.2\nBuild version 27B52`).
pub fn parse_xcodebuild_version(output: &str) -> Option<XcodeVersion> {
    let mut version = None;
    let mut build = None;
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Xcode ") {
            let v = rest.trim();
            if !v.is_empty() {
                version = Some(v.to_string());
            }
        } else if let Some(rest) = trimmed.strip_prefix("Build version ") {
            let b = rest.trim();
            if !b.is_empty() {
                build = Some(b.to_string());
            }
        }
    }
    version.map(|version| XcodeVersion { version, build })
}

fn parse_ios_runtime_label(key: &str) -> Option<(Vec<u64>, String)> {
    let version_part =
        if let Some(rest) = key.strip_prefix("com.apple.CoreSimulator.SimRuntime.iOS-") {
            rest.replace('-', ".")
        } else if let Some(rest) = key.strip_prefix("iOS ") {
            rest.trim().to_string()
        } else {
            let idx = key.find(".iOS-")?;
            key[idx + 5..].replace('-', ".")
        };
    let parsed_key = version_key(&version_part)?;
    Some((parsed_key, format!("iOS {version_part}")))
}

/// Parse `xcrun simctl list devices available -j` output into available, booted,
/// and recommended iOS Simulators.
pub fn parse_simctl_devices_json(text: &str) -> Result<IosSimulatorsSummary, String> {
    let root: Value =
        serde_json::from_str(text).map_err(|e| format!("invalid simctl JSON: {e}"))?;
    let devices_map = root
        .get("devices")
        .and_then(Value::as_object)
        .ok_or_else(|| "simctl JSON missing 'devices' object".to_string())?;

    let mut scored: Vec<(bool, Vec<u64>, bool, IosSimulator)> = Vec::new();
    for (runtime_key, entries) in devices_map {
        let Some((runtime_ver, runtime_label)) = parse_ios_runtime_label(runtime_key) else {
            continue;
        };
        let Some(list) = entries.as_array() else {
            continue;
        };
        for item in list {
            if item.get("isAvailable").and_then(Value::as_bool) == Some(false) {
                continue;
            }
            let Some(name) = item
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(udid) = item
                .get("udid")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let state = item
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("Unknown")
                .to_string();
            let is_booted = state == "Booted";
            let is_iphone = name.starts_with("iPhone");
            scored.push((
                is_booted,
                runtime_ver.clone(),
                is_iphone,
                IosSimulator {
                    name: name.to_string(),
                    udid: udid.to_string(),
                    runtime: runtime_label.clone(),
                    state,
                },
            ));
        }
    }

    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.3.name.cmp(&b.3.name))
            .then_with(|| a.3.udid.cmp(&b.3.udid))
    });

    let available: Vec<IosSimulator> = scored
        .into_iter()
        .take(MAX_SIMULATORS_REPORTED)
        .map(|(_, _, _, sim)| sim)
        .collect();
    let booted: Vec<IosSimulator> = available
        .iter()
        .filter(|sim| sim.state == "Booted")
        .cloned()
        .collect();
    let recommended = available.first().cloned();

    Ok(IosSimulatorsSummary {
        available,
        booted,
        recommended,
    })
}

pub fn jdk_install_fix_command(os: HostOs) -> &'static str {
    match os {
        HostOs::Macos => "brew install openjdk@17",
        HostOs::Linux => "sudo apt-get install -y openjdk-17-jdk",
        HostOs::Windows => "winget install EclipseAdoptium.Temurin.17.JDK",
        HostOs::Other => "Install JDK 17+ and set JAVA_HOME",
    }
}

pub fn rust_target_fix_command(target: &str, channel: &str) -> String {
    if channel.is_empty() {
        format!("rustup target add {target}")
    } else {
        format!("rustup target add {target} --toolchain {channel}")
    }
}

pub struct AndroidReadinessInputs<'a> {
    pub discovery: &'a AndroidDiscoveryResult,
    pub host_supported: bool,
    pub python3_ok: bool,
    pub rust_target_installed: bool,
    pub rust_channel: &'a str,
    pub connected_devices: usize,
    pub avd_count: usize,
    pub os: HostOs,
}

/// Build the `mobile_readiness` JSON object and copy-pasteable fix commands for Android.
pub fn build_android_readiness(inputs: &AndroidReadinessInputs<'_>) -> Value {
    let AndroidReadinessInputs {
        discovery,
        host_supported,
        python3_ok,
        rust_target_installed,
        rust_channel,
        connected_devices,
        avd_count,
        os,
    } = *inputs;
    let sdk_ok = discovery.sdk.is_some();
    let platform_ok = discovery.platform.is_some();
    let build_tools_ok = discovery.build_tools.is_some();
    let ndk_ok = discovery.ndk_clang.is_some();
    let jdk_ok = discovery
        .jdk
        .as_ref()
        .is_some_and(DiscoveredJdk::is_valid_17_plus);
    let adb_ok = discovery.adb.is_some();
    let emulator_ok = discovery.emulator.is_some();

    let export_ready = host_supported
        && python3_ok
        && sdk_ok
        && platform_ok
        && build_tools_ok
        && ndk_ok
        && jdk_ok
        && rust_target_installed;
    let run_ready = export_ready && adb_ok && (connected_devices > 0 || avd_count > 0);

    let mut fix_commands: Vec<String> = Vec::new();
    if !rust_target_installed {
        fix_commands.push(rust_target_fix_command(
            "aarch64-linux-android",
            rust_channel,
        ));
    }
    let mut sdk_packages: Vec<String> = Vec::new();
    if !platform_ok {
        sdk_packages.push(format!("\"platforms;android-{ANDROID_MIN_PLATFORM}\""));
    }
    if !build_tools_ok {
        sdk_packages.push(format!("\"build-tools;{ANDROID_MIN_BUILD_TOOLS}\""));
    }
    if !ndk_ok {
        sdk_packages.push(format!("\"ndk;{ANDROID_RECOMMENDED_NDK}\""));
    }
    if !adb_ok {
        sdk_packages.push("\"platform-tools\"".into());
    }
    if !emulator_ok && connected_devices == 0 {
        sdk_packages.push("\"emulator\"".into());
    }
    if !sdk_packages.is_empty() {
        fix_commands.push(format!("sdkmanager {}", sdk_packages.join(" ")));
    }
    if !jdk_ok {
        fix_commands.push(jdk_install_fix_command(os).into());
    }
    if !python3_ok {
        fix_commands.push(match os {
            HostOs::Macos => "brew install python3".into(),
            HostOs::Linux => "sudo apt-get install -y python3".into(),
            _ => "Install Python 3 and add python3 to PATH".into(),
        });
    }
    if adb_ok && connected_devices == 0 && avd_count == 0 {
        fix_commands.push(
            "Connect an Android device with USB debugging enabled or create an AVD in Android Studio Device Manager"
                .into(),
        );
    }

    let discovered_paths = json!({
        "android_sdk": discovery.sdk.as_ref().map(DiscoveredPath::to_json),
        "android_ndk": discovery.ndk.as_ref().map(DiscoveredPath::to_json),
        "java_home": discovery.jdk.as_ref().map(|j| j.location.to_json()),
        "adb": discovery.adb.as_ref().map(DiscoveredPath::to_json),
        "emulator": discovery.emulator.as_ref().map(DiscoveredPath::to_json),
    });

    json!({
        "target": "android",
        "export_ready": export_ready,
        "run_ready": run_ready,
        "discovered_paths": discovered_paths,
        "fix_commands": fix_commands,
    })
}

pub struct IosReadinessInputs<'a> {
    pub host_is_macos: bool,
    pub ios_platform: IosPlatform,
    pub python3_ok: bool,
    pub xcrun_path: Option<&'a Path>,
    pub xcodebuild_path: Option<&'a Path>,
    pub codesign_path: Option<&'a Path>,
    pub developer_dir: Option<&'a Path>,
    pub xcode_found: bool,
    pub iphonesimulator_sdk: Option<&'a Path>,
    pub iphoneos_sdk: Option<&'a Path>,
    pub rust_target_installed: bool,
    pub rust_channel: &'a str,
    pub recommended_simulator: Option<&'a IosSimulator>,
}

/// Build the `mobile_readiness` JSON object and copy-pasteable fix commands for iOS.
pub fn build_ios_readiness(inputs: &IosReadinessInputs<'_>) -> Value {
    let selected_sdk_ok = match inputs.ios_platform {
        IosPlatform::Simulator => inputs.iphonesimulator_sdk.is_some(),
        IosPlatform::Device => inputs.iphoneos_sdk.is_some(),
    };
    let export_ready = inputs.host_is_macos
        && inputs.python3_ok
        && inputs.xcode_found
        && inputs.xcrun_path.is_some()
        && inputs.codesign_path.is_some()
        && selected_sdk_ok
        && inputs.rust_target_installed;
    let run_ready = match inputs.ios_platform {
        IosPlatform::Simulator => export_ready && inputs.recommended_simulator.is_some(),
        IosPlatform::Device => export_ready,
    };

    let mut fix_commands: Vec<String> = Vec::new();
    if !inputs.host_is_macos {
        fix_commands.push(
            "Run `kiln doctor --target ios` and `kiln export --target ios` on a macOS host with Xcode installed"
                .into(),
        );
    } else {
        if !inputs.xcode_found {
            fix_commands.push(
                "Install Xcode from the Mac App Store, then run: sudo xcode-select -s /Applications/Xcode.app/Contents/Developer && sudo xcodebuild -license accept"
                    .into(),
            );
        }
        if !selected_sdk_ok
            || (inputs.ios_platform == IosPlatform::Simulator
                && inputs.recommended_simulator.is_none())
        {
            fix_commands.push("xcodebuild -downloadPlatform iOS".into());
        }
        if !inputs.rust_target_installed {
            fix_commands.push(rust_target_fix_command(
                inputs.ios_platform.triple(),
                inputs.rust_channel,
            ));
        }
        if !inputs.python3_ok {
            fix_commands.push("brew install python3".into());
        }
    }

    let path_entry = |path: Option<&Path>, source: &str| {
        path.map(|p| {
            json!({
                "path": p,
                "source": source,
            })
        })
    };

    let discovered_paths = json!({
        "developer_dir": path_entry(inputs.developer_dir, "auto"),
        "xcodebuild": path_entry(inputs.xcodebuild_path, "path"),
        "xcrun": path_entry(inputs.xcrun_path, "path"),
        "codesign": path_entry(inputs.codesign_path, "path"),
        "iphonesimulator_sdk": path_entry(inputs.iphonesimulator_sdk, "auto"),
        "iphoneos_sdk": path_entry(inputs.iphoneos_sdk, "auto"),
    });

    json!({
        "target": "ios",
        "ios_platform": inputs.ios_platform,
        "export_ready": export_ready,
        "run_ready": run_ready,
        "discovered_paths": discovered_paths,
        "fix_commands": fix_commands,
    })
}

/// Run full Android prerequisite discovery, bounded tool probes (`adb`, `emulator`),
/// findings, and `mobile_readiness` reporting.
pub(super) fn check_android(
    report: &mut Report,
    host_supported: bool,
    python3_ok: bool,
    rust_target_installed: bool,
    rust_channel: &str,
    path_lookup: impl Fn(&str) -> Option<PathBuf>,
) {
    let env = AndroidDiscoveryEnv::from_host();
    let os = env.os();
    let discovery = discover_android_env(&env, true, path_lookup);

    let build_tools = discovery
        .build_tools
        .clone()
        .unwrap_or_else(|| ANDROID_MIN_BUILD_TOOLS.into());
    let platform = discovery
        .platform
        .clone()
        .unwrap_or_else(|| format!("android-{ANDROID_MIN_PLATFORM}"));
    // Keep existing top-level observation keys 100% backwards-compatible.
    report
        .observations
        .insert("android_build_tools".into(), json!(build_tools));
    report
        .observations
        .insert("android_platform".into(), json!(platform));

    report.observations.insert(
        "android_sdk".into(),
        json!({
            "found": discovery.sdk.is_some(),
            "path": discovery.sdk.as_ref().map(|d| &d.path),
            "source": discovery.sdk.as_ref().map(|d| d.source.label()),
        }),
    );
    report.observations.insert(
        "android_ndk".into(),
        json!({
            "found": discovery.ndk_clang.is_some(),
            "path": discovery.ndk.as_ref().map(|d| &d.path),
            "source": discovery.ndk.as_ref().map(|d| d.source.label()),
            "version": discovery.ndk_version,
            "clang_path": discovery.ndk_clang,
        }),
    );
    report.observations.insert(
        "java_home".into(),
        json!({
            "found": discovery.jdk.as_ref().is_some_and(DiscoveredJdk::is_valid_17_plus),
            "path": discovery.jdk.as_ref().map(|j| &j.location.path),
            "source": discovery.jdk.as_ref().map(|j| j.location.source.label()),
            "major_version": discovery.jdk.as_ref().and_then(|j| j.major_version),
            "java_path": discovery.jdk.as_ref().and_then(|j| j.java_path.as_ref()),
            "keytool_path": discovery.jdk.as_ref().and_then(|j| j.keytool_path.as_ref()),
        }),
    );

    let sdk_root = discovery.sdk.as_ref().map(|d| d.path.as_path());
    let sdk_source = discovery.sdk.as_ref().map(|d| d.source.label());
    let jar_rel = format!("platforms/{platform}/android.jar");
    let bt_dir = sdk_root.map(|s| s.join("build-tools").join(&build_tools));

    let jar_path = sdk_root.map(|s| s.join(&jar_rel));
    if !jar_path.as_ref().is_some_and(|p| p.is_file()) {
        report.finding(
            "prerequisites",
            None,
            "missing_sdk_path",
            "",
            "Required mobile SDK path is absent",
            json!({
                "variable": "ANDROID_HOME",
                "expected": jar_rel,
                "actual": jar_path,
                "source": sdk_source,
                "fix": format!("sdkmanager \"platforms;android-{ANDROID_MIN_PLATFORM}\""),
            }),
        );
    }

    for tool in ["aapt", "zipalign", "apksigner"] {
        let suffix = format!("build-tools/{build_tools}/{tool}");
        let found_path = bt_dir
            .as_deref()
            .and_then(|dir| android_build_tool_path(dir, tool, os));
        if found_path.is_none() {
            let expected_path = sdk_root.map(|s| s.join(&suffix));
            report.finding(
                "prerequisites",
                None,
                "missing_sdk_path",
                "",
                "Required mobile SDK path is absent",
                json!({
                    "variable": "ANDROID_HOME",
                    "expected": suffix,
                    "actual": expected_path,
                    "source": sdk_source,
                    "fix": format!("sdkmanager \"build-tools;{ANDROID_MIN_BUILD_TOOLS}\""),
                }),
            );
        }
    }

    if discovery.ndk_clang.is_none() {
        let expected_rel = ndk_clang_relative_paths(os)[0];
        let actual_path = discovery.ndk.as_ref().map(|d| d.path.join(expected_rel));
        report.finding(
            "prerequisites",
            None,
            "missing_sdk_path",
            "",
            "Required mobile SDK path is absent",
            json!({
                "variable": "ANDROID_NDK_HOME",
                "expected": expected_rel,
                "actual": actual_path,
                "source": discovery.ndk.as_ref().map(|d| d.source.label()),
                "fix": format!("sdkmanager \"ndk;{ANDROID_RECOMMENDED_NDK}\""),
            }),
        );
    }

    let jdk_fix = jdk_install_fix_command(os);
    let jdk_root = discovery.jdk.as_ref().map(|j| j.location.path.as_path());
    let jdk_source = discovery.jdk.as_ref().map(|j| j.location.source.label());
    let jdk_major = discovery.jdk.as_ref().and_then(|j| j.major_version);
    if discovery.jdk.as_ref().is_none_or(|j| j.java_path.is_none()) {
        report.finding(
            "prerequisites",
            None,
            "missing_sdk_path",
            "",
            "Required mobile SDK path is absent",
            json!({
                "variable": "JAVA_HOME",
                "expected": "bin/java",
                "actual": jdk_root.map(|p| p.join("bin/java")),
                "source": jdk_source,
                "fix": jdk_fix,
            }),
        );
    }
    if discovery
        .jdk
        .as_ref()
        .is_none_or(|j| j.keytool_path.is_none())
    {
        report.finding(
            "prerequisites",
            None,
            "missing_sdk_path",
            "",
            "Required mobile SDK path is absent",
            json!({
                "variable": "JAVA_HOME",
                "expected": "bin/keytool",
                "actual": jdk_root.map(|p| p.join("bin/keytool")),
                "source": jdk_source,
                "fix": jdk_fix,
            }),
        );
    }
    if let Some(major) = jdk_major
        && major < ANDROID_MIN_JDK_MAJOR
    {
        report.finding(
            "prerequisites",
            None,
            "jdk_version_too_old",
            "",
            "Android builds require JDK 17 or newer",
            json!({
                "variable": "JAVA_HOME",
                "expected": format!(">= {ANDROID_MIN_JDK_MAJOR}"),
                "actual": major,
                "path": jdk_root,
                "source": jdk_source,
                "fix": jdk_fix,
            }),
        );
    }

    // Bounded `adb devices -l` probe (never hangs doctor).
    let (adb_devices, adb_probe_error) = match &discovery.adb {
        Some(adb) => {
            match run_command_bounded(adb.path.as_os_str(), &["devices", "-l"], PROBE_TIMEOUT) {
                Ok(out) if out.success => (parse_adb_devices_output(&out.stdout), None),
                Ok(out) => (
                    Vec::new(),
                    Some(
                        first_non_empty_line(&out.stderr, &out.stdout).unwrap_or_else(|| {
                            format!("adb exited with status {}", out.status_code.unwrap_or(-1))
                        }),
                    ),
                ),
                Err(err) => (Vec::new(), Some(err)),
            }
        }
        None => (Vec::new(), None),
    };
    let connected_devices = adb_devices.iter().filter(|d| d.state == "device").count();
    report.observations.insert(
        "android_adb".into(),
        json!({
            "found": discovery.adb.is_some(),
            "path": discovery.adb.as_ref().map(|d| &d.path),
            "source": discovery.adb.as_ref().map(|d| d.source.label()),
            "devices": adb_devices,
            "connected_count": connected_devices,
            "probe_error": adb_probe_error,
        }),
    );
    if discovery.adb.is_none() {
        report.warning(
            "prerequisites",
            "android_adb_missing",
            "",
            "Android platform-tools (`adb`) not found; required for installing and running on devices or emulators",
            json!({
                "expected": "platform-tools/adb",
                "actual": "absent",
                "fix": "sdkmanager \"platform-tools\"",
            }),
        );
    }

    // Bounded `emulator -list-avds` probe.
    let (avds, emulator_probe_error) = match &discovery.emulator {
        Some(emulator) => {
            match run_command_bounded(emulator.path.as_os_str(), &["-list-avds"], PROBE_TIMEOUT) {
                Ok(out) if out.success => (parse_emulator_avds_output(&out.stdout), None),
                Ok(out) => (
                    Vec::new(),
                    Some(
                        first_non_empty_line(&out.stderr, &out.stdout).unwrap_or_else(|| {
                            format!(
                                "emulator exited with status {}",
                                out.status_code.unwrap_or(-1)
                            )
                        }),
                    ),
                ),
                Err(err) => (Vec::new(), Some(err)),
            }
        }
        None => (Vec::new(), None),
    };
    let avd_count = avds.len();
    report.observations.insert(
        "android_emulator".into(),
        json!({
            "found": discovery.emulator.is_some(),
            "path": discovery.emulator.as_ref().map(|d| &d.path),
            "source": discovery.emulator.as_ref().map(|d| d.source.label()),
            "avds": avds,
            "avd_count": avd_count,
            "probe_error": emulator_probe_error,
        }),
    );
    if discovery.adb.is_some() && connected_devices == 0 && avd_count == 0 {
        report.warning(
            "prerequisites",
            "android_no_run_target",
            "",
            "No connected Android devices or configured AVDs found; exporting APKs works, but `kiln play --target android` needs a device or AVD",
            json!({
                "connected_devices": 0,
                "avd_count": 0,
                "fix": "Connect an Android device with USB debugging enabled or create an AVD in Android Studio Device Manager",
            }),
        );
    }

    report.observations.insert(
        "mobile_readiness".into(),
        build_android_readiness(&AndroidReadinessInputs {
            discovery: &discovery,
            host_supported,
            python3_ok,
            rust_target_installed,
            rust_channel,
            connected_devices,
            avd_count,
            os,
        }),
    );
}

pub(super) struct IosCheckContext<'a> {
    pub ios_platform: IosPlatform,
    pub python3_ok: bool,
    pub xcrun_path: Option<&'a Path>,
    pub codesign_path: Option<&'a Path>,
    pub rust_target_installed: bool,
    pub rust_channel: &'a str,
}

/// Run first-class iOS prerequisite probes (Xcode, SDKs, available/booted Simulators)
/// and `mobile_readiness` reporting.
pub(super) fn check_ios(
    report: &mut Report,
    ctx: &IosCheckContext<'_>,
    path_lookup: impl Fn(&str) -> Option<PathBuf>,
) {
    let IosCheckContext {
        ios_platform,
        python3_ok,
        xcrun_path,
        codesign_path,
        rust_target_installed,
        rust_channel,
    } = *ctx;
    let host_is_macos = cfg!(target_os = "macos");
    if !host_is_macos {
        report.observations.insert(
            "ios_xcode".into(),
            json!({
                "found": false,
                "host_is_macos": false,
                "version": null,
                "build": null,
                "developer_dir": null,
                "note": "iOS builds and simulators require macOS with Xcode installed.",
            }),
        );
        report.observations.insert(
            "ios_sdks".into(),
            json!({
                "selected_platform": ios_platform,
                "selected_sdk": ios_platform.sdk(),
                "selected_sdk_ready": false,
                "iphonesimulator": { "found": false, "path": null },
                "iphoneos": { "found": false, "path": null },
            }),
        );
        report
            .observations
            .insert("ios_simulators_available".into(), json!([]));
        report
            .observations
            .insert("ios_simulators_booted".into(), json!([]));
        report
            .observations
            .insert("recommended_ios_simulator".into(), Value::Null);
        report.observations.insert(
            "mobile_readiness".into(),
            build_ios_readiness(&IosReadinessInputs {
                host_is_macos: false,
                ios_platform,
                python3_ok,
                xcrun_path,
                xcodebuild_path: None,
                codesign_path,
                developer_dir: None,
                xcode_found: false,
                iphonesimulator_sdk: None,
                iphoneos_sdk: None,
                rust_target_installed,
                rust_channel,
                recommended_simulator: None,
            }),
        );
        return;
    }

    let xcodebuild_path = path_lookup("xcodebuild");
    let developer_dir = path_lookup("xcode-select")
        .and_then(|p| run_command_bounded(p.as_os_str(), &["-p"], Duration::from_secs(3)).ok())
        .filter(|out| out.success)
        .map(|out| out.stdout.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);

    let (xcode_version, xcode_error) = match &xcodebuild_path {
        Some(bin) => match run_command_bounded(bin.as_os_str(), &["-version"], PROBE_TIMEOUT) {
            Ok(out) if out.success => match parse_xcodebuild_version(&out.stdout) {
                Some(ver) => (Some(ver), None),
                None => (
                    None,
                    first_non_empty_line(&out.stderr, &out.stdout)
                        .or_else(|| Some("unable to parse xcodebuild -version output".into())),
                ),
            },
            Ok(out) => (
                None,
                first_non_empty_line(&out.stderr, &out.stdout).or_else(|| {
                    Some(format!(
                        "xcodebuild exited with status {}",
                        out.status_code.unwrap_or(-1)
                    ))
                }),
            ),
            Err(err) => (None, Some(err)),
        },
        None => (None, Some("xcodebuild not found on PATH".into())),
    };

    let xcode_found = xcode_version.is_some();
    report.observations.insert(
        "ios_xcode".into(),
        json!({
            "found": xcode_found,
            "host_is_macos": true,
            "version": xcode_version.as_ref().map(|v| &v.version),
            "build": xcode_version.as_ref().and_then(|v| v.build.as_ref()),
            "developer_dir": developer_dir,
            "xcodebuild_path": xcodebuild_path,
            "xcrun_path": xcrun_path,
            "codesign_path": codesign_path,
            "probe_error": xcode_error,
        }),
    );

    if !xcode_found {
        report.finding(
            "prerequisites",
            None,
            "ios_xcode_missing",
            "",
            "Full Xcode installation is required for iOS exports",
            json!({
                "expected": "Xcode (xcodebuild -version)",
                "actual": xcode_error.clone().unwrap_or_else(|| "absent".into()),
                "developer_dir": developer_dir,
                "fix": "Install Xcode from the Mac App Store, then run: sudo xcode-select -s /Applications/Xcode.app/Contents/Developer && sudo xcodebuild -license accept",
            }),
        );
    }

    // Probe BOTH iPhoneSimulator and iPhoneOS SDKs via xcrun.
    let probe_sdk = |sdk_name: &str| -> (Option<PathBuf>, Option<String>) {
        let Some(xcrun) = xcrun_path else {
            return (None, Some("xcrun not found on PATH".into()));
        };
        match run_command_bounded(
            xcrun.as_os_str(),
            &["--sdk", sdk_name, "--show-sdk-path"],
            PROBE_TIMEOUT,
        ) {
            Ok(out) if out.success => {
                let path = out.stdout.trim();
                if path.is_empty() {
                    (None, Some(format!("empty SDK path for {sdk_name}")))
                } else {
                    (Some(PathBuf::from(path)), None)
                }
            }
            Ok(out) => (
                None,
                first_non_empty_line(&out.stderr, &out.stdout)
                    .or_else(|| Some(format!("xcrun --sdk {sdk_name} failed"))),
            ),
            Err(err) => (None, Some(err)),
        }
    };

    let (sim_sdk_path, sim_sdk_err) = probe_sdk("iphonesimulator");
    let (dev_sdk_path, dev_sdk_err) = probe_sdk("iphoneos");
    let selected_sdk_ok = match ios_platform {
        IosPlatform::Simulator => sim_sdk_path.is_some(),
        IosPlatform::Device => dev_sdk_path.is_some(),
    };

    report.observations.insert(
        "ios_sdks".into(),
        json!({
            "selected_platform": ios_platform,
            "selected_sdk": ios_platform.sdk(),
            "selected_sdk_ready": selected_sdk_ok,
            "iphonesimulator": {
                "found": sim_sdk_path.is_some(),
                "path": sim_sdk_path,
                "probe_error": sim_sdk_err,
            },
            "iphoneos": {
                "found": dev_sdk_path.is_some(),
                "path": dev_sdk_path,
                "probe_error": dev_sdk_err,
            },
        }),
    );

    if !selected_sdk_ok {
        let sdk_name = ios_platform.sdk();
        let err_detail = match ios_platform {
            IosPlatform::Simulator => sim_sdk_err.clone(),
            IosPlatform::Device => dev_sdk_err.clone(),
        };
        report.finding(
            "prerequisites",
            None,
            "ios_sdk_missing",
            "",
            &format!("Required Xcode SDK `{sdk_name}` is not available"),
            json!({
                "expected": sdk_name,
                "actual": err_detail.unwrap_or_else(|| "absent".into()),
                "fix": "xcodebuild -downloadPlatform iOS",
            }),
        );
    }

    // Discover available & booted iOS Simulators via `xcrun simctl list devices available -j`.
    let (simulators, simctl_error) = match xcrun_path {
        Some(xcrun) => match run_command_bounded(
            xcrun.as_os_str(),
            &["simctl", "list", "devices", "available", "-j"],
            PROBE_TIMEOUT,
        ) {
            Ok(out) if out.success => match parse_simctl_devices_json(&out.stdout) {
                Ok(summary) => (summary, None),
                Err(err) => (
                    IosSimulatorsSummary {
                        available: Vec::new(),
                        booted: Vec::new(),
                        recommended: None,
                    },
                    Some(err),
                ),
            },
            Ok(out) => (
                IosSimulatorsSummary {
                    available: Vec::new(),
                    booted: Vec::new(),
                    recommended: None,
                },
                first_non_empty_line(&out.stderr, &out.stdout)
                    .or_else(|| Some("xcrun simctl list devices available -j failed".into())),
            ),
            Err(err) => (
                IosSimulatorsSummary {
                    available: Vec::new(),
                    booted: Vec::new(),
                    recommended: None,
                },
                Some(err),
            ),
        },
        None => (
            IosSimulatorsSummary {
                available: Vec::new(),
                booted: Vec::new(),
                recommended: None,
            },
            Some("xcrun not found on PATH".into()),
        ),
    };

    report.observations.insert(
        "ios_simulators_available".into(),
        json!(simulators.available),
    );
    report
        .observations
        .insert("ios_simulators_booted".into(), json!(simulators.booted));
    report.observations.insert(
        "recommended_ios_simulator".into(),
        json!(simulators.recommended),
    );
    if let Some(err) = &simctl_error {
        report
            .observations
            .insert("ios_simctl_probe_error".into(), json!(err));
    }

    if simulators.available.is_empty() {
        report.warning(
            "prerequisites",
            "ios_simulator_runtime_missing",
            "",
            "No available iOS Simulator runtime found; install one via `xcodebuild -downloadPlatform iOS` or Xcode > Settings > Components",
            json!({
                "expected": "at least one available iOS Simulator device",
                "actual": simctl_error.unwrap_or_else(|| "0 available iOS Simulators".into()),
                "fix": "xcodebuild -downloadPlatform iOS",
            }),
        );
    }

    report.observations.insert(
        "mobile_readiness".into(),
        build_ios_readiness(&IosReadinessInputs {
            host_is_macos: true,
            ios_platform,
            python3_ok,
            xcrun_path,
            xcodebuild_path: xcodebuild_path.as_deref(),
            codesign_path,
            developer_dir: developer_dir.as_deref(),
            xcode_found,
            iphonesimulator_sdk: sim_sdk_path.as_deref(),
            iphoneos_sdk: dev_sdk_path.as_deref(),
            rust_target_installed,
            rust_channel,
            recommended_simulator: simulators.recommended.as_ref(),
        }),
    );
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

fn probe_macos_java_home() -> Option<PathBuf> {
    let bin = Path::new("/usr/libexec/java_home");
    if !bin.is_file() {
        return None;
    }
    for flag in ["17", "17+"] {
        if let Ok(out) = run_command_bounded(bin.as_os_str(), &["-v", flag], Duration::from_secs(3))
            && out.success
        {
            let trimmed = out.stdout.trim();
            if !trimmed.is_empty() {
                let path = PathBuf::from(trimmed);
                if path.is_dir() {
                    return Some(path);
                }
            }
        }
    }
    None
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

#[cfg(test)]
mod tests {
    use super::*;

    fn create_fake_sdk(root: &Path, os: HostOs, build_tools: &[&str], platforms: &[&str]) {
        for version in build_tools {
            let dir = root.join("build-tools").join(version);
            std::fs::create_dir_all(&dir).unwrap();
            for tool in ["aapt", "zipalign", "apksigner"] {
                let name = match (os, tool) {
                    (HostOs::Windows, "apksigner") => "apksigner.bat".to_string(),
                    (HostOs::Windows, other) => format!("{other}.exe"),
                    (_, other) => other.to_string(),
                };
                std::fs::write(dir.join(name), b"").unwrap();
            }
        }
        for name in platforms {
            let dir = root.join("platforms").join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("android.jar"), b"").unwrap();
        }
    }

    fn create_fake_ndk(ndk_dir: &Path, os: HostOs) {
        let clang = ndk_dir.join(ndk_clang_relative_paths(os)[0]);
        std::fs::create_dir_all(clang.parent().unwrap()).unwrap();
        std::fs::write(clang, b"").unwrap();
    }

    fn create_fake_jdk(jdk_dir: &Path, os: HostOs, version: &str) {
        let bin = jdk_dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let (java, keytool) = match os {
            HostOs::Windows => ("java.exe", "keytool.exe"),
            _ => ("java", "keytool"),
        };
        std::fs::write(bin.join(java), b"").unwrap();
        std::fs::write(bin.join(keytool), b"").unwrap();
        std::fs::write(
            jdk_dir.join("release"),
            format!("JAVA_VERSION=\"{version}\"\n"),
        )
        .unwrap();
    }

    #[test]
    fn android_sdk_ndk_jdk_auto_discovery_on_temp_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let sdk = home.join("Library/Android/sdk");
        create_fake_sdk(&sdk, HostOs::Macos, &["35.0.0", "36.1.0"], &["android-35"]);
        // Create a broken higher NDK without clang and two valid NDKs.
        std::fs::create_dir_all(sdk.join("ndk/30.0.0")).unwrap();
        create_fake_ndk(&sdk.join("ndk/27.1.12297006"), HostOs::Macos);
        create_fake_ndk(&sdk.join("ndk/29.0.14206865"), HostOs::Macos);
        std::fs::create_dir_all(sdk.join("platform-tools")).unwrap();
        std::fs::write(sdk.join("platform-tools/adb"), b"").unwrap();
        std::fs::create_dir_all(sdk.join("emulator")).unwrap();
        std::fs::write(sdk.join("emulator/emulator"), b"").unwrap();

        let jvm_dir = tmp.path().join("jvms");
        create_fake_jdk(
            &jvm_dir.join("jdk-11.jdk/Contents/Home"),
            HostOs::Macos,
            "11.0.22",
        );
        create_fake_jdk(
            &jvm_dir.join("jdk-17.jdk/Contents/Home"),
            HostOs::Macos,
            "17.0.12",
        );

        let env = AndroidDiscoveryEnv {
            host_os: Some(HostOs::Macos),
            home_dir: Some(home.clone()),
            extra_sdk_candidates: vec![sdk.clone()],
            extra_jvm_scan_dirs: vec![jvm_dir],
            isolate_system_dirs: true,
            ..Default::default()
        };

        let result = discover_android_env(&env, false, |_| None);
        assert_eq!(
            result.sdk,
            Some(DiscoveredPath {
                path: sdk.clone(),
                source: DiscoverySource::Auto,
            })
        );
        assert_eq!(
            result.ndk,
            Some(DiscoveredPath {
                path: sdk.join("ndk/29.0.14206865"),
                source: DiscoverySource::Auto,
            })
        );
        assert_eq!(result.ndk_version.as_deref(), Some("29.0.14206865"));
        assert!(result.ndk_clang.is_some());
        assert_eq!(result.build_tools.as_deref(), Some("36.1.0"));
        assert_eq!(result.platform.as_deref(), Some("android-35"));
        assert_eq!(result.adb.as_ref().unwrap().source, DiscoverySource::Auto);
        assert_eq!(
            result.emulator.as_ref().unwrap().source,
            DiscoverySource::Auto
        );

        let jdk = result.jdk.as_ref().expect("JDK 17 should be discovered");
        assert_eq!(jdk.location.source, DiscoverySource::Auto);
        assert_eq!(jdk.major_version, Some(17));
        assert!(jdk.is_valid_17_plus());
    }

    #[test]
    fn android_discovery_prefers_env_vars_and_falls_back_to_ndk_bundle() {
        let tmp = tempfile::tempdir().unwrap();
        let env_sdk = tmp.path().join("env-sdk");
        let auto_sdk = tmp.path().join("auto-sdk");
        create_fake_sdk(&env_sdk, HostOs::Linux, &["35.0.0"], &["android-35"]);
        create_fake_sdk(&auto_sdk, HostOs::Linux, &["36.0.0"], &["android-36"]);
        create_fake_ndk(&env_sdk.join("ndk-bundle"), HostOs::Linux);
        let env_jdk = tmp.path().join("jdk-21");
        create_fake_jdk(&env_jdk, HostOs::Linux, "21.0.5");

        let env = AndroidDiscoveryEnv {
            host_os: Some(HostOs::Linux),
            android_sdk_root: Some(env_sdk.clone()),
            java_home: Some(env_jdk.clone()),
            extra_sdk_candidates: vec![auto_sdk],
            isolate_system_dirs: true,
            ..Default::default()
        };

        let result = discover_android_env(&env, false, |_| None);
        assert_eq!(
            result.sdk,
            Some(DiscoveredPath {
                path: env_sdk.clone(),
                source: DiscoverySource::Env("ANDROID_SDK_ROOT"),
            })
        );
        assert_eq!(
            result.ndk,
            Some(DiscoveredPath {
                path: env_sdk.join("ndk-bundle"),
                source: DiscoverySource::Auto,
            })
        );
        let jdk = result.jdk.as_ref().unwrap();
        assert_eq!(jdk.location.source, DiscoverySource::Env("JAVA_HOME"));
        assert_eq!(jdk.major_version, Some(21));
    }

    #[test]
    fn android_standard_candidates_cover_macos_linux_and_windows() {
        let home = Path::new("/users/dev");
        let mac = standard_android_sdk_candidates(HostOs::Macos, Some(home), None);
        assert!(mac.contains(&PathBuf::from("/users/dev/Library/Android/sdk")));
        assert!(mac.contains(&PathBuf::from(
            "/opt/homebrew/share/android-commandlinetools"
        )));
        assert!(mac.contains(&PathBuf::from("/usr/local/share/android-commandlinetools")));

        let linux = standard_android_sdk_candidates(HostOs::Linux, Some(home), None);
        assert!(linux.contains(&PathBuf::from("/users/dev/Android/Sdk")));

        let local = Path::new("C:/Users/dev/AppData/Local");
        let win = standard_android_sdk_candidates(HostOs::Windows, Some(home), Some(local));
        assert!(win.contains(&local.join("Android").join("Sdk")));

        let (mac_jdks, _) = standard_jdk_candidates(HostOs::Macos, Some(home), None);
        assert!(
            mac_jdks
                .iter()
                .any(|p| p.to_string_lossy().contains("openjdk@17"))
        );
        assert!(
            mac_jdks
                .iter()
                .any(|p| p.to_string_lossy().contains("Android Studio.app"))
        );

        let (_, linux_jvm_dirs) = standard_jdk_candidates(HostOs::Linux, Some(home), None);
        assert!(linux_jvm_dirs.contains(&PathBuf::from("/usr/lib/jvm")));
    }

    #[test]
    fn java_version_parser_handles_release_files_and_cli_outputs() {
        assert_eq!(
            parse_java_major_version(
                "IMPLEMENTOR=\"Eclipse Adoptium\"\nJAVA_VERSION=\"17.0.12\"\n"
            ),
            Some(17)
        );
        assert_eq!(
            parse_java_major_version("JAVA_VERSION=\"1.8.0_402\"\n"),
            Some(8)
        );
        assert_eq!(
            parse_java_major_version("openjdk version \"21.0.4\" 2024-07-16\n"),
            Some(21)
        );
        assert_eq!(
            parse_java_major_version("openjdk 17.0.10 2024-01-16\n"),
            Some(17)
        );
        assert_eq!(parse_java_major_version("no version here"), None);
    }

    #[test]
    fn parse_simctl_devices_prefers_booted_then_newest_iphone_and_handles_empty() {
        let sample = r#"{
          "devices": {
            "com.apple.CoreSimulator.SimRuntime.watchOS-11-0": [
              {"name": "Apple Watch Series 10", "udid": "WATCH-1", "state": "Booted", "isAvailable": true}
            ],
            "com.apple.CoreSimulator.SimRuntime.iOS-18-2": [
              {"name": "iPhone 16", "udid": "IOS18-BOOTED", "state": "Booted", "isAvailable": true},
              {"name": "iPhone 16 Pro", "udid": "IOS18-OFF", "state": "Shutdown", "isAvailable": true},
              {"name": "iPhone Unavailable", "udid": "IOS18-NO", "state": "Shutdown", "isAvailable": false}
            ],
            "com.apple.CoreSimulator.SimRuntime.iOS-27-0": [
              {"name": "iPad Pro", "udid": "IOS27-IPAD", "state": "Shutdown", "isAvailable": true},
              {"name": "iPhone 18 Pro", "udid": "IOS27-IPHONE", "state": "Shutdown", "isAvailable": true}
            ]
          }
        }"#;
        let summary = parse_simctl_devices_json(sample).unwrap();
        assert_eq!(summary.available.len(), 4);
        assert_eq!(summary.booted.len(), 1);
        assert_eq!(summary.booted[0].udid, "IOS18-BOOTED");
        let rec = summary.recommended.unwrap();
        assert_eq!(rec.udid, "IOS18-BOOTED");
        assert_eq!(rec.runtime, "iOS 18.2");
        assert_eq!(rec.state, "Booted");

        // When none are booted, newest iOS iPhone wins over iPad and older iOS.
        let shutdown_only = r#"{
          "devices": {
            "com.apple.CoreSimulator.SimRuntime.iOS-18-2": [
              {"name": "iPhone 16", "udid": "OLD-IPHONE", "state": "Shutdown", "isAvailable": true}
            ],
            "com.apple.CoreSimulator.SimRuntime.iOS-27-0": [
              {"name": "iPad Air", "udid": "NEW-IPAD", "state": "Shutdown", "isAvailable": true},
              {"name": "iPhone 18 Pro", "udid": "NEW-IPHONE", "state": "Shutdown", "isAvailable": true}
            ]
          }
        }"#;
        let summary = parse_simctl_devices_json(shutdown_only).unwrap();
        assert!(summary.booted.is_empty());
        assert_eq!(summary.recommended.as_ref().unwrap().udid, "NEW-IPHONE");
        assert_eq!(summary.recommended.as_ref().unwrap().runtime, "iOS 27.0");

        // Empty devices map produces empty lists and no recommendation.
        let empty = parse_simctl_devices_json(r#"{"devices":{}}"#).unwrap();
        assert!(empty.available.is_empty());
        assert!(empty.booted.is_empty());
        assert!(empty.recommended.is_none());

        assert!(parse_simctl_devices_json("not json").is_err());
    }

    #[test]
    fn parse_adb_devices_and_emulator_avds_outputs() {
        let adb_out = "\
* daemon not running; starting now at tcp:5037
* daemon started successfully
List of devices attached
emulator-5554          device product:sdk_gphone64_arm64 model:Pixel_8 device:emu64a transport_id:1
R5CR123456A            unauthorized usb:1-1 transport_id:2
emulator-5556          offline transport_id:3
";
        let devices = parse_adb_devices_output(adb_out);
        assert_eq!(devices.len(), 3);
        assert_eq!(devices[0].serial, "emulator-5554");
        assert_eq!(devices[0].state, "device");
        assert_eq!(devices[0].model.as_deref(), Some("Pixel_8"));
        assert_eq!(devices[0].transport_id.as_deref(), Some("1"));
        assert_eq!(devices[1].state, "unauthorized");
        assert_eq!(devices[2].state, "offline");
        assert_eq!(devices.iter().filter(|d| d.state == "device").count(), 1);

        let avd_out = "\
INFO    | Storing crashdata in: /tmp/emu-crash.db
WARNING | Please update the emulator
Pixel_8_API_35
Pixel_7_API_36
";
        let avds = parse_emulator_avds_output(avd_out);
        assert_eq!(avds, vec!["Pixel_8_API_35", "Pixel_7_API_36"]);
    }

    #[test]
    fn parse_xcodebuild_version_output() {
        let parsed = parse_xcodebuild_version("Xcode 27.2\nBuild version 27B52\n").unwrap();
        assert_eq!(parsed.version, "27.2");
        assert_eq!(parsed.build.as_deref(), Some("27B52"));
        assert!(
            parse_xcodebuild_version("xcode-select: error: tool 'xcodebuild' requires Xcode")
                .is_none()
        );
    }

    #[test]
    fn readiness_and_fix_commands_reflect_missing_and_ready_states() {
        // Android: completely missing environment yields exact copy-pasteable fix commands.
        let empty_android = AndroidDiscoveryResult {
            sdk: None,
            ndk: None,
            ndk_clang: None,
            ndk_version: None,
            jdk: None,
            build_tools: None,
            platform: None,
            adb: None,
            emulator: None,
        };
        let readiness = build_android_readiness(&AndroidReadinessInputs {
            discovery: &empty_android,
            host_supported: true,
            python3_ok: true,
            rust_target_installed: false,
            rust_channel: "1.95.0",
            connected_devices: 0,
            avd_count: 0,
            os: HostOs::Macos,
        });
        assert_eq!(readiness["export_ready"], false);
        assert_eq!(readiness["run_ready"], false);
        let fixes: Vec<&str> = readiness["fix_commands"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(
            fixes
                .iter()
                .any(|c| c.contains("rustup target add aarch64-linux-android"))
        );
        assert!(fixes.iter().any(|c| {
            c.starts_with("sdkmanager ")
                && c.contains("\"platforms;android-35\"")
                && c.contains("\"build-tools;35.0.0\"")
                && c.contains("\"ndk;29.0.14206865\"")
                && c.contains("\"platform-tools\"")
        }));
        assert!(fixes.iter().any(|c| c.contains("openjdk@17")));

        // Android: everything discovered + 1 AVD => export_ready && run_ready, 0 fix_commands.
        let ready_android = AndroidDiscoveryResult {
            sdk: Some(DiscoveredPath {
                path: PathBuf::from("/sdk"),
                source: DiscoverySource::Auto,
            }),
            ndk: Some(DiscoveredPath {
                path: PathBuf::from("/sdk/ndk/29.0.14206865"),
                source: DiscoverySource::Auto,
            }),
            ndk_clang: Some(PathBuf::from("/sdk/ndk/29.0.14206865/clang")),
            ndk_version: Some("29.0.14206865".into()),
            jdk: Some(DiscoveredJdk {
                location: DiscoveredPath {
                    path: PathBuf::from("/jdk17"),
                    source: DiscoverySource::Auto,
                },
                major_version: Some(17),
                java_path: Some(PathBuf::from("/jdk17/bin/java")),
                keytool_path: Some(PathBuf::from("/jdk17/bin/keytool")),
            }),
            build_tools: Some("36.0.0".into()),
            platform: Some("android-36".into()),
            adb: Some(DiscoveredPath {
                path: PathBuf::from("/sdk/platform-tools/adb"),
                source: DiscoverySource::Auto,
            }),
            emulator: Some(DiscoveredPath {
                path: PathBuf::from("/sdk/emulator/emulator"),
                source: DiscoverySource::Auto,
            }),
        };
        let ready = build_android_readiness(&AndroidReadinessInputs {
            discovery: &ready_android,
            host_supported: true,
            python3_ok: true,
            rust_target_installed: true,
            rust_channel: "1.95.0",
            connected_devices: 0,
            avd_count: 2,
            os: HostOs::Macos,
        });
        assert_eq!(ready["export_ready"], true);
        assert_eq!(ready["run_ready"], true);
        assert!(ready["fix_commands"].as_array().unwrap().is_empty());
        assert_eq!(ready["discovered_paths"]["android_sdk"]["source"], "auto");

        // iOS: non-macOS host yields clear host guidance.
        let ios_non_mac = build_ios_readiness(&IosReadinessInputs {
            host_is_macos: false,
            ios_platform: IosPlatform::Simulator,
            python3_ok: true,
            xcrun_path: None,
            xcodebuild_path: None,
            codesign_path: None,
            developer_dir: None,
            xcode_found: false,
            iphonesimulator_sdk: None,
            iphoneos_sdk: None,
            rust_target_installed: false,
            rust_channel: "1.95.0",
            recommended_simulator: None,
        });
        assert_eq!(ios_non_mac["export_ready"], false);
        assert_eq!(ios_non_mac["run_ready"], false);
        assert!(
            ios_non_mac["fix_commands"][0]
                .as_str()
                .unwrap()
                .contains("macOS host with Xcode")
        );

        // iOS: macOS with Xcode + SDK + Rust target, no simulator => export_ready, !run_ready.
        let ios_no_sim = build_ios_readiness(&IosReadinessInputs {
            host_is_macos: true,
            ios_platform: IosPlatform::Simulator,
            python3_ok: true,
            xcrun_path: Some(Path::new("/usr/bin/xcrun")),
            xcodebuild_path: Some(Path::new("/usr/bin/xcodebuild")),
            codesign_path: Some(Path::new("/usr/bin/codesign")),
            developer_dir: Some(Path::new("/Applications/Xcode.app/Contents/Developer")),
            xcode_found: true,
            iphonesimulator_sdk: Some(Path::new("/sdk/iPhoneSimulator.sdk")),
            iphoneos_sdk: Some(Path::new("/sdk/iPhoneOS.sdk")),
            rust_target_installed: true,
            rust_channel: "1.95.0",
            recommended_simulator: None,
        });
        assert_eq!(ios_no_sim["export_ready"], true);
        assert_eq!(ios_no_sim["run_ready"], false);
        assert!(
            ios_no_sim["fix_commands"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c == "xcodebuild -downloadPlatform iOS")
        );

        // iOS: with recommended simulator => export_ready && run_ready.
        let sim = IosSimulator {
            name: "iPhone 18 Pro".into(),
            udid: "SIM-1".into(),
            runtime: "iOS 27.0".into(),
            state: "Booted".into(),
        };
        let ios_ready = build_ios_readiness(&IosReadinessInputs {
            host_is_macos: true,
            ios_platform: IosPlatform::Simulator,
            python3_ok: true,
            xcrun_path: Some(Path::new("/usr/bin/xcrun")),
            xcodebuild_path: Some(Path::new("/usr/bin/xcodebuild")),
            codesign_path: Some(Path::new("/usr/bin/codesign")),
            developer_dir: Some(Path::new("/Applications/Xcode.app/Contents/Developer")),
            xcode_found: true,
            iphonesimulator_sdk: Some(Path::new("/sdk/iPhoneSimulator.sdk")),
            iphoneos_sdk: Some(Path::new("/sdk/iPhoneOS.sdk")),
            rust_target_installed: true,
            rust_channel: "1.95.0",
            recommended_simulator: Some(&sim),
        });
        assert_eq!(ios_ready["export_ready"], true);
        assert_eq!(ios_ready["run_ready"], true);
        assert!(ios_ready["fix_commands"].as_array().unwrap().is_empty());

        // iOS Device platform requires iphoneos SDK and aarch64-apple-ios target.
        let ios_device_missing = build_ios_readiness(&IosReadinessInputs {
            host_is_macos: true,
            ios_platform: IosPlatform::Device,
            python3_ok: true,
            xcrun_path: Some(Path::new("/usr/bin/xcrun")),
            xcodebuild_path: Some(Path::new("/usr/bin/xcodebuild")),
            codesign_path: Some(Path::new("/usr/bin/codesign")),
            developer_dir: Some(Path::new("/Applications/Xcode.app/Contents/Developer")),
            xcode_found: true,
            iphonesimulator_sdk: Some(Path::new("/sdk/iPhoneSimulator.sdk")),
            iphoneos_sdk: None,
            rust_target_installed: false,
            rust_channel: "1.95.0",
            recommended_simulator: None,
        });
        assert_eq!(ios_device_missing["export_ready"], false);
        assert_eq!(ios_device_missing["ios_platform"], "device");
        let dev_fixes: Vec<&str> = ios_device_missing["fix_commands"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(
            dev_fixes
                .iter()
                .any(|c| c.contains("rustup target add aarch64-apple-ios"))
        );
        assert!(dev_fixes.contains(&"xcodebuild -downloadPlatform iOS"));
    }

    #[test]
    fn windows_android_auto_discovery_handles_exe_bat_and_cmd_extensions() {
        let tmp = tempfile::tempdir().unwrap();
        let local_app_data = tmp.path().join("AppData/Local");
        let sdk = local_app_data.join("Android/Sdk");
        create_fake_sdk(&sdk, HostOs::Windows, &["35.0.0"], &["android-35"]);
        create_fake_ndk(&sdk.join("ndk/29.0.14206865"), HostOs::Windows);
        std::fs::create_dir_all(sdk.join("platform-tools")).unwrap();
        std::fs::write(sdk.join("platform-tools/adb.exe"), b"").unwrap();
        std::fs::create_dir_all(sdk.join("emulator")).unwrap();
        std::fs::write(sdk.join("emulator/emulator.exe"), b"").unwrap();
        let pf = tmp.path().join("ProgramFiles");
        let jbr = pf.join("Android/Android Studio/jbr");
        create_fake_jdk(&jbr, HostOs::Windows, "17.0.14");

        let env = AndroidDiscoveryEnv {
            host_os: Some(HostOs::Windows),
            local_app_data: Some(local_app_data),
            program_files: Some(pf),
            extra_sdk_candidates: vec![sdk.clone()],
            extra_jdk_candidates: vec![jbr.clone()],
            isolate_system_dirs: true,
            ..Default::default()
        };
        let result = discover_android_env(&env, false, |_| None);
        assert_eq!(result.sdk.as_ref().unwrap().path, sdk);
        assert!(result.ndk_clang.is_some());
        assert_eq!(result.build_tools.as_deref(), Some("35.0.0"));
        assert_eq!(result.platform.as_deref(), Some("android-35"));
        assert!(result.adb.is_some());
        assert!(result.emulator.is_some());
        assert!(result.jdk.as_ref().unwrap().is_valid_17_plus());
    }

    #[test]
    fn prerequisites_remediation_surfaces_copy_pasteable_fix_in_normal_and_compact_modes() {
        for compact in [false, true] {
            let request = super::super::DoctorRequest {
                target: crate::export::ExportTarget::Android,
                compact,
                ..Default::default()
            };
            let mut report = Report::new(&request);
            report.finding(
                "prerequisites",
                None,
                "missing_sdk_path",
                "",
                "Required mobile SDK path is absent",
                json!({
                    "variable": "ANDROID_NDK_HOME",
                    "expected": "clang",
                    "actual": null,
                    "fix": "sdkmanager \"ndk;29.0.14206865\"",
                }),
            );
            let finished = report.finish(Path::new("/fixture")).unwrap();
            assert_eq!(
                finished["findings"][0]["remediation"]["fix"],
                "sdkmanager \"ndk;29.0.14206865\""
            );
            if compact {
                assert!(
                    finished["remediations_by_stage"]["prerequisites"]["guide"]
                        .as_str()
                        .unwrap()
                        .contains("mobile-exports.md")
                );
            }
        }
    }
}
