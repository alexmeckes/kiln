//! Pure offline-testable mobile device discovery, parsing, selection, and
//! default app identity derivation for iOS Simulators and Android devices/AVDs.
use crate::{CliError, store::digest, toolchain};
use serde::Serialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MobilePlatform {
    Ios,
    Android,
}

impl MobilePlatform {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Ios => "ios",
            Self::Android => "android",
        }
    }

    pub(super) fn staging_dir_name(self, smoke: bool) -> &'static str {
        match (self, smoke) {
            (Self::Ios, false) => "ios-simulator",
            (Self::Ios, true) => "ios-smoke",
            (Self::Android, false) => "android-dev",
            (Self::Android, true) => "android-smoke",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct IosSimulatorDevice {
    pub udid: String,
    pub name: String,
    pub state: String,
    pub runtime: String,
    pub runtime_display: String,
    pub runtime_version: Vec<u32>,
    pub device_type: String,
    pub is_available: bool,
    pub is_iphone: bool,
    pub is_booted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct AndroidAdbDevice {
    pub serial: String,
    pub state: String,
    pub product: Option<String>,
    pub model: Option<String>,
    pub device_name: Option<String>,
    pub transport_id: Option<String>,
    pub is_emulator: bool,
    pub ready: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct AndroidToolPaths {
    pub sdk_root: Option<PathBuf>,
    pub adb: Option<PathBuf>,
    pub emulator: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum AndroidTargetChoice {
    Connected(AndroidAdbDevice),
    BootAvd(String),
}

pub(super) fn parse_ios_runtime(runtime: &str) -> Option<(Vec<u32>, String)> {
    let suffix = if let Some(rest) = runtime.strip_prefix("com.apple.CoreSimulator.SimRuntime.iOS-")
    {
        rest
    } else if let Some(rest) = runtime.strip_prefix("iOS ") {
        rest
    } else if let Some((_, rest)) = runtime.rsplit_once(".iOS-") {
        rest
    } else {
        return None;
    };
    let mut parts = Vec::new();
    for segment in suffix.split(['-', '.']) {
        if segment.is_empty() {
            continue;
        }
        let Ok(number) = segment.parse::<u32>() else {
            return None;
        };
        parts.push(number);
    }
    if parts.is_empty() {
        return None;
    }
    let display = format!(
        "iOS {}",
        parts
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(".")
    );
    Some((parts, display))
}

fn simulator_model_generation(name: &str) -> u32 {
    name.split_whitespace()
        .filter_map(|token| {
            let digits: String = token.chars().take_while(char::is_ascii_digit).collect();
            (!digits.is_empty()).then(|| digits.parse::<u32>().ok())?
        })
        .max()
        .unwrap_or(0)
}

pub(super) fn parse_simctl_devices_json(raw: &str) -> Result<Vec<IosSimulatorDevice>, CliError> {
    let parsed: Value = serde_json::from_str(raw).map_err(|error| {
        CliError::new(
            "mobile_simctl_parse",
            format!("Failed to parse `xcrun simctl list devices available -j` output: {error}"),
            json!({}),
        )
    })?;
    let Some(devices_map) = parsed.get("devices").and_then(Value::as_object) else {
        return Err(CliError::new(
            "mobile_simctl_parse",
            "Missing `devices` map in `xcrun simctl` JSON output",
            json!({}),
        ));
    };
    let mut simulators = Vec::new();
    for (runtime_key, entries) in devices_map {
        let Some((runtime_version, runtime_display)) = parse_ios_runtime(runtime_key) else {
            continue;
        };
        let Some(list) = entries.as_array() else {
            continue;
        };
        for item in list {
            let is_available = item
                .get("isAvailable")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            if !is_available {
                continue;
            }
            let Some(udid) = item.get("udid").and_then(Value::as_str) else {
                continue;
            };
            let Some(name) = item.get("name").and_then(Value::as_str) else {
                continue;
            };
            let state = item
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("Unknown")
                .to_owned();
            let device_type = item
                .get("deviceTypeIdentifier")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let is_iphone = name.to_ascii_lowercase().contains("iphone")
                || device_type.to_ascii_lowercase().contains("iphone");
            let is_booted = state.eq_ignore_ascii_case("booted");
            simulators.push(IosSimulatorDevice {
                udid: udid.to_owned(),
                name: name.to_owned(),
                state,
                runtime: runtime_key.clone(),
                runtime_display: runtime_display.clone(),
                runtime_version: runtime_version.clone(),
                device_type,
                is_available,
                is_iphone,
                is_booted,
            });
        }
    }
    simulators.sort_by(|a, b| {
        b.is_booted
            .cmp(&a.is_booted)
            .then_with(|| b.is_iphone.cmp(&a.is_iphone))
            .then_with(|| b.runtime_version.cmp(&a.runtime_version))
            .then_with(|| {
                simulator_model_generation(&b.name).cmp(&simulator_model_generation(&a.name))
            })
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.udid.cmp(&b.udid))
    });
    Ok(simulators)
}

pub(super) fn select_ios_simulator(
    devices: &[IosSimulatorDevice],
    requested: Option<&str>,
) -> Result<IosSimulatorDevice, CliError> {
    if devices.is_empty() {
        return Err(CliError::new(
            "mobile_no_ios_simulator",
            "No available iOS Simulators found. Install an iOS Simulator runtime in Xcode (Settings -> Components) or run `xcodebuild -downloadPlatform iOS`.",
            json!({"hint": "Run `kiln play --target ios --list-devices` after installing an iOS Simulator runtime."}),
        ));
    }
    if let Some(raw_query) = requested {
        let query = raw_query.trim();
        if query.is_empty() {
            return Err(CliError::new(
                "invalid_play_options",
                "--device must be a non-empty simulator UDID or device name",
                json!({}),
            ));
        }
        if let Some(exact_udid) = devices
            .iter()
            .find(|device| device.udid.eq_ignore_ascii_case(query))
        {
            return Ok(exact_udid.clone());
        }
        let mut by_name: Vec<&IosSimulatorDevice> = devices
            .iter()
            .filter(|device| device.name.eq_ignore_ascii_case(query))
            .collect();
        if !by_name.is_empty() {
            by_name.sort_by(|a, b| {
                b.is_booted
                    .cmp(&a.is_booted)
                    .then_with(|| b.runtime_version.cmp(&a.runtime_version))
                    .then_with(|| a.udid.cmp(&b.udid))
            });
            return Ok(by_name[0].clone());
        }
        let available: Vec<Value> = devices
            .iter()
            .take(12)
            .map(|d| json!({"name": d.name, "udid": d.udid, "runtime": d.runtime_display, "state": d.state}))
            .collect();
        return Err(CliError::new(
            "mobile_device_not_found",
            format!("iOS Simulator `{query}` not found among available simulators"),
            json!({
                "requested": query,
                "available": available,
                "hint": "Run `kiln play --target ios --list-devices` to inspect available iOS Simulator names and UDIDs."
            }),
        ));
    }
    // Prefer: booted iPhone -> booted iOS simulator -> newest runtime/generation iPhone -> newest simulator.
    let best = devices
        .iter()
        .max_by(|a, b| {
            a.is_booted
                .cmp(&b.is_booted)
                .then_with(|| a.is_iphone.cmp(&b.is_iphone))
                .then_with(|| a.runtime_version.cmp(&b.runtime_version))
                .then_with(|| {
                    simulator_model_generation(&a.name).cmp(&simulator_model_generation(&b.name))
                })
                .then_with(|| b.name.cmp(&a.name))
                .then_with(|| b.udid.cmp(&a.udid))
        })
        .expect("non-empty simulator list");
    Ok(best.clone())
}

pub(super) fn parse_adb_devices_output(raw: &str) -> Vec<AndroidAdbDevice> {
    let mut devices = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("List of devices") || trimmed.starts_with('*')
        {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(serial) = parts.next() else {
            continue;
        };
        let Some(state) = parts.next() else {
            continue;
        };
        let mut product = None;
        let mut model = None;
        let mut device_name = None;
        let mut transport_id = None;
        for token in parts {
            if let Some(value) = token.strip_prefix("product:") {
                product = Some(value.to_owned());
            } else if let Some(value) = token.strip_prefix("model:") {
                model = Some(value.to_owned());
            } else if let Some(value) = token.strip_prefix("device:") {
                device_name = Some(value.to_owned());
            } else if let Some(value) = token.strip_prefix("transport_id:") {
                transport_id = Some(value.to_owned());
            }
        }
        devices.push(AndroidAdbDevice {
            serial: serial.to_owned(),
            state: state.to_owned(),
            product,
            model,
            device_name,
            transport_id,
            is_emulator: serial.starts_with("emulator-"),
            ready: state == "device",
        });
    }
    devices
}

pub(super) fn parse_avd_list_output(raw: &str) -> Vec<String> {
    raw.lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty()
                && !line.starts_with("INFO")
                && !line.starts_with("WARNING")
                && !line.starts_with("ERROR")
                && !line.starts_with("Storing crashdata")
        })
        .map(ToOwned::to_owned)
        .collect()
}

pub(super) fn android_device_hints(devices: &[AndroidAdbDevice]) -> Vec<String> {
    let mut hints = Vec::new();
    for device in devices {
        match device.state.as_str() {
            "unauthorized" => hints.push(format!(
                "Device `{}` is unauthorized: unlock the phone and accept the USB debugging prompt.",
                device.serial
            )),
            "offline" => hints.push(format!(
                "Device `{}` is offline: reconnect USB or restart adb (`adb kill-server && adb start-server`).",
                device.serial
            )),
            other if !device.ready => hints.push(format!(
                "Device `{}` is in state `{other}` and cannot accept installs yet.",
                device.serial
            )),
            _ => {}
        }
    }
    hints
}

pub(super) fn select_android_target(
    devices: &[AndroidAdbDevice],
    avds: &[String],
    requested: Option<&str>,
) -> Result<AndroidTargetChoice, CliError> {
    let hints = android_device_hints(devices);
    if let Some(raw_query) = requested {
        let query = raw_query.trim();
        if query.is_empty() {
            return Err(CliError::new(
                "invalid_play_options",
                "--device must be a non-empty adb serial, model, or AVD name",
                json!({}),
            ));
        }
        if let Some(ready) = devices.iter().find(|d| {
            d.ready
                && (d.serial == query
                    || d.serial.eq_ignore_ascii_case(query)
                    || d.model
                        .as_deref()
                        .is_some_and(|m| m.eq_ignore_ascii_case(query))
                    || d.device_name
                        .as_deref()
                        .is_some_and(|n| n.eq_ignore_ascii_case(query)))
        }) {
            return Ok(AndroidTargetChoice::Connected(ready.clone()));
        }
        if let Some(unready) = devices.iter().find(|d| {
            !d.ready
                && (d.serial.eq_ignore_ascii_case(query)
                    || d.model
                        .as_deref()
                        .is_some_and(|m| m.eq_ignore_ascii_case(query)))
        }) {
            return Err(CliError::new(
                "mobile_device_unavailable",
                format!(
                    "Android device `{}` is connected but not ready (state: `{}`)",
                    unready.serial, unready.state
                ),
                json!({"device": unready, "hints": android_device_hints(std::slice::from_ref(unready))}),
            ));
        }
        if let Some(avd) = avds
            .iter()
            .find(|name| *name == query || name.eq_ignore_ascii_case(query))
        {
            return Ok(AndroidTargetChoice::BootAvd(avd.clone()));
        }
        return Err(CliError::new(
            "mobile_device_not_found",
            format!("Android device or AVD `{query}` not found"),
            json!({
                "requested": query,
                "connected_devices": devices,
                "avds": avds,
                "hints": hints,
                "hint": "Run `kiln play --target android --list-devices` to inspect connected devices and AVDs."
            }),
        ));
    }
    if let Some(ready) = devices.iter().find(|d| d.ready) {
        return Ok(AndroidTargetChoice::Connected(ready.clone()));
    }
    if let Some(avd) = avds.first() {
        return Ok(AndroidTargetChoice::BootAvd(avd.clone()));
    }
    let message = if hints.is_empty() {
        "No ready Android device or AVD emulator found. Connect a USB-debugging device or create an AVD in Android Studio."
            .to_owned()
    } else {
        format!(
            "No ready Android device or AVD emulator found. {}",
            hints.join(" ")
        )
    };
    Err(CliError::new(
        "mobile_no_android_device",
        message,
        json!({"connected_devices": devices, "avds": avds, "hints": hints}),
    ))
}

fn exe_name(base: &str) -> String {
    if cfg!(target_os = "windows") {
        format!("{base}.exe")
    } else {
        base.to_owned()
    }
}

pub(super) fn discover_android_tools_in(
    path_entries: &[PathBuf],
    sdk_candidates: &[PathBuf],
    extra_bin_dirs: &[PathBuf],
) -> AndroidToolPaths {
    let adb_name = exe_name("adb");
    let emulator_name = exe_name("emulator");
    let mut sdk_root = sdk_candidates.iter().find(|dir| dir.is_dir()).cloned();
    let mut adb = path_entries
        .iter()
        .map(|dir| dir.join(&adb_name))
        .find(|path| path.is_file());
    let mut emulator = path_entries
        .iter()
        .map(|dir| dir.join(&emulator_name))
        .find(|path| path.is_file());

    for sdk in sdk_candidates {
        if adb.is_none() {
            let candidate = sdk.join("platform-tools").join(&adb_name);
            if candidate.is_file() {
                adb = Some(candidate);
                if sdk_root.is_none() {
                    sdk_root = Some(sdk.clone());
                }
            }
        }
        if emulator.is_none() {
            let candidate = sdk.join("emulator").join(&emulator_name);
            if candidate.is_file() {
                emulator = Some(candidate);
                if sdk_root.is_none() {
                    sdk_root = Some(sdk.clone());
                }
            }
        }
    }
    for dir in extra_bin_dirs {
        if adb.is_none() {
            let candidate = dir.join(&adb_name);
            if candidate.is_file() {
                adb = Some(candidate);
            }
        }
        if emulator.is_none() {
            let candidate = dir.join(&emulator_name);
            if candidate.is_file() {
                emulator = Some(candidate);
            }
        }
    }
    if sdk_root.is_none() {
        if let Some(parent_sdk) = adb
            .as_deref()
            .and_then(Path::parent)
            .filter(|p| p.file_name().is_some_and(|n| n == "platform-tools"))
            .and_then(Path::parent)
        {
            sdk_root = Some(parent_sdk.to_path_buf());
        } else if let Some(parent_sdk) = emulator
            .as_deref()
            .and_then(Path::parent)
            .filter(|p| p.file_name().is_some_and(|n| n == "emulator"))
            .and_then(Path::parent)
        {
            sdk_root = Some(parent_sdk.to_path_buf());
        }
    }
    AndroidToolPaths {
        sdk_root,
        adb,
        emulator,
    }
}

pub(super) fn discover_android_tools() -> AndroidToolPaths {
    let path_entries: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|raw| std::env::split_paths(&raw).collect())
        .unwrap_or_default();
    let mut sdk_candidates = Vec::new();
    for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(value) = std::env::var_os(var)
            && !value.is_empty()
        {
            sdk_candidates.push(PathBuf::from(value));
        }
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        let home = PathBuf::from(home);
        sdk_candidates.push(home.join("Library/Android/sdk"));
        sdk_candidates.push(home.join("Android/Sdk"));
    }
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        sdk_candidates.push(PathBuf::from(local_app_data).join("Android/Sdk"));
    }
    sdk_candidates.push(PathBuf::from(
        "/opt/homebrew/share/android-commandlinetools",
    ));
    sdk_candidates.push(PathBuf::from("/usr/local/share/android-commandlinetools"));
    let extra_bin_dirs = vec![
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ];
    discover_android_tools_in(&path_entries, &sdk_candidates, &extra_bin_dirs)
}

