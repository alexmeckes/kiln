//! End-to-end export integration tests (moved out of `engine_cli --lib` to keep the lib test binary lean).
use clap::ValueEnum;
use engine_cli::CliError;
use engine_cli::export::*;
use engine_cli::project::Project;
use engine_cli::store::digest;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

use clap::Parser;
use std::sync::mpsc;
use std::time::Duration;

fn fixture() -> (tempfile::TempDir, Project, PathBuf) {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("project");
    fs::create_dir(&root).unwrap();
    let project = Project::open(&root).unwrap();
    project.create_scene("scene.json", "empty").unwrap();
    fs::write(root.join("CREDITS.md"), "Original fixture attribution").unwrap();
    let web = directory.path().join("web");
    fs::create_dir_all(web.join("pkg")).unwrap();
    fs::create_dir_all(web.join("ship")).unwrap();
    for file in [
        "player.html",
        "ship/index.html",
        "ship/ship.js",
        "ship/ship.css",
        "ship/persistence.js",
        "ship/platform-slice.js",
        "ship/analytics-uploader.js",
        "player.js",
        "player.css",
        "player-runtime.js",
        "renderer-recovery.js",
        "playtest-recorder.js",
        "playtest-panel.js",
        "playtest.css",
        "game-host.js",
        "controller-device.js",
        "game-host-audio.js",
        "audio-reverb.js",
        "audio-stretch.js",
        "game-host-ui.js",
        "game-host-ui-masks.js",
        "game-host-ui-stylized.js",
        "game-host-ui-images.js",
        "game-host-widgets.js",
        "desktop-storage.js",
        "progress-storage.js",
        "progress-panel.js",
        "progress-cloud.js",
        "progress-cloud-panel.js",
        "package.json",
        "pkg/engine_web.js",
        "pkg/engine_web_bg.wasm",
    ] {
        fs::write(web.join(file), format!("fixture {file}")).unwrap();
    }
    (directory, project, web)
}

/// Shell-layout fixtures: these tests package a placeholder WebView shell, so they
/// request that route explicitly now that an omitted backend means native.
fn options(target: ExportTarget) -> ExportOptions {
    ExportOptions {
        target,
        backend: Some(DesktopBackend::Webgl),
        app_name: Some("Example Game".into()),
        app_id: Some("com.example.test-game".into()),
        ..ExportOptions::default()
    }
}

#[test]
fn omitted_options_preserve_web_and_cli_parses_the_same_contract() {
    let options: ExportOptions = serde_json::from_value(json!({})).unwrap();
    assert_eq!(options.target, ExportTarget::Web);
    let cli = engine_cli::Cli::try_parse_from([
        "engine",
        "export",
        "--scene",
        "scene.json",
        "--output",
        "exports/game",
        "--target",
        "macos",
        "--app-id",
        "com.example.game",
        "--app-name",
        "My Game",
        "--backend",
        "webgl",
    ])
    .unwrap();
    let engine_cli::Command::Export { options, .. } = cli.command else {
        panic!("expected export");
    };
    assert_eq!(options.target, ExportTarget::Macos);
    assert_eq!(options.app_name.as_deref(), Some("My Game"));
    let linux_opts: ExportOptions =
        serde_json::from_value(json!({"target":"linux","backend":"native"})).unwrap();
    assert_eq!(linux_opts.target, ExportTarget::Linux);
    assert_eq!(linux_opts.backend, Some(DesktopBackend::Native));
    assert!(serde_json::from_value::<ExportOptions>(json!({"target":"plan9"})).is_err());
    assert!(
        serde_json::from_value::<ExportOptions>(json!({"target":"web","unknown":true})).is_err()
    );
}

#[test]
fn ship_shell_is_a_web_only_option_and_dev_requests_are_unchanged() {
    let cli = engine_cli::Cli::try_parse_from([
        "engine",
        "export",
        "--scene",
        "scene.json",
        "--output",
        "exports/game",
        "--shell",
        "ship",
    ])
    .unwrap();
    let engine_cli::Command::Export { options, .. } = cli.command else {
        panic!("expected export");
    };
    assert_eq!(options.shell, WebShell::Ship);
    assert_eq!(serde_json::to_value(&options).unwrap()["shell"], "ship");
    // A dev request serializes without the field, so older engine builds that
    // receive it through toolchain dispatch still accept it.
    let dev = ExportOptions::default();
    assert_eq!(dev.shell, WebShell::Dev);
    assert!(serde_json::to_value(&dev).unwrap().get("shell").is_none());
    let parsed: ExportOptions = serde_json::from_value(json!({"shell":"ship"})).unwrap();
    assert_eq!(parsed.shell, WebShell::Ship);
    assert!(serde_json::from_value::<ExportOptions>(json!({"shell":"debug"})).is_err());
    assert_eq!(
        options_schema()["properties"]["shell"]["enum"],
        json!(["dev", "ship"])
    );
    let kinds: Vec<String> = options_schema()["properties"]["package"]["enum"]
        .as_array()
        .unwrap()
        .iter()
        .map(|kind| kind.as_str().unwrap().to_string())
        .collect();
    for kind in PackageKind::value_variants() {
        let name = serde_json::to_value(kind).unwrap();
        assert!(
            kinds.contains(&name.as_str().unwrap().to_string()),
            "package schema omits {name}"
        );
    }

    let (_directory, project, web) = fixture();
    let output = project.root().join("exports/game");
    let desktop = ExportOptions {
        target: ExportTarget::Macos,
        shell: WebShell::Ship,
        ..ExportOptions::default()
    };
    assert_eq!(
        project
            .export_with_options("missing.json", &web, &output, desktop)
            .unwrap_err()
            .code,
        "invalid_export_options"
    );
    assert!(!output.exists());
}

#[test]
fn ship_export_validates_and_packages_web_bindings() {
    let (_directory, project, web) = fixture();
    let source = include_str!("../../../examples/platform-fixture/platform.toml");
    let path = project.root().join("platform.toml");
    let output = project.root().join("exports/ship");
    let export = || {
        project.export_with_options(
            "scene.json",
            &web,
            &output,
            ExportOptions {
                shell: WebShell::Ship,
                ..ExportOptions::default()
            },
        )
    };
    fs::write(&path, source).unwrap();
    assert_eq!(export().unwrap_err().code, "invalid_platform_bindings");
    assert!(!output.exists());
    engine_runtime::install_application(|| {
        let mut builder = engine_core::EngineBuilder::new();
        builder.register_extension(
            "engine.platform_manifest@1",
            json!({
                "products":[],"placements":[],"remote_config":[],"config_activation":"explicit",
                "experiments":[],"analytics":[],"user_properties":[],"notification_channels":[],
                "urls":[],"purchases_require_verification":false,"consent":{"gather_on_launch":true}
            }),
            (),
        )?;
        Ok(builder)
    })
    .unwrap();
    fs::write(&path, source.replace("https://", "http://")).unwrap();
    let error = export().unwrap_err();
    assert_eq!(error.details["issues"][0]["path"], "analytics.endpoint");
    assert!(!output.exists());
    fs::write(&path, format!("play_license_key = 'mobile-only'\n{source}")).unwrap();
    let result = export().unwrap();
    let bytes = fs::read(output.join("platform.json")).unwrap();
    let config: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        config["analytics"]["endpoint"],
        "https://telemetry.example.invalid/events"
    );
    assert_eq!(config["consent"]["sheet_regime"], "gdpr");
    assert_eq!(config["channel"], "store");
    assert!(config.get("play_license_key").is_none());
    assert!(
        result["manifest"]["payloads"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["path"] == "platform.json"
                && row["sha256"] == engine_cli::store::digest(&bytes))
    );
}

