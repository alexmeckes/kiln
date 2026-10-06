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
    let path = directory.path().join("profile.json");
    fs::write(&path, serde_json::to_vec(&body).unwrap()).unwrap();
    let cli = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["profile", "--project"])
        .arg(directory.path())
        .arg("--request")
        .arg(path)
        .output()
        .unwrap();
    assert!(
        cli.status.success(),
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
    let mut adapter = McpAdapter::new(directory.path(), directory.path()).unwrap();
    adapter.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    adapter.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let tools = adapter
        .handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
        .unwrap();
    let tool = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "engine_profile")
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
    let service = ProjectService::bind(directory.path(), directory.path(), 0).unwrap();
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
    let http: Value = serde_json::from_str(output.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(http["ok"], true);
    assert_eq!(http["result"]["passed"], false);
    assert_eq!(
        http["result"]["identity"]["input_digest"],
        expected["identity"]["input_digest"]
    );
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
