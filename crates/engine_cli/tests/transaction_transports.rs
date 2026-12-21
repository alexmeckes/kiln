//! One receipt and one conflict contract across all public authoring transports.
use engine_cli::{mcp::McpAdapter, project::Project, service::ProjectService};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    path::Path,
    process::Command,
    time::Duration,
};

fn http_transaction(root: &Path, web: &Path, request: &Value) -> (u16, Value) {
    let service = ProjectService::bind(root, web, 0).unwrap();
    let address = service.address();
    let worker = std::thread::spawn(move || service.serve_one(Duration::from_secs(5)).unwrap());
    let body = serde_json::to_vec(request).unwrap();
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(
        stream,
        "POST /api/transact HTTP/1.0\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .unwrap();
    stream.write_all(&body).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(worker.join().unwrap());
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    let status = headers.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, serde_json::from_str(body).unwrap())
}

fn mcp_transaction(adapter: &mut McpAdapter, request: Value) -> Value {
    let reply = adapter
        .handle(json!({
            "jsonrpc":"2.0","id":3,"method":"tools/call",
            "params":{"name":"engine_transact","arguments":{"request":request}}
        }))
        .unwrap();
    reply["result"]["structuredContent"].clone()
}

#[test]
fn cli_http_and_mcp_recover_the_same_group_receipt_and_reject_stale_guards() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let web = root.join("web");
    fs::create_dir(&web).unwrap();
    let project = Project::open(root).unwrap();
    project
        .create_scene("scenes/a.scene.json", "empty")
        .unwrap();
    project
        .create_scene("scenes/b.scene.json", "empty")
        .unwrap();
    let mut reads = serde_json::Map::new();
    let mut writes = serde_json::Map::new();
    for path in ["scenes/a.scene.json", "scenes/b.scene.json"] {
        let observed = project.inspect(path).unwrap();
        reads.insert(
            path.into(),
            json!({
                "document_id":observed["document_id"],"revision":observed["document_revision"]
            }),
        );
        let mut scene = observed["scene"].clone();
        scene["label"] = json!(format!("Edited {path}"));
        writes.insert(path.into(), scene);
    }
    let request = json!({
        "operation":"apply","request_id":"shared-group",
        "validation_catalog":project.schema().unwrap()["validation_catalog"],
        "read_set":reads,"writes":writes
    });
    let file = root.join("request.json");
    fs::write(&file, serde_json::to_vec(&request).unwrap()).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["transact", "--project"])
        .arg(root)
        .arg("--request")
        .arg(&file)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let cli: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(cli["ok"], true);
    let (status, http) = http_transaction(root, &web, &request);
    assert_eq!(status, 200);
    assert_eq!(
        http, cli,
        "A different transport must recover the exact receipt"
    );

    let mut adapter = McpAdapter::new_with_options(root, &web, false).unwrap();
    adapter.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize",
        "params":{"protocolVersion":"2025-11-25"}}));
    adapter.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    assert_eq!(mcp_transaction(&mut adapter, request.clone()), cli);
    let tools = adapter
        .handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
        .unwrap();
    let contract = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "kiln_transact")
        .unwrap();
    assert_eq!(
        contract["inputSchema"]["properties"]["request"],
        project.schema().unwrap()["transaction_schema"]
    );
    assert_eq!(contract["annotations"]["readOnlyHint"], false);

    let mut stale = request;
    stale["request_id"] = json!("different-request-with-old-guards");
    let (status, http) = http_transaction(root, &web, &stale);
    assert_eq!(status, 409);
    assert_eq!(http["error"]["code"], "revision_conflict");
    assert_eq!(mcp_transaction(&mut adapter, stale), http);
    for path in ["scenes/a.scene.json", "scenes/b.scene.json"] {
        assert_eq!(
            project.inspect(path).unwrap()["scene"]["label"],
            format!("Edited {path}")
        );
    }
}
