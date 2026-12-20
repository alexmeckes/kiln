//! Authored queries share one result, observation and failure contract across transports.
use engine_cli::{mcp::McpAdapter, project::Project, query::QueryRequest, service::ProjectService};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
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
        .create_scene("scenes/a.scene.json", "arena")
        .unwrap();
    project
        .create_scene("scenes/b.scene.json", "empty")
        .unwrap();
    (directory, project)
}

fn request() -> Value {
    json!({
        "operation":"entities",
        "filter":{
            "components":[engine_model::TRANSFORM],
            "paths":["scenes/a.scene.json"],
            "document_kind":"scene",
            "predicates":[{"path":"/label","op":"exists"}]
        },
        "fields":["/label", "/components/engine.transform3d@1/translation"],
        "limit":2
    })
}

fn direct(project: &Project, request: &Value) -> Value {
    project
        .query(QueryRequest::from_json(&serde_json::to_vec(request).unwrap()).unwrap())
        .unwrap()
}

fn http(root: &Path, body: &[u8]) -> (u16, Value) {
    let service = ProjectService::bind(root, &root.join("web"), 0).unwrap();
    let address = service.address();
    let worker = std::thread::spawn(move || service.serve_one(Duration::from_secs(5)).unwrap());
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(
        stream,
        "POST /api/query HTTP/1.0\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .unwrap();
    stream.write_all(body).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(worker.join().unwrap());
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    let status = headers.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, serde_json::from_str(body).unwrap())
}

fn cli(root: &Path, body: &[u8]) -> Value {
    // The request lives outside the observed project inventory.
    let directory = tempfile::tempdir().unwrap();
    let request = directory.path().join("request.json");
    fs::write(&request, body).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["query", "--project"])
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
        .args(["--operation", "project_query"])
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
        .handle(json!({
            "jsonrpc":"2.0","id":3,"method":"tools/call",
            "params":{"name":"engine_query","arguments":{"request":request}}
        }))
        .unwrap()["result"]["structuredContent"]
        .clone()
}

fn files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn visit(root: &Path, directory: &Path, found: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                visit(root, &path, found);
            } else {
                found.insert(
                    path.strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                    fs::read(path).unwrap(),
                );
            }
        }
    }
    let mut found = BTreeMap::new();
    visit(root, root, &mut found);
    found
}

#[test]
fn cli_http_and_mcp_share_bounded_authored_rows_observations_and_discovery() {
    let (_directory, project) = fixture();
    let request = request();
    let expected = direct(&project, &request);
    assert_eq!(expected["rows"].as_array().unwrap().len(), 2);
    assert!(!expected["next_cursor"].is_null());
    let before = files(project.root());
    let envelope = json!({"ok":true,"result":expected});
    let bytes = serde_json::to_vec(&request).unwrap();
    assert_eq!(cli(project.root(), &bytes), envelope);
    assert_eq!(bridge(project.root(), &bytes), envelope);
    assert_eq!(http(project.root(), &bytes), (200, envelope.clone()));
    let mut adapter = adapter(&project);
    assert_eq!(mcp(&mut adapter, request.clone()), envelope);

    let schema = project.schema().unwrap();
    assert_eq!(schema["query_schema"], engine_cli::query::request_schema());
    let capabilities = project.describe().unwrap()["capabilities"].clone();
    assert_eq!(capabilities["query_limits"], engine_cli::query::limits());
    for operation in ["query.entities", "query.asset_consumers", "query.guards"] {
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
        .find(|tool| tool["name"] == "kiln_query")
        .unwrap();
    assert_eq!(
        tool["inputSchema"]["properties"]["request"],
        schema["query_schema"]
    );
    assert_eq!(tool["annotations"]["readOnlyHint"], true);
    assert_eq!(tool["annotations"]["destructiveHint"], false);

    let mut next = request;
    next["cursor"] = expected["next_cursor"].clone();
    let next_result = direct(&project, &next);
    assert_ne!(next_result["rows"], expected["rows"]);
    assert_eq!(next_result["observation"], expected["observation"]);
    let next_envelope = json!({"ok":true,"result":next_result});
    let bytes = serde_json::to_vec(&next).unwrap();
    assert_eq!(cli(project.root(), &bytes), next_envelope);
    assert_eq!(http(project.root(), &bytes), (200, next_envelope.clone()));
    assert_eq!(mcp(&mut adapter, next), next_envelope);

    let guards = json!({"operation":"guards","observation":expected["observation"]});
    let guard_envelope = json!({"ok":true,"result":direct(&project, &guards)});
    let bytes = serde_json::to_vec(&guards).unwrap();
    assert_eq!(cli(project.root(), &bytes), guard_envelope);
    assert_eq!(http(project.root(), &bytes), (200, guard_envelope.clone()));
    assert_eq!(mcp(&mut adapter, guards), guard_envelope);
    assert_eq!(
        files(project.root()),
        before,
        "Queries and discovery must not write project files"
    );
}

#[test]
fn changed_inventory_invalidates_the_same_cursor_in_every_transport() {
    let (_directory, project) = fixture();
    let mut request = request();
    request["cursor"] = direct(&project, &request)["next_cursor"].clone();
    project
        .create_scene("scenes/new.scene.json", "empty")
        .unwrap();
    let bytes = serde_json::to_vec(&request).unwrap();
    let expected = cli(project.root(), &bytes);
    assert_eq!(expected["ok"], false);
    assert_eq!(expected["error"]["code"], "stale_query_observation");
    assert_eq!(http(project.root(), &bytes), (409, expected.clone()));
    assert_eq!(mcp(&mut adapter(&project), request), expected);
}

#[test]
fn malformed_queries_and_duplicate_wire_keys_fail_before_reading_sources() {
    let (_directory, project) = fixture();
    let before = files(project.root());
    let invalid = json!({"operation":"entities","unexpected":true});
    let bytes = serde_json::to_vec(&invalid).unwrap();
    let expected = cli(project.root(), &bytes);
    assert_eq!(expected["error"]["code"], "invalid_query");
    assert_eq!(http(project.root(), &bytes), (400, expected.clone()));
    assert_eq!(mcp(&mut adapter(&project), invalid), expected);

    let duplicate = br#"{"operation":"entities","limit":1,"limit":2}"#;
    let expected = cli(project.root(), duplicate);
    assert_eq!(expected["error"]["code"], "invalid_query");
    assert_eq!(bridge(project.root(), duplicate), expected);
    assert_eq!(http(project.root(), duplicate), (400, expected));
    let mut child = Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["mcp", "--project"])
        .arg(project.root())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(
        b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"engine_query\",\"arguments\":{\"request\":{\"operation\":\"entities\",\"limit\":1,\"limit\":2}}}}\n"
    ).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["error"]["code"],
        -32700
    );
    assert_eq!(files(project.root()), before);
}
