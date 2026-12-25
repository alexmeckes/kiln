use super::*;

#[test]
fn rust_target_rejects_nonliteral_or_invalid_input_before_building() {
    let root = tempfile::tempdir().unwrap();
    for selector in [
        json!(false),
        Value::Null,
        json!(""),
        json!("--all"),
        json!("audio*"),
        json!("game/tests/audio.rs"),
    ] {
        let error =
            test_project_request(root.path(), &json!({"rust_target":selector})).unwrap_err();
        assert_eq!(error.code, "invalid_test_options");
        assert_eq!(error.details["field"], "rust_target");
    }
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

#[test]
fn resolve_sdk_root_falls_back_when_compiled_manifest_dir_is_missing() {
    let missing = Path::new("/nonexistent/moved/checkout/crates/engine_cli");
    let exe = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/engine");
    let resolved = resolve_sdk_root_from(missing, Some(&exe), None).unwrap();
    assert!(resolved.join("crates/engine_core/Cargo.toml").is_file());
}

#[test]
fn scaffold_opts_out_of_bundled_game_in_both_hosts() {
    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("game");
    scaffold(&project).unwrap();
    for (host, dependency) in [("app_native", "engine_cli"), ("app_web", "engine_web")] {
        let source = fs::read_to_string(project.join(host).join("Cargo.toml")).unwrap();
        let manifest: toml::Value = toml::from_str(&source).unwrap();
        assert_eq!(
            manifest["dependencies"][dependency]["default-features"].as_bool(),
            Some(false)
        );
        if host == "app_web" {
            assert_eq!(
                manifest["dependencies"][dependency]["features"]
                    .as_array()
                    .unwrap(),
                &vec![
                    toml::Value::String("webgpu".into()),
                    toml::Value::String("webgl".into())
                ]
            );
        }
    }
}

#[test]
fn scaffold_resolves_the_native_workspace_with_its_original_lockfile() {
    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("game");
    scaffold(&project).unwrap();
    let lock = project.join("Cargo.lock");
    let original = fs::read(&lock).unwrap();
    let resolved = Process::new("cargo")
        .arg(prerequisites::rust_selector())
        .args(["metadata", "--locked", "--offline", "--format-version", "1"])
        .current_dir(&project)
        .output()
        .unwrap();
    assert!(
        resolved.status.success(),
        "{}",
        String::from_utf8_lossy(&resolved.stderr)
    );
    let graph: Value = serde_json::from_slice(&resolved.stdout).unwrap();
    assert_eq!(
        native_build::compact_example(&graph, native_build::NativeUse::Feedback),
        Some("engine_project")
    );
    assert_eq!(
        native_build::compact_example(&graph, native_build::NativeUse::Authoring),
        Some("engine_authoring")
    );
    assert_eq!(
        fs::read_to_string(project.join("app_native/src/feedback.rs")).unwrap(),
        include_str!("../../templates/feedback.rs")
    );
    assert_eq!(
        fs::read_to_string(project.join("app_native/src/authoring.rs")).unwrap(),
        include_str!("../../templates/authoring.rs")
    );
    assert_eq!(fs::read(lock).unwrap(), original);
}

#[test]
fn starter_registry_pins_match_the_sdk_lockfile() {
    fn pins(lock: &toml::Value) -> std::collections::BTreeSet<(&str, &str, &str, Option<&str>)> {
        lock["package"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|package| {
                Some((
                    package["name"].as_str()?,
                    package["version"].as_str()?,
                    package.get("source")?.as_str()?,
                    package.get("checksum").and_then(toml::Value::as_str),
                ))
            })
            .collect()
    }
    let starter: toml::Value =
        toml::from_str(include_str!("../../templates/game.Cargo.lock")).unwrap();
    let sdk: toml::Value = toml::from_str(include_str!("../../../../Cargo.lock")).unwrap();
    let sdk_pins = pins(&sdk);
    for pin in pins(&starter) {
        assert!(
            sdk_pins.contains(&pin),
            "Regenerate the starter lockfile from SDK pins: {pin:?}"
        );
    }
}

/// Profile independent admission costs without compiling a game. A retained
/// publication may be stale: integrity is checked, but these timings do not
/// establish current-source admission or gameplay correctness. Use absolute
/// paths because Cargo runs this test from the crate directory.
#[test]
#[ignore = "requires ENGINE_SETUP_BENCH_PROJECT with a retained publication"]
fn scenario_setup_benchmark() {
    let path = PathBuf::from(std::env::var_os("ENGINE_SETUP_BENCH_PROJECT").unwrap());
    let (root, manifest) = manifest(&path).unwrap();
    let saved = saved_status(&root);
    for _ in 0..4 {
        let start = Instant::now();
        let sources = identity::observe_sources(&root, &manifest).unwrap();
        let source_seconds = start.elapsed().as_secs_f64();
        let start = Instant::now();
        let inputs = sources.for_profile(selected_profile(&saved));
        let identity_seconds = start.elapsed().as_secs_f64();
        let start = Instant::now();
        refresh_status_from_inputs(&root, saved.clone(), &inputs).unwrap();
        let status_seconds = start.elapsed().as_secs_f64();
        let start = Instant::now();
        verified_build(&root, &saved).unwrap();
        let integrity_seconds = start.elapsed().as_secs_f64();
        println!(
            "{}",
            json!({"sources":source_seconds,"identities":identity_seconds,
            "status":status_seconds,"integrity":integrity_seconds})
        );
    }
}

#[test]
fn missing_manifest_input_identifies_the_field_without_weakening_confinement() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let error = manifest_input(&root, "tests[0]", "tests/title.scenario.json").unwrap_err();
    assert_eq!(error.code, "manifest_input_missing");
    assert_eq!(error.details["field"], "tests[0]");
    assert_eq!(error.details["path"], "tests/title.scenario.json");
    assert_eq!(error.details["cause"]["code"], "io_error");
    assert_eq!(
        manifest_input(&root, "tests[0]", "../outside.json")
            .unwrap_err()
            .code,
        "path_outside_project"
    );
    assert_eq!(
        manifest_input(&root, "tests[0]", ".hidden/test.json")
            .unwrap_err()
            .code,
        "reserved_path"
    );
    fs::write(root.join("present.json"), "{}").unwrap();
    assert_eq!(
        manifest_input(&root, "entry_scene", "present.json").unwrap(),
        root.join("present.json")
    );
}

