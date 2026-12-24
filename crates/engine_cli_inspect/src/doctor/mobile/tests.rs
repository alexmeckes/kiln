use super::*;
use crate::doctor::report::Report;
use crate::export::IosPlatform;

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
        parse_java_major_version("IMPLEMENTOR=\"Eclipse Adoptium\"\nJAVA_VERSION=\"17.0.12\"\n"),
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
        parse_xcodebuild_version("xcode-select: error: tool 'xcodebuild' requires Xcode").is_none()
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
