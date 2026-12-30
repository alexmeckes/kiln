use engine_cli::{
    mcp::McpAdapter, profile::ProfileRequest, project::Project, service::ProjectService,
};
use serde_json::{Value, json};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

fn request(ticks: u32) -> Value {
    json!({"scenario":{"path":"test.scene.json","ticks":ticks,"seed":17,"assertions":[{"path":"/tick","op":"eq","value":ticks}]},"runs":2,"warmup_runs":1,"max_samples":2})
}
fn fixture() -> (tempfile::TempDir, Project) {
    let directory = tempfile::tempdir().unwrap();
    let project = Project::open(directory.path()).unwrap();
    project.create_scene("test.scene.json", "empty").unwrap();
    (directory, project)
}
fn profile(project: &Project, request: Value) -> Value {
    project
        .profile(serde_json::from_value(request).unwrap())
        .unwrap()
}

#[test]
fn profiling_keeps_invariant_failures_and_matches_the_unprofiled_trace() {
    let (_dir, project) = fixture();
    let mut body = request(4);
    body["scenario"]["invariants"] =
        json!([{"name":"transient","check":{"path":"/tick","op":"ne","value":2}}]);
    let normal = project
        .scenario(serde_json::from_value(body["scenario"].clone()).unwrap())
        .unwrap();
    let report = profile(&project, body);
    assert_eq!(report["passed"], false);
    assert_eq!(report["reference"]["invariants"], normal["invariants"]);
    assert_eq!(
        report["reference"]["invariants"]["first_failure"]["input_boundary"],
        2
    );
    for run in report["runs"].as_array().unwrap() {
        assert_eq!(run["matches_reference"], true);
    }
}

#[test]
fn restore_validator_details_are_opt_in_and_replay_the_same_snapshot() {
    // A selected game can install the tween invariant without the full feature bundle.
    engine_runtime::install_application(|| {
        let mut builder = engine_core::EngineBuilder::new();
        builder.add_plugin(engine_features::PropertyTargetsPlugin)?;
        builder.add_plugin(engine_features::TweenPlugin)?;
        Ok(builder)
    })
    .unwrap();
    let (_directory, project) = fixture();
    let mut body = request(2);
    let plain = profile(&project, body.clone());
    body["restore_validators"] = json!(false);
    let explicit_default: ProfileRequest = serde_json::from_value(body.clone()).unwrap();
    assert!(
        serde_json::to_value(explicit_default)
            .unwrap()
            .get("restore_validators")
            .is_none()
    );
    assert!(
        plain["timings"]
            .as_object()
            .unwrap()
            .keys()
            .all(|key| !key.starts_with("restore_validator."))
    );

    body["restore_validators"] = json!(true);
    let detailed = profile(&project, body);
    assert_eq!(detailed["passed"], true);
    assert_eq!(detailed["reference"], plain["reference"]);
    assert_eq!(detailed["validation"]["exact_snapshot_replay"], true);
    assert_ne!(
        detailed["identity"]["request_digest"],
        plain["identity"]["request_digest"]
    );
    assert_eq!(
        detailed["timings"]["restore_validator.features.tweens"]["count"],
        4
    );
}

#[test]
fn world_validation_stage_counts_follow_the_requested_policy() {
    let (_directory, project) = fixture();
    let mut body = request(6);
    let plain = profile(&project, body.clone());
    body["world_validation_stages"] = json!(false);
    let default = profile(&project, body.clone());
    assert_eq!(
        default["identity"]["request_digest"],
        plain["identity"]["request_digest"]
    );
    assert!(default["timings"].get("world_validation.model").is_none());
    body["world_validation_stages"] = json!(true);
    let full = profile(&project, body.clone());
    assert_ne!(
        full["identity"]["request_digest"],
        plain["identity"]["request_digest"]
    );
    body["validation"] = json!({"periodic": 3});
    let partial = profile(&project, body);
    let count = partial["timings"]["world_validation.model"]["count"]
        .as_u64()
        .unwrap();
    assert!((1..12).contains(&count));
    for (report, samples) in [(&full, 12), (&partial, count)] {
        assert_eq!(report["reference"], plain["reference"]);
        assert_eq!(report["passed"], true);
        assert_eq!(report["timings"]["phase.world_validation"]["count"], 12);
        for stage in ["invariants", "projection", "model", "resources"] {
            assert_eq!(
                report["timings"][format!("world_validation.{stage}")]["count"],
                samples
            );
        }
    }
}

