use engine_cli::{project::Project, service::ProjectService};
use engine_features::LEVEL_MAP;
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    time::Duration,
};
const MAP: &str = "b0000000-0000-4000-8000-000000000001";
fn apply(
    project: &Project,
    observation: &Value,
    operations: Value,
    request_id: &str,
) -> Result<Value, engine_cli::CliError> {
    project.apply("scene.json",serde_json::from_value(json!({"protocol_version":"1.0","request_id":request_id,"method":"project.apply","params":{
        "documents":{observation["document_id"].as_str().unwrap():observation["document_revision"]},"validation_catalog":observation["validation_catalog"],"operations":operations
    }})).unwrap())
}
fn fixture() -> (tempfile::TempDir, Project, Value) {
    let directory = tempfile::tempdir().unwrap();
    let project = Project::open(directory.path()).unwrap();
    project.create_scene("scene.json", "empty").unwrap();
    let observed = project.inspect("scene.json").unwrap();
    apply(&project,&observed,json!([{"op":"entity.create","document_id":observed["document_id"],"entity_id":MAP,"entity":{"label":"Map","parent":null,"components":{
        "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}
    }}}]),"create-destination").unwrap();
    let texture = project
        .import_asset(include_bytes!("../../../test-assets/particles/atlas.png"))
        .unwrap();
    let candidate = json!({"tileset":{"texture":texture["asset_id"],"atlas_columns":4,"atlas_rows":1,"tiles":{
        "wall":{"frame":0,"solid":true,"tags":["ground"]},"floor":{"frame":1,"tags":["walkable"]}
    }},"size":[4,3],"cell_size":[1,1],"cells":[null,null,null,null,null,null,null,null,"wall","wall","wall","wall"],"stamps":{"platform":{"size":[2,1],"cells":["wall","wall"]}}});
    (directory, project, candidate)
}
fn prepare(project: &Project, candidate: Option<Value>, edits: Value) -> Value {
    let observed = project.inspect("scene.json").unwrap();
    json!({"action":"prepare","scene":"scene.json","map":MAP,"document_revision":observed["document_revision"],"validation_catalog":observed["validation_catalog"],"candidate":candidate,"edits":edits})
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
    write!(stream,"POST /api/tiles HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).unwrap();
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
fn preparation_transports_match_then_guarded_apply_retry_and_undo_preserve_projection() {
    let (directory, project, candidate) = fixture();
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    let request = prepare(
        &project,
        Some(candidate),
        json!([{"op":"stamp","origin":[1,1],"stamp":"platform"}]),
    );
    let expected = project
        .tiles(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    assert_eq!(expected["read_only"], true);
    assert_eq!(expected["summary"]["solid_cells"], 6);
    assert_eq!(http(directory.path(), &request)["result"], expected);
    let mut mcp = engine_cli::mcp::McpAdapter::new(directory.path(), directory.path()).unwrap();
    mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let reply = mcp.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"engine_tiles","arguments":{"request":request}}})).unwrap();
    assert_eq!(reply["result"]["structuredContent"]["result"], expected);
    let path = directory.path().join("request.json");
    fs::write(&path, serde_json::to_vec(&request).unwrap()).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["tiles", "--project"])
        .arg(directory.path())
        .arg("--request")
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let cli: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(cli["result"], expected);
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
    let receipt = apply(
        &project,
        &expected,
        expected["operations"].clone(),
        "create-map",
    )
    .unwrap();
    assert_eq!(
        apply(
            &project,
            &expected,
            expected["operations"].clone(),
            "create-map"
        )
        .unwrap(),
        receipt
    );
    let inspected = project
        .tiles(
            serde_json::from_value(json!({"action":"inspect","scene":"scene.json","map":MAP}))
                .unwrap(),
        )
        .unwrap();
    assert_eq!(inspected["maps"][0]["summary"]["solid_cells"], 6);
    // Re-preparing the published map must preserve both its source and derived
    // component identities instead of issuing redundant remove/add operations.
    let unchanged = project
        .tiles(serde_json::from_value(prepare(&project, None, json!([]))).unwrap())
        .unwrap();
    assert_eq!(unchanged["operations"], json!([]));
    assert_eq!(unchanged["remove_components"], json!([]));
    let scene = engine_runtime::parse_scene(
        &fs::read_to_string(directory.path().join("scene.json")).unwrap(),
    )
    .unwrap();
    let mut runtime = engine_runtime::Simulation::new(scene.clone(), 7).unwrap();
    runtime
        .advance(5, engine_runtime::InputFrame::default())
        .unwrap();
    let restored =
        engine_runtime::Simulation::from_checkpoint(scene, runtime.checkpoint()).unwrap();
    assert_eq!(runtime.checkpoint(), restored.checkpoint());
    project
        .undo(
            "scene.json",
            receipt["transaction_id"].as_str().unwrap(),
            "undo-map".into(),
        )
        .unwrap();
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
}
#[test]
fn stale_guards_and_partial_projection_edits_fail_atomically() {
    let (directory, project, candidate) = fixture();
    let request = prepare(&project, Some(candidate), json!([]));
    let prepared = project
        .tiles(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    let only_source = prepared["operations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|op| op["component"] == LEVEL_MAP)
        .cloned()
        .collect::<Vec<_>>();
    assert!(apply(&project, &prepared, json!(only_source), "invalid-partial").is_err());
    apply(
        &project,
        &prepared,
        prepared["operations"].clone(),
        "valid-map",
    )
    .unwrap();
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    assert_eq!(
        project
            .tiles(serde_json::from_value(request).unwrap())
            .unwrap_err()
            .code,
        "tiles_conflict"
    );
    let stale = apply(
        &project,
        &prepared,
        prepared["operations"].clone(),
        "stale-apply",
    )
    .unwrap_err();
    assert_eq!(stale.code, "revision_conflict");
    let erase = prepare(
        &project,
        None,
        json!([{"op":"rectangle","origin":[0,0],"size":[4,3],"tile":null}]),
    );
    let empty = project
        .tiles(serde_json::from_value(erase).unwrap())
        .unwrap();
    assert_eq!(empty["remove_components"].as_array().unwrap().len(), 3);
    apply(
        &project,
        &empty,
        empty["operations"].clone(),
        "erase-collision",
    )
    .unwrap();
    let after = project.inspect("scene.json").unwrap();
    assert!(
        after["scene"]["entities"][MAP]["components"]
            .get("engine.rigid_body2d@1")
            .is_none()
    );
    assert_ne!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
}
#[test]
fn diagnostics_assets_bounds_and_recovery_are_read_only() {
    let (directory, project, candidate) = fixture();
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    let request = prepare(
        &project,
        Some(candidate),
        json!([{"op":"paint","cell":[4,1],"tile":"wall"}]),
    );
    let error = project
        .tiles(serde_json::from_value(request.clone()).unwrap())
        .unwrap_err();
    assert_eq!(error.code, "tiles_invalid");
    assert_eq!(error.details["diagnostic"]["cell"], json!([4, 1]));
    let mut request = request;
    request["edits"] = json!([]);
    request["candidate"]["tileset"]["texture"] = json!("b".repeat(64));
    assert!(
        project
            .tiles(serde_json::from_value(request.clone()).unwrap())
            .is_err()
    );
    let pending = directory.path().join(".engine/transactions/pending.json");
    fs::create_dir_all(pending.parent().unwrap()).unwrap();
    fs::write(&pending, b"never recover read-only").unwrap();
    assert_eq!(
        project
            .tiles(serde_json::from_value(request).unwrap())
            .unwrap_err()
            .code,
        "pending_recovery"
    );
    assert_eq!(fs::read(pending).unwrap(), b"never recover read-only");
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
}

#[test]
fn initial_ownership_never_converts_an_independent_tilemap_implicitly() {
    let (directory, project, candidate) = fixture();
    let observed = project.inspect("scene.json").unwrap();
    apply(&project, &observed, json!([{"op":"component.add","document_id":observed["document_id"],"entity_id":MAP,"component":"engine.tilemap@1","value":{
        "texture":candidate["tileset"]["texture"],"tile_size":[1,1],"atlas_columns":4,"atlas_rows":1,"columns":1,"tiles":[0]
    }}]), "independent-renderer").unwrap();
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    let request = prepare(&project, Some(candidate), json!([]));
    let error = project
        .tiles(serde_json::from_value(request).unwrap())
        .unwrap_err();
    assert_eq!(error.code, "tiles_ownership_conflict");
    assert_eq!(error.details["components"], json!(["engine.tilemap@1"]));
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
}
