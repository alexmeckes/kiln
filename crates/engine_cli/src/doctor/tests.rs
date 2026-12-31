use super::*;
#[test]
fn rejects_incompatible_options() {
    for value in [
        json!({"target":"web","backend":"native"}),
        json!({"target":"web","ios_platform":"device"}),
        json!({"target":"android","backend":"webgl"}),
    ] {
        assert!(
            serde_json::from_value::<DoctorRequest>(value)
                .unwrap()
                .validate()
                .is_err()
        );
    }
}

#[test]
fn omitted_or_blocked_evidence_never_passes() {
    let mut report = Report::new(&DoctorRequest::default());
    report.error(
        "scenes",
        None,
        CliError::new("invalid", "invalid", json!({"diagnostics":[]})),
    );
    assert_eq!(
        report.finish(std::path::Path::new("/fixture")).unwrap()["passed"],
        false
    );
    let mut report = Report::new(&DoctorRequest::default());
    report.finding("scenes", None, "invalid", "", &"é".repeat(1025), json!({}));
    let result = report.finish(std::path::Path::new("/fixture")).unwrap();
    assert_eq!(result["truncated"], true);
    assert_eq!(result["passed"], false);
    assert_eq!(
        result["findings"][0]["message"]
            .as_str()
            .unwrap()
            .chars()
            .count(),
        1024
    );
    let mut report = Report::new(&DoctorRequest::default());
    report.finding(
        "scenes",
        None,
        "invalid",
        "",
        "invalid",
        json!({"actual":"x".repeat(5000)}),
    );
    let result = report.finish(std::path::Path::new("/fixture")).unwrap();
    assert_eq!(result["truncated"], true);
    assert!(result["findings"][0]["details"]["omitted"].is_string());
    let mut report = Report::new(&DoctorRequest::default());
    for _ in 0..=report::MAX_FINDINGS {
        report.finding("scenes", None, "invalid", "", "invalid", json!({}));
    }
    let result = report.finish(std::path::Path::new("/fixture")).unwrap();
    assert_eq!(
        result["findings"].as_array().unwrap().len(),
        report::MAX_FINDINGS
    );
    assert_eq!(result["truncated"], true);
    assert_eq!(result["passed"], false);
    let mut report = Report::new(&DoctorRequest::default());
    report
        .observations
        .insert("suite".into(), json!("x".repeat(2 * 1024 * 1024)));
    let result = report.finish(std::path::Path::new("/fixture")).unwrap();
    assert_eq!(result["truncated"], true);
    assert_eq!(result["passed"], false);
    assert!(serde_json::to_vec(&result).unwrap().len() <= 1024 * 1024);
}

#[test]
fn report_preserves_ios_platform_selection() {
    for platform in ["simulator", "device"] {
        let request =
            serde_json::from_value(json!({"target":"ios","ios_platform":platform})).unwrap();
        let report = Report::new(&request)
            .finish(std::path::Path::new("/fixture"))
            .unwrap();
        assert_eq!(report["ios_platform"], platform);
        assert_eq!(report["backend"], "native");
    }
}

#[test]
fn desktop_stream_duration_metadata_and_mobile_rejection() {
    let bytes = serde_json::to_vec(&json!({
        "format":"engine-audio-stream", "version":1, "sample_rate":8000, "channels":1,
        "segments":[{"asset":"a".repeat(64),"frames":8000},{"asset":"b".repeat(64),"frames":8000}]
    }))
    .unwrap();
    let metadata = engine_desktop::capabilities::audio_metadata(&bytes, false).unwrap();
    assert_eq!(metadata.frames, 16000);
    assert_eq!(metadata.decoded_bytes, 0);
    assert!(
        engine_desktop::capabilities::audio_duration_end(
            metadata.frames,
            metadata.sample_rate,
            Some(1.5)
        )
        .is_ok()
    );
    assert!(
        engine_desktop::capabilities::audio_duration_end(
            metadata.frames,
            metadata.sample_rate,
            Some(2.5)
        )
        .is_err()
    );
    assert!(
        engine_desktop::capabilities::audio_metadata(&bytes, true)
            .unwrap_err()
            .contains("Mobile")
    );
    let mut scene = engine_legacy::sample_scene();
    scene.entities.clear();
    scene.entities.insert("ca000000-0000-4000-8000-000000000001".into(), serde_json::from_value(json!({
        "label":"Short stream", "parent":null, "components":{"engine.audio_source@1":{"asset":"c".repeat(64),"duration_ticks":59}}
    })).unwrap());
    let metadata = BTreeMap::from([("c".repeat(64), metadata)]);
    assert!(
        engine_desktop::capabilities::audio_scene_diagnostics(&scene, &metadata)
            .iter()
            .any(|diagnostic| diagnostic.message.contains("at least one second"))
    );
}