#[test]
fn ship_export_omits_development_chrome_and_marks_its_manifest() {
    let (_directory, project, web) = fixture();
    let dev = project.root().join("exports/dev");
    let ship = project.root().join("exports/ship");
    let dev_result = project.export("scene.json", &web, &dev).unwrap();
    let ship_options = ExportOptions {
        shell: WebShell::Ship,
        ..ExportOptions::default()
    };
    let ship_result = project
        .export_with_options("scene.json", &web, &ship, ship_options)
        .unwrap();

    // The dev manifest has no shell key and still ships the nav player.
    assert!(dev_result["manifest"].get("shell").is_none());
    assert_eq!(
        fs::read_to_string(dev.join("index.html")).unwrap(),
        "fixture player.html"
    );
    assert!(dev.join("playtest-panel.js").is_file());

    assert_eq!(ship_result["manifest"]["shell"], "ship");
    assert_eq!(
        fs::read_to_string(ship.join("index.html")).unwrap(),
        "fixture ship/index.html"
    );
    for kept in [
        "player.js",
        "playtest-recorder.js",
        "ship/ship.js",
        "ship/ship.css",
        "ship/persistence.js",
        "ship/platform-slice.js",
        "ship/analytics-uploader.js",
    ] {
        assert!(ship.join(kept).is_file(), "{kept} must ship");
    }
    for omitted in [
        "player.html",
        "playtest-panel.js",
        "playtest.css",
        "progress-panel.js",
        "progress-cloud.js",
        "progress-cloud-panel.js",
    ] {
        assert!(!ship.join(omitted).exists(), "{omitted} must not ship");
    }
    let listed: Vec<&str> = ship_result["manifest"]["payloads"]
        .as_array()
        .unwrap()
        .iter()
        .map(|payload| payload["path"].as_str().unwrap())
        .collect();
    assert!(listed.contains(&"ship/ship.js") && !listed.contains(&"playtest-panel.js"));
    let size = &ship_result["manifest"]["size_summary"];
    assert!(size["wasm_raw_bytes"].as_u64().is_some_and(|n| n > 0));
    assert!(size["total_bytes"].as_u64().is_some_and(|n| n > 0));
    assert!(size["logical_bytes"].as_u64().is_some_and(|n| n > 0));
    assert!(size["web_payload_bytes"].as_u64().is_some_and(|n| n > 0));
    assert!(size["scene_bytes"].as_u64().is_some_and(|n| n > 0));
    assert!(
        size["wasm_share_percent"]
            .as_f64()
            .is_some_and(|p| (0.0..=100.0).contains(&p))
    );
}

#[test]
fn invalid_desktop_metadata_is_rejected_before_building() {
    let (_directory, project, _) = fixture();
    for value in [
        json!({"target":"macos","app_id":""}),
        json!({"target":"macos","app_id":"../escape"}),
        json!({"target":"macos","app_id":"com.example.game","app_name":"../Game"}),
        json!({"target":"macos","app_id":"com.example.game","app_name":"CON.exe"}),
        json!({"target":"macos","app_id":"com.example.game","app_version":"1.2"}),
        json!({"target":"macos","app_id":"com.example.game","width":0}),
        json!({"target":"macos","app_id":"com.example.game","backend":"native","width":4096,"height":4096}),
    ] {
        let options = serde_json::from_value(value).unwrap();
        assert!(desktop_config(&project, &options).is_err());
    }
    assert!(!project.root().join(".engine/desktop-target").exists());
}

#[test]
fn ios_options_are_discoverable_and_rejected_before_building_when_misrouted() {
    let cli = engine_cli::Cli::try_parse_from([
        "engine",
        "export",
        "--scene",
        "scene.json",
        "--output",
        "exports/ios",
        "--target",
        "ios",
        "--ios-platform",
        "device",
        "--backend",
        "native",
        "--app-id",
        "com.example.game",
    ])
    .unwrap();
    let engine_cli::Command::Export {
        options: parsed, ..
    } = cli.command
    else {
        panic!("expected export");
    };
    assert_eq!(parsed.target, ExportTarget::Ios);
    assert_eq!(parsed.ios_platform, Some(IosPlatform::Device));
    assert!(
        options_schema()["properties"]["target"]["enum"]
            .as_array()
            .unwrap()
            .contains(&json!("ios"))
    );
    let (_directory, project, web) = fixture();
    let output = project.root().join("exports/ios");
    let mut wrong_target = options(ExportTarget::Web);
    wrong_target.ios_platform = Some(IosPlatform::Device);
    assert_eq!(
        project
            .export_with_options("missing.json", &web, &output, wrong_target)
            .unwrap_err()
            .code,
        "invalid_export_options"
    );
    if cfg!(target_os = "macos") {
        assert_eq!(
            project
                .export_with_options("missing.json", &web, &output, options(ExportTarget::Ios))
                .unwrap_err()
                .code,
            "invalid_export_options"
        );
    }
    assert!(!output.exists());
    assert!(!project.root().join(".engine/ios-player").exists());
    assert!(!project.root().join(".engine/desktop-target").exists());
}

#[test]
fn packaging_flags_are_refused_on_the_wrong_target_before_any_build() {
    let code = |options: ExportOptions| validate_packaging(&options).unwrap_err().code;
    let with = |target, package, channel, build_number| ExportOptions {
        target,
        package,
        channel,
        build_number,
        ..ExportOptions::default()
    };
    let lab = ReleaseChannel::Lab;
    assert!(
        validate_packaging(&with(ExportTarget::Android, PackageKind::Aab, lab, Some(7))).is_ok()
    );
    assert!(validate_packaging(&with(ExportTarget::Android, PackageKind::Dev, lab, None)).is_ok());
    assert!(
        validate_packaging(&with(
            ExportTarget::Android,
            PackageKind::Project,
            ReleaseChannel::Internal,
            Some(7)
        ))
        .is_ok()
    );
    for package in [PackageKind::Aab, PackageKind::Project, PackageKind::App] {
        assert_eq!(
            code(with(ExportTarget::Web, package, lab, None)),
            "package_unsupported"
        );
    }
    for package in [PackageKind::Aab, PackageKind::Project, PackageKind::Ipa] {
        assert_eq!(
            code(with(ExportTarget::Ios, package, lab, None)),
            "package_unsupported"
        );
    }
    assert_eq!(
        code(with(ExportTarget::Android, PackageKind::Archive, lab, None)),
        "package_unsupported"
    );
    for channel in [ReleaseChannel::Panel, ReleaseChannel::Store] {
        assert!(
            validate_packaging(&with(
                ExportTarget::Android,
                PackageKind::Aab,
                channel,
                None
            ))
            .is_ok()
        );
        assert_eq!(
            code(with(
                ExportTarget::Android,
                PackageKind::Project,
                channel,
                None
            )),
            "channel_unsupported"
        );
    }
    // --no-debuggable: only `--target android --package aab --channel lab`.
    let nd = |target, package, channel| {
        let mut options = with(target, package, channel, None);
        options.no_debuggable = true;
        options
    };
    assert!(validate_packaging(&nd(ExportTarget::Android, PackageKind::Aab, lab)).is_ok());
    for options in [
        nd(
            ExportTarget::Android,
            PackageKind::Aab,
            ReleaseChannel::Store,
        ),
        nd(ExportTarget::Android, PackageKind::Project, lab),
        nd(ExportTarget::Android, PackageKind::Dev, lab),
        nd(ExportTarget::Web, PackageKind::Dev, lab),
    ] {
        assert_eq!(code(options), "debuggable_channel");
    }
    assert_eq!(
        code(with(ExportTarget::Android, PackageKind::Dev, lab, Some(2))),
        "invalid_export_options"
    );
    assert_eq!(
        code(with(ExportTarget::Android, PackageKind::Aab, lab, Some(0))),
        "invalid_export_options"
    );
    assert_eq!(
        code(with(
            ExportTarget::Android,
            PackageKind::Aab,
            lab,
            Some(MAX_BUILD_NUMBER + 1)
        )),
        "invalid_export_options"
    );
    // The Android-only flags pass on both Android routes and nowhere else.
    let flagged = |target, package| ExportOptions {
        orientation: Some(Orientation::Portrait),
        icon: Some("icons".into()),
        ..with(target, package, lab, None)
    };
    for package in [PackageKind::Dev, PackageKind::Aab] {
        assert!(validate_packaging(&flagged(ExportTarget::Android, package)).is_ok());
    }
    for target in [ExportTarget::Web, ExportTarget::Ios, ExportTarget::Macos] {
        assert_eq!(
            code(flagged(target, PackageKind::Dev)),
            "invalid_export_options"
        );
        for only in [
            (Some(Orientation::Landscape), None),
            (None, Some("icons".into())),
        ] {
            let options = ExportOptions {
                orientation: only.0,
                icon: only.1,
                ..ExportOptions {
                    target,
                    ..ExportOptions::default()
                }
            };
            assert_eq!(code(options), "invalid_export_options");
        }
    }
    // --restore is Android only too, with the same error.
    for restore in [RestoreOption::Exact, RestoreOption::ProgressOnly] {
        let android = ExportOptions {
            restore: Some(restore),
            ..with(ExportTarget::Android, PackageKind::Aab, lab, None)
        };
        assert!(validate_packaging(&android).is_ok());
        let ios = ExportOptions {
            restore: Some(restore),
            ..with(ExportTarget::Ios, PackageKind::Dev, lab, None)
        };
        assert_eq!(code(ios), "invalid_export_options");
    }
    // Defaults keep a development request's bytes.
    let defaults = serde_json::to_value(ExportOptions::default()).unwrap();
    for key in ["package", "orientation", "icon", "restore", "no_debuggable"] {
        assert_eq!(defaults.get(key), None, "{key}");
    }
}

