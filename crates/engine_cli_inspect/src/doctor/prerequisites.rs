use super::{DoctorRequest, report::Report};
use crate::export::ExportTarget;
use serde_json::json;
use std::path::{Path, PathBuf};

/// Presence probes only. Do not execute arbitrary PATH tools or start a package
/// manager during a read-only check; version and device usability need acceptance.
pub fn check(root: &Path, request: &DoctorRequest, report: &mut Report) {
    if let Err(error) = request.target.validate_host() {
        report.error("prerequisites", None, error);
    }
    let cargo_ok = require_tool("cargo", report);
    let rustup_ok = require_tool("rustup", report);
    report
        .observations
        .insert("host_native".into(), host_native_info());
    // All current paired builds publish a matching Wasm artifact, even when the
    // eventual export host is native. Probe presence without executing.
    if crate::toolchain::has_manifest(root) {
        match crate::toolchain::manifest(root) {
            Ok((_, manifest)) => {
                let probe = crate::toolchain::prerequisites::probe_bindgen(&manifest);
                let found = probe["found"] == true;
                report.observations.insert("wasm_bindgen".into(), probe);
                if !found {
                    report.error(
                        "prerequisites",
                        None,
                        crate::toolchain::prerequisites::bindgen_missing(
                            &manifest,
                            "missing or not executable",
                        ),
                    );
                }
            }
            Err(error) => report.error("prerequisites", None, error),
        }
    }
    if matches!(request.target, ExportTarget::Android | ExportTarget::Ios) {
        require_tool("python3", report);
    }
    if matches!(request.target, ExportTarget::Macos | ExportTarget::Ios) {
        require_tool("xcrun", report);
    }
    if request.target == ExportTarget::Linux {
        report
            .observations
            .insert("linux_vulkan".into(), linux_vulkan_info());
    }
    if request.target == ExportTarget::Ios {
        require_tool("codesign", report);
    }
    if request.target == ExportTarget::Android {
        let (build_tools, platform) = android_sdk_choice(
            std::env::var_os("ANDROID_HOME")
                .map(PathBuf::from)
                .as_deref(),
            std::env::var("ENGINE_ANDROID_BUILD_TOOLS").ok().as_deref(),
            std::env::var("ENGINE_ANDROID_PLATFORM").ok().as_deref(),
        );
        // A missing choice is reported against the minimum the packager accepts.
        let build_tools = build_tools.unwrap_or_else(|| ANDROID_MIN_BUILD_TOOLS.into());
        let platform = platform.unwrap_or_else(|| format!("android-{ANDROID_MIN_PLATFORM}"));
        report
            .observations
            .insert("android_build_tools".into(), json!(build_tools));
        report
            .observations
            .insert("android_platform".into(), json!(platform));
        let (jar, aapt) = (
            format!("platforms/{platform}/android.jar"),
            format!("build-tools/{build_tools}/aapt"),
        );
        let (zipalign, apksigner) = (
            format!("build-tools/{build_tools}/zipalign"),
            format!("build-tools/{build_tools}/apksigner"),
        );
        for (variable, suffix) in [
            ("ANDROID_HOME", jar.as_str()),
            ("ANDROID_HOME", aapt.as_str()),
            ("ANDROID_HOME", zipalign.as_str()),
            ("ANDROID_HOME", apksigner.as_str()),
            (
                "ANDROID_NDK_HOME",
                if cfg!(target_os = "macos") {
                    "toolchains/llvm/prebuilt/darwin-x86_64/bin/aarch64-linux-android26-clang"
                } else {
                    "toolchains/llvm/prebuilt/linux-x86_64/bin/aarch64-linux-android26-clang"
                },
            ),
            ("JAVA_HOME", "bin/java"),
            ("JAVA_HOME", "bin/keytool"),
        ] {
            let path = std::env::var_os(variable)
                .map(PathBuf::from)
                .map(|p| p.join(suffix));
            if !path.as_ref().is_some_and(|p| p.is_file()) {
                report.finding(
                    "prerequisites",
                    None,
                    "missing_sdk_path",
                    "",
                    "Required mobile SDK path is absent",
                    json!({"variable":variable,"expected":suffix,"actual":path}),
                );
            }
        }
    }
    let disk_ok = match fs2::available_space(root) {
        Ok(bytes) if bytes < 12 * 1024 * 1024 * 1024 => {
            report.finding(
                "prerequisites",
                None,
                "build_storage_low",
                "",
                "Less than 12 GiB free for build headroom",
                json!({"expected_minimum_bytes":12u64*1024*1024*1024,"actual":bytes}),
            );
            false
        }
        Ok(bytes) => {
            report
                .observations
                .insert("free_disk_bytes".into(), json!(bytes));
            true
        }
        Err(error) => {
            report.finding(
                "prerequisites",
                None,
                "disk_space_unknown",
                "",
                &error.to_string(),
                json!({}),
            );
            false
        }
    };
    report.observations.insert(
        "native_only_ready".into(),
        json!({
            "ready": cargo_ok && rustup_ok && disk_ok,
            "cargo": cargo_ok,
            "rustup": rustup_ok,
            "disk_headroom": disk_ok,
            "note": "Native-only iteration (`engine build --profile dev --native-only`, `engine feedback`, `engine test --rust-only`) does not require wasm-bindgen or wasm32-unknown-unknown."
        }),
    );
    // Read installed pinned toolchain files rather than invoking rustup (which
    // could download a toolchain). A custom RUSTUP_HOME is respected.
    let rustup = std::env::var_os("RUSTUP_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|p| PathBuf::from(p).join(".rustup"))
        });
    let mut targets = vec!["wasm32-unknown-unknown"];
    match request.target {
        ExportTarget::Android => targets.push("aarch64-linux-android"),
        ExportTarget::Ios => targets.push(request.ios_platform.unwrap_or_default().triple()),
        _ => {}
    }
    if let Some(home) = rustup {
        let roots: Vec<_> = std::fs::read_dir(home.join("toolchains"))
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .take(64)
            .filter(|e| {
                e.file_name().to_string_lossy().starts_with(&format!(
                    "{}-",
                    crate::toolchain::prerequisites::rust_channel()
                ))
            })
            .map(|e| e.path())
            .collect();
        for target in targets {
            if !roots
                .iter()
                .any(|p| p.join("lib/rustlib").join(target).join("lib").is_dir())
            {
                report.finding("prerequisites",None,"rust_target_missing","","Pinned Rust target standard library is not installed",json!({"expected":target,"toolchain":crate::toolchain::prerequisites::rust_channel(),"actual":"absent","command":["rustup","target","add",target,"--toolchain",crate::toolchain::prerequisites::rust_channel()]}));
            }
        }
    } else {
        report.finding(
            "prerequisites",
            None,
            "rustup_home_unknown",
            "",
            "Cannot locate the installed pinned Rust targets",
            json!({"expected":"RUSTUP_HOME or HOME"}),
        );
    }
    super::deadlines::check(root, request, report);
    report.passed_stage("prerequisites");
}
/// Lowest Android build-tools and platform the packager accepts (`targetSdkVersion` 35).
const ANDROID_MIN_BUILD_TOOLS: &str = "35.0.0";
const ANDROID_MIN_PLATFORM: u64 = 35;