pub(super) fn derive_mobile_app_name(
    root: &Path,
    explicit: Option<&str>,
) -> Result<String, CliError> {
    if let Some(name) = explicit {
        crate::export::validate_bundle_name(name)?;
        return Ok(name.to_owned());
    }
    let raw = if toolchain::has_manifest(root) {
        toolchain::manifest(root)?.1.name
    } else {
        root.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Kiln Game".to_owned())
    };
    let mut sanitized: String = raw
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, ' ' | '.' | '_' | '-'))
        .collect();
    while sanitized.ends_with(['.', ' ']) {
        sanitized.pop();
    }
    while sanitized
        .chars()
        .next()
        .is_some_and(|ch| !ch.is_ascii_alphanumeric())
    {
        sanitized.remove(0);
    }
    sanitized.truncate(80);
    while sanitized.ends_with(['.', ' ']) {
        sanitized.pop();
    }
    if sanitized.is_empty() || crate::export::validate_bundle_name(&sanitized).is_err() {
        sanitized = "Kiln Game".to_owned();
    }
    crate::export::validate_bundle_name(&sanitized)?;
    Ok(sanitized)
}

pub(super) fn derive_mobile_app_id(
    root: &Path,
    app_name: &str,
    platform: MobilePlatform,
    explicit: Option<&str>,
) -> Result<String, CliError> {
    if let Some(id) = explicit {
        if platform == MobilePlatform::Android {
            crate::export::android::validate_id(id)?;
        } else {
            let probe = engine_desktop::DesktopConfig {
                format: "engine-desktop".into(),
                version: 1,
                app_name: app_name.to_owned(),
                app_id: id.to_owned(),
                app_version: "0.1.0".into(),
                backend: engine_desktop::RendererBackend::Native,
                width: 1280,
                height: 720,
                ui_raster: engine_desktop::UiRaster::default(),
                restore: engine_desktop::RestorePolicy::Exact,
                limits: None,
                payloads: Vec::new(),
            };
            crate::export::validate_metadata(&probe)?;
        }
        return Ok(id.to_owned());
    }
    // Use only lowercase ASCII letters and digits so derived IDs satisfy BOTH
    // `engine_desktop::DesktopConfig` (forbids `_`) and Android Java package
    // naming rules (forbids `-`).
    let mut slug: String = app_name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|ch| ch.to_ascii_lowercase())
        .collect();
    if slug.is_empty() {
        let hash = digest(root.to_string_lossy().as_bytes());
        slug = format!("p{}", &hash[..12]);
    } else if !slug.as_bytes()[0].is_ascii_lowercase() {
        slug.insert(0, 'g');
    }
    slug.truncate(40);
    let derived = format!("dev.kiln.play.{slug}");
    crate::export::android::validate_id(&derived)?;
    let probe = engine_desktop::DesktopConfig {
        format: "engine-desktop".into(),
        version: 1,
        app_name: app_name.to_owned(),
        app_id: derived.clone(),
        app_version: "0.1.0".into(),
        backend: engine_desktop::RendererBackend::Native,
        width: 1280,
        height: 720,
        ui_raster: engine_desktop::UiRaster::default(),
        restore: engine_desktop::RestorePolicy::Exact,
        limits: None,
        payloads: Vec::new(),
    };
    crate::export::validate_metadata(&probe)?;
    Ok(derived)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const SAMPLE_SIMCTL_JSON: &str = r#"{
      "devices": {
        "com.apple.CoreSimulator.SimRuntime.watchOS-11-0": [
          {
            "udid": "WATCH-1",
            "name": "Apple Watch Series 10",
            "state": "Booted",
            "isAvailable": true,
            "deviceTypeIdentifier": "com.apple.CoreSimulator.SimDeviceType.Apple-Watch-Series-10"
          }
        ],
        "com.apple.CoreSimulator.SimRuntime.iOS-17-5": [
          {
            "udid": "IPHONE-15-OLD",
            "name": "iPhone 15",
            "state": "Shutdown",
            "isAvailable": true,
            "deviceTypeIdentifier": "com.apple.CoreSimulator.SimDeviceType.iPhone-15"
          },
          {
            "udid": "IPHONE-UNAVAIL",
            "name": "iPhone 14",
            "state": "Shutdown",
            "isAvailable": false,
            "deviceTypeIdentifier": "com.apple.CoreSimulator.SimDeviceType.iPhone-14"
          }
        ],
        "com.apple.CoreSimulator.SimRuntime.iOS-27-0": [
          {
            "udid": "IPAD-PRO",
            "name": "iPad Pro 13-inch",
            "state": "Shutdown",
            "isAvailable": true,
            "deviceTypeIdentifier": "com.apple.CoreSimulator.SimDeviceType.iPad-Pro-13-inch"
          },
          {
            "udid": "IPHONE-18-PRO",
            "name": "iPhone 18 Pro",
            "state": "Shutdown",
            "isAvailable": true,
            "deviceTypeIdentifier": "com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro"
          },
          {
            "udid": "IPHONE-17E-BOOTED",
            "name": "iPhone 17e",
            "state": "Booted",
            "isAvailable": true,
            "deviceTypeIdentifier": "com.apple.CoreSimulator.SimDeviceType.iPhone-17e"
          }
        ]
      }
    }"#;

    #[test]
    fn simctl_json_parses_ios_only_and_selects_booted_then_newest_iphone() {
        let devices = parse_simctl_devices_json(SAMPLE_SIMCTL_JSON).unwrap();
        // WatchOS and unavailable devices are filtered out.
        assert_eq!(devices.len(), 4);
        assert!(devices.iter().all(|d| d.runtime.contains("iOS")));
        assert!(devices.iter().all(|d| d.udid != "IPHONE-UNAVAIL"));

        // Default auto-selection chooses the booted iPhone first.
        let best = select_ios_simulator(&devices, None).unwrap();
        assert_eq!(best.udid, "IPHONE-17E-BOOTED");
        assert!(best.is_booted);

        // When none are booted, auto-selection chooses the newest iOS runtime iPhone.
        let shutdown_only: Vec<_> = devices
            .iter()
            .cloned()
            .map(|mut d| {
                d.state = "Shutdown".to_owned();
                d.is_booted = false;
                d
            })
            .collect();
        let newest = select_ios_simulator(&shutdown_only, None).unwrap();
        assert_eq!(newest.udid, "IPHONE-18-PRO");
        assert_eq!(newest.runtime_display, "iOS 27.0");

        // Explicit selection matches by UDID or friendly name case-insensitively.
        assert_eq!(
            select_ios_simulator(&devices, Some("iphone-15-old"))
                .unwrap()
                .name,
            "iPhone 15"
        );
        assert_eq!(
            select_ios_simulator(&devices, Some("ipad pro 13-inch"))
                .unwrap()
                .udid,
            "IPAD-PRO"
        );

        // Unknown device returns clear error; empty list returns actionable error.
        assert_eq!(
            select_ios_simulator(&devices, Some("iPhone 99"))
                .unwrap_err()
                .code,
            "mobile_device_not_found"
        );
        assert_eq!(
            select_ios_simulator(&[], None).unwrap_err().code,
            "mobile_no_ios_simulator"
        );
    }

    #[test]
    fn adb_devices_and_avd_parsing_handle_ready_offline_unauthorized_and_emulators() {
        let adb_output = "\
* daemon not running; starting now at tcp:5037
* daemon started successfully
List of devices attached
R5CT123456A            unauthorized usb:1-1 transport_id:1
192.168.1.44:5555      offline transport_id:2
emulator-5554          device product:sdk_gphone64_arm64 model:sdk_gphone64_arm64 device:emu64a transport_id:3
";
        let devices = parse_adb_devices_output(adb_output);
        assert_eq!(devices.len(), 3);
        assert!(!devices[0].ready);
        assert_eq!(devices[0].state, "unauthorized");
        assert!(!devices[1].ready);
        assert_eq!(devices[1].state, "offline");
        assert!(devices[2].ready);
        assert!(devices[2].is_emulator);
        assert_eq!(devices[2].model.as_deref(), Some("sdk_gphone64_arm64"));

        let avds = parse_avd_list_output(
            "INFO    | Storing crashdata in: /tmp/emu\nPixel_9_API_35\nMedium_Phone_API_36\n",
        );
        assert_eq!(avds, vec!["Pixel_9_API_35", "Medium_Phone_API_36"]);

        // Auto-selection ignores unauthorized/offline and selects the ready device.
        let picked = select_android_target(&devices, &avds, None).unwrap();
        assert!(matches!(
            picked,
            AndroidTargetChoice::Connected(ref d) if d.serial == "emulator-5554"
        ));

        // Selecting by model matches the ready device.
        let by_model = select_android_target(&devices, &avds, Some("sdk_gphone64_arm64")).unwrap();
        assert!(matches!(
            by_model,
            AndroidTargetChoice::Connected(ref d) if d.serial == "emulator-5554"
        ));

        // Explicitly targeting an unauthorized device reports a clear diagnostic hint.
        let err = select_android_target(&devices, &avds, Some("R5CT123456A")).unwrap_err();
        assert_eq!(err.code, "mobile_device_unavailable");
        assert!(
            err.details["hints"][0]
                .as_str()
                .unwrap()
                .contains("USB debugging")
        );

        // Selecting an AVD explicitly or falling back when no device is ready.
        let by_avd = select_android_target(&devices, &avds, Some("Pixel_9_API_35")).unwrap();
        assert_eq!(
            by_avd,
            AndroidTargetChoice::BootAvd("Pixel_9_API_35".into())
        );

        let unready_only = &devices[..2];
        let fallback_avd = select_android_target(unready_only, &avds, None).unwrap();
        assert_eq!(
            fallback_avd,
            AndroidTargetChoice::BootAvd("Pixel_9_API_35".into())
        );

        // When no ready device and no AVDs exist, error includes unauthorized/offline hints.
        let no_dev = select_android_target(unready_only, &[], None).unwrap_err();
        assert_eq!(no_dev.code, "mobile_no_android_device");
        assert!(no_dev.message.contains("unauthorized"));
        assert!(no_dev.message.contains("offline"));
    }

    #[test]
    fn android_tool_discovery_finds_sdk_adb_and_emulator() {
        let tmp = tempfile::tempdir().unwrap();
        let sdk = tmp.path().join("Android/Sdk");
        fs::create_dir_all(sdk.join("platform-tools")).unwrap();
        fs::create_dir_all(sdk.join("emulator")).unwrap();
        let adb_name = exe_name("adb");
        let emu_name = exe_name("emulator");
        fs::write(sdk.join("platform-tools").join(&adb_name), b"").unwrap();
        fs::write(sdk.join("emulator").join(&emu_name), b"").unwrap();

        let tools = discover_android_tools_in(&[], std::slice::from_ref(&sdk), &[]);
        assert_eq!(tools.sdk_root.as_deref(), Some(sdk.as_path()));
        assert_eq!(
            tools.adb.as_deref(),
            Some(sdk.join("platform-tools").join(adb_name).as_path())
        );
        assert_eq!(
            tools.emulator.as_deref(),
            Some(sdk.join("emulator").join(emu_name).as_path())
        );
    }

    #[test]
    fn mobile_app_id_and_name_derivation_produce_valid_java_and_apple_ids() {
        let tmp = tempfile::tempdir().unwrap();
        let project_dir = tmp.path().join("My-Cool 3D Game!");
        fs::create_dir(&project_dir).unwrap();
        let name = derive_mobile_app_name(&project_dir, None).unwrap();
        assert_eq!(name, "My-Cool 3D Game");

        let ios_id = derive_mobile_app_id(&project_dir, &name, MobilePlatform::Ios, None).unwrap();
        let android_id =
            derive_mobile_app_id(&project_dir, &name, MobilePlatform::Android, None).unwrap();
        assert_eq!(ios_id, "dev.kiln.play.mycool3dgame");
        assert_eq!(ios_id, android_id);
        crate::export::android::validate_id(&android_id).unwrap();

        // Numeric-leading names get a lowercase letter prefix so Java/Android package rules hold.
        let numeric_id =
            derive_mobile_app_id(&project_dir, "2048 Arcade", MobilePlatform::Android, None)
                .unwrap();
        assert_eq!(numeric_id, "dev.kiln.play.g2048arcade");
        crate::export::android::validate_id(&numeric_id).unwrap();

        // Explicit hyphenated ID is rejected for Android but accepted for iOS.
        assert!(
            derive_mobile_app_id(
                &project_dir,
                &name,
                MobilePlatform::Android,
                Some("com.example.my-game")
            )
            .is_err()
        );
        assert_eq!(
            derive_mobile_app_id(
                &project_dir,
                &name,
                MobilePlatform::Ios,
                Some("com.example.my-game")
            )
            .unwrap(),
            "com.example.my-game"
        );
    }
}