#[test]
fn publication_guard_defers_concurrent_build_selection_until_after_release() {
    use std::{sync::mpsc, thread};
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().to_path_buf();
    let guard = guard_build_selection(&root).unwrap();
    save_status(&root, &json!({"build_id":"original"})).unwrap();

    // This is the same OS lock acquired by build_profile. A separate file
    // description cannot select a build while publication retains its guard.
    let competing = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(root.join(".engine/build.lock"))
        .unwrap();
    assert!(fs2::FileExt::try_lock_exclusive(&competing).is_err());
    drop(competing);

    let (attempted_tx, attempted_rx) = mpsc::channel();
    let (selected_tx, selected_rx) = mpsc::channel();
    let next_root = root.clone();
    let builder = thread::spawn(move || {
        attempted_tx.send(()).unwrap();
        let _guard = guard_build_selection(&next_root).unwrap();
        save_status(&next_root, &json!({"build_id":"next"})).unwrap();
        selected_tx.send(()).unwrap();
    });
    attempted_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(selected_rx.recv_timeout(Duration::from_millis(50)).is_err());
    assert_eq!(saved_status(&root)["build_id"], "original");
    drop(guard);
    selected_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    builder.join().unwrap();
    assert_eq!(saved_status(&root)["build_id"], "next");
}

#[test]
fn vendored_http_source_participates_in_application_identity() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("project");
    let sdk = temporary.path().join("sdk");
    let source = sdk.join("crates/vendor/tiny_http-0.12.0/src/util/task_pool.rs");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::create_dir_all(sdk.join("web")).unwrap();
    fs::write(&source, "upstream allocation").unwrap();
    let manifest = Manifest {
        format_version: 1,
        runtime: Default::default(),
        name: "vendor-fingerprint".into(),
        entry_scene: "scene.json".into(),
        game_crate: "game".into(),
        engine_path: sdk,
        engine_git: None,
        tests: Vec::new(),
        build: Default::default(),
        limits: Default::default(),
    };
    let before = fingerprint(&root, &manifest, BuildProfile::Dev).unwrap();
    fs::write(&source, "reserved worker allocation").unwrap();
    assert_ne!(
        before,
        fingerprint(&root, &manifest, BuildProfile::Dev).unwrap()
    );
}