/// `36.1.0` becomes `[36, 1, 0]`; anything with a non-numeric part (`36.0.0-rc1`) is not a release.
fn version_key(name: &str) -> Option<Vec<u64>> {
    name.split('.')
        .map(|part| {
            (!part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
                .then(|| part.parse().ok())
                .flatten()
        })
        .collect()
}

/// Highest numerically named child of `dir` (after `prefix`) at or above `minimum` that satisfies `usable`.
fn highest_installed(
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

/// The build-tools and platform directory names to use, by the rule `scripts/mobile/android_sdk.py`
/// follows: the `ENGINE_ANDROID_BUILD_TOOLS` / `ENGINE_ANDROID_PLATFORM` override when set, else
/// the highest installed `build-tools/<v>` (v >= 35.0.0 with aapt, zipalign and apksigner) and
/// `platforms/android-<n>` (n >= 35 with android.jar). `None` means nothing qualifies.
fn android_sdk_choice(
    sdk: Option<&Path>,
    build_tools: Option<&str>,
    platform: Option<&str>,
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
                    .all(|tool| dir.join(tool).is_file())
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
fn host_native_info() -> serde_json::Value {
    let desktop_backend = if cfg!(target_os = "windows") {
        "Dx12"
    } else if cfg!(target_os = "macos") {
        "Metal"
    } else if cfg!(target_os = "linux") {
        "Vulkan"
    } else {
        "unsupported"
    };
    let window_system = if cfg!(target_os = "windows") {
        "Win32"
    } else if cfg!(target_os = "macos") {
        "Cocoa"
    } else if cfg!(target_os = "linux") {
        "XDG"
    } else {
        "unknown"
    };
    let mut info = json!({
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "desktop_backend": desktop_backend,
        "window_system": window_system,
        "native_player_supported": cfg!(any(target_os = "windows", target_os = "macos", target_os = "linux")),
    });
    if cfg!(target_os = "linux") {
        let display_env = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            "wayland"
        } else if std::env::var_os("DISPLAY").is_some() {
            "x11"
        } else {
            "unset"
        };
        info["display_env"] = json!(display_env);
    }
    info
}

fn linux_vulkan_info() -> serde_json::Value {
    let icd_dirs = ["/usr/share/vulkan/icd.d", "/etc/vulkan/icd.d"];
    let icd_files: Vec<String> = icd_dirs
        .iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flat_map(|entries| entries.filter_map(Result::ok))
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.ends_with(".json").then_some(name)
        })
        .collect();
    let display_env = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        "wayland"
    } else if std::env::var_os("DISPLAY").is_some() {
        "x11"
    } else {
        "unset"
    };
    json!({
        "backend": "Vulkan",
        "window_system": "XDG",
        "host_matches_linux": cfg!(target_os = "linux"),
        "vulkaninfo_on_path": on_path("vulkaninfo"),
        "vk_icd_filenames_set": std::env::var_os("VK_ICD_FILENAMES").is_some_and(|v| !v.is_empty()),
        "icd_manifest_count": icd_files.len(),
        "display_env": display_env,
    })
}