#[test]
fn authored_audio_capabilities_follow_requested_target() {
    let scene_with = |cue: serde_json::Value| -> engine_model::Scene {
        serde_json::from_value(json!({
            "schema_version":1,"id":"41000000-0000-4000-8000-999999999998",
            "label":"Target audio", "entities":{
                "41000000-0000-4000-8000-000000000001":{
                    "label":"Dormant mixer", "parent":null, "components":{
                        "engine.audio_mixer@1":{"buses":{},"cues":{"dormant":cue}}
                    }
                }
            }
        }))
        .unwrap()
    };
    let supported = json!({
        "variants":[],"bus":"master",
        "dsp":{"high_pass_hz":100.,"low_pass_hz":8000.,"compressor":{}},
        "spatial":{"min_distance":1.,"max_distance":20.,"occlusion_mask":1,"physics":{}}
    });
    let scene = scene_with(supported.clone());
    if !cfg!(any(target_os = "android", target_os = "ios")) {
        assert!(
            engine_desktop::capabilities::scene_diagnostics_with_gamepads(&scene, false).is_empty()
        );
    }
    for target in ["macos", "windows", "android", "ios"] {
        let request: DoctorRequest = serde_json::from_value(json!({
            "target":target,"backend":"native"
        }))
        .unwrap();
        let diagnostics =
            engine_desktop::capabilities::scene_diagnostics_for_target(&scene, request.mobile());
        assert_eq!(
            diagnostics.is_empty(),
            !request.mobile(),
            "{target}: {diagnostics:?}"
        );
    }
    // Keep DSP and each occlusion source independently target-gated.
    for supported in [
        json!({"variants":[],"bus":"master","dsp":{"low_pass_hz":8000.}}),
        json!({"variants":[],"bus":"master","dsp":{"high_pass_hz":100.}}),
        json!({"variants":[],"bus":"master","dsp":{"compressor":{}}}),
        json!({"variants":[],"bus":"master","spatial":{"min_distance":1.,"max_distance":20.,"occlusion_mask":1}}),
        json!({"variants":[],"bus":"master","spatial":{"min_distance":1.,"max_distance":20.,"physics":{}}}),
        json!({"variants":[],"bus":"master","speed":1.}),
        json!({"variants":[],"bus":"master","dsp":{"reverb":{}}}),
        json!({"variants":[],"bus":"master","spatial":{"min_distance":1.,"max_distance":20.,"room_mask":1}}),
    ] {
        let scene = scene_with(supported);
        assert!(
            engine_desktop::capabilities::scene_diagnostics_for_target(&scene, false).is_empty()
        );
        assert_eq!(
            engine_desktop::capabilities::scene_diagnostics_for_target(&scene, true).len(),
            1
        );
    }
    for unsupported in
        [json!({"variants":[],"bus":"master","dsp":{"reverb":{"impulse":"ir-asset"}}})]
    {
        for mobile in [false, true] {
            let diagnostics = engine_desktop::capabilities::scene_diagnostics_for_target(
                &scene_with(unsupported.clone()),
                mobile,
            );
            assert_eq!(diagnostics.len(), 1, "{unsupported}: {diagnostics:?}");
            assert_eq!(diagnostics[0].code, "native_capability");
        }
    }
}

#[test]
fn doctor_reports_host_native_and_native_only_ready_observations() {
    let dir = tempfile::tempdir().unwrap();
    let request = DoctorRequest::default();
    let mut report = Report::new(&request);
    prerequisites::check(dir.path(), &request, &mut report);
    let host = report
        .observations
        .get("host_native")
        .expect("host_native observation");
    assert_eq!(host["os"], std::env::consts::OS);
    assert_eq!(host["arch"], std::env::consts::ARCH);
    let expected_backend = if cfg!(target_os = "windows") {
        "Dx12"
    } else if cfg!(target_os = "macos") {
        "Metal"
    } else if cfg!(target_os = "linux") {
        "Vulkan"
    } else {
        "unsupported"
    };
    assert_eq!(host["desktop_backend"], expected_backend);
    assert!(host["window_system"].is_string());

    let native_ready = report
        .observations
        .get("native_only_ready")
        .expect("native_only_ready observation");
    assert!(native_ready["ready"].is_boolean());
    assert!(native_ready["cargo"].is_boolean());
    assert!(native_ready["rustup"].is_boolean());
    assert!(native_ready["disk_headroom"].is_boolean());
    assert!(
        native_ready["note"]
            .as_str()
            .unwrap()
            .contains("--native-only")
    );
}

