//! Zero-config discovery of Android SDK (`ANDROID_HOME`), Android NDK
//! (`ANDROID_NDK_HOME`), and JDK 17+ (`JAVA_HOME`).
//!
//! Explicit environment variables always take precedence; when unset or empty,
//! standard OS install locations are inspected.
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// Where a resolved toolchain path came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EnvSource {
    EnvVar(&'static str),
    AutoDiscovered,
}

/// A resolved toolchain directory and how it was discovered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedPath {
    pub path: PathBuf,
    pub source: EnvSource,
}

/// Combined Android build/verify toolchain paths.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AndroidEnv {
    pub android_home: Option<ResolvedPath>,
    pub android_ndk_home: Option<ResolvedPath>,
    pub java_home: Option<ResolvedPath>,
}

/// Discovers `ANDROID_HOME`, `ANDROID_NDK_HOME`, and `JAVA_HOME` in one pass.
pub fn discover() -> AndroidEnv {
    let android_home = resolve_android_home();
    let android_ndk_home = resolve_android_ndk_home(
        android_home
            .as_ref()
            .map(|resolved| resolved.path.as_path()),
    );
    let java_home = resolve_java_home();
    AndroidEnv {
        android_home,
        android_ndk_home,
        java_home,
    }
}

/// Returns the resolved Android SDK directory (`ANDROID_HOME`), if available.
pub fn android_home() -> Option<PathBuf> {
    resolve_android_home().map(|resolved| resolved.path)
}

/// Returns the resolved Android NDK directory (`ANDROID_NDK_HOME`), if available.
pub fn android_ndk_home() -> Option<PathBuf> {
    let sdk = android_home();
    resolve_android_ndk_home(sdk.as_deref()).map(|resolved| resolved.path)
}

/// Returns the resolved JDK 17+ directory (`JAVA_HOME`), if available.
pub fn java_home() -> Option<PathBuf> {
    resolve_java_home().map(|resolved| resolved.path)
}

/// Resolves the Android SDK directory, checking explicit env vars first and then
/// standard OS install locations.
pub fn resolve_android_home() -> Option<ResolvedPath> {
    resolve_android_home_with(
        |name| std::env::var_os(name),
        home_dir().as_deref(),
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .as_deref(),
        std::env::consts::OS,
    )
}

/// Resolves the Android NDK directory, checking explicit env vars first and then
/// `<sdk>/ndk/<version>` (preferring `29.*`, else highest valid semver containing
/// `toolchains/llvm/prebuilt`) and `<sdk>/ndk-bundle`.
pub fn resolve_android_ndk_home(sdk: Option<&Path>) -> Option<ResolvedPath> {
    resolve_android_ndk_home_with(|name| std::env::var_os(name), sdk)
}

/// Resolves JDK 17+, checking `JAVA_HOME` first and then standard OS locations.
pub fn resolve_java_home() -> Option<ResolvedPath> {
    resolve_java_home_with(
        |name| std::env::var_os(name),
        probe_macos_java_home,
        &java_home_candidates(std::env::consts::OS),
        linux_jvm_dir(std::env::consts::OS),
    )
}

fn non_empty_env(get_env: &impl Fn(&str) -> Option<OsString>, name: &str) -> Option<PathBuf> {
    get_env(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn android_home_candidates(
    home: Option<&Path>,
    local_app_data: Option<&Path>,
    target_os: &str,
) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    match target_os {
        "macos" => {
            if let Some(home) = home {
                candidates.push(home.join("Library/Android/sdk"));
            }
            candidates.push(PathBuf::from(
                "/opt/homebrew/share/android-commandlinetools",
            ));
            candidates.push(PathBuf::from("/usr/local/share/android-commandlinetools"));
        }
        "linux" => {
            if let Some(home) = home {
                candidates.push(home.join("Android/Sdk"));
            }
            candidates.push(PathBuf::from(
                "/opt/homebrew/share/android-commandlinetools",
            ));
            candidates.push(PathBuf::from("/usr/local/share/android-commandlinetools"));
        }
        "windows" => {
            if let Some(local) = local_app_data {
                candidates.push(local.join("Android").join("Sdk"));
            }
            if let Some(home) = home {
                candidates.push(
                    home.join("AppData")
                        .join("Local")
                        .join("Android")
                        .join("Sdk"),
                );
            }
        }
        _ => {
            if let Some(home) = home {
                candidates.push(home.join("Android/Sdk"));
            }
        }
    }
    candidates
}

fn resolve_android_home_with(
    get_env: impl Fn(&str) -> Option<OsString>,
    home: Option<&Path>,
    local_app_data: Option<&Path>,
    target_os: &str,
) -> Option<ResolvedPath> {
    for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(path) = non_empty_env(&get_env, var) {
            return Some(ResolvedPath {
                path,
                source: EnvSource::EnvVar(var),
            });
        }
    }
    for candidate in android_home_candidates(home, local_app_data, target_os) {
        if candidate.is_dir() {
            return Some(ResolvedPath {
                path: candidate,
                source: EnvSource::AutoDiscovered,
            });
        }
    }
    None
}