#[test]
fn embedded_shader_and_sample_scene_edits_invalidate_application_identity() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("project");
    let sdk = temporary.path().join("sdk");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(sdk.join("crates/engine_render/src")).unwrap();
    fs::create_dir_all(sdk.join("web")).unwrap();
    fs::create_dir_all(sdk.join("examples")).unwrap();
    let shader = sdk.join("crates/engine_render/src/arena.wgsl");
    let sample = sdk.join("examples/arena.scene.json");
    fs::write(&shader, "fn shade() -> f32 { return 1.0; }").unwrap();
    fs::write(&sample, r#"{"name":"Starter"}"#).unwrap();
    fs::write(root.join("scene.json"), r#"{"name":"Authored"}"#).unwrap();
    let manifest = Manifest {
        format_version: 1,
        runtime: Default::default(),
        name: "test".into(),
        entry_scene: "scene.json".into(),
        game_crate: "game".into(),
        engine_path: sdk,
        engine_git: None,
        tests: Vec::new(),
        build: Default::default(),
        limits: Default::default(),
    };
    let previous = fingerprint(&root, &manifest, BuildProfile::Dev).unwrap();
    fs::write(root.join("scene.json"), r#"{"name":"Edited"}"#).unwrap();
    assert_eq!(
        previous,
        fingerprint(&root, &manifest, BuildProfile::Dev).unwrap(),
        "ordinary authored scene edits must not require a code rebuild"
    );
    fs::write(&shader, "fn shade() -> f32 { return 0.5; }").unwrap();
    let shader_edited = fingerprint(&root, &manifest, BuildProfile::Dev).unwrap();
    assert_ne!(
        previous, shader_edited,
        "included shader code must invalidate retained native/Wasm builds"
    );
    fs::write(&sample, r#"{"name":"Updated starter"}"#).unwrap();
    assert_ne!(
        shader_edited,
        fingerprint(&root, &manifest, BuildProfile::Dev).unwrap(),
        "the SDK sample is embedded by include_str! and changes compiled behavior"
    );
}

#[test]
fn profile_identity_tracks_optimization_and_keeps_private_target() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("project");
    let sdk = temporary.path().join("sdk");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(sdk.join("crates")).unwrap();
    fs::create_dir_all(sdk.join("web")).unwrap();
    fs::write(root.join("game.rs"), "fn main() {}").unwrap();
    let manifest = Manifest {
        format_version: 1,
        runtime: Default::default(),
        name: "test".into(),
        entry_scene: "scene.json".into(),
        game_crate: "game".into(),
        engine_path: sdk,
        engine_git: None,
        tests: Vec::new(),
        build: Default::default(),
        limits: Default::default(),
    };
    let dev = fingerprint(&root, &manifest, BuildProfile::Dev).unwrap();
    let release = fingerprint(&root, &manifest, BuildProfile::Release).unwrap();
    assert_ne!(dev, release, "save compatibility must include profile");
    assert_eq!(
        dev,
        fingerprint(&root, &manifest, BuildProfile::Dev).unwrap()
    );
    assert_eq!(target_directory(&root), root.join(".engine/target"));
    assert_eq!(
        BuildProfile::Dev.environment()["CARGO_PROFILE_DEV_LTO"],
        "false"
    );
    assert_eq!(
        BuildProfile::Dev.environment()["CARGO_PROFILE_DEV_INCREMENTAL"],
        "true"
    );
}

#[test]
fn inactive_release_freshness_is_observed_without_selecting_it() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("project");
    let sdk = temporary.path().join("sdk");
    fs::create_dir_all(root.join(".engine")).unwrap();
    fs::create_dir_all(root.join("game")).unwrap();
    fs::create_dir_all(sdk.join("crates")).unwrap();
    fs::create_dir_all(sdk.join("web")).unwrap();
    fs::write(root.join("engine.toml"), format!(
        "format_version = 1\nname = \"test\"\nentry_scene = \"scene.json\"\ngame_crate = \"game\"\nengine_path = {:?}\n",
        sdk.to_str().unwrap()
    )).unwrap();
    fs::write(root.join("game.rs"), "fn main() {}").unwrap();
    fs::write(root.join("scene.json"), "{}").unwrap();
    let (_, manifest) = manifest(&root).unwrap();
    for profile in [BuildProfile::Dev, BuildProfile::Release] {
        let value = json!({"status":"ready","profile":profile,"build_id":profile.name(),
            "source_hash":fingerprint(&root, &manifest, profile).unwrap()});
        save_profile_status(&root, profile, &value, profile == BuildProfile::Dev).unwrap();
    }
    let selected = fs::read(metadata_path(&root)).unwrap();
    let fresh = status(&root).unwrap();
    assert_eq!(fresh["profile"], "dev");
    assert_eq!(fresh["retained_profiles"]["release"]["stale"], false);
    fs::write(root.join("game.rs"), "fn main() { println!(\"edited\"); }").unwrap();
    let changed = status(&root).unwrap();
    assert_eq!(changed["retained_profiles"]["release"]["status"], "stale");
    assert_eq!(changed["retained_profiles"]["release"]["stale"], true);
    assert_eq!(
        fs::read(metadata_path(&root)).unwrap(),
        selected,
        "read-only status must not select or rewrite a retained publication"
    );
}

#[test]
fn production_publication_and_failed_profile_switch_preserve_preview() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    fs::create_dir(root.join(".engine")).unwrap();
    let dev = json!({"status":"ready","profile":"dev","build_id":"working-dev","source_hash":"dev-source","native":"native-dev","web":"web-dev"});
    let release = json!({"status":"ready","profile":"release","build_id":"release-build"});
    save_profile_status(root, BuildProfile::Dev, &dev, true).unwrap();
    save_profile_status(root, BuildProfile::Release, &release, false).unwrap();
    assert_eq!(saved_status(root), dev, "export cannot change live preview");
    let failed = json!({"status":"failed","profile":"release","build_id":null,"diagnostics":[{"level":"error"}],"error":{"code":"build_failed"}});
    save_failed_status(root, BuildProfile::Release, &failed, false).unwrap();
    assert_eq!(
        saved_status(root),
        dev,
        "failed export cannot replace preview status"
    );
    save_failed_status(root, BuildProfile::Release, &failed, true).unwrap();
    let selected = saved_status(root);
    assert_eq!(selected["build_id"], dev["build_id"]);
    assert_eq!(selected["native"], dev["native"]);
    assert_eq!(selected["profile"], "dev");
    assert_eq!(selected["attempted_profile"], "release");
    assert_eq!(selected["status"], "failed");
    assert_eq!(
        saved_profile_status(root, BuildProfile::Release)["status"],
        "failed"
    );
    save_profile_status(root, BuildProfile::Dev, &dev, true).unwrap();
    assert_eq!(
        saved_status(root),
        dev,
        "successful retry clears failed attempt"
    );
}

