use engine_cli::{project::Project, service::ProjectService};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    time::Duration,
};
const MESH: &str = "96000000-0000-4000-8000-000000000001";
const SURFACE: &str = "96000000-0000-4000-8000-000000000002";
fn recipe() -> Value {
    json!({"profile":{"radius":0.4,"height":1.8,"max_slope_degrees":45},"surfaces":{SURFACE:{"min":[0,0],"max":[10,10],"elevation":[0,0,0]}},"blockers":{}})
}
fn fixture() -> (tempfile::TempDir, Project) {
    let directory = tempfile::tempdir().unwrap();
    let project = Project::open(directory.path()).unwrap();
    project.create_scene("scene.json", "empty").unwrap();
    let prepared = project
        .navigation(
            serde_json::from_value(
                json!({"action":"prepare","scene":"scene.json","recipe":recipe()}),
            )
            .unwrap(),
        )
        .unwrap();
    let request = json!({"protocol_version":"1.0","request_id":"publish-navigation","method":"project.apply","params":{
        "documents":{prepared["document_id"].as_str().unwrap():prepared["document_revision"]},"validation_catalog":prepared["validation_catalog"],
        "operations":[{"op":"entity.create","document_id":prepared["document_id"],"entity_id":MESH,"entity":{"label":"Navigation","parent":null,"components":prepared["candidate_component"]}}]
    }});
    project
        .apply("scene.json", serde_json::from_value(request).unwrap())
        .unwrap();
    (directory, project)
}
fn route() -> Value {
    json!({"action":"route","scene":"scene.json","mesh":MESH,"query":{
        "start":[1,0,1],"goal":[9,0,9],"profile":{"radius":0.4,"height":1.8,"max_slope_degrees":45},"max_projection_distance":0.1,"max_visited":100
    }})
}
fn http(directory: &std::path::Path, request: &Value) -> Value {
    let server = ProjectService::bind(directory, directory, 0).unwrap();
    let address = server.address();
    let thread = std::thread::spawn(move || server.serve_one(Duration::from_secs(20)).unwrap());
    let body = serde_json::to_vec(request).unwrap();
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    write!(stream,"POST /api/navigation HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).unwrap();
    stream.write_all(&body).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(thread.join().unwrap());
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    let body = if headers
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        let mut rest = body;
        let mut out = String::new();
        loop {
            let (size, data) = rest.split_once("\r\n").unwrap();
            let n = usize::from_str_radix(size.split(';').next().unwrap(), 16).unwrap();
            if n == 0 {
                break;
            }
            out.push_str(&data[..n]);
            rest = &data[n + 2..];
        }
        out
    } else {
        body.into()
    };
    serde_json::from_str(&body).unwrap()
}
#[test]
fn transports_share_complete_pure_results_and_original_authoring_guards() {
    let (directory, project) = fixture();
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    for request in [
        json!({"action":"inspect","scene":"scene.json","mesh":MESH}),
        json!({"action":"prepare","scene":"scene.json","recipe":recipe()}),
        json!({"action":"prepare_triangles","scene":"scene.json","recipe":{
            "vertices":[[0,0,0],[0,0,4],[4,0,4],[4,0,0]],"triangles":[[0,1,2],[0,2,3]],
            "profile":{"radius":0.4,"height":1.8,"max_slope_degrees":45},"blockers":[]
        }}),
        route(),
    ] {
        let expected = project
            .navigation(serde_json::from_value(request.clone()).unwrap())
            .unwrap();
        assert_eq!(expected["read_only"], true);
        assert!(expected["document_revision"].is_string());
        assert!(expected["validation_catalog"].is_string());
        let mut mcp = engine_cli::mcp::McpAdapter::new(directory.path(), directory.path()).unwrap();
        mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
        mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        let reply=mcp.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"engine_navigation","arguments":{"request":request}}})).unwrap();
        assert_eq!(reply["result"]["structuredContent"]["result"], expected);
        assert_eq!(http(directory.path(), &request)["result"], expected);
        let path = directory.path().join("navigation-request.json");
        fs::write(&path, serde_json::to_vec(&request).unwrap()).unwrap();
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
            .args(["navigation", "--project"])
            .arg(directory.path())
            .arg("--request")
            .arg(path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(envelope["result"], expected);
    }
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
    let found = project
        .navigation(serde_json::from_value(route()).unwrap())
        .unwrap();
    assert_eq!(found["route"]["status"], "found");
}
#[test]
fn pending_recovery_and_stale_publication_are_observed_without_repair_or_build() {
    let (directory, project) = fixture();
    let root = directory.path();
    let pending = root.join(".engine/transactions/pending.json");
    fs::create_dir_all(pending.parent().unwrap()).unwrap();
    fs::write(&pending, b"durable decision must not be recovered").unwrap();
    assert_eq!(
        project
            .navigation(serde_json::from_value(route()).unwrap())
            .unwrap_err()
            .code,
        "pending_recovery"
    );
    assert_eq!(
        fs::read(&pending).unwrap(),
        b"durable decision must not be recovered"
    );
    fs::remove_file(pending).unwrap();
    fs::create_dir_all(root.join("game")).unwrap();
    fs::create_dir_all(root.join("sdk/crates")).unwrap();
    fs::create_dir_all(root.join("sdk/web")).unwrap();
    fs::write(root.join("engine.toml"),"format_version = 1\nname = \"stale\"\nentry_scene = \"scene.json\"\ngame_crate = \"game\"\nengine_path = \"sdk\"\n").unwrap();
    fs::write(root.join("game/changed.rs"), "// different source\n").unwrap();
    let status = root.join(".engine/build-status.json");
    let bytes=serde_json::to_vec(&json!({"status":"ready","profile":"dev","source_hash":"old","build_id":"old","native":"never-launch","web":"never-build"})).unwrap();
    fs::write(&status, &bytes).unwrap();
    assert_eq!(
        project
            .navigation(serde_json::from_value(route()).unwrap())
            .unwrap_err()
            .code,
        "build_not_fresh"
    );
    assert_eq!(fs::read(status).unwrap(), bytes);
    assert!(!root.join(".engine/target").exists());
}
#[test]
fn route_failures_are_not_reported_as_successful_paths_and_invalid_inputs_are_structured() {
    let (_directory, project) = fixture();
    let mut query = route();
    query["query"]["goal"] = json!([100, 0, 100]);
    let result = project
        .navigation(serde_json::from_value(query).unwrap())
        .unwrap();
    assert_eq!(result["route"]["status"], "goal_not_found");
    assert!(result["route"]["waypoints"].as_array().unwrap().is_empty());
    let mut query = route();
    query["query"]["max_visited"] = json!(0);
    let error = project
        .navigation(serde_json::from_value(query).unwrap())
        .unwrap_err();
    assert_eq!(error.code, "navigation_invalid");
    assert_eq!(error.details["diagnostic"]["code"], "search_budget");
    assert!(
        serde_json::from_value::<engine_cli::navigation::NavigationRequest>(
            json!({"action":"prepare","recipe":recipe()})
        )
        .is_err()
    );
}