fn has_ndk_prebuilt(ndk_dir: &Path) -> bool {
    ndk_dir.join("toolchains/llvm/prebuilt").is_dir()
}

fn parse_semver_key(name: &str) -> Option<Vec<u64>> {
    let base = name.split('-').next().unwrap_or(name);
    let mut parts = Vec::new();
    for segment in base.split('.') {
        if segment.is_empty() {
            return None;
        }
        parts.push(segment.parse::<u64>().ok()?);
    }
    (!parts.is_empty()).then_some(parts)
}

fn select_ndk_under_sdk(sdk: &Path) -> Option<PathBuf> {
    let ndk_root = sdk.join("ndk");
    if let Ok(entries) = fs::read_dir(&ndk_root) {
        let mut preferred_29: Vec<(Vec<u64>, PathBuf)> = Vec::new();
        let mut others: Vec<(Vec<u64>, PathBuf)> = Vec::new();
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if !path.is_dir() || !has_ndk_prebuilt(&path) {
                continue;
            }
            let name = entry.file_name();
            let Some(version) = parse_semver_key(&name.to_string_lossy()) else {
                continue;
            };
            if version.first() == Some(&29) {
                preferred_29.push((version, path));
            } else {
                others.push((version, path));
            }
        }
        preferred_29.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        if let Some((_, best)) = preferred_29.pop() {
            return Some(best);
        }
        others.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        if let Some((_, best)) = others.pop() {
            return Some(best);
        }
    }
    let bundle = sdk.join("ndk-bundle");
    if bundle.is_dir() && has_ndk_prebuilt(&bundle) {
        return Some(bundle);
    }
    None
}

fn resolve_android_ndk_home_with(
    get_env: impl Fn(&str) -> Option<OsString>,
    sdk: Option<&Path>,
) -> Option<ResolvedPath> {
    for var in ["ANDROID_NDK_HOME", "ANDROID_NDK_ROOT"] {
        if let Some(path) = non_empty_env(&get_env, var) {
            return Some(ResolvedPath {
                path,
                source: EnvSource::EnvVar(var),
            });
        }
    }
    let sdk = sdk?;
    select_ndk_under_sdk(sdk).map(|path| ResolvedPath {
        path,
        source: EnvSource::AutoDiscovered,
    })
}

fn is_valid_jdk_home(path: &Path) -> bool {
    path.join("bin/java").is_file()
        || path.join("bin/java.exe").is_file()
        || path.join("bin/keytool").is_file()
        || path.join("bin/keytool.exe").is_file()
}

fn probe_macos_java_home() -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    for version in ["17", "17+"] {
        let Ok(output) = Command::new("/usr/libexec/java_home")
            .args(["-v", version])
            .output()
        else {
            return None;
        };
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                let candidate = PathBuf::from(trimmed);
                if is_valid_jdk_home(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn java_home_candidates(target_os: &str) -> Vec<PathBuf> {
    match target_os {
        "macos" => vec![
            PathBuf::from("/opt/homebrew/opt/openjdk@17/libexec/openjdk.jdk/Contents/Home"),
            PathBuf::from("/usr/local/opt/openjdk@17/libexec/openjdk.jdk/Contents/Home"),
            PathBuf::from("/Applications/Android Studio.app/Contents/jbr/Contents/Home"),
        ],
        "windows" => {
            let mut out = Vec::new();
            if let Some(pf) = std::env::var_os("ProgramFiles").filter(|v| !v.is_empty()) {
                out.push(
                    PathBuf::from(pf)
                        .join("Android")
                        .join("Android Studio")
                        .join("jbr"),
                );
            }
            out
        }
        _ => Vec::new(),
    }
}

fn linux_jvm_dir(target_os: &str) -> Option<&'static Path> {
    (target_os == "linux").then(|| Path::new("/usr/lib/jvm"))
}

fn discover_linux_jdk(jvm_root: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(jvm_root).ok()?;
    let mut openjdk17: Vec<PathBuf> = Vec::new();
    let mut other_17_plus: Vec<PathBuf> = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if !path.is_dir() || !is_valid_jdk_home(&path) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("java-17-openjdk") {
            openjdk17.push(path);
        } else if name.starts_with("java-21-openjdk") || name.starts_with("temurin-17") {
            other_17_plus.push(path);
        }
    }
    openjdk17.sort();
    if let Some(best) = openjdk17.pop() {
        return Some(best);
    }
    other_17_plus.sort();
    other_17_plus.pop()
}