#[test]
fn cargo_reported_target_paths_cannot_reuse_a_stale_default_binary() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let target = target_directory(root);
    let old = target.join("debug/engine_project");
    let current = target.join("aarch64-apple-darwin/debug/engine_project");
    fs::create_dir_all(old.parent().unwrap()).unwrap();
    fs::create_dir_all(current.parent().unwrap()).unwrap();
    fs::write(&old, b"old default-target application").unwrap();
    fs::write(&current, b"new configured-target application").unwrap();
    let mut artifacts = CargoArtifacts::default();
    artifacts.observe(&json!({"reason":"compiler-artifact","target":{"name":"engine_project"},"executable":current}));
    let selected = artifact_path(root, artifacts.native, "native").unwrap();
    assert_eq!(
        fs::read(selected).unwrap(),
        b"new configured-target application"
    );
    let outside = root.join("unconfined");
    fs::write(&outside, b"outside").unwrap();
    assert_eq!(
        artifact_path(root, Some(outside), "native")
            .unwrap_err()
            .code,
        "build_artifact_invalid"
    );
}

#[test]
fn project_cargo_target_configuration_changes_source_identity() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    fs::create_dir(root.join(".cargo")).unwrap();
    let mut before = BTreeMap::new();
    cargo_config_inputs(root, &mut before).unwrap();
    fs::write(
        root.join(".cargo/config.toml"),
        "[build]\ntarget = \"aarch64-apple-darwin\"\n",
    )
    .unwrap();
    let mut after = BTreeMap::new();
    cargo_config_inputs(root, &mut after).unwrap();
    assert_ne!(before, after);
    assert!(after.contains_key("cargo_config/ancestor-0/config.toml"));
}

#[test]
fn build_profile_transport_defaults_and_validation_match() {
    use clap::Parser;
    let cli = Cli::try_parse_from(["engine", "build", "--profile", "dev"]).unwrap();
    assert!(matches!(
        cli.command,
        Command::Build {
            profile: BuildProfile::Dev,
            ..
        }
    ));
    let cli = Cli::try_parse_from(["engine", "build"]).unwrap();
    assert!(matches!(
        cli.command,
        Command::Build {
            profile: BuildProfile::Release,
            ..
        }
    ));
    let default_req = serde_json::from_value::<BuildRequest>(json!({})).unwrap();
    assert_eq!(default_req.profile, BuildProfile::Release);
    assert!(!default_req.native_only);
    let dev_native =
        serde_json::from_value::<BuildRequest>(json!({"profile":"dev","native_only":true}))
            .unwrap();
    assert_eq!(dev_native.profile, BuildProfile::Dev);
    assert!(dev_native.native_only);
    assert!(serde_json::from_value::<BuildRequest>(json!({"profile":"fast"})).is_err());
    assert!(serde_json::from_value::<BuildRequest>(json!({"unknown":true})).is_err());
}

