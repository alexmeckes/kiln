//! Change plans retain one operation and error contract across every transport.
use engine_cli::{
    changes::ChangeRequest, mcp::McpAdapter, project::Project, service::ProjectService,
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

fn fixture() -> (tempfile::TempDir, Project) {
    let directory = tempfile::tempdir().unwrap();
    fs::create_dir(directory.path().join("web")).unwrap();
    let project = Project::open(directory.path()).unwrap();
    project
        .create_scene("scenes/main.scene.json", "arena")
        .unwrap();
    (directory, project)
}

fn http(root: &Path, body: &[u8]) -> (u16, Value) {
    let service = ProjectService::bind(root, &root.join("web"), 0).unwrap();
    let address = service.address();
    let worker = std::thread::spawn(move || service.serve_one(Duration::from_secs(10)).unwrap());
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    write!(stream,
        "POST /api/change HTTP/1.0\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()).unwrap();
    stream.write_all(body).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(worker.join().unwrap());
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    (
        headers.split_whitespace().nth(1).unwrap().parse().unwrap(),
        serde_json::from_str(body).unwrap(),
    )
}

fn cli(root: &Path, body: &[u8]) -> Value {
    // Request files must not alter the authored inventory under test.
    let directory = tempfile::tempdir().unwrap();
    let request = directory.path().join("request.json");
    fs::write(&request, body).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["change", "--project"])
        .arg(root)
        .arg("--request")
        .arg(request)
        .output()
        .unwrap();
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.status.success(), value["ok"] == true);
    value
}

fn bridge(root: &Path, body: &[u8]) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["project-operation", "--project"])
        .arg(root)
        .args(["--operation", "change"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(body).unwrap();
    let output = child.wait_with_output().unwrap();
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.status.success(), value["ok"] == true);
    value
}

fn adapter(project: &Project) -> McpAdapter {
    let mut adapter = McpAdapter::new(project.root(), &project.root().join("web")).unwrap();
    adapter.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize",
        "params":{"protocolVersion":"2025-11-25"}}));
    adapter.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    adapter
}

fn mcp(adapter: &mut McpAdapter, request: Value) -> Value {
    adapter
        .handle(json!({"jsonrpc":"2.0","id":3,"method":"tools/call",
        "params":{"name":"engine_change","arguments":{"request":request}}}))
        .unwrap()["result"]["structuredContent"]
        .clone()
}

#[test]
fn change_discovery_shares_schema_limits_and_write_annotations() {
    let (_directory, project) = fixture();
    let schema = project.schema().unwrap();
    assert_eq!(
        schema["change_schema"],
        engine_cli::changes::request_schema()
    );
    let scenario = &schema["change_schema"]["oneOf"][0]["properties"]["cases"]["items"]["properties"]
        ["scenario"];
    assert_eq!(scenario["properties"]["ticks"]["maximum"], 10000);
    assert_eq!(scenario["properties"]["actions"]["maxItems"], 10000);
    let capabilities = project.describe().unwrap()["capabilities"].clone();
    assert_eq!(capabilities["change_limits"], engine_cli::changes::limits());
    for operation in [
        "change.suite",
        "change.prepare",
        "change.status",
        "change.evaluate",
        "change.bundle",
        "change.publish",
    ] {
        assert!(
            capabilities["operations"]
                .as_array()
                .unwrap()
                .contains(&json!(operation))
        );
    }
    let mut full_adapter =
        McpAdapter::new_with_options(project.root(), &project.root().join("web"), false).unwrap();
    full_adapter.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    full_adapter.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let tools = full_adapter
        .handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
        .unwrap();
    let tool = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "kiln_change")
        .unwrap();
    assert_eq!(
        tool["inputSchema"]["properties"]["request"],
        schema["change_schema"]
    );
    assert_eq!(tool["annotations"]["readOnlyHint"], false);
}