#[test]
fn doctor_remediation_surfaces_disk_headroom_guidance() {
    let request = DoctorRequest::default();
    let mut report = Report::new(&request);
    report.finding(
        "prerequisites",
        None,
        "build_storage_low",
        "",
        "Less than 12 GiB free for build headroom",
        json!({"actual": 1024, "expected_minimum_bytes": 12884901888_u64}),
    );
    let finished = report.finish(std::path::Path::new("/fixture")).unwrap();
    let summary = finished["findings"][0]["remediation"]["summary"]
        .as_str()
        .unwrap();
    assert!(summary.contains("12 GiB"), "got: {summary}");
}

#[test]
fn doctor_linux_target_reports_vulkan_observations_and_rejects_non_native_backend() {
    let dir = tempfile::tempdir().unwrap();
    let project = crate::project::Project::open(dir.path()).unwrap();
    project.create_scene("main.scene.json", "empty").unwrap();

    // Non-native backend is rejected for Linux.
    let bad = DoctorRequest {
        target: crate::export::ExportTarget::Linux,
        backend: Some(crate::export::DesktopBackend::Webgl),
        ..Default::default()
    };
    assert_eq!(
        project.doctor(bad).unwrap_err().code,
        "invalid_doctor_options"
    );

    // Default backend for --target linux resolves to native and reports linux_vulkan observations.
    let ok_req = DoctorRequest {
        target: crate::export::ExportTarget::Linux,
        ..Default::default()
    };
    assert_eq!(ok_req.backend(), crate::export::DesktopBackend::Native);
    let report = project.doctor(ok_req).unwrap();
    let vk = &report["observations"]["linux_vulkan"];
    assert_eq!(vk["backend"], "Vulkan");
    assert_eq!(vk["window_system"], "XDG");
    assert_eq!(vk["host_matches_linux"], cfg!(target_os = "linux"));
    assert!(vk["vulkaninfo_on_path"].is_boolean());
    assert!(vk["icd_manifest_count"].is_u64());
}

#[test]
fn doctor_performance_readiness_audit_distinguishes_optimal_and_suboptimal_manifests() {
    // 1. Optimal project manifests: all 3 checks report "ok" with 0 advisories.
    let optimal = tempfile::tempdir().unwrap();
    std::fs::write(
        optimal.path().join("Cargo.toml"),
        r#"
[workspace]
members = ["game"]

[profile.release]
opt-level = 3
lto = "thin"
codegen-units = 1
strip = "debuginfo"

[profile.wasm-release]
inherits = "release"
opt-level = "s"
lto = true
codegen-units = 1
strip = "symbols"
"#,
    )
    .unwrap();
    std::fs::write(
        optimal.path().join("engine.toml"),
        r#"
format_version = 1
name = "Optimal 2D"

[build]
physics2d = true
physics3d = false
"#,
    )
    .unwrap();

    let audit_ok = performance::audit(optimal.path());
    assert_eq!(audit_ok.status, "ok");
    assert_eq!(audit_ok.advisory_count, 0);
    assert_eq!(audit_ok.checks.len(), 3);
    assert!(audit_ok.checks.iter().all(|c| c.status == "ok"));
    assert!(audit_ok.checks.iter().all(|c| c.recommendation.is_none()));

    // 2. Suboptimal manifests: opt-level="s", no lto/strip, no wasm-release, both physics solvers on.
    let subopt = tempfile::tempdir().unwrap();
    std::fs::write(
        subopt.path().join("Cargo.toml"),
        r#"
[workspace]
members = ["game"]

[profile.release]
opt-level = "s"
"#,
    )
    .unwrap();
    std::fs::write(
        subopt.path().join("engine.toml"),
        "format_version = 1\nname = \"Suboptimal\"\n",
    )
    .unwrap();

    let audit_adv = performance::audit(subopt.path());
    assert_eq!(audit_adv.status, "advisory");
    assert_eq!(audit_adv.advisory_count, 3);
    assert!(audit_adv.checks.iter().all(|c| c.status == "advisory"));
    assert!(audit_adv.checks.iter().all(|c| c.recommendation.is_some()));
    let desktop_check = audit_adv
        .checks
        .iter()
        .find(|c| c.id == "desktop_release_profile")
        .unwrap();
    assert_eq!(desktop_check.details["opt_level"], "s");
    assert!(
        desktop_check
            .recommendation
            .as_deref()
            .unwrap()
            .contains("opt-level = 3")
    );

    // Advisories must NEVER fail or block Report::finish or emit error findings.
    let mut report = Report::new(&DoctorRequest::default());
    performance::check(subopt.path(), &mut report);
    let finished = report.finish(subopt.path()).unwrap();
    assert_eq!(finished["passed"], true);
    assert_eq!(finished["coverage"]["performance_readiness"], "passed");
    assert!(finished["findings"].as_array().unwrap().is_empty());
    assert_eq!(
        finished["observations"]["performance_readiness"]["status"],
        "advisory"
    );

    // 3. End-to-end Project::doctor includes performance_readiness without breaking passing scenes.
    let proj_dir = tempfile::tempdir().unwrap();
    let project = crate::project::Project::open(proj_dir.path()).unwrap();
    project.create_scene("main.scene.json", "empty").unwrap();
    let doc_report = project.doctor(DoctorRequest::default()).unwrap();
    let perf = &doc_report["observations"]["performance_readiness"];
    assert_eq!(perf["status"], "advisory");
    assert_eq!(perf["checks"].as_array().unwrap().len(), 3);
    assert_eq!(doc_report["coverage"]["performance_readiness"], "passed");
}

