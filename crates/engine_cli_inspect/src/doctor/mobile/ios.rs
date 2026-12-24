//! iOS Xcode, SDK, and Simulator prerequisite probes and readiness reporting.

use super::{
    MAX_SIMULATORS_REPORTED, PROBE_TIMEOUT, first_non_empty_line, run_command_bounded,
    rust_target_fix_command, version_key,
};
use crate::doctor::report::Report;
use crate::export::IosPlatform;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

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

pub(in crate::doctor) struct IosCheckContext<'a> {
    pub ios_platform: IosPlatform,
    pub python3_ok: bool,
    pub xcrun_path: Option<&'a Path>,
    pub codesign_path: Option<&'a Path>,
    pub rust_target_installed: bool,
    pub rust_channel: &'a str,
}

/// Run first-class iOS prerequisite probes (Xcode, SDKs, available/booted Simulators)
/// and `mobile_readiness` reporting.
pub(in crate::doctor) fn check_ios(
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
