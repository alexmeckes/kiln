use super::{DoctorRequest, Report};
use crate::export::ExportTarget;
use serde_json::json;
use std::path::{Path, PathBuf};

/// Presence probes only. Do not execute arbitrary PATH tools or start a package
/// manager during a read-only check; version and device usability need acceptance.
pub(super) fn check(root: &Path, request: &DoctorRequest, report: &mut Report) {
    if let Err(error) = request.target.validate_host() {
        report.error("prerequisites", None, error);
    }
    for name in ["cargo", "rustup"] {
        require_tool(name, report);
    }
    // All current independent builds publish a matching Wasm artifact, even
    // when the eventual export host is native. Probe presence without executing.
    if crate::toolchain::has_manifest(root) {
        match crate::toolchain::manifest(root) {
            Ok((_, manifest)) => {
                let path = crate::toolchain::prerequisites::bindgen_path(&manifest);
                if !executable(&path) {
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
    if request.target == ExportTarget::Ios {
        require_tool("codesign", report);
    }
    if request.target == ExportTarget::Android {
        for (variable, suffix) in [
            ("ANDROID_HOME", "platforms/android-35/android.jar"),
            ("ANDROID_HOME", "build-tools/35.0.0/aapt"),
            ("ANDROID_HOME", "build-tools/35.0.0/zipalign"),
            ("ANDROID_HOME", "build-tools/35.0.0/apksigner"),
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
    match fs2::available_space(root) {
        Ok(bytes) if bytes < 12 * 1024 * 1024 * 1024 => report.finding(
            "prerequisites",
            None,
            "build_storage_low",
            "",
            "Less than 12 GiB free for build headroom",
            json!({"expected_minimum_bytes":12u64*1024*1024*1024,"actual":bytes}),
        ),
        Ok(bytes) => {
            report
                .observations
                .insert("free_disk_bytes".into(), json!(bytes));
        }
        Err(error) => report.finding(
            "prerequisites",
            None,
            "disk_space_unknown",
            "",
            &error.to_string(),
            json!({}),
        ),
    }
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
    report.passed_stage("prerequisites");
}
fn require_tool(name: &str, report: &mut Report) {
    if !on_path(name) {
        report.finding(
            "prerequisites",
            None,
            "tool_missing",
            "",
            "Required tool is absent from PATH",
            json!({"expected":name,"actual":"absent"}),
        );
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