#[test]
fn doctor_perf_only_cli_mode_runs_instant_static_audit_without_scenes_or_probes() {
    use clap::Parser;

    // 1. Default doctor keeps perf_only == false.
    let default_cli = crate::Cli::try_parse_from(["kiln", "doctor"]).unwrap();
    let crate::Command::Doctor {
        options: default_opts,
        ..
    } = default_cli.command
    else {
        panic!("expected doctor command");
    };
    assert!(!default_opts.perf_only);

    // 2. Suboptimal fixture with ZERO scenes succeeds instantly with mode="perf_only".
    let subopt = tempfile::tempdir().unwrap();
    std::fs::write(
        subopt.path().join("Cargo.toml"),
        "[workspace]\nmembers = []\n\n[profile.release]\nopt-level = \"s\"\n",
    )
    .unwrap();
    let cli = crate::Cli::try_parse_from([
        "kiln",
        "doctor",
        "--project",
        subopt.path().to_str().unwrap(),
        "--perf-only",
    ])
    .unwrap();
    let result = crate::execute(cli).unwrap();
    assert_eq!(result["mode"], "perf_only");
    assert_eq!(result["passed"], true);
    assert_eq!(result["performance_readiness"]["status"], "advisory");
    assert_eq!(result["performance_readiness"]["advisory_count"], 3);
    assert!(result.get("coverage").is_none());

    // 3. Optimal fixture yields status == "ok" and advisory_count == 0.
    let optimal = tempfile::tempdir().unwrap();
    std::fs::write(
        optimal.path().join("Cargo.toml"),
        "[workspace]\nmembers = []\n\n[profile.release]\nopt-level = 3\nlto = \"thin\"\ncodegen-units = 1\nstrip = \"debuginfo\"\n\n[profile.wasm-release]\ninherits = \"release\"\nopt-level = \"s\"\nlto = true\ncodegen-units = 1\nstrip = \"symbols\"\n",
    )
    .unwrap();
    std::fs::write(
        optimal.path().join("engine.toml"),
        "format_version = 1\nname = \"Optimal\"\nentry_scene = \"main.scene.json\"\ngame_crate = \"game\"\nengine_path = \".\"\n\n[build]\nphysics2d = false\nphysics3d = true\n",
    )
    .unwrap();
    let cli = crate::Cli::try_parse_from([
        "kiln",
        "doctor",
        "--project",
        optimal.path().to_str().unwrap(),
        "--perf-only",
    ])
    .unwrap();
    let result = crate::execute(cli).unwrap();
    assert_eq!(result["mode"], "perf_only");
    assert_eq!(result["passed"], true);
    assert_eq!(result["performance_readiness"]["status"], "ok");
    assert_eq!(result["performance_readiness"]["advisory_count"], 0);
}

