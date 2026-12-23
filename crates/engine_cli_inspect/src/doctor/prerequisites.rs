use super::{DoctorRequest, mobile, report::Report};
use crate::export::ExportTarget;
use serde_json::json;
use std::path::{Path, PathBuf};

/// Read-only prerequisite checks. Probes local toolchains, standard OS SDK
/// locations, and bounded device/simulator listings without installing or mutating state.
pub fn check(root: &Path, request: &DoctorRequest, report: &mut Report) {
    let host_supported = if request.target == ExportTarget::Ios && !cfg!(target_os = "macos") {
        report.finding(
            "prerequisites",
            None,
            "export_target_unavailable",
            "",
            &format!(
                "iOS exports require a macOS host with Xcode installed (current host: {})",
                std::env::consts::OS
            ),
            json!({
                "target": "ios",
                "host_os": std::env::consts::OS,
                "required_host_os": "macos",
                "cross_compilation": false,
                "fix": "Run `kiln doctor --target ios` and `kiln export --target ios` on a macOS host with Xcode installed",
            }),
        );
        false
    } else if let Err(error) = request.target.validate_host() {
        report.error("prerequisites", None, error);
        false
    } else {
        true
    };

    let cargo_ok = require_tool("cargo", report);
    let rustup_ok = require_tool("rustup", report);
    report
        .observations
        .insert("host_native".into(), host_native_info());
    // Paired web/desktop builds publish a matching Wasm artifact; native mobile
    // targets (`ios`, `android`) and zero-compile scripted projects never invoke
    // `wasm-bindgen`, so skip the Wasm prerequisite check for those targets.
    let is_scripted = engine_cli_core::is_scripted_project(root);
    let requires_wasm = !request.mobile() && !is_scripted;
    if requires_wasm && crate::toolchain::has_manifest(root) {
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

    let python3_ok = if matches!(request.target, ExportTarget::Android | ExportTarget::Ios) {
        require_tool("python3", report)
    } else {
        true
    };
    let xcrun_path = if matches!(request.target, ExportTarget::Macos | ExportTarget::Ios) {
        if request.target == ExportTarget::Ios && !cfg!(target_os = "macos") {
            None
        } else {
            require_tool_path("xcrun", report)
        }
    } else {
        None
    };
    if request.target == ExportTarget::Linux {
        report
            .observations
            .insert("linux_vulkan".into(), linux_vulkan_info());
    }
    let codesign_path = if request.target == ExportTarget::Ios && cfg!(target_os = "macos") {
        require_tool_path("codesign", report)
    } else {
        None
    };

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
    let rust_channel = crate::toolchain::prerequisites::rust_channel();
    let rustup = std::env::var_os("RUSTUP_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|p| PathBuf::from(p).join(".rustup"))
        });
    let mobile_target = match request.target {
        ExportTarget::Android => Some("aarch64-linux-android"),
        ExportTarget::Ios => Some(request.ios_platform.unwrap_or_default().triple()),
        _ => None,
    };
    let mut targets = Vec::new();
    if requires_wasm {
        targets.push("wasm32-unknown-unknown");
    }
    if let Some(target) = mobile_target {
        targets.push(target);
    }
    let mut mobile_rust_target_installed = false;
    if let Some(home) = rustup {
        let roots: Vec<_> = std::fs::read_dir(home.join("toolchains"))
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .take(64)
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(&format!("{rust_channel}-"))
            })
            .map(|e| e.path())
            .collect();
        for target in targets {
            let installed = roots
                .iter()
                .any(|p| p.join("lib/rustlib").join(target).join("lib").is_dir());
            if Some(target) == mobile_target {
                mobile_rust_target_installed = installed;
            }
            if !installed {
                let fix = mobile::rust_target_fix_command(target, rust_channel);
                report.finding(
                    "prerequisites",
                    None,
                    "rust_target_missing",
                    "",
                    "Pinned Rust target standard library is not installed",
                    json!({
                        "expected": target,
                        "toolchain": rust_channel,
                        "actual": "absent",
                        "command": ["rustup", "target", "add", target, "--toolchain", rust_channel],
                        "fix": fix,
                    }),
                );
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

    match request.target {
        ExportTarget::Android => {
            mobile::check_android(
                report,
                host_supported,
                python3_ok,
                mobile_rust_target_installed,
                rust_channel,
                find_on_path,
            );
        }
        ExportTarget::Ios => {
            mobile::check_ios(
                report,
                &mobile::IosCheckContext {
                    ios_platform: request.ios_platform.unwrap_or_default(),
                    python3_ok,
                    xcrun_path: xcrun_path.as_deref(),
                    codesign_path: codesign_path.as_deref(),
                    rust_target_installed: mobile_rust_target_installed,
                    rust_channel,
                },
                find_on_path,
            );
        }
        _ => {}
    }

    super::deadlines::check(root, request, report);
    report.passed_stage("prerequisites");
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
    require_tool_path(name, report).is_some()
}

fn require_tool_path(name: &str, report: &mut Report) -> Option<PathBuf> {
    if let Some(path) = find_on_path(name) {
        Some(path)
    } else {
        report.finding(
            "prerequisites",
            None,
            "tool_missing",
            "",
            "Required tool is absent from PATH",
            json!({"expected":name,"actual":"absent"}),
        );
        None
    }
}

fn on_path(name: &str) -> bool {
    find_on_path(name).is_some()
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths).find_map(|path| {
            let candidate = path.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
            executable(&candidate).then_some(candidate)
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
        let os = mobile::HostOs::current();
        assert_eq!(
            mobile::android_sdk_choice_for_os(Some(sdk.path()), None, None, os),
            (Some("36.1.0".into()), Some("android-36".into()))
        );
        // An explicit override wins even when it is not the highest.
        assert_eq!(
            mobile::android_sdk_choice_for_os(
                Some(sdk.path()),
                Some("35.0.0"),
                Some("android-35"),
                os,
            ),
            (Some("35.0.0".into()), Some("android-35".into()))
        );
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(
            mobile::android_sdk_choice_for_os(Some(empty.path()), None, None, os),
            (None, None)
        );
        assert_eq!(
            mobile::android_sdk_choice_for_os(None, None, None, os),
            (None, None)
        );
    }

    #[test]
    fn doctor_android_and_ios_populate_mobile_readiness_and_observations() {
        let dir = tempfile::tempdir().unwrap();

        let android_req = DoctorRequest {
            target: ExportTarget::Android,
            ..Default::default()
        };
        let mut android_report = Report::new(&android_req);
        check(dir.path(), &android_req, &mut android_report);
        assert!(android_report.observations.contains_key("android_sdk"));
        assert!(android_report.observations.contains_key("android_ndk"));
        assert!(android_report.observations.contains_key("java_home"));
        assert!(android_report.observations.contains_key("android_adb"));
        assert!(android_report.observations.contains_key("android_emulator"));
        let android_mr = android_report
            .observations
            .get("mobile_readiness")
            .expect("mobile_readiness for android");
        assert_eq!(android_mr["target"], "android");
        assert!(android_mr["export_ready"].is_boolean());
        assert!(android_mr["run_ready"].is_boolean());
        assert!(android_mr["discovered_paths"].is_object());
        assert!(android_mr["fix_commands"].is_array());

        let ios_req = DoctorRequest {
            target: ExportTarget::Ios,
            ..Default::default()
        };
        let mut ios_report = Report::new(&ios_req);
        check(dir.path(), &ios_req, &mut ios_report);
        assert!(ios_report.observations.contains_key("ios_xcode"));
        assert!(ios_report.observations.contains_key("ios_sdks"));
        assert!(
            ios_report
                .observations
                .contains_key("ios_simulators_available")
        );
        assert!(
            ios_report
                .observations
                .contains_key("ios_simulators_booted")
        );
        assert!(
            ios_report
                .observations
                .contains_key("recommended_ios_simulator")
        );
        let ios_mr = ios_report
            .observations
            .get("mobile_readiness")
            .expect("mobile_readiness for ios");
        assert_eq!(ios_mr["target"], "ios");
        assert!(ios_mr["export_ready"].is_boolean());
        assert!(ios_mr["run_ready"].is_boolean());
        assert!(ios_mr["discovered_paths"].is_object());
        assert!(ios_mr["fix_commands"].is_array());

        // Non-mobile targets do not emit mobile_readiness.
        let web_req = DoctorRequest::default();
        let mut web_report = Report::new(&web_req);
        check(dir.path(), &web_req, &mut web_report);
        assert!(!web_report.observations.contains_key("mobile_readiness"));
    }

    #[test]
    fn mobile_doctor_does_not_require_wasm_bindgen_or_wasm32_target() {
        let dir = tempfile::tempdir().unwrap();
        let sdk = dir.path().join("sdk");
        std::fs::create_dir_all(sdk.join("crates")).unwrap();
        std::fs::create_dir_all(dir.path().join("game")).unwrap();
        std::fs::write(
            dir.path().join("engine.toml"),
            "format_version = 1\nname = \"Mobile Game\"\nentry_scene = \"main.scene.json\"\ngame_crate = \"game\"\nengine_path = \"sdk\"\n",
        )
        .unwrap();
        for target in [ExportTarget::Ios, ExportTarget::Android] {
            let req = DoctorRequest {
                target,
                ..Default::default()
            };
            let mut report = Report::new(&req);
            check(dir.path(), &req, &mut report);
            assert!(
                !report.observations.contains_key("wasm_bindgen"),
                "mobile target {target:?} should not require wasm-bindgen"
            );
            let codes: Vec<&str> = report.findings.iter().map(|f| f.code.as_str()).collect();
            assert!(
                !report.findings.iter().any(|f| f.code == "bindgen_missing"
                    || (f.code == "rust_target_missing"
                        && f.details["expected"] == "wasm32-unknown-unknown")),
                "mobile target {target:?} unexpectedly emitted Wasm findings: {codes:?}"
            );
        }
    }
}