#[test]
fn suite_discovery_reads_declared_tests_without_a_build_across_transports() {
    let (_directory, project) = fixture();
    fs::create_dir(project.root().join("tests")).unwrap();
    fs::write(project.root().join("engine.toml"), "format_version = 1\nname = 'Suite fixture'\nentry_scene = 'scenes/main.scene.json'\ngame_crate = 'game'\nengine_path = '.'\ntests = ['tests/start.scenario.json']\n").unwrap();
    fs::write(project.root().join("tests/start.scenario.json"), serde_json::to_vec(&json!({
        "path":"scenes/main.scene.json","ticks":0,"assertions":[{"path":"/tick","op":"eq","value":0}]
    })).unwrap()).unwrap();
    let request = json!({"operation":"suite"});
    let bytes = serde_json::to_vec(&request).unwrap();
    let expected = cli(project.root(), &bytes);
    assert_eq!(expected["ok"], true);
    assert_eq!(expected["result"]["case_count"], 1);
    assert_eq!(bridge(project.root(), &bytes), expected);
    assert_eq!(http(project.root(), &bytes), (200, expected.clone()));
    assert_eq!(mcp(&mut adapter(&project), request), expected);
    assert!(!project.root().join(".engine/builds").exists());
    assert!(!project.root().join(".engine/changes").exists());
}

#[test]
fn invalid_change_requests_share_transport_errors_without_publishing() {
    let (_directory, project) = fixture();
    let before = fs::read(project.root().join("scenes/main.scene.json")).unwrap();
    let invalid = json!({"operation":"prepare","unexpected":true});
    let bytes = serde_json::to_vec(&invalid).unwrap();
    let expected = cli(project.root(), &bytes);
    assert_eq!(expected["ok"], false);
    assert_eq!(bridge(project.root(), &bytes), expected);
    assert_eq!(http(project.root(), &bytes), (400, expected.clone()));
    assert_eq!(mcp(&mut adapter(&project), invalid), expected);
    assert!(ChangeRequest::from_json(&bytes).is_err());

    let duplicate = br#"{"operation":"status","candidate_id":"a","candidate_id":"b"}"#;
    let expected = cli(project.root(), duplicate);
    assert_eq!(expected["ok"], false);
    assert_eq!(bridge(project.root(), duplicate), expected);
    assert_eq!(http(project.root(), duplicate), (400, expected));
    assert_eq!(
        fs::read(project.root().join("scenes/main.scene.json")).unwrap(),
        before
    );
}

fn direct(project: &Project, request: &Value) -> Value {
    project
        .change(ChangeRequest::from_json(&serde_json::to_vec(request).unwrap()).unwrap())
        .unwrap()
}