fn require_tool(name: &str, report: &mut Report) -> bool {
    if !on_path(name) {
        report.finding(
            "prerequisites",
            None,
            "tool_missing",
            "",
            "Required tool is absent from PATH",
            json!({"expected":name,"actual":"absent"}),
        );
        false
    } else {
        true
    }
}
fn on_path(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|path| {
            let path = path.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
            executable(&path)
        })
    })
}
fn executable(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn install(sdk: &Path, tools: &[&str], platforms: &[&str]) {
        for version in tools {
            let dir = sdk.join("build-tools").join(version);
            std::fs::create_dir_all(&dir).unwrap();
            for tool in ["aapt", "zipalign", "apksigner"] {
                std::fs::write(dir.join(tool), b"").unwrap();
            }
        }
        for name in platforms {
            let dir = sdk.join("platforms").join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("android.jar"), b"").unwrap();
        }
    }

    #[test]
    fn android_sdk_choice_prefers_the_highest_installed_release() {
        let sdk = tempfile::tempdir().unwrap();
        install(
            sdk.path(),
            &["35.0.0", "36.1.0"],
            &["android-35", "android-36"],
        );
        // Below the minimum, unfinished, or missing tools never qualify.
        install(
            sdk.path(),
            &["34.0.0", "37.0.0-rc1"],
            &["android-34", "android-VanillaIceCream"],
        );
        std::fs::create_dir_all(sdk.path().join("build-tools/38.0.0")).unwrap();
        assert_eq!(
            android_sdk_choice(Some(sdk.path()), None, None),
            (Some("36.1.0".into()), Some("android-36".into()))
        );
        // An explicit override wins even when it is not the highest.
        assert_eq!(
            android_sdk_choice(Some(sdk.path()), Some("35.0.0"), Some("android-35")),
            (Some("35.0.0".into()), Some("android-35".into()))
        );
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(
            android_sdk_choice(Some(empty.path()), None, None),
            (None, None)
        );
        assert_eq!(android_sdk_choice(None, None, None), (None, None));
    }
}