#[test]
fn profiling_accepts_compact_preferences_without_weakening_full_checks() {
    let (_directory, project) = fixture();
    let mut body = request(2);
    body["scenario"]["response"] = json!({"mode":"compact","paths":["/tick"]});
    let report = profile(&project, body);
    assert_eq!(report["passed"], true);
    assert_eq!(report["validation"]["exact_snapshot_replay"], true);
}

#[test]
fn native_profile_matches_unprofiled_state_and_keeps_authored_bytes() {
    let (directory, project) = fixture();
    let scene = directory.path().join("test.scene.json");
    let before = fs::read(&scene).unwrap();
    let normal = project
        .scenario(serde_json::from_value(request(3)["scenario"].clone()).unwrap())
        .unwrap();
    let report = profile(&project, request(3));
    assert_eq!(report["passed"], true, "{report}");
    assert_eq!(report["validation"]["exact_snapshot_replay"], true);
    assert_eq!(report["reference"]["state_hash"], normal["state_hash"]);
    assert_eq!(report["timings"]["tick.total"]["count"], 6);
    assert_eq!(
        report["timings"]["outside_tick.observation_and_assertions"]["count"],
        2
    );
    assert_eq!(report["slow_ticks"].as_array().unwrap().len(), 2);
    assert!(
        report["timings"]["phase.world_validation"]["p95_ms"]
            .as_f64()
            .unwrap()
            >= 0.
    );
    assert!(report.get("snapshot").is_none());
    assert_eq!(fs::read(scene).unwrap(), before);
    assert!(!directory.path().join(".engine/build-status.json").exists());
    assert!(serde_json::to_vec(&report).unwrap().len() <= engine_cli::profile::MAX_REPORT_BYTES);

    let mut fewer = request(3);
    fewer["runs"] = json!(1);
    fewer["max_samples"] = json!(0);
    let second = profile(&project, fewer);
    assert_eq!(
        report["identity"]["input_digest"],
        second["identity"]["input_digest"]
    );
    assert_eq!(second["slow_ticks"], json!([]));
    assert_eq!(
        report["transition_events"],
        json!({
            "prepare":{"attempted":0,"succeeded":0,"failed":0},
            "activation":{"attempted":0,"succeeded":0,"failed":0}
        })
    );
    assert!(report["timings"].get("session.activation_event").is_none());
    assert_ne!(
        report["identity"]["request_digest"],
        second["identity"]["request_digest"]
    );
}

#[test]
fn profile_limits_unknown_fields_and_faults_are_explicit() {
    let (_directory, project) = fixture();
    for (field, value) in [
        ("runs", json!(0)),
        ("runs", json!(11)),
        ("warmup_runs", json!(4)),
        ("max_samples", json!(129)),
    ] {
        let mut invalid = request(1);
        invalid[field] = value;
        assert_eq!(
            project
                .profile(serde_json::from_value(invalid).unwrap())
                .unwrap_err()
                .code,
            "profile_limit"
        );
    }
    for ticks in [0, 10001, 7501] {
        assert_eq!(
            project
                .profile(serde_json::from_value(request(ticks)).unwrap())
                .unwrap_err()
                .code,
            "profile_limit"
        );
    }
    let mut invalid = request(1);
    invalid["surprise"] = json!(true);
    assert!(serde_json::from_value::<ProfileRequest>(invalid).is_err());
    let mut fault = request(1);
    fault["scenario"]["actions"] = json!([{"actions":{"unregistered":1}}]);
    let report = profile(&project, fault);
    assert_eq!(report["passed"], false);
    assert_eq!(report["validation"]["exact_snapshot_replay"], true);
    assert!(
        report["runs"][0]["result"]["fault"]
            .as_str()
            .unwrap()
            .contains("Unknown input action")
    );
    assert_eq!(report["slow_ticks"][0]["failed_phase"], "input_admission");
}