#[test]
fn versioned_publications_verify_every_payload_input_and_identity() {
    let temporary = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temporary.path()).unwrap();
    let stage = root.join("stage");
    fs::create_dir_all(stage.join("web/pkg")).unwrap();
    fs::write(
        stage.join("web/app.js"),
        "const loadedBuildId = null; // ENGINE_PACKAGED_BUILD_ID\n",
    )
    .unwrap();
    fs::write(stage.join("web/style.css"), "body {}").unwrap();
    fs::write(stage.join("web/pkg/engine_web.js"), "bridge").unwrap();
    fs::write(stage.join("web/pkg/engine_web_bg.wasm"), "wasm").unwrap();
    fs::write(stage.join(executable_name("engine_project")), "native").unwrap();
    let hash = digest(b"identity");
    let identities = json!({"simulation":hash,"authoring":hash,"presentation":hash,"editor":hash,"native":hash,"wasm":hash});
    let input_bytes = serde_json::to_vec(&json!({"format_version":2,"source_hash":hash,"identities":identities,"files":{},"boundary":{"promotions":[],"fallback_reasons":[]}})).unwrap();
    fs::write(stage.join("inputs.json"), &input_bytes).unwrap();
    let web_source_hash = publication::web_hash(&stage.join("web"), None).unwrap();
    let id = publication_identity(
        &hash,
        &digest(&input_bytes),
        &digest(b"native"),
        &digest(b"wasm"),
        &web_source_hash,
        false,
    );
    publication::stamp_studio(&stage.join("web"), &id).unwrap();
    let provenance = json!({"format_version":2,"build_id":id,"source_hash":hash,"identities":identities,"input_hash":digest(&input_bytes),"web_source_hash":web_source_hash,"payloads":{"native":digest(b"native"),"wasm":digest(b"wasm"),"web":publication::web_hash(&stage.join("web"), None).unwrap()}});
    fs::write(
        stage.join("provenance.json"),
        serde_json::to_vec(&provenance).unwrap(),
    )
    .unwrap();
    let bundle = root.join(".engine/builds").join(&id);
    fs::create_dir_all(bundle.parent().unwrap()).unwrap();
    fs::rename(&stage, &bundle).unwrap();
    let status = json!({"build_id":id,"source_hash":hash,"identities":identities,"provenance":provenance,"native":bundle.join(executable_name("engine_project")),"web":bundle.join("web")});
    assert_eq!(verified_build(&root, &status).unwrap(), bundle);
    let mut forged = status.clone();
    forged["provenance"]["native_capture"] = json!(true);
    let receipt = bundle.join("provenance.json");
    let original_receipt = fs::read(&receipt).unwrap();
    fs::write(&receipt, serde_json::to_vec(&forged["provenance"]).unwrap()).unwrap();
    assert_eq!(
        verified_build(&root, &forged).unwrap_err().code,
        "build_corrupt"
    );
    fs::write(receipt, original_receipt).unwrap();
    let native_name = executable_name("engine_project");
    for relative in [
        native_name.as_str(),
        "inputs.json",
        "provenance.json",
        "web/app.js",
        "web/style.css",
        "web/pkg/engine_web.js",
        "web/pkg/engine_web_bg.wasm",
    ] {
        let path = bundle.join(relative);
        let original = fs::read(&path).unwrap();
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        let mut corrupt = original.clone();
        corrupt[0] ^= 1;
        fs::write(&path, corrupt).unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        // Same size and mtime cannot authorize reuse on the next check.
        assert!(verified_build(&root, &status).is_err(), "{relative}");
        fs::write(&path, original).unwrap();
        assert_eq!(verified_build(&root, &status).unwrap(), bundle);
    }
    let wasm_path = bundle.join("web/pkg/engine_web_bg.wasm");
    let wasm = fs::read(&wasm_path).unwrap();
    fs::remove_file(&wasm_path).unwrap();
    assert!(verified_build(&root, &status).is_err());
    fs::write(&wasm_path, wasm).unwrap();
    fs::write(bundle.join("web/extra.bin"), b"unregistered").unwrap();
    assert!(verified_build(&root, &status).is_err());
    fs::remove_file(bundle.join("web/extra.bin")).unwrap();
    assert_eq!(verified_build(&root, &status).unwrap(), bundle);
    let mut wrong = status.clone();
    wrong["identities"]["simulation"] = json!(digest(b"other"));
    assert_eq!(
        verified_build(&root, &wrong).unwrap_err().code,
        "build_corrupt"
    );
    fs::write(bundle.join("provenance.json"), "{}").unwrap();
    assert_eq!(
        verified_build(&root, &status).unwrap_err().code,
        "build_corrupt"
    );
    let native = bundle.join(native_name);
    fs::write(&native, b"wrong native").unwrap();
    let error = verified_build(&root, &status).unwrap_err();
    assert_eq!(error.code, "build_corrupt");
    assert_eq!(error.details["path"], json!(native));
}

