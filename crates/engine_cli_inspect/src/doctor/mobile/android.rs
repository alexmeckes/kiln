//! Android prerequisite checks, bounded `adb`/`emulator` probes, and readiness reporting.

use super::{
    ANDROID_MIN_BUILD_TOOLS, ANDROID_MIN_JDK_MAJOR, ANDROID_MIN_PLATFORM, ANDROID_RECOMMENDED_NDK,
    AndroidDiscoveryEnv, AndroidDiscoveryResult, DiscoveredJdk, DiscoveredPath, HostOs,
    MAX_DEVICES_REPORTED, PROBE_TIMEOUT, android_build_tool_path, discover_android_env,
    first_non_empty_line, ndk_clang_relative_paths, run_command_bounded, rust_target_fix_command,
};
use crate::doctor::report::Report;
use serde::Serialize;
use serde_json::{Value, json};
use std::path::PathBuf;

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

pub fn jdk_install_fix_command(os: HostOs) -> &'static str {
    match os {
        HostOs::Macos => "brew install openjdk@17",
        HostOs::Linux => "sudo apt-get install -y openjdk-17-jdk",
        HostOs::Windows => "winget install EclipseAdoptium.Temurin.17.JDK",
        HostOs::Other => "Install JDK 17+ and set JAVA_HOME",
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

/// Run full Android prerequisite discovery, bounded tool probes (`adb`, `emulator`),
/// findings, and `mobile_readiness` reporting.
pub(in crate::doctor) fn check_android(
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