fn resolve_java_home_with(
    get_env: impl Fn(&str) -> Option<OsString>,
    macos_probe: impl FnOnce() -> Option<PathBuf>,
    candidates: &[PathBuf],
    linux_jvm_root: Option<&Path>,
) -> Option<ResolvedPath> {
    if let Some(path) = non_empty_env(&get_env, "JAVA_HOME") {
        return Some(ResolvedPath {
            path,
            source: EnvSource::EnvVar("JAVA_HOME"),
        });
    }
    if let Some(path) = macos_probe()
        && is_valid_jdk_home(&path)
    {
        return Some(ResolvedPath {
            path,
            source: EnvSource::AutoDiscovered,
        });
    }
    for candidate in candidates {
        if is_valid_jdk_home(candidate) {
            return Some(ResolvedPath {
                path: candidate.clone(),
                source: EnvSource::AutoDiscovered,
            });
        }
    }
    if let Some(jvm_root) = linux_jvm_root
        && let Some(path) = discover_linux_jdk(jvm_root)
    {
        return Some(ResolvedPath {
            path,
            source: EnvSource::AutoDiscovered,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_ndk(sdk: &Path, rel: &str, with_prebuilt: bool) -> PathBuf {
        let dir = sdk.join(rel);
        fs::create_dir_all(&dir).unwrap();
        if with_prebuilt {
            fs::create_dir_all(dir.join("toolchains/llvm/prebuilt")).unwrap();
        }
        dir
    }

    fn mk_jdk(dir: &Path) -> PathBuf {
        fs::create_dir_all(dir.join("bin")).unwrap();
        fs::write(dir.join("bin/java"), b"#!/bin/sh\n").unwrap();
        fs::write(dir.join("bin/keytool"), b"#!/bin/sh\n").unwrap();
        dir.to_path_buf()
    }

    #[test]
    fn android_home_prefers_explicit_env_vars_before_standard_os_paths() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let mac_sdk = home.join("Library/Android/sdk");
        fs::create_dir_all(&mac_sdk).unwrap();

        let explicit = resolve_android_home_with(
            |name| (name == "ANDROID_HOME").then(|| OsString::from("/custom/android-sdk")),
            Some(&home),
            None,
            "macos",
        )
        .unwrap();
        assert_eq!(explicit.path, PathBuf::from("/custom/android-sdk"));
        assert_eq!(explicit.source, EnvSource::EnvVar("ANDROID_HOME"));

        let sdk_root = resolve_android_home_with(
            |name| (name == "ANDROID_SDK_ROOT").then(|| OsString::from("/custom/sdk-root")),
            Some(&home),
            None,
            "macos",
        )
        .unwrap();
        assert_eq!(sdk_root.path, PathBuf::from("/custom/sdk-root"));
        assert_eq!(sdk_root.source, EnvSource::EnvVar("ANDROID_SDK_ROOT"));

        let discovered_mac =
            resolve_android_home_with(|_| None, Some(&home), None, "macos").unwrap();
        assert_eq!(discovered_mac.path, mac_sdk);
        assert_eq!(discovered_mac.source, EnvSource::AutoDiscovered);

        let linux_sdk = home.join("Android/Sdk");
        fs::create_dir_all(&linux_sdk).unwrap();
        let discovered_linux =
            resolve_android_home_with(|_| None, Some(&home), None, "linux").unwrap();
        assert_eq!(discovered_linux.path, linux_sdk);
        assert_eq!(discovered_linux.source, EnvSource::AutoDiscovered);

        let local_app = temp.path().join("LocalAppData");
        let win_sdk = local_app.join("Android").join("Sdk");
        fs::create_dir_all(&win_sdk).unwrap();
        let discovered_win =
            resolve_android_home_with(|_| None, Some(&home), Some(&local_app), "windows").unwrap();
        assert_eq!(discovered_win.path, win_sdk);
        assert_eq!(discovered_win.source, EnvSource::AutoDiscovered);
    }

    #[test]
    fn android_ndk_discovery_prefers_env_then_29_then_highest_semver_then_ndk_bundle() {
        let temp = tempfile::tempdir().unwrap();
        let sdk = temp.path().join("sdk");
        let v27 = mk_ndk(&sdk, "ndk/27.2.12479018", true);
        let v29_a = mk_ndk(&sdk, "ndk/29.0.13113456", true);
        let v29_b = mk_ndk(&sdk, "ndk/29.1.14206865", true);
        let _v29_broken = mk_ndk(&sdk, "ndk/29.9.99999999", false);
        let v30 = mk_ndk(&sdk, "ndk/30.0.1", true);

        // Explicit env vars win first.
        let explicit = resolve_android_ndk_home_with(
            |name| (name == "ANDROID_NDK_HOME").then(|| OsString::from("/explicit/ndk")),
            Some(&sdk),
        )
        .unwrap();
        assert_eq!(explicit.path, PathBuf::from("/explicit/ndk"));
        assert_eq!(explicit.source, EnvSource::EnvVar("ANDROID_NDK_HOME"));

        let root_var = resolve_android_ndk_home_with(
            |name| (name == "ANDROID_NDK_ROOT").then(|| OsString::from("/explicit/ndk-root")),
            Some(&sdk),
        )
        .unwrap();
        assert_eq!(root_var.path, PathBuf::from("/explicit/ndk-root"));
        assert_eq!(root_var.source, EnvSource::EnvVar("ANDROID_NDK_ROOT"));

        // Auto-discovery picks highest valid 29.* with toolchains/llvm/prebuilt.
        let best_29 = resolve_android_ndk_home_with(|_| None, Some(&sdk)).unwrap();
        assert_eq!(best_29.path, v29_b);
        assert_eq!(best_29.source, EnvSource::AutoDiscovered);

        // Without 29.*, picks highest valid semver (30.0.1 over 27.2.*).
        fs::remove_dir_all(&v29_a).unwrap();
        fs::remove_dir_all(&v29_b).unwrap();
        let best_semver = resolve_android_ndk_home_with(|_| None, Some(&sdk)).unwrap();
        assert_eq!(best_semver.path, v30);

        // Without ndk/*, falls back to ndk-bundle.
        fs::remove_dir_all(&v27).unwrap();
        fs::remove_dir_all(&v30).unwrap();
        assert!(resolve_android_ndk_home_with(|_| None, Some(&sdk)).is_none());
        let bundle = mk_ndk(&sdk, "ndk-bundle", true);
        let fallback = resolve_android_ndk_home_with(|_| None, Some(&sdk)).unwrap();
        assert_eq!(fallback.path, bundle);
        assert_eq!(fallback.source, EnvSource::AutoDiscovered);
    }

    #[test]
    fn java_home_discovery_prefers_env_then_macos_probe_then_candidates_then_linux_jvm() {
        let temp = tempfile::tempdir().unwrap();
        let probed = mk_jdk(&temp.path().join("probed-jdk"));
        let brew = mk_jdk(&temp.path().join("brew-jdk"));
        let jvm = temp.path().join("jvm");
        let linux_17 = mk_jdk(&jvm.join("java-17-openjdk-amd64"));
        let _linux_21 = mk_jdk(&jvm.join("java-21-openjdk-amd64"));

        // 1. Explicit JAVA_HOME always wins.
        let explicit = resolve_java_home_with(
            |name| (name == "JAVA_HOME").then(|| OsString::from("/explicit/jdk")),
            || Some(probed.clone()),
            std::slice::from_ref(&brew),
            Some(&jvm),
        )
        .unwrap();
        assert_eq!(explicit.path, PathBuf::from("/explicit/jdk"));
        assert_eq!(explicit.source, EnvSource::EnvVar("JAVA_HOME"));

        // 2. macOS java_home probe wins when JAVA_HOME unset.
        let from_probe = resolve_java_home_with(
            |_| None,
            || Some(probed.clone()),
            std::slice::from_ref(&brew),
            Some(&jvm),
        )
        .unwrap();
        assert_eq!(from_probe.path, probed);
        assert_eq!(from_probe.source, EnvSource::AutoDiscovered);

        // 3. Static candidate path wins when probe returns None.
        let from_candidate =
            resolve_java_home_with(|_| None, || None, std::slice::from_ref(&brew), Some(&jvm))
                .unwrap();
        assert_eq!(from_candidate.path, brew);

        // 4. Linux /usr/lib/jvm/java-17-openjdk* fallback when candidates absent.
        let from_linux = resolve_java_home_with(|_| None, || None, &[], Some(&jvm)).unwrap();
        assert_eq!(from_linux.path, linux_17);
        assert_eq!(from_linux.source, EnvSource::AutoDiscovered);
    }
}