#[test]
fn profile_refuses_pending_recovery_without_consuming_its_decision() {
    let (directory, project) = fixture();
    let scene = fs::canonicalize(directory.path().join("test.scene.json")).unwrap();
    let history = scene
        .parent()
        .unwrap()
        .join(".engine/scenes")
        .join(engine_cli::store::digest(
            scene.to_str().unwrap().as_bytes(),
        ));
    let pending = history.join("pending.json");
    // Observation rejects even before parsing a prior decision. Its original
    // bytes remain available to the transaction recovery operation.
    fs::write(&pending, b"{\"retained_decision\":true}").unwrap();
    let scene_before = fs::read(&scene).unwrap();
    assert_eq!(
        project
            .profile(serde_json::from_value(request(1)).unwrap())
            .unwrap_err()
            .code,
        "pending_recovery"
    );
    assert_eq!(fs::read(&pending).unwrap(), b"{\"retained_decision\":true}");
    assert_eq!(fs::read(scene).unwrap(), scene_before);
}

#[test]
fn cli_mcp_and_http_expose_the_same_failed_assertion_semantics() {
    let (directory, project) = fixture();
    let mut body = request(1);
    body["scenario"]["assertions"][0]["value"] = json!(99);
    let expected = profile(&project, body.clone());
    assert_eq!(expected["passed"], false);
    let file = "failed.scenario.json";
    let bytes = serde_json::to_vec_pretty(&body["scenario"]).unwrap();
    fs::write(directory.path().join(file), &bytes).unwrap();
    let mut reference = body.clone();
    reference["scenario"] = json!(file);
    for body in [body, reference] {
        let expected_document = if body["scenario"].is_string() {
            json!({"path":file, "revision":engine_cli::store::digest(&bytes)})
        } else {
            Value::Null
        };
        assert_profile_transports(directory.path(), body, &expected, &expected_document);
    }
}
fn assert_profile_transports(
    directory: &std::path::Path,
    body: Value,
    expected: &Value,
    expected_document: &Value,
) {
    let path = directory.join("profile.json");
    fs::write(&path, serde_json::to_vec(&body).unwrap()).unwrap();
    let cli = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["profile", "--project"])
        .arg(directory)
        .arg("--request")
        .arg(path)
        .output()
        .unwrap();
    assert!(
        !cli.status.success(),
        "{}",
        String::from_utf8_lossy(&cli.stderr)
    );
    let cli: Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(cli["ok"], true);
    assert_eq!(cli["result"]["passed"], false);
    assert_eq!(
        cli["result"]["identity"]["input_digest"],
        expected["identity"]["input_digest"]
    );
    let mut adapter = McpAdapter::new_with_surface(directory, directory, true, true).unwrap();
    adapter.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    adapter.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let tools = adapter
        .handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
        .unwrap();
    let tool = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "kiln_profile")
        .unwrap();
    assert_eq!(tool["annotations"]["readOnlyHint"], true);
    let mcp=adapter.handle(json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"engine_profile","arguments":{"request":body}}})).unwrap();
    assert_eq!(
        mcp["result"]["structuredContent"]["result"]["passed"],
        false
    );
    assert_eq!(
        mcp["result"]["structuredContent"]["result"]["identity"]["input_digest"],
        expected["identity"]["input_digest"]
    );
    let service = ProjectService::bind(directory, directory, 0).unwrap();
    let address = service.address();
    let worker = std::thread::spawn(move || service.serve_one(Duration::from_secs(15)).unwrap());
    let body = serde_json::to_vec(&body).unwrap();
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(15)))
        .unwrap();
    write!(stream,"POST /api/profile HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).unwrap();
    stream.write_all(&body).unwrap();
    let mut output = String::new();
    stream.read_to_string(&mut output).unwrap();
    assert!(worker.join().unwrap());
    assert!(output.starts_with("HTTP/1.1 200"), "{output}");
    let (headers, body) = output.split_once("\r\n\r\n").unwrap();
    let body = if headers
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        let mut rest = body;
        let mut decoded = String::new();
        loop {
            let (size, data) = rest.split_once("\r\n").unwrap();
            let count = usize::from_str_radix(size.split(';').next().unwrap(), 16).unwrap();
            if count == 0 {
                break;
            }
            decoded.push_str(&data[..count]);
            rest = &data[count + 2..];
        }
        decoded
    } else {
        body.to_owned()
    };
    let http: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(http["ok"], true);
    assert_eq!(http["result"]["passed"], false);
    assert_eq!(
        http["result"]["identity"]["input_digest"],
        expected["identity"]["input_digest"]
    );
    for result in [
        &cli["result"],
        &http["result"],
        &mcp["result"]["structuredContent"]["result"],
    ] {
        assert_eq!(result["identity"]["scenario_document"], *expected_document);
        assert_eq!(
            result["identity"]["request_digest"],
            expected["identity"]["request_digest"]
        );
    }
}