#[test]
fn doctor_fix_flag_previews_and_resolves_missing_release_profile_advisories() {
    use clap::Parser;

    let proj_dir = tempfile::tempdir().unwrap();
    let project_path = proj_dir.path().to_path_buf();
    let initial_cargo = "[workspace]\nmembers = []\n";
    std::fs::write(project_path.join("Cargo.toml"), initial_cargo).unwrap();
    let project = crate::project::Project::open(&project_path).unwrap();
    project.create_scene("main.scene.json", "empty").unwrap();
    std::fs::write(
        project_path.join("engine.toml"),
        "format_version = 1\nname = \"DoctorFix\"\nentry_scene = \"main.scene.json\"\ngame_crate = \"game\"\nengine_path = \".\"\n\n[build]\nphysics3d = false\n",
    )
    .unwrap();

    // 1. --dry-run without --fix is rejected cleanly.
    let err = project
        .doctor(DoctorRequest {
            dry_run: true,
            perf_only: true,
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(err.code, "invalid_doctor_options");

    // 2. `kiln doctor --project <DIR> --perf-only --fix --dry-run` previews without touching disk.
    let preview = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn({
            let path = project_path.clone();
            move || {
                let cli = crate::Cli::try_parse_from([
                    "kiln",
                    "doctor",
                    "--project",
                    path.to_str().unwrap(),
                    "--perf-only",
                    "--fix",
                    "--dry-run",
                ])
                .unwrap();
                crate::execute(cli).unwrap()
            }
        })
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(preview["perf_fix"]["dry_run"], true);
    assert_eq!(preview["perf_fix"]["changed"], true);
    assert_eq!(
        std::fs::read_to_string(project_path.join("Cargo.toml")).unwrap(),
        initial_cargo,
        "dry-run must not mutate Cargo.toml on disk"
    );
    assert_eq!(preview["performance_readiness"]["advisory_count"], 2);

    // 3. `kiln doctor --project <DIR> --perf-only --fix` resolves both release profile advisories.
    let applied = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn({
            let path = project_path.clone();
            move || {
                let cli = crate::Cli::try_parse_from([
                    "kiln",
                    "doctor",
                    "--project",
                    path.to_str().unwrap(),
                    "--perf-only",
                    "--fix",
                ])
                .unwrap();
                crate::execute(cli).unwrap()
            }
        })
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(applied["perf_fix"]["dry_run"], false);
    assert_eq!(applied["perf_fix"]["changed"], true);
    assert_eq!(applied["performance_readiness"]["status"], "ok");
    assert_eq!(applied["performance_readiness"]["advisory_count"], 0);
    let updated_cargo = std::fs::read_to_string(project_path.join("Cargo.toml")).unwrap();
    assert!(updated_cargo.contains("[profile.release]"));
    assert!(updated_cargo.contains("[profile.wasm-release]"));

    // 4. Subsequent `doctor --fix` is idempotent (`changed == false`) and stays `status == "ok"`.
    let second = project
        .doctor(DoctorRequest {
            fix: true,
            perf_only: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(second["perf_fix"]["changed"], false);
    assert_eq!(second["performance_readiness"]["status"], "ok");
    assert_eq!(second["performance_readiness"]["advisory_count"], 0);
}

#[test]
fn audio_residency_is_observed_and_judged_on_decoded_pcm() {
    // One second less than the per-file bound: 48 kHz 16-bit stereo, 4,000,000 decoded bytes.
    let data = 4_000_000_u32;
    let mut wav = Vec::new();
    wav.extend(b"RIFF");
    wav.extend((36 + data).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(2_u16.to_le_bytes());
    wav.extend(48_000_u32.to_le_bytes());
    wav.extend(192_000_u32.to_le_bytes());
    wav.extend(4_u16.to_le_bytes());
    wav.extend(16_u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(data.to_le_bytes());
    wav.resize(44 + data as usize, 0);
    for (clips, over) in [(33_u64, false), (34, true)] {
        let mut scene = engine_legacy::sample_scene();
        scene.entities.clear();
        for index in 0..clips {
            scene.entities.insert(
                format!("ca000000-0000-4000-8000-{index:012}"),
                serde_json::from_value(json!({
                    "label":format!("Clip {index}"), "parent":null,
                    "components":{"engine.audio_source@1":{"asset":format!("{index:064x}")}}
                }))
                .unwrap(),
            );
        }
        let request: DoctorRequest = serde_json::from_value(json!({"target":"android"})).unwrap();
        let mut report = Report::new(&request);
        engine_cli_inspect::doctor::native::check(
            &scene,
            "scenes/main.scene.json",
            true,
            |_| Ok(wav.clone()),
            &mut report,
        )
        .unwrap();
        let observed = &report.observations["native_audio_residency"];
        assert_eq!(observed["assets"], clips);
        assert_eq!(observed["resident_bytes"], clips * 4_000_000);
        assert_eq!(observed["rule"], "decoded_pcm_i16_f32");
        assert_eq!(
            report
                .findings
                .iter()
                .any(|finding| finding.code == "native_audio_residency"),
            over
        );
    }
}