#[test]
fn verified_bundle_resolves_relative_roots_and_rejects_redirected_paths() {
    let cwd = std::env::current_dir().unwrap();
    let temporary = tempfile::tempdir_in(&cwd).unwrap();
    let root = fs::canonicalize(temporary.path()).unwrap();
    let id = "a".repeat(64);
    let bundle = root.join(".engine/builds").join(&id);
    fs::create_dir_all(bundle.join("web/pkg")).unwrap();
    fs::write(bundle.join(executable_name("engine_project")), b"native").unwrap();
    fs::write(bundle.join("web/pkg/engine_web_bg.wasm"), b"wasm").unwrap();
    let mut value = json!({"build_id":id,"native":bundle.join(executable_name("engine_project")),"web":bundle.join("web"),"provenance":{"payloads":{"native":digest(b"native"),"wasm":digest(b"wasm")}}});
    let relative = root.strip_prefix(fs::canonicalize(&cwd).unwrap()).unwrap();
    assert_eq!(verified_build(relative, &value).unwrap(), bundle);
    value["profile"] = json!("dev");
    assert_eq!(
        verified_build(relative, &value).unwrap_err().code,
        "build_corrupt"
    );
    value["profile"] = json!("release");
    value["native"] = json!(root.join("outside-selected-build"));
    assert_eq!(
        verified_build(relative, &value).unwrap_err().code,
        "build_corrupt"
    );
}

#[test]
fn bindgen_release_strips_name_section_and_dev_retains_it() {
    assert!(bindgen_args(BuildProfile::Release).contains(&"--remove-name-section"));
    assert!(!bindgen_args(BuildProfile::Dev).contains(&"--remove-name-section"));
}

#[test]
fn build_not_fresh_includes_structured_remediation() {
    let root = Path::new("game-root");
    let stale = json!({
        "status": "stale",
        "profile": "dev",
        "stale": true,
        "invalidation": {},
        "rebuild_plan": {},
        "build_settings": {}
    });
    let error = verify_current_status(root, stale.clone()).unwrap_err();
    assert_eq!(error.code, "build_not_fresh");
    assert_eq!(
        error.details["remediation"]["command"],
        json!(["engine", "build", "--project", root, "--profile", "dev"])
    );
    assert_eq!(error.details["remediation"]["mcp_tool"], "engine_build");

    let verbatim = Path::new(r"\\?\C:\games\demo");
    let verbatim_error = verify_current_status(verbatim, stale).unwrap_err();
    assert_eq!(
        verbatim_error.details["remediation"]["command"],
        json!([
            "engine",
            "build",
            "--project",
            r"C:\games\demo",
            "--profile",
            "dev"
        ])
    );
}

#[test]
fn display_path_strips_windows_verbatim_prefix_without_mutating_plain_paths() {
    assert_eq!(
        display_path(Path::new(r"\\?\C:\foo\bar")),
        PathBuf::from(r"C:\foo\bar")
    );
    assert_eq!(
        display_path(Path::new(r"\\?\c:\foo")),
        PathBuf::from(r"c:\foo")
    );
    assert_eq!(
        display_path(Path::new(r"\\?\UNC\srv\share\dir")),
        PathBuf::from(r"\\srv\share\dir")
    );
    assert_eq!(
        display_path(Path::new(r"\\?\unc\srv\share")),
        PathBuf::from(r"\\srv\share")
    );
    assert_eq!(
        display_path(Path::new(r"C:\foo\bar")),
        PathBuf::from(r"C:\foo\bar")
    );
    assert_eq!(
        display_path(Path::new("/tmp/foo/bar")),
        PathBuf::from("/tmp/foo/bar")
    );
    assert_eq!(
        display_path(Path::new("game-root")),
        PathBuf::from("game-root")
    );
    assert_eq!(
        display_path(Path::new(r"\\?\Volume{1234}\foo")),
        PathBuf::from(r"\\?\Volume{1234}\foo")
    );
}