#[test]
fn stale_selected_application_is_rejected_without_build_or_metadata_writes() {
    let (directory, project) = fixture();
    let root = directory.path();
    fs::create_dir_all(root.join("game")).unwrap();
    fs::create_dir_all(root.join("sdk/crates")).unwrap();
    fs::create_dir_all(root.join("sdk/web")).unwrap();
    fs::create_dir_all(root.join(".engine")).unwrap();
    fs::write(root.join("engine.toml"),"format_version = 1\nname = \"stale\"\nentry_scene = \"test.scene.json\"\ngame_crate = \"game\"\nengine_path = \"sdk\"\n").unwrap();
    fs::write(
        root.join("game/changed.rs"),
        "// changed after publication\n",
    )
    .unwrap();
    let status = root.join(".engine/build-status.json");
    let bytes=serde_json::to_vec(&json!({"status":"ready","profile":"dev","source_hash":"old-source","build_id":"old-build","native":"must-never-launch","web":"must-never-build"})).unwrap();
    fs::write(&status, &bytes).unwrap();
    let error = project
        .profile(serde_json::from_value(request(1)).unwrap())
        .unwrap_err();
    assert_eq!(error.code, "build_not_fresh", "{error}");
    assert_eq!(fs::read(&status).unwrap(), bytes);
    assert!(!root.join(".engine/target").exists());
    assert!(!root.join(".engine/build-status-dev.json").exists());
    let request_file = root.join("request.json");
    fs::write(&request_file, serde_json::to_vec(&request(1)).unwrap()).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["profile", "--project"])
        .arg(root)
        .arg("--request")
        .arg(request_file)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["error"]["code"], "build_not_fresh");
    assert_eq!(fs::read(status).unwrap(), bytes);
    assert!(!root.join(".engine/target").exists());
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct ExternalCounter {
    value: u32,
}
static STARTUPS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
fn nondeterministic_application() -> Result<engine_core::EngineBuilder, String> {
    let mut builder = engine_core::EngineBuilder::new();
    builder.register_resource("fixture.external@1", ExternalCounter::default(), |_| Ok(()))?;
    builder.add_startup_system(
        engine_core::SystemDescriptor::new("fixture.external"),
        |world, _| {
            world.resource_mut::<ExternalCounter>().unwrap().value =
                STARTUPS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        },
    )?;
    Ok(builder)
}

#[test]
fn reference_mismatch_cannot_pass_even_when_all_scenario_assertions_pass() {
    // Application registration is thread local; keep this deliberately impure
    // fixture separate from every other transport's application factory.
    std::thread::spawn(|| {
        engine_runtime::install_application(nondeterministic_application).unwrap();
        let (_directory, project) = fixture();
        let report = profile(&project, request(1));
        assert_eq!(report["validation"]["scenario_assertions"], true);
        assert_eq!(report["validation"]["exact_snapshot_replay"], false);
        assert_eq!(report["passed"], false);
        assert_eq!(report["runs"][0]["matches_reference"], false);
        assert_ne!(
            report["runs"][0]["result"]["snapshot_digest"],
            report["reference"]["snapshot_digest"]
        );
    })
    .join()
    .unwrap();
}

const PROFILE_WORLD: &str = "b1000000-0000-4000-8000-000000000001";
const PROFILE_GO: &str = "b1000000-0000-4000-8000-000000000002";
const PROFILE_BACK: &str = "b1000000-0000-4000-8000-000000000003";
const PROFILE_REFUSE: &str = "b1000000-0000-4000-8000-000000000004";

