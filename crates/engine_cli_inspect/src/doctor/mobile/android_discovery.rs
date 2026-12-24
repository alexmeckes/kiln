//! Android SDK, NDK, JDK, `adb`, and emulator discovery.

use super::{
    DiscoveredPath, DiscoverySource, HostOs, highest_installed, non_empty_env_path,
    non_empty_env_string, run_command_bounded, version_key,
};
use std::{
    collections::BTreeSet,
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};

/// Lowest Android build-tools and platform the packager accepts (`targetSdkVersion` 35).
pub(in crate::doctor) const ANDROID_MIN_BUILD_TOOLS: &str = "35.0.0";
pub(in crate::doctor) const ANDROID_MIN_PLATFORM: u64 = 35;
pub(in crate::doctor) const ANDROID_RECOMMENDED_NDK: &str = "29.0.14206865";
pub(in crate::doctor) const ANDROID_MIN_JDK_MAJOR: u32 = 17;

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

    pub(super) fn os(&self) -> HostOs {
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

pub(in crate::doctor) fn android_build_tool_path(
    dir: &Path,
    name: &str,
    os: HostOs,
) -> Option<PathBuf> {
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
pub(in crate::doctor) fn android_sdk_choice_for_os(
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