#[test]
fn scaffold_writes_manifests_without_windows_verbatim_prefix() {
    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("clean-game");
    let result = scaffold(&project).unwrap();
    assert!(!result["project"].as_str().unwrap().starts_with(r"\\?\"));
    for relative in [
        "engine.toml",
        "game/Cargo.toml",
        "app_native/Cargo.toml",
        "app_web/Cargo.toml",
    ] {
        let text = fs::read_to_string(project.join(relative)).unwrap();
        assert!(
            !text.contains(r"\\?\") && !text.contains(r"\\\\?\\"),
            "{relative} contained Windows verbatim prefix:\n{text}"
        );
    }
}

#[test]
fn verified_native_build_and_historical_lookup_verify_without_web_hashing() {
    let temporary = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temporary.path()).unwrap();
    let stage = root.join("stage");
    fs::create_dir_all(stage.join("web/pkg")).unwrap();
    fs::write(
        stage.join("web/app.js"),
        "const loadedBuildId = null; // ENGINE_PACKAGED_BUILD_ID\n",
    )
    .unwrap();
    fs::write(stage.join("web/pkg/engine_web.js"), "bridge").unwrap();
    fs::write(stage.join("web/pkg/engine_web_bg.wasm"), "wasm").unwrap();
    fs::write(stage.join(executable_name("engine_project")), "native").unwrap();
    let hash = digest(b"historical-source");
    let identities = identity::Identities {
        simulation: hash.clone(),
        authoring: hash.clone(),
        presentation: hash.clone(),
        editor: hash.clone(),
        native: hash.clone(),
        wasm: hash.clone(),
    };
    let inputs = identity::BuildInputs {
        format_version: 2,
        source_hash: hash.clone(),
        identities: identities.clone(),
        files: BTreeMap::new(),
        boundary: identity::BoundaryEvidence::default(),
        configuration: BTreeMap::new(),
        build_settings: BuildSettings::default(),
    };
    let input_bytes = serde_json::to_vec(&inputs).unwrap();
    fs::write(stage.join("inputs.json"), &input_bytes).unwrap();
    let web_source_hash = publication::web_hash(&stage.join("web"), None).unwrap();
    let id = publication_identity(
        &hash,
        &digest(&input_bytes),
        &digest(b"native"),
        &digest(b"wasm"),
        &web_source_hash,
        false,
    );
    publication::stamp_studio(&stage.join("web"), &id).unwrap();
    let provenance = json!({
        "format_version": 2,
        "build_id": id,
        "profile": "dev",
        "source_hash": hash,
        "identities": identities,
        "input_hash": digest(&input_bytes),
        "web_source_hash": web_source_hash,
        "bindgen": BINDGEN_VERSION,
        "payloads": {
            "native": digest(b"native"),
            "wasm": digest(b"wasm"),
            "web": publication::web_hash(&stage.join("web"), None).unwrap()
        }
    });
    fs::write(
        stage.join("provenance.json"),
        serde_json::to_vec(&provenance).unwrap(),
    )
    .unwrap();
    let bundle = root.join(".engine/builds").join(&id);
    fs::create_dir_all(bundle.parent().unwrap()).unwrap();
    fs::rename(&stage, &bundle).unwrap();

    // Full historical lookup finds the intact dev bundle and rejects release/capture mismatches.
    let found = find_historical_publication(&root, BuildProfile::Dev, &inputs, None).unwrap();
    assert_eq!(found["build_id"], id);
    assert!(find_historical_publication(&root, BuildProfile::Release, &inputs, None).is_none());
    assert!(
        find_historical_native_publication(&root, BuildProfile::Dev, &inputs, None, true).is_none()
    );
    let (_, native_dir) =
        find_historical_native_publication(&root, BuildProfile::Dev, &inputs, None, false).unwrap();
    assert_eq!(native_dir, bundle);

    // Tampering web/ breaks full verified_build & full historical lookup, while
    // verified_native_build still validates native/provenance/inputs/publication_identity.
    let wasm_path = bundle.join("web/pkg/engine_web_bg.wasm");
    let original_wasm = fs::read(&wasm_path).unwrap();
    fs::write(&wasm_path, b"corrupt-wasm").unwrap();
    assert!(verified_build(&root, &found).is_err());
    assert!(find_historical_publication(&root, BuildProfile::Dev, &inputs, None).is_none());
    assert_eq!(verified_native_build(&root, &found).unwrap(), bundle);
    fs::write(&wasm_path, original_wasm).unwrap();

    // Tampering native binary or inputs.json is rejected by verified_native_build.
    let native_path = bundle.join(executable_name("engine_project"));
    fs::write(&native_path, b"tampered-native").unwrap();
    assert_eq!(
        verified_native_build(&root, &found).unwrap_err().code,
        "build_corrupt"
    );
    assert!(
        find_historical_native_publication(&root, BuildProfile::Dev, &inputs, None, false)
            .is_none()
    );
}

#[test]
fn native_only_publication_verifies_natively_and_rejects_paired_web_routes() {
    use clap::Parser;
    let cli =
        Cli::try_parse_from(["engine", "build", "--profile", "dev", "--native-only"]).unwrap();
    assert!(matches!(
        cli.command,
        Command::Build {
            profile: BuildProfile::Dev,
            native_only: true,
            ..
        }
    ));

    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let sdk = root.join("sdk");
    fs::create_dir_all(sdk.join("web")).unwrap();
    let manifest = Manifest {
        format_version: 1,
        runtime: Default::default(),
        name: "fixture".into(),
        entry_scene: "main.scene.json".into(),
        game_crate: "game".into(),
        engine_path: sdk,
        engine_git: None,
        tests: vec![],
        build: Default::default(),
        limits: Default::default(),
    };
    let inputs = identity::observe(&root, &manifest, BuildProfile::Dev).unwrap();
    let input_bytes = serde_json::to_vec(&inputs).unwrap();
    let hash = inputs.source_hash.clone();
    let identities = serde_json::to_value(&inputs.identities).unwrap();
    let native_hash = digest(b"native-only-bin");
    let id = native_only_publication_identity(&hash, &digest(&input_bytes), &native_hash, false);

    let bundle = root.join(".engine/builds").join(&id);
    fs::create_dir_all(&bundle).unwrap();
    fs::write(
        bundle.join(executable_name("engine_project")),
        b"native-only-bin",
    )
    .unwrap();
    fs::write(bundle.join("inputs.json"), &input_bytes).unwrap();
    let provenance = json!({
        "format_version": 2,
        "native_only": true,
        "build_id": id,
        "profile": "dev",
        "source_hash": hash,
        "identities": identities,
        "input_hash": digest(&input_bytes),
        "payloads": { "native": native_hash }
    });
    fs::write(
        bundle.join("provenance.json"),
        serde_json::to_vec(&provenance).unwrap(),
    )
    .unwrap();

    let status = json!({
        "status": "ready",
        "native_only": true,
        "stale": false,
        "profile": "dev",
        "build_id": id,
        "source_hash": hash,
        "identities": identities,
        "native": bundle.join(executable_name("engine_project")),
        "web": Value::Null,
        "provenance": provenance,
    });
    assert_eq!(verified_native_build(&root, &status).unwrap(), bundle);
    assert!(verify_current_status(&root, status.clone()).is_ok());
    assert_eq!(
        verified_build(&root, &status).unwrap_err().code,
        "build_not_fresh"
    );
    assert!(find_historical_publication(&root, BuildProfile::Dev, &inputs, None).is_none());
    let (found, dir) =
        find_historical_native_publication(&root, BuildProfile::Dev, &inputs, None, false).unwrap();
    assert_eq!(dir, bundle);
    assert_eq!(found["native_only"], true);
}

#[test]
fn release_profile_is_tuned_for_multicore_native_while_wasm_release_keeps_size_tuning() {
    let workspace: toml::Value = toml::from_str(include_str!("../../../../Cargo.toml")).unwrap();
    let release = &workspace["profile"]["release"];
    assert_eq!(release["opt-level"].as_integer(), Some(3));
    assert_eq!(release["codegen-units"].as_integer(), Some(16));
    assert_eq!(release["lto"].as_str(), Some("thin"));
    let wasm_release = &workspace["profile"]["wasm-release"];
    assert!(matches!(
        wasm_release["opt-level"].as_str(),
        Some("s" | "z")
    ));
    assert_eq!(wasm_release["codegen-units"].as_integer(), Some(1));
    assert_eq!(wasm_release["lto"].as_bool(), Some(true));
    // Release profile injects no overriding CARGO_PROFILE_RELEASE_* vars so
    // engine play / engine build --release / cargo build --release share cache cleanly.
    assert!(BuildProfile::Release.environment().is_empty());
}

#[test]
fn scaffold_workspace_template_uses_opt3_desktop_release_and_size_tuned_wasm_release() {
    let workspace: toml::Value =
        toml::from_str(include_str!("../../templates/workspace.toml")).unwrap();
    let release = &workspace["profile"]["release"];
    assert_eq!(release["opt-level"].as_integer(), Some(3));
    assert_eq!(release["lto"].as_str(), Some("thin"));
    assert_eq!(release["codegen-units"].as_integer(), Some(16));
    assert_eq!(release["strip"].as_str(), Some("debuginfo"));

    let wasm_release = &workspace["profile"]["wasm-release"];
    assert_eq!(wasm_release["inherits"].as_str(), Some("release"));
    assert_eq!(wasm_release["opt-level"].as_str(), Some("s"));
    assert_eq!(wasm_release["lto"].as_bool(), Some(true));
    assert_eq!(wasm_release["codegen-units"].as_integer(), Some(1));
    assert_eq!(wasm_release["strip"].as_str(), Some("symbols"));

    let dev_pkgs = &workspace["profile"]["dev"]["package"];
    assert_eq!(dev_pkgs["*"]["opt-level"].as_integer(), Some(0));
    assert_eq!(dev_pkgs["*"]["debug"].as_bool(), Some(false));
    assert_eq!(dev_pkgs["*"]["incremental"].as_bool(), Some(false));
    for hot in [
        "rapier3d", "rapier2d", "parry3d", "parry2d", "nalgebra", "glam", "simba",
    ] {
        assert_eq!(
            dev_pkgs[hot]["opt-level"].as_integer(),
            Some(1),
            "expected hot physics/math crate {hot} at opt-level = 1"
        );
    }
}