fn transition_application() -> Result<engine_core::EngineBuilder, String> {
    let mut builder = engine_core::EngineBuilder::new();
    builder.add_plugin(engine_features::FeaturesPlugin)?;
    for action in ["go", "back", "refuse"] {
        builder.register_action(action, "Profiling transition fixture", 0., 1.)?;
    }
    builder.add_system(
        engine_core::SystemDescriptor::new("fixture.travel"),
        |world, tick| {
            for (action, edge) in [
                ("go", PROFILE_GO),
                ("back", PROFILE_BACK),
                ("refuse", PROFILE_REFUSE),
            ] {
                if tick.input.action(action) > 0. {
                    engine_features::request_scene_transition(world, edge)?;
                }
            }
            Ok(())
        },
    )?;
    builder.add_startup_system(
        engine_core::SystemDescriptor::new("fixture.admit"),
        |world, _| {
            if world
                .resource::<engine_features::SessionContext>()
                .unwrap()
                .entry_transition
                .as_deref()
                == Some(PROFILE_REFUSE)
            {
                Err("Fixture destination refuses startup".into())
            } else {
                Ok(())
            }
        },
    )?;
    Ok(builder)
}

fn transition_fixture() -> (tempfile::TempDir, Project) {
    let (directory, project) = fixture();
    let destination = project
        .create_scene("destination.scene.json", "empty")
        .unwrap();
    let observed = project.inspect("test.scene.json").unwrap();
    let hub = observed["document_id"].as_str().unwrap();
    let destination = destination["document_id"].as_str().unwrap();
    let mut scene = observed["scene"].clone();
    scene["entities"][PROFILE_WORLD] = json!({
        "label":"Profile world","parent":null,"components":{
            engine_features::WORLD:{
                "entry_scene":hub,
                "scenes":{hub:{"path":"test.scene.json"},destination:{"path":"destination.scene.json"}},
                "transitions":{
                    PROFILE_GO:{"label":"Go","from":hub,"to":destination},
                    PROFILE_BACK:{"label":"Back","from":destination,"to":hub},
                    PROFILE_REFUSE:{"label":"Refuse","from":hub,"to":destination}
                }
            }
        }
    });
    project
        .apply(
            "test.scene.json",
            serde_json::from_value(json!({
                "protocol_version":"1.0","request_id":"profile-world","method":"project.apply",
                "params":{
                    "documents":{hub:observed["document_revision"]},
                    "validation_catalog":observed["validation_catalog"],
                    "operations":[{"op":"scene.replace","document_id":hub,"value":scene}]
                }
            }))
            .unwrap(),
        )
        .unwrap();
    (directory, project)
}

#[test]
fn transition_events_exclude_idle_steps_and_warmups_but_retain_failed_attempts() {
    std::thread::spawn(|| {
        engine_runtime::install_application(transition_application).unwrap();
        let (directory, project) = transition_fixture();
        let before = fs::read(directory.path().join("test.scene.json")).unwrap();
        let mut body = request(5);
        body["scenario"]["mode"] = json!("session");
        body["scenario"]["actions"] = json!([
            {"actions":{}}, {"actions":{"go":1}}, {"actions":{}}, {"actions":{"back":1}}, {"actions":{}}
        ]);
        body["scenario"]["assertions"] = json!([
            {"path":"/session_tick","op":"eq","value":5},
            {"path":"/transition_sequence","op":"eq","value":2}
        ]);
        let normal = project.scenario(serde_json::from_value(body["scenario"].clone()).unwrap()).unwrap();
        let report = profile(&project, body.clone());
        assert_eq!(report["passed"], true, "{report}");
        assert_eq!(report["reference"]["state_hash"], normal["state_hash"]);
        assert_eq!(report["validation"]["exact_snapshot_replay"], true);
        assert_eq!(report["transition_events"], json!({
            "prepare":{"attempted":4,"succeeded":4,"failed":0},
            "activation":{"attempted":4,"succeeded":4,"failed":0}
        }));
        for series in ["session.transition_prepare", "session.activation"] {
            assert_eq!(report["timings"][series]["count"], 10);
            assert_eq!(report["timings"][format!("{series}_event")]["count"], 4);
        }

        body["scenario"]["actions"] = json!([{"actions":{}}, {"actions":{"refuse":1}}]);
        let failed = profile(&project, body.clone());
        assert_eq!(failed["passed"], false);
        assert_eq!(failed["validation"]["exact_snapshot_replay"], true);
        assert_eq!(failed["reference"]["fault"]["code"], "scene_startup");
        assert_eq!(failed["transition_events"], json!({
            "prepare":{"attempted":2,"succeeded":0,"failed":2},
            "activation":{"attempted":0,"succeeded":0,"failed":0}
        }));
        assert_eq!(failed["timings"]["session.transition_prepare"]["count"], 4);
        assert_eq!(failed["timings"]["session.transition_prepare_event"]["count"], 2);
        assert_eq!(failed["timings"]["session.activation"]["count"], 2);
        assert!(failed["timings"].get("session.activation_event").is_none());

        body["scenario"]["actions"] = json!([{"actions":{"unknown":1}}]);
        let rejected = profile(&project, body);
        assert_eq!(rejected["passed"], false);
        assert_eq!(rejected["validation"]["exact_snapshot_replay"], true);
        assert_eq!(rejected["transition_events"]["prepare"]["attempted"], 0);
        assert_eq!(rejected["transition_events"]["activation"]["attempted"], 0);
        assert!(rejected["timings"].get("session.transition_prepare_event").is_none());
        assert_eq!(fs::read(directory.path().join("test.scene.json")).unwrap(), before);
    }).join().unwrap();
}