fn prepare_request(project: &Project, request_id: &str) -> Value {
    let observed = project
        .query(
            engine_cli::query::QueryRequest::from_json(br#"{"operation":"entities","limit":1}"#)
                .unwrap(),
        )
        .unwrap();
    let guards = project
        .query(
            engine_cli::query::QueryRequest::from_json(
                &serde_json::to_vec(
                    &json!({"operation":"guards","observation":observed["observation"]}),
                )
                .unwrap(),
            )
            .unwrap(),
        )
        .unwrap();
    let mut candidate = project.inspect("scenes/main.scene.json").unwrap()["scene"].clone();
    candidate["label"] = json!("Reviewed candidate");
    // Both sides launch a real CLI worker. This fixture tests publication
    // guards and transport parity, so allow for cold starts on busy runners.
    json!({
        "operation":"prepare", "request_id":request_id,
        "observation":observed["observation"],
        "validation_catalog":guards["validation_catalog"], "read_set":guards["read_set"],
        "writes":{"scenes/main.scene.json":candidate}, "world_roots":guards["world_roots"],
        "cases":[{"name":"one tick", "timeout_ms":30000, "scenario":{"path":"scenes/main.scene.json","ticks":1,
            "assertions":[{"path":"/tick","op":"eq","value":1}]}}]
    })
}

fn assert_transports(project: &Project, request: &Value, expected: &Value) {
    let envelope = json!({"ok":true,"result":expected});
    let bytes = serde_json::to_vec(request).unwrap();
    assert_eq!(cli(project.root(), &bytes), envelope);
    assert_eq!(bridge(project.root(), &bytes), envelope);
    assert_eq!(http(project.root(), &bytes), (200, envelope.clone()));
    assert_eq!(mcp(&mut adapter(project), request.clone()), envelope);
}

#[test]
fn exact_candidate_evidence_and_publication_retry_share_every_transport() {
    let (_directory, project) = fixture();
    let scene = project.root().join("scenes/main.scene.json");
    let before = fs::read(&scene).unwrap();
    let prepare = prepare_request(&project, "transport-prepare");
    // Pin the actual CLI worker, not this integration test executable.
    let envelope = cli(project.root(), &serde_json::to_vec(&prepare).unwrap());
    assert_eq!(envelope["ok"], true, "{envelope}");
    let candidate = envelope["result"].clone();
    assert_transports(&project, &prepare, &candidate);
    let candidate_id = candidate["candidate_id"].clone();
    assert!(candidate_id.is_string());
    let status = json!({"operation":"status","candidate_id":candidate_id});
    assert_transports(&project, &status, &direct(&project, &status));
    let evaluate = json!({"operation":"evaluate","candidate_id":candidate_id,"request_id":"transport-evaluate"});
    let evaluation = direct(&project, &evaluate);
    assert_eq!(evaluation["passed"], true, "{evaluation}");
    assert_transports(&project, &evaluate, &evaluation);
    let evaluation_id = evaluation["evaluation_id"].clone();
    assert!(evaluation_id.is_string());
    let bundle =
        json!({"operation":"bundle","candidate_id":candidate_id,"evaluation_id":evaluation_id});
    assert_transports(&project, &bundle, &direct(&project, &bundle));
    assert_eq!(
        fs::read(&scene).unwrap(),
        before,
        "evaluation must not publish scenes"
    );
    let publish = json!({"operation":"publish","candidate_id":candidate_id,"evaluation_id":evaluation_id,
        "request_id":"transport-publish"});
    let publication = direct(&project, &publish);
    assert_transports(&project, &publish, &publication);
    assert_eq!(
        project.inspect("scenes/main.scene.json").unwrap()["scene"]["label"],
        "Reviewed candidate"
    );
}

#[test]
fn a_new_document_stales_publication_in_every_transport() {
    let (_directory, project) = fixture();
    let prepare = prepare_request(&project, "stale-prepare");
    // Pin the actual CLI worker, not this integration test executable.
    let envelope = cli(project.root(), &serde_json::to_vec(&prepare).unwrap());
    assert_eq!(envelope["ok"], true, "{envelope}");
    let candidate = envelope["result"].clone();
    let evaluate = json!({"operation":"evaluate","candidate_id":candidate["candidate_id"],"request_id":"stale-evaluate"});
    let evaluation = direct(&project, &evaluate);
    assert_eq!(evaluation["passed"], true, "{evaluation}");
    project
        .create_scene("scenes/intervening.scene.json", "empty")
        .unwrap();
    // Retained evidence remains reproducible even though current sources changed.
    let rerun = json!({"operation":"evaluate","candidate_id":candidate["candidate_id"],"request_id":"stale-reproduce"});
    let reproduced = direct(&project, &rerun);
    assert_eq!(reproduced["passed"], true, "{reproduced}");
    assert_transports(&project, &rerun, &reproduced);
    let publish = json!({"operation":"publish","candidate_id":candidate["candidate_id"],"evaluation_id":evaluation["evaluation_id"],
        "request_id":"stale-publish"});
    let bytes = serde_json::to_vec(&publish).unwrap();
    let expected = cli(project.root(), &bytes);
    assert_eq!(expected["ok"], false);
    assert_eq!(expected["error"]["code"], "stale_query_observation");
    assert_eq!(bridge(project.root(), &bytes), expected);
    assert_eq!(http(project.root(), &bytes), (409, expected.clone()));
    assert_eq!(mcp(&mut adapter(&project), publish), expected);
    assert_ne!(
        project.inspect("scenes/main.scene.json").unwrap()["scene"]["label"],
        "Reviewed candidate"
    );
}