#[test]
fn unsupported_host_and_existing_output_are_cheap_rejections() {
    let (_directory, project, web) = fixture();
    let target = if cfg!(target_os = "macos") {
        ExportTarget::Windows
    } else {
        ExportTarget::Macos
    };
    let output = project.root().join("exports/game");
    assert_eq!(
        project
            .export_with_options("missing.json", &web, &output, options(target))
            .unwrap_err()
            .code,
        "export_target_unavailable"
    );
    fs::create_dir_all(&output).unwrap();
    fs::write(output.join("owned.txt"), "keep me").unwrap();
    assert_eq!(
        project
            .export("missing.json", &web, &output)
            .unwrap_err()
            .code,
        "output_exists"
    );
    assert_eq!(
        fs::read_to_string(output.join("owned.txt")).unwrap(),
        "keep me"
    );
    assert!(!project.root().join(".engine/desktop-target").exists());
}

#[test]
fn fixture_shell_packaging_checks_both_layouts_without_claiming_native_execution() {
    for target in [
        ExportTarget::Macos,
        ExportTarget::Windows,
        ExportTarget::Linux,
    ] {
        let (_directory, project, web) = fixture();
        let output = project.root().join(format!("exports/{}", target.name()));
        let config = desktop_config(&project, &options(target)).unwrap();
        let source = project.root().join("fixture-shell");
        fs::write(&source, "layout fixture; not a native executable").unwrap();
        let value = package_desktop(&project, &output, target, config, |project, player| project.export_web_payload("scene.json", &web, player), |project| {
                // The compiler callback must not inherit the web export's source
                // guard. A separate thread can acquire the shared reader lock.
                let peer = project.clone();
                let (sender, receiver) = mpsc::channel();
                std::thread::spawn(move || {
                    let guard = peer.authored_guard();
                    sender.send(guard.is_ok()).unwrap();
                });
                assert!(receiver.recv_timeout(Duration::from_secs(2)).unwrap());
                Ok(json!({"executable":source,"sha256":digest(b"layout fixture; not a native executable"),"test_fixture":true}))
            }).unwrap();
        assert_eq!(value["manifest"]["package_kind"], "desktop_player");
        assert_eq!(
            value["manifest"]["target"],
            serde_json::to_value(target).unwrap()
        );
        assert_eq!(value["manifest"]["application_build"], Value::Null);
        assert!(value["manifest"]["shell_build"].get("executable").is_none());
        assert_eq!(
            value["manifest"]["shell_build"]["sha256"],
            digest(b"layout fixture; not a native executable")
        );
        let manifest: Value =
            serde_json::from_slice(&fs::read(output.join("export-manifest.json")).unwrap())
                .unwrap();
        let nested = output.join(manifest["web_manifest"].as_str().unwrap());
        let web_manifest: Value = serde_json::from_slice(&fs::read(&nested).unwrap()).unwrap();
        assert_eq!(web_manifest["package_kind"], "standalone_player");
        let config_path =
            fs::canonicalize(output.join(manifest["desktop_config"].as_str().unwrap())).unwrap();
        let verified = engine_desktop::verify_package(
            &config_path,
            &config_path.parent().unwrap().join("player"),
        )
        .unwrap();
        assert_eq!(verified.config.app_id, "com.example.test-game");
        assert!(
            verified
                .config
                .payloads
                .iter()
                .any(|payload| payload.path == "CREDITS.md")
        );
        assert!(
            verified
                .config
                .payloads
                .iter()
                .any(|payload| payload.path == "desktop-storage.js")
        );
        assert!(!nested.parent().unwrap().join("app.js").exists());
        assert_eq!(
            project.describe().unwrap()["scenes"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        if target == ExportTarget::Macos {
            assert!(
                output
                    .join("Example Game.app/Contents/Info.plist")
                    .is_file()
            );
            assert!(
                output
                    .join("Example Game.app/Contents/MacOS/engine-game")
                    .is_file()
            );
        } else if target == ExportTarget::Windows {
            assert!(output.join("engine-game.exe").is_file());
        } else {
            assert!(output.join("engine-game").is_file());
            assert!(output.join("desktop.json").is_file());
            assert_eq!(manifest["executable"], "engine-game");
            assert_eq!(manifest["launch_path"], "engine-game");
        }
        let existing = fs::read(output.join("export-manifest.json")).unwrap();
        assert_eq!(
            publish_desktop(project.root(), &output).unwrap_err().code,
            "output_exists"
        );
        assert_eq!(
            fs::read(output.join("export-manifest.json")).unwrap(),
            existing
        );
    }
}

#[test]
fn dev_player_over_the_payload_bound_packages_and_release_refuses_it() {
    use engine_cli::toolchain::BuildProfile;
    // A real game's dev player is over 128 MiB (Hoardkeeper's is 164 MB).
    let size = PAYLOAD_FILE_LIMIT + 1;
    let sha256 = digest(&vec![0; size as usize]);
    for profile in [BuildProfile::Dev, BuildProfile::Release] {
        let (_directory, project, web) = fixture();
        let output = project.root().join("exports/game");
        let config = desktop_config(&project, &options(ExportTarget::Macos)).unwrap();
        let source = project.root().join("fixture-shell");
        fs::File::create(&source).unwrap().set_len(size).unwrap();
        let result = package_desktop(
            &project,
            &output,
            ExportTarget::Macos,
            config,
            |project, player| project.export_web_payload("scene.json", &web, player),
            |_| Ok(json!({"executable":source,"sha256":sha256,"profile":profile})),
        );
        if profile == BuildProfile::Release {
            assert_eq!(result.unwrap_err().code, "size_limit");
            assert!(!output.exists());
            continue;
        }
        let manifest = result.unwrap()["manifest"].clone();
        let executable = manifest["payloads"]
            .as_array()
            .unwrap()
            .iter()
            .find(|payload| payload["path"] == manifest["executable"])
            .unwrap();
        assert_eq!(executable["bytes"], size);
        assert_eq!(executable["sha256"], sha256);
    }
}

#[test]
fn failed_shell_build_cleans_private_stage_and_does_not_publish() {
    let (_directory, project, web) = fixture();
    let output = project.root().join("exports/game");
    let config = desktop_config(&project, &options(ExportTarget::Windows)).unwrap();
    let error = package_desktop(
        &project,
        &output,
        ExportTarget::Windows,
        config,
        |project, player| project.export_web_payload("scene.json", &web, player),
        |_| {
            Err(CliError::new(
                "fixture_failure",
                "Injected build failure",
                json!({}),
            ))
        },
    )
    .unwrap_err();
    assert_eq!(error.code, "fixture_failure");
    assert!(!output.exists());
    assert_eq!(fs::read_dir(output.parent().unwrap()).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn dangling_output_links_and_linked_payloads_are_rejected() {
    use std::os::unix::fs::symlink;
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("output");
    symlink(directory.path().join("missing"), &output).unwrap();
    assert_eq!(
        require_fresh_output(&output).unwrap_err().code,
        "output_exists"
    );
    let payload = directory.path().join("payload");
    fs::create_dir(&payload).unwrap();
    symlink(directory.path().join("missing"), payload.join("linked")).unwrap();
    assert_eq!(
        payload_index(&payload).unwrap_err().code,
        "desktop_payload_invalid"
    );
}

#[test]
fn parallel_streaming_package_index_matches_serial_digests_and_ordering() {
    let dir = tempfile::tempdir().unwrap();
    let sub = dir.path().join("assets");
    fs::create_dir(&sub).unwrap();
    let mut expected = Vec::new();
    for i in 0..24u32 {
        let name = format!("assets/file-{i:02}.bin");
        let data = format!("payload-{i}-{}", "x".repeat((i as usize) * 37));
        let path = dir.path().join(&name);
        fs::write(&path, data.as_bytes()).unwrap();
        expected.push((name, digest(data.as_bytes()), data.len() as u64));
    }
    expected.sort_by(|a, b| a.0.cmp(&b.0));

    let indexed = payload_index(dir.path()).unwrap();
    let actual: Vec<_> = indexed
        .into_iter()
        .map(|p| (p.path, p.sha256, p.bytes))
        .collect();
    assert_eq!(actual, expected);
}

#[test]
fn linux_export_validates_host_backend_and_target_metadata() {
    let (_directory, project, web) = fixture();
    let output = project.root().join("exports/linux-app");

    // Targets list advertises Linux native Vulkan target cleanly.
    let targets_json = targets();
    let linux_target = targets_json["targets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["target"] == "linux")
        .expect("linux target advertised");
    assert_eq!(linux_target["available"], cfg!(target_os = "linux"));
    assert!(
        linux_target["runtime_requirement"]
            .as_str()
            .unwrap()
            .contains("Vulkan")
    );

    // CLI parses `--target linux --backend native` cleanly.
    let cli = engine_cli::Cli::try_parse_from([
        "engine",
        "export",
        "--scene",
        "scene.json",
        "--output",
        "exports/linux-app",
        "--target",
        "linux",
        "--backend",
        "native",
        "--app-id",
        "com.example.linux",
    ])
    .unwrap();
    let engine_cli::Command::Export {
        options: parsed, ..
    } = cli.command
    else {
        panic!("expected Export command");
    };
    assert_eq!(parsed.target, ExportTarget::Linux);
    assert_eq!(parsed.backend, Some(DesktopBackend::Native));

    // Non-native backend fails on Linux (or host refusal on non-Linux hosts).
    let webgl_linux = ExportOptions {
        target: ExportTarget::Linux,
        backend: Some(DesktopBackend::Webgl),
        app_id: Some("com.example.linux".into()),
        ..ExportOptions::default()
    };
    let err = project
        .export_with_options("scene.json", &web, &output, webgl_linux)
        .unwrap_err();
    if cfg!(target_os = "linux") {
        assert_eq!(err.code, "invalid_export_options");
    } else {
        assert_eq!(err.code, "export_target_unavailable");
        assert_eq!(err.details["required_host_os"], "linux");
    }
}

#[test]
fn omitted_backend_is_native_for_packaged_targets_and_webgl_for_web() {
    for target in [
        ExportTarget::Macos,
        ExportTarget::Windows,
        ExportTarget::Linux,
        ExportTarget::Android,
        ExportTarget::Ios,
    ] {
        let options = ExportOptions {
            target,
            ..ExportOptions::default()
        };
        assert_eq!(options.resolved_backend(), DesktopBackend::Native);
    }
    assert_eq!(
        ExportOptions::default().resolved_backend(),
        DesktopBackend::Webgl
    );
    // An explicit WebView request survives resolution on its supported targets.
    let webview = ExportOptions {
        target: ExportTarget::Macos,
        backend: Some(DesktopBackend::Webgpu),
        ..ExportOptions::default()
    };
    assert_eq!(webview.resolved_backend(), DesktopBackend::Webgpu);

    // The CLI and the JSON transports agree: no flag and no field both mean "default".
    let cli = engine_cli::Cli::try_parse_from([
        "engine",
        "export",
        "--scene",
        "scene.json",
        "--output",
        "exports/game",
        "--target",
        "windows",
        "--app-id",
        "com.example.game",
    ])
    .unwrap();
    let engine_cli::Command::Export { options, .. } = cli.command else {
        panic!("expected export");
    };
    assert_eq!(options.backend, None);
    assert_eq!(options.resolved_backend(), DesktopBackend::Native);
    let wire: ExportOptions =
        serde_json::from_value(json!({"target":"macos","app_id":"com.example.game"})).unwrap();
    assert_eq!(wire.backend, None);
    assert_eq!(wire.resolved_backend(), DesktopBackend::Native);

    assert_eq!(targets()["desktop"]["backend_default"], "native");
    assert!(
        options_schema()["properties"]["backend"]
            .get("default")
            .is_none()
    );
}

#[test]
fn native_only_staging_needs_no_web_directory_and_matches_the_stripped_web_route() {
    let (directory, project, web) = fixture();

    // Reference: today's route stages the web player and strips the browser runtime.
    let via_web = directory.path().join("via-web");
    let web_export = project
        .export_web_payload("scene.json", &web, &via_web)
        .unwrap();
    let stripped = prepare_native_content(&via_web, &web_export).unwrap();

    // Native-only: the web directory is gone entirely before staging.
    fs::remove_dir_all(&web).unwrap();
    let direct = directory.path().join("direct");
    let staged = project
        .export_bundled_native_content("scene.json", &direct)
        .unwrap();
    for browser_file in ["index.html", "player.js", "pkg"] {
        assert!(!direct.join(browser_file).exists(), "{browser_file}");
    }
    assert!(direct.join("scene.json").is_file());
    assert_eq!(
        fs::read_to_string(direct.join("CREDITS.md")).unwrap(),
        "Original fixture attribution"
    );
    let payloads = prepare_native_content(&direct, &staged).unwrap();

    // Same delivered content either way; only the manifest (which lists it) may differ.
    let content = |list: &[engine_desktop::DesktopPayload]| {
        list.iter()
            .filter(|payload| payload.path != "export-manifest.json")
            .map(|payload| (payload.path.clone(), payload.sha256.clone(), payload.bytes))
            .collect::<Vec<_>>()
    };
    assert!(!content(&payloads).is_empty());
    assert_eq!(content(&payloads), content(&stripped));
    let manifest: Value =
        serde_json::from_slice(&fs::read(direct.join("export-manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["package_kind"], "native_content");
    assert!(manifest.get("entrypoint").is_none());
}

#[test]
fn native_only_is_chosen_by_default_and_include_web_opts_into_paired_route() {
    let (_directory, project, web) = fixture();
    // Native desktop exports skip Wasm by default unless `--include-web` is passed.
    assert_eq!(
        native_only_reason(&project, &web, false, false),
        Some("native_backend_default")
    );
    assert_eq!(
        native_only_reason(&project, &web, true, false),
        Some("requested")
    );
    // With `include_web = true` and `web/pkg` present, the paired route is selected.
    assert_eq!(native_only_reason(&project, &web, false, true), None);
    fs::remove_dir_all(web.join("pkg")).unwrap();
    assert_eq!(
        native_only_reason(&project, &web, false, true),
        Some("web_build_missing")
    );

    // Both `--native-only` and `--include-web` are refused where there is no native desktop player.
    for (target, backend) in [
        (ExportTarget::Web, None),
        (ExportTarget::Android, Some(DesktopBackend::Native)),
        (ExportTarget::Macos, Some(DesktopBackend::Webgl)),
    ] {
        // Host refusal precedes option checks on a foreign desktop target.
        if target.validate_host().is_err() {
            continue;
        }
        for (native_only, include_web) in [(true, false), (false, true)] {
            let err = project
                .export_with_options(
                    "scene.json",
                    &web,
                    &project.root().join("exports/native-only"),
                    ExportOptions {
                        target,
                        backend,
                        native_only,
                        include_web,
                        app_id: Some("com.example.game".into()),
                        ..ExportOptions::default()
                    },
                )
                .unwrap_err();
            assert_eq!(err.code, "invalid_export_options", "{target:?}");
        }
    }
    // Combining both flags is refused over API/MCP even on a native desktop target.
    let host_desktop = if cfg!(target_os = "macos") {
        Some(ExportTarget::Macos)
    } else if cfg!(target_os = "windows") {
        Some(ExportTarget::Windows)
    } else if cfg!(target_os = "linux") {
        Some(ExportTarget::Linux)
    } else {
        None
    };
    if let Some(target) = host_desktop {
        let err = project
            .export_with_options(
                "scene.json",
                &web,
                &project.root().join("exports/both"),
                ExportOptions {
                    target,
                    native_only: true,
                    include_web: true,
                    app_id: Some("com.example.game".into()),
                    ..ExportOptions::default()
                },
            )
            .unwrap_err();
        assert_eq!(err.code, "invalid_export_options");
    }
    let cli = engine_cli::Cli::try_parse_from([
        "engine",
        "export",
        "--scene",
        "scene.json",
        "--output",
        "exports/game",
        "--target",
        "linux",
        "--app-id",
        "com.example.game",
        "--native-only",
    ])
    .unwrap();
    let engine_cli::Command::Export { options, .. } = cli.command else {
        panic!("expected export");
    };
    assert!(options.native_only);
    assert!(!options.include_web);

    let cli_web = engine_cli::Cli::try_parse_from([
        "engine",
        "export",
        "--scene",
        "scene.json",
        "--output",
        "exports/game",
        "--target",
        "linux",
        "--app-id",
        "com.example.game",
        "--include-web",
    ])
    .unwrap();
    let engine_cli::Command::Export { options, .. } = cli_web.command else {
        panic!("expected export");
    };
    assert!(!options.native_only);
    assert!(options.include_web);

    // Omitted, neither field alters a serialized request's bytes.
    let defaults = serde_json::to_value(ExportOptions::default()).unwrap();
    assert!(defaults.get("native_only").is_none());
    assert!(defaults.get("include_web").is_none());
}

#[test]
fn steam_desktop_export_validates_appid_rejects_non_desktop_and_passes_verify_package() {
    let (_directory, project, web) = fixture();

    // 1. Reject --steam-appid on non-desktop targets upfront before host/build checks.
    for (target, backend) in [
        (ExportTarget::Web, DesktopBackend::Webgl),
        (ExportTarget::Android, DesktopBackend::Native),
        (ExportTarget::Ios, DesktopBackend::Native),
    ] {
        let output = project
            .root()
            .join(format!("exports/non-desktop-{}", target.name()));
        let err = project
            .export_with_options(
                "scene.json",
                &web,
                &output,
                ExportOptions {
                    target,
                    backend: Some(backend),
                    app_id: Some("com.example.steam".into()),
                    steam_appid: Some(480),
                    ..ExportOptions::default()
                },
            )
            .unwrap_err();
        assert_eq!(err.code, "invalid_export_options");
        assert!(!output.exists());
    }

    // 2. Reject --steam-appid 0 upfront with invalid_steam_appid.
    let zero_out = project.root().join("exports/steam-zero");
    let zero_err = project
        .export_with_options(
            "scene.json",
            &web,
            &zero_out,
            ExportOptions {
                target: ExportTarget::Windows,
                app_id: Some("com.example.steam".into()),
                steam_appid: Some(0),
                ..ExportOptions::default()
            },
        )
        .unwrap_err();
    assert_eq!(zero_err.code, "invalid_steam_appid");
    assert!(!zero_out.exists());

    // 3. Desktop package with steam_appid writes steam_appid.txt, records manifest metadata,
    //    and passes `kiln verify-package --require-steam --steam-appid 480` end-to-end!
    let output = project.root().join("exports/steam-windows");
    let shell_dir = tempfile::tempdir().unwrap();
    let fake_exe = shell_dir.path().join("engine-game.exe");
    let exe_bytes = b"MZ-steam-test-shell-binary";
    fs::write(&fake_exe, exe_bytes).unwrap();
    let exe_sha = digest(exe_bytes);

    let config = desktop_config(&project, &options(ExportTarget::Windows)).unwrap();
    let exported = package_desktop_with_steam(
        &project,
        &output,
        ExportTarget::Windows,
        config,
        Some(480),
        |project, player| project.export_web_payload("scene.json", &web, player),
        |_| {
            Ok(json!({
                "executable": fake_exe,
                "sha256": exe_sha,
                "profile": "release",
                "target_arch": std::env::consts::ARCH,
                "target_triple": "x86_64-pc-windows-msvc"
            }))
        },
    )
    .unwrap();

    assert_eq!(exported["steam_appid"], 480);
    assert_eq!(exported["manifest"]["steam_appid"], 480);
    let appid_file = output.join(engine_platform_host::steam::STEAM_APPID_FILENAME);
    assert_eq!(fs::read_to_string(&appid_file).unwrap(), "480\n");
    assert!(
        exported["manifest"]["payloads"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["path"] == "steam_appid.txt")
    );

    let verified = engine_cli::verify_package::verify_with_options(
        &output,
        None,
        None,
        engine_cli::verify_package::SteamVerifyOptions {
            require_steam: true,
            expected_app_id: Some(480),
        },
    )
    .unwrap();
    assert_eq!(
        verified["passed"], true,
        "expected Steam package verification to pass: {verified}"
    );
    let steam_check = verified["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "desktop.steam_appid")
        .expect("desktop.steam_appid check");
    assert_eq!(steam_check["passed"], true);

    // 4. Wrong expected AppID fails desktop.steam_appid; non-Steam verify still flags dev marker.
    let wrong_id = engine_cli::verify_package::verify_with_options(
        &output,
        None,
        None,
        engine_cli::verify_package::SteamVerifyOptions {
            require_steam: true,
            expected_app_id: Some(999),
        },
    )
    .unwrap();
    assert_eq!(wrong_id["passed"], false);

    let non_steam = engine_cli::verify_package::verify(&output, None).unwrap();
    assert_eq!(non_steam["passed"], false);
}

#[test]
fn scripted_project_resolves_entry_scene_and_exports_web_dev_and_ship_without_game_crate() {
    let (_fixture_dir, _fixture_project, web) = fixture();
    // Give the fixture Wasm binary a valid magic header so `verify_package` passes all checks.
    fs::write(web.join("pkg/engine_web_bg.wasm"), b"\0asm\x01\0\0\0").unwrap();
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let example_root = repo_root.join("examples/scripted-arcade");
    assert!(engine_cli::scripted_runtime::is_scripted_project(
        &example_root
    ));

    // 1. CLI `kiln export` accepts omitted `--scene` and resolves `entry_scene` from engine.toml.
    let cli = engine_cli::Cli::try_parse_from([
        "kiln",
        "export",
        "--project",
        example_root.to_str().unwrap(),
        "--target",
        "web",
        "--output",
        "exports/web",
    ])
    .unwrap();
    let engine_cli::Command::Export { scene, options, .. } = cli.command else {
        panic!("expected export");
    };
    assert!(scene.is_none());
    assert_eq!(options.target, ExportTarget::Web);
    assert_eq!(
        resolve_export_scene(&example_root, scene.as_deref()).unwrap(),
        "scenes/main.scene.json"
    );

    // 2. Web export (both `dev` and `ship` shells) packages cleanly with zero `game_crate`.
    let out_root = tempfile::tempdir().unwrap();
    let project = Project::open(&example_root).unwrap();
    let dev_out = out_root.path().join("web-dev");
    let dev_receipt = project
        .export_with_options(
            "scenes/main.scene.json",
            &web,
            &dev_out,
            ExportOptions::default(),
        )
        .unwrap();
    assert_eq!(
        dev_receipt["manifest"]["source_scene"],
        "scenes/main.scene.json"
    );
    assert_eq!(dev_receipt["manifest"]["studio_included"], false);
    assert!(dev_receipt["manifest"]["application_build"].is_null());
    assert!(dev_out.join("index.html").is_file());
    assert!(dev_out.join("scene.json").is_file());
    assert!(dev_out.join("export-manifest.json").is_file());
    assert!(dev_out.join("pkg/engine_web.js").is_file());
    assert!(dev_out.join("pkg/engine_web_bg.wasm").is_file());

    let verified_dev = engine_cli::verify_package::verify(&dev_out, None).unwrap();
    assert_eq!(verified_dev["passed"], true, "{verified_dev}");

    let ship_out = out_root.path().join("web-ship");
    let ship_receipt = project
        .export_with_options(
            "scenes/main.scene.json",
            &web,
            &ship_out,
            ExportOptions {
                shell: WebShell::Ship,
                ..ExportOptions::default()
            },
        )
        .unwrap();
    assert_eq!(ship_receipt["manifest"]["shell"], "ship");
    assert!(ship_out.join("ship/ship.js").is_file());
    assert!(!ship_out.join("playtest-panel.js").exists());
    let verified_ship = engine_cli::verify_package::verify(&ship_out, None).unwrap();
    assert_eq!(verified_ship["passed"], true, "{verified_ship}");

    // 3. Full CLI `execute(Command::Export)` with omitted `--scene` works on a scaffolded scripted project.
    let scaffold_dir = out_root.path().join("my-scripted-game");
    engine_cli::scripted_runtime::scaffold_scripted(&scaffold_dir, false).unwrap();
    let cli_out = out_root.path().join("cli-web-export");
    let cli_receipt = engine_cli::execute(engine_cli::Cli {
        command: engine_cli::Command::Export {
            project: scaffold_dir,
            scene: None,
            web: Some(web.clone()),
            output: Some(cli_out.clone()),
            cook: false,
            cook_profile: None,
            compress_textures: false,
            texture_format: None,
            max_texture_dim: None,
            options: ExportOptions::default(),
        },
    })
    .unwrap();
    assert_eq!(
        cli_receipt["manifest"]["source_scene"],
        "scenes/main.scene.json"
    );
    assert!(cli_out.join("index.html").is_file());
    assert!(cli_out.join("scene.json").is_file());
}

#[test]
fn scripted_project_desktop_config_and_native_only_staging_work_without_game_crate_or_app_id() {
    let (_fixture_dir, _fixture_project, web) = fixture();
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let example_root = repo_root.join("examples/scripted-arcade");
    let project = Project::open(&example_root).unwrap();

    // 1. Desktop config auto-derives app_name and a valid reverse-DNS app_id when omitted.
    let auto_opts = ExportOptions {
        target: ExportTarget::Macos,
        native_only: true,
        ..ExportOptions::default()
    };
    let config = desktop_config(&project, &auto_opts).unwrap();
    assert_eq!(config.app_name, "Prism Dash");
    assert_eq!(config.app_id, "dev.kiln.prismdash");
    config.validate_metadata().unwrap();
    android::validate_id(&config.app_id).unwrap();

    // Edge-case names still generate valid reverse-DNS IDs.
    for edge in ["123", "---", "My Super Cool Game 2026!", &"A".repeat(120)] {
        let derived = default_scripted_app_id(edge);
        let mut edge_cfg = config.clone();
        edge_cfg.app_id = derived.clone();
        edge_cfg
            .validate_metadata()
            .unwrap_or_else(|e| panic!("{derived}: {e}"));
        android::validate_id(&derived).unwrap_or_else(|e| panic!("{derived}: {e:?}"));
    }

    // Explicit --app-id overrides the derived scripted default.
    let explicit_opts = ExportOptions {
        target: ExportTarget::Macos,
        app_id: Some("com.studio.prismdash".into()),
        ..ExportOptions::default()
    };
    assert_eq!(
        desktop_config(&project, &explicit_opts).unwrap().app_id,
        "com.studio.prismdash"
    );

    // 2. native_only_reason skips Wasm by default and never tries Rust toolchain checks for scripted projects.
    assert_eq!(
        native_only_reason(&project, &web, true, false),
        Some("requested")
    );
    assert_eq!(
        native_only_reason(&project, &web, false, false),
        Some("native_backend_default")
    );
    assert_eq!(native_only_reason(&project, &web, false, true), None);
    let missing_pkg_web = tempfile::tempdir().unwrap();
    assert_eq!(
        native_only_reason(&project, missing_pkg_web.path(), false, true),
        Some("web_build_missing")
    );

    // 3. Native-only content staging works cleanly without game_crate or browser files.
    let out_dir = tempfile::tempdir().unwrap();
    let staged_native = out_dir.path().join("native-content");
    let staged = project
        .export_bundled_native_content("scenes/main.scene.json", &staged_native)
        .unwrap();
    assert_eq!(staged["manifest"]["package_kind"], "native_content");
    assert_eq!(staged["manifest"]["source_scene"], "scenes/main.scene.json");
    assert!(staged_native.join("scene.json").is_file());
    assert!(staged_native.join("export-manifest.json").is_file());
    assert!(!staged_native.join("index.html").exists());
    assert!(!staged_native.join("pkg").exists());

    // 4. Full macOS native-only desktop packaging verifies startup and passes `verify_package`.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let bundle_out = out_dir.path().join("macos-native-only");
        let fake_bin = out_dir.path().join("engine-native");
        let bin_bytes = b"#!/bin/sh\nprintf '%s' '{\"ok\":true,\"result\":{\"verified\":true}}'\n";
        fs::write(&fake_bin, bin_bytes).unwrap();
        fs::set_permissions(&fake_bin, fs::Permissions::from_mode(0o755)).unwrap();
        let bin_sha = digest(bin_bytes);

        let exported = package_desktop_with_steam(
            &project,
            &bundle_out,
            ExportTarget::Macos,
            config,
            None,
            |proj, player| proj.export_bundled_native_content("scenes/main.scene.json", player),
            |_| {
                Ok(json!({
                    "executable": fake_bin,
                    "sha256": bin_sha,
                    "profile": "release",
                    "target_arch": std::env::consts::ARCH,
                    "target_triple": "aarch64-apple-darwin"
                }))
            },
        )
        .unwrap();

        assert_eq!(exported["manifest"]["target"], "macos");
        assert_eq!(exported["manifest"]["app_name"], "Prism Dash");
        assert_eq!(exported["manifest"]["app_id"], "dev.kiln.prismdash");
        let resources_dir = bundle_out.join("Prism Dash.app/Contents/Resources/player");
        assert!(resources_dir.join("scene.json").is_file());
        assert!(resources_dir.join("export-manifest.json").is_file());
        assert!(!resources_dir.join("index.html").exists());
        assert!(!resources_dir.join("pkg").exists());
        let player_manifest: Value =
            serde_json::from_slice(&fs::read(resources_dir.join("export-manifest.json")).unwrap())
                .unwrap();
        assert_eq!(player_manifest["package_kind"], "native_content");
        assert_eq!(player_manifest["source_scene"], "scenes/main.scene.json");

        let verified = engine_cli::verify_package::verify(&bundle_out, None).unwrap();
        assert_eq!(verified["passed"], true, "{verified}");
    }
}

#[test]
fn native_content_keeps_platform_json() {
    use engine_platform_host::bindings::{Bindings, Channel, Profile};
    let dir = tempfile::tempdir().unwrap();
    let player = dir.path().join("player");
    fs::create_dir_all(player.join("assets")).unwrap();
    fs::write(player.join("scene.json"), b"{}").unwrap();
    fs::write(player.join("assets.index.json"), b"{}").unwrap();
    fs::write(player.join("index.html"), b"dropped").unwrap();
    let bytes =
        platform::platform_json(&Bindings::default(), Profile::Release, Channel::Lab).unwrap();
    fs::write(player.join("platform.json"), &bytes).unwrap();
    let export = json!({"manifest":{"format_version":1,"entry_kind":"scene"}});
    prepare_native_content(&player, &export).unwrap();
    assert!(!player.join("index.html").exists());
    let payloads = payload_index(&player).unwrap();
    let row = payloads.iter().find(|p| p.path == "platform.json").unwrap();
    assert_eq!(row.sha256, engine_cli::store::digest(&bytes));
    // `build_content` validates the same payload index on a native config.
    let project = engine_cli::project::Project::open(dir.path()).unwrap();
    let mut config = desktop_config(
        &project,
        &ExportOptions {
            target: ExportTarget::Android,
            backend: Some(DesktopBackend::Native),
            app_id: Some("com.example.game".into()),
            app_name: Some("Game".into()),
            ..ExportOptions::default()
        },
    )
    .unwrap();
    config.payloads = payloads;
    config.validate().unwrap();
}

mod android_export_tests {
    use engine_cli::export::ReleaseChannel;
    use engine_cli::export::android::{bindings_file, preflight, read_art};
    use engine_cli::export::release_manifest::{self, Release};
    use engine_cli::project::Project;
    use engine_cli_package::export::android::icon;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::Path;

    #[test]
    fn the_fixture_art_is_read_into_an_icon_and_a_splash() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/android_v1");
        let release = Release::parse(include_str!("fixtures/android_v1/release.toml")).unwrap();
        release
            .validate(ReleaseChannel::Store, 26, 36, &root)
            .unwrap();
        let (icon, splash) = read_art(&root, Some(&release), None).unwrap();
        assert!(matches!(
            icon,
            Some(icon::Icon::Adaptive {
                monochrome: Some(_),
                ..
            })
        ));
        let splash = splash.unwrap();
        assert!(splash.image.is_some() && splash.background == "#21140c");
        assert!(read_art(&root, None, None).unwrap().0.is_none());
    }

    #[test]
    fn preflight_refuses_a_release_channel_without_declared_disclosures() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("release")).unwrap();
        fs::write(
            root.join("release/release.toml"),
            "[app]\nid = \"com.example.game\"\nname = \"Game\"\n[channels]\ninternal = { signing = \"upload\" }\n",
        )
        .unwrap();
        let project = Project::open(root).unwrap();
        let (release, _) = release_manifest::load(root).unwrap().unwrap();
        let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let refused = preflight(&project, Some(&release), ReleaseChannel::Internal, &sdk);
        assert_eq!(refused.unwrap_err().code, "disclosure_file_missing");
        preflight(&project, Some(&release), ReleaseChannel::Lab, &sdk).unwrap_err();
    }

    fn manifest_application() -> Result<engine_core::EngineBuilder, String> {
        let mut builder = engine_core::EngineBuilder::new();
        builder.register_extension(
            "engine.platform_manifest@1",
            json!({
                "products":[],"placements":[{"key":"feast","format":"rewarded"}],"remote_config":[],
                "config_activation":"explicit","experiments":[],"analytics":[],"user_properties":[],
                "notification_channels":[],"urls":[],"purchases_require_verification":false,
                "consent":{"gather_on_launch":true}
            }),
            (),
        )?;
        Ok(builder)
    }

    #[test]
    fn bindings_file_narrows_for_the_channel() {
        std::thread::spawn(|| {
            engine_runtime::install_application(manifest_application).unwrap();
            let dir = tempfile::tempdir().unwrap();
            let project = Project::open(dir.path()).unwrap();
            let slots = ["dev", "lab", "panel"]
                .map(|slot| format!("{slot} = 'ca-app-pub-3940256099942544/1'\n"))
                .concat();
            let toml = format!(
                "[placements.feast.android]\n{slots}internal = 'ca-app-pub-1/2'\nstore = 'ca-app-pub-1/3'\n"
            );
            assert_eq!(
                bindings_file(&project, ReleaseChannel::Lab)
                    .unwrap_err()
                    .code,
                "invalid_platform_bindings",
                "defaults map no ad unit"
            );
            fs::write(dir.path().join("platform.toml"), toml).unwrap();
            let bytes = bindings_file(&project, ReleaseChannel::Internal)
                .unwrap()
                .unwrap();
            let file: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(file["channel"], "internal");
            assert_eq!(file["profile"], "release");
            let units = &file["placements"]["feast"]["android"];
            assert_eq!(units["internal"], "ca-app-pub-1/2");
            assert!(units["lab"].is_null() && units["store"].is_null());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn bindings_file_is_absent_without_a_manifest_or_file() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open(dir.path()).unwrap();
        assert!(
            bindings_file(&project, ReleaseChannel::Lab)
                .unwrap()
                .is_none()
        );
        fs::write(dir.path().join("platform.toml"), "").unwrap();
        assert_eq!(
            bindings_file(&project, ReleaseChannel::Lab)
                .unwrap_err()
                .code,
            "invalid_platform_bindings"
        );
    }
}

#[test]
fn export_cook_web_is_non_destructive_and_keeps_manifest_and_assets_index_consistent() {
    let (_directory, project, web) = fixture();
    // Give the fixture a valid Wasm v1 header so `verify_package::verify` validates everything.
    fs::write(web.join("pkg/engine_web_bg.wasm"), b"\0asm\x01\x00\x00\x00").unwrap();

    // Import a 520x520 opaque PNG texture (> 512px threshold, multiple of 4) so `--cook --cook-profile web`
    // compresses it into a full-mip BC1 KTX2 inside the exported bundle without mutating the source project!
    let mut rgba = Vec::with_capacity(520 * 520 * 4);
    for y in 0..520u32 {
        for x in 0..520u32 {
            rgba.extend_from_slice(&[((x * 255) / 520) as u8, ((y * 255) / 520) as u8, 64, 255]);
        }
    }
    let png_bytes = engine_cli::image_diff::encode_png_rgba(520, 520, &rgba).unwrap();
    let imported_tex = project.import_asset(&png_bytes).unwrap();
    let png_id = imported_tex["asset_id"].as_str().unwrap().to_owned();

    // Also import a v1 JSON `.rig` clip bank so export repacks it to KRIG2 non-destructively.
    let mut keys = Vec::new();
    for tick in 0..=30u32 {
        keys.push(json!({ "tick": tick, "value": [1.0, 2.0, 0.0] }));
    }
    let rig_json = serde_json::to_vec_pretty(&json!({
        "format": "engine-rig-clips",
        "version": 1,
        "clips": {
            "idle": {
                "duration_ticks": 30,
                "looped": true,
                "markers": [],
                "tracks": [{ "joint": "root", "property": "translation", "keys": keys }]
            }
        }
    }))
    .unwrap();
    let imported_rig = project.import_asset(&rig_json).unwrap();
    let rig_id = imported_rig["asset_id"].as_str().unwrap().to_owned();

    // Author scene referencing both the PNG texture and the v1 JSON `.rig`.
    let scene_json = json!({
        "schema_version": 1,
        "id": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
        "label": "Cook Export Scene",
        "entities": {
            "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb": {
                "label": "Backdrop",
                "parent": null,
                "components": {
                    "engine.transform3d@1": { "translation": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0] },
                    "engine.sprite@1": { "texture": png_id, "size": [10.0, 10.0] }
                }
            },
            "cccccccc-cccc-4ccc-8ccc-cccccccccccc": {
                "label": "ActorRig",
                "parent": null,
                "components": {
                    "engine.transform3d@1": { "translation": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0] },
                    "engine.rig@1": { "autoplay": "idle", "clips_asset": rig_id }
                }
            },
            "dddddddd-dddd-4ddd-8ddd-dddddddddddd": {
                "label": "root",
                "parent": "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
                "components": {
                    "engine.transform3d@1": { "translation": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0] },
                    "engine.joint@1": {
                        "rig": "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
                        "name": "root",
                        "rest": { "translation": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0] }
                    }
                }
            }
        }
    });
    fs::write(
        project.root().join("scene.json"),
        serde_json::to_string_pretty(&scene_json).unwrap() + "\n",
    )
    .unwrap();

    // Snapshot every source file before export so we can prove 100% non-destructive export!
    let src_scene_before = fs::read(project.root().join("scene.json")).unwrap();
    let src_png_before = fs::read(project.root().join(format!("assets/{png_id}.png"))).unwrap();
    let src_rig_before = fs::read(project.root().join(format!("assets/{rig_id}.rig"))).unwrap();

    let output = project.root().join("exports/cooked-web");
    let cli = engine_cli::Cli::try_parse_from([
        "kiln",
        "export",
        "--project",
        project.root().to_str().unwrap(),
        "--scene",
        "scene.json",
        "--web",
        web.to_str().unwrap(),
        "--output",
        output.to_str().unwrap(),
        "--shell",
        "ship",
        "--cook",
        "--cook-profile",
        "web",
    ])
    .unwrap();
    let result = engine_cli::execute(cli).unwrap();

    // 1. Source project is 100% untouched byte-for-byte.
    assert_eq!(
        fs::read(project.root().join("scene.json")).unwrap(),
        src_scene_before
    );
    assert_eq!(
        fs::read(project.root().join(format!("assets/{png_id}.png"))).unwrap(),
        src_png_before
    );
    assert_eq!(
        fs::read(project.root().join(format!("assets/{rig_id}.rig"))).unwrap(),
        src_rig_before
    );

    // 2. Structured `cook_report` is embedded in CLI output AND `export-manifest.json`.
    let cook_report = &result["cook_report"];
    assert_eq!(cook_report["ok"], true);
    assert_eq!(cook_report["profile"], "web");
    assert_eq!(cook_report["budget_audit"]["passed"], true);
    assert_eq!(cook_report["texture_compression"]["compressed_count"], 1);
    let ktx2_id = cook_report["texture_compression"]["compressed"][0]["new_id"]
        .as_str()
        .unwrap();
    assert_ne!(ktx2_id, png_id);

    // 3. Exported bundle holds valid KTX2 + KRIG2, rewritten `scene.json`, and consistent hashes.
    let ktx2_bytes = fs::read(output.join(format!("assets/{ktx2_id}.ktx2"))).unwrap();
    assert_eq!(digest(&ktx2_bytes), ktx2_id);
    assert_eq!(
        fs::read(output.join(format!("assets/{ktx2_id}"))).unwrap(),
        ktx2_bytes
    );
    assert!(!output.join(format!("assets/{png_id}.png")).exists());
    assert!(!output.join(format!("assets/{png_id}")).exists());
    let parsed_ktx2 = engine_assets::moldpack::parse_ktx2(&ktx2_bytes).unwrap();
    assert_eq!((parsed_ktx2.width, parsed_ktx2.height), (520, 520));

    let exported_scene: Value =
        serde_json::from_slice(&fs::read(output.join("scene.json")).unwrap()).unwrap();
    assert_eq!(
        exported_scene["entities"]["bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"]["components"]["engine.sprite@1"]
            ["texture"],
        ktx2_id
    );

    let assets_index: Vec<Value> =
        serde_json::from_slice(&fs::read(output.join("assets.index.json")).unwrap()).unwrap();
    let ktx_row = assets_index
        .iter()
        .find(|row| row["asset_id"] == ktx2_id)
        .expect("assets.index.json must list cooked KTX2 asset");
    assert_eq!(ktx_row["extension"], "ktx2");
    assert_eq!(ktx_row["mime"], "image/ktx2");
    assert_eq!(ktx_row["kind"], "texture");
    assert_eq!(ktx_row["bytes"], ktx2_bytes.len());

    let disk_manifest: Value =
        serde_json::from_slice(&fs::read(output.join("export-manifest.json")).unwrap()).unwrap();
    assert_eq!(disk_manifest["cook_report"]["profile"], "web");
    assert!(
        disk_manifest["assets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|id| id == ktx2_id)
    );

    // 4. Full static package verification (`kiln verify-package`) passes 100%!
    let verified = engine_cli::verify_package::verify(&output, None).unwrap();
    assert_eq!(
        verified["passed"], true,
        "verify-package must pass on cooked --shell ship export: {verified:#}"
    );
}

#[test]
fn export_rejects_cook_profile_without_cook_flag() {
    let (_directory, project, web) = fixture();
    let output = project.root().join("exports/bad");
    let cli = engine_cli::Cli::try_parse_from([
        "kiln",
        "export",
        "--project",
        project.root().to_str().unwrap(),
        "--scene",
        "scene.json",
        "--web",
        web.to_str().unwrap(),
        "--output",
        output.to_str().unwrap(),
        "--cook-profile",
        "mobile",
    ])
    .unwrap();
    let err = engine_cli::execute(cli).unwrap_err();
    assert_eq!(err.code, "invalid_export_options");
    assert!(!output.exists());
}

#[test]
fn export_compress_textures_leaves_source_pngs_untouched_and_ships_ktx2() {
    let (_directory, project, web) = fixture();
    fs::write(web.join("pkg/engine_web_bg.wasm"), b"\0asm\x01\x00\x00\x00").unwrap();

    // Alpha-bearing 128x64 PNG — exercises pure-Rust BC7 alpha + --max-texture-dim 64.
    let mut rgba = Vec::with_capacity(128 * 64 * 4);
    for y in 0..64u32 {
        for x in 0..128u32 {
            rgba.extend_from_slice(&[((x * 255) / 128) as u8, ((y * 255) / 64) as u8, 128, 180]);
        }
    }
    let png_bytes = engine_cli::image_diff::encode_png_rgba(128, 64, &rgba).unwrap();
    let imported = project.import_asset(&png_bytes).unwrap();
    let png_id = imported["asset_id"].as_str().unwrap().to_owned();

    let scene_json = json!({
        "schema_version": 1,
        "id": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
        "label": "Export Compress Textures Scene",
        "entities": {
            "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb": {
                "label": "Foliage",
                "parent": null,
                "components": {
                    "engine.transform3d@1": { "translation": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0] },
                    "engine.sprite@1": { "texture": png_id, "size": [2.0, 1.0] }
                }
            }
        }
    });
    fs::write(
        project.root().join("scene.json"),
        serde_json::to_string_pretty(&scene_json).unwrap() + "\n",
    )
    .unwrap();

    let src_scene_before = fs::read(project.root().join("scene.json")).unwrap();
    let src_png_before = fs::read(project.root().join(format!("assets/{png_id}.png"))).unwrap();

    let output = project.root().join("exports/compressed-web");
    let cli = engine_cli::Cli::try_parse_from([
        "kiln",
        "export",
        "--project",
        project.root().to_str().unwrap(),
        "--scene",
        "scene.json",
        "--web",
        web.to_str().unwrap(),
        "--output",
        output.to_str().unwrap(),
        "--shell",
        "ship",
        "--compress-textures",
        "--texture-format",
        "bc7",
        "--max-texture-dim",
        "64",
    ])
    .unwrap();
    let result = engine_cli::execute(cli).unwrap();

    // Source project files are completely untouched.
    assert_eq!(
        fs::read(project.root().join("scene.json")).unwrap(),
        src_scene_before
    );
    assert_eq!(
        fs::read(project.root().join(format!("assets/{png_id}.png"))).unwrap(),
        src_png_before
    );

    // Export JSON reports texture compression stats.
    let tc = &result["texture_compression"];
    assert_eq!(tc["enabled"], true);
    assert_eq!(tc["compressed_count"], 1);
    let entry = &tc["compressed"][0];
    assert_eq!(entry["format"], "bc7_rgba_srgb");
    assert_eq!(entry["has_alpha"], true);
    assert_eq!(entry["width"], 64);
    assert_eq!(entry["height"], 32);
    assert_eq!(entry["resized_from"], json!([128, 64]));
    let ktx2_id = entry["new_id"].as_str().unwrap();
    assert_ne!(ktx2_id, png_id);

    // Export bundle ships the KTX2 and removed the PNG.
    let ktx2_bytes = fs::read(output.join(format!("assets/{ktx2_id}.ktx2"))).unwrap();
    assert_eq!(digest(&ktx2_bytes), ktx2_id);
    assert_eq!(
        fs::read(output.join(format!("assets/{ktx2_id}"))).unwrap(),
        ktx2_bytes
    );
    assert!(!output.join(format!("assets/{png_id}.png")).exists());
    let parsed = engine_assets::moldpack::parse_ktx2(&ktx2_bytes).unwrap();
    assert_eq!(
        parsed.format,
        engine_assets::moldpack::CompressedTextureFormat::Bc7RgbaUnormSrgb
    );
    assert_eq!((parsed.width, parsed.height), (64, 32));

    let exported_scene: Value =
        serde_json::from_slice(&fs::read(output.join("scene.json")).unwrap()).unwrap();
    assert_eq!(
        exported_scene["entities"]["bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"]["components"]["engine.sprite@1"]
            ["texture"],
        ktx2_id
    );

    let verified = engine_cli::verify_package::verify(&output, None).unwrap();
    assert_eq!(
        verified["passed"], true,
        "verify-package must pass on --compress-textures export: {verified:#}"
    );
}

#[test]
fn export_rejects_texture_format_without_compress_textures_or_cook() {
    let (_directory, project, web) = fixture();
    let output = project.root().join("exports/bad-tex-fmt");
    let cli = engine_cli::Cli::try_parse_from([
        "kiln",
        "export",
        "--project",
        project.root().to_str().unwrap(),
        "--scene",
        "scene.json",
        "--web",
        web.to_str().unwrap(),
        "--output",
        output.to_str().unwrap(),
        "--texture-format",
        "bc7",
    ])
    .unwrap();
    let err = engine_cli::execute(cli).unwrap_err();
    assert_eq!(err.code, "invalid_export_options");
    assert!(!output.exists());
}