#[test]
fn file_profile_runs_pinned_inputs_and_detects_an_edit_during_the_run() {
    thread_local! { static EDIT: std::cell::Cell<Option<std::path::PathBuf>> = const { std::cell::Cell::new(None) }; }
    std::thread::spawn(|| {
        engine_runtime::install_application(|| {
            let mut builder = engine_core::EngineBuilder::new();
            builder.add_system(
                engine_core::SystemDescriptor::new("test.edit_profile_file"),
                |_, _| {
                    if let Some(path) = EDIT.with(|edit| edit.take()) {
                        std::fs::OpenOptions::new()
                            .append(true)
                            .open(path)
                            .unwrap()
                            .write_all(b"\n")
                            .unwrap();
                    }
                    Ok(())
                },
            )?;
            Ok(builder)
        })
        .unwrap();
        let (dir, project) = fixture();
        let mut body = request(2);
        let path = dir.path().join("gameplay.scenario.json");
        let bytes = serde_json::to_vec(&body["scenario"]).unwrap();
        fs::write(&path, &bytes).unwrap();
        let expected = profile(&project, body.clone());
        body["scenario"] = json!("gameplay.scenario.json");
        EDIT.with(|edit| edit.set(Some(path)));
        let report = project
            .profile_input(serde_json::from_value(body).unwrap())
            .unwrap();
        assert_eq!(report["outcome"], "invalidated");
        assert_eq!(report["passed"], false);
        assert_eq!(report["validation"]["provenance_unchanged"], false);
        assert_eq!(report["validation"]["exact_snapshot_replay"], true);
        assert_eq!(report["reference"], expected["reference"]);
        assert_eq!(
            report["identity"]["scenario_document"]["revision"],
            engine_cli::store::digest(&bytes)
        );
    })
    .join()
    .unwrap();
}

#[test]
fn file_profile_uses_project_path_and_scenario_validation() {
    let (dir, project) = fixture();
    fs::write(dir.path().join("broken.scenario.json"), b"{").unwrap();
    let mut too_many = request(10001);
    fs::write(
        dir.path().join("long.scenario.json"),
        serde_json::to_vec(&too_many["scenario"]).unwrap(),
    )
    .unwrap();
    for (path, code) in [
        ("../not-in-project.scenario.json", "path_outside_project"),
        ("test.scene.json", "invalid_profile_source"),
        ("broken.scenario.json", "invalid_profile_source"),
        ("long.scenario.json", "profile_limit"),
    ] {
        too_many["scenario"] = json!(path);
        let error = project
            .profile_input(serde_json::from_value(too_many.clone()).unwrap())
            .unwrap_err();
        assert_eq!(error.code, code, "{path}");
    }
}
