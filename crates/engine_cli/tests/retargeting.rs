use engine_cli::{project::Project, service::ProjectService};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    time::Duration,
};
const ROOT: &str = "fa000000-0000-4000-8000-000000000021";
fn fixture() -> (tempfile::TempDir, Project, Value) {
    let directory = tempfile::tempdir().unwrap();
    let project = Project::open(directory.path()).unwrap();
    let bytes = include_bytes!("../../../test-assets/characters/CesiumMan/CesiumMan.glb");
    let asset = project.import_asset(bytes).unwrap();
    let source = engine_assets::CharacterAsset::parse(bytes).unwrap();
    let request = json!({
        "operation":"retarget", "source_asset_id":asset["asset_id"], "target_asset_id":asset["asset_id"],
        "root_id":ROOT, "translation":{"mode":"scaled_delta","scale":1},
        "mapping":source.nodes.iter().map(|node|json!({"source_node":node.index,"target_node":node.index})).collect::<Vec<_>>(),
        "clips":{"move":{"source":source.clips[0].name,"looped":true}}, "autoplay":"move"
    });
    (directory, project, request)
}
#[test]
fn retarget_preserves_target_bindings_and_exact_checkpoint_continuation() {
    let (directory, project, request) = fixture();
    let result = project
        .character(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    let again = project
        .character(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    assert_eq!(result, again);
    assert_eq!(
        result["provenance"]["algorithm"],
        "engine.local-rest-retarget@1"
    );
    assert_eq!(result["source_asset_id"], request["source_asset_id"]);
    assert_eq!(result["target_asset_id"], request["target_asset_id"]);
    let prepared=project.character(serde_json::from_value(json!({"operation":"prepare","asset_id":request["target_asset_id"],"root_id":ROOT,"clips":{"rest":{"source":null}}})).unwrap()).unwrap();
    for (id, entity) in result["entities"].as_object().unwrap() {
        if id != ROOT {
            assert_eq!(
                entity, &prepared["entities"][id],
                "Target rest/mesh/skin binding changed: {id}"
            );
        }
    }
    let scene=engine_runtime::parse_scene(&json!({"schema_version":1,"id":"fa000000-0000-4000-8000-000000000022","label":"Retargeted","entities":result["entities"]}).to_string()).unwrap();
    project.validate_assets(&scene).unwrap();
    let mut engine = engine_runtime::Simulation::new(scene, 7).unwrap();
    for _ in 0..15 {
        engine.step(Default::default()).unwrap();
    }
    let checkpoint =
        serde_json::from_str(&serde_json::to_string(&engine.try_checkpoint().unwrap()).unwrap())
            .unwrap();
    for _ in 0..27 {
        engine.step(Default::default()).unwrap();
    }
    let expected = engine.try_snapshot().unwrap();
    engine.restore(checkpoint).unwrap();
    for _ in 0..27 {
        engine.step(Default::default()).unwrap();
    }
    assert_eq!(engine.try_snapshot().unwrap(), expected);
    assert!(!directory.path().join("scene.json").exists());
    assert!(!directory.path().join(".engine/transactions").exists());
}
#[test]
fn all_transports_share_retarget_schema_and_complete_preparation_result() {
    let (directory, project, request) = fixture();
    let expected = project
        .character(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    let schema = engine_cli::character::request_schema();
    assert!(
        schema["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["properties"]["operation"]["const"] == "retarget")
    );
    let mut mcp = engine_cli::mcp::McpAdapter::new(directory.path(), directory.path()).unwrap();
    mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let result=mcp.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"engine_character","arguments":{"request":request}}})).unwrap();
    assert_eq!(result["result"]["structuredContent"]["result"], expected);
    let server = ProjectService::bind(directory.path(), directory.path(), 0).unwrap();
    let address = server.address();
    let thread = std::thread::spawn(move || server.serve_one(Duration::from_secs(20)).unwrap());
    let body = serde_json::to_vec(&request).unwrap();
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    write!(stream,"POST /api/character HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).unwrap();
    stream.write_all(&body).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(thread.join().unwrap());
    assert!(
        response.starts_with("HTTP/1.1 200"),
        "{}",
        &response[..response.len().min(300)]
    );
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    let body = if headers
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        let mut remaining = body;
        let mut decoded = String::new();
        loop {
            let (size, data) = remaining.split_once("\r\n").unwrap();
            let size = usize::from_str_radix(size.split(';').next().unwrap(), 16).unwrap();
            if size == 0 {
                break;
            }
            decoded.push_str(&data[..size]);
            assert_eq!(&data[size..size + 2], "\r\n");
            remaining = &data[size + 2..];
        }
        decoded
    } else {
        body.to_owned()
    };
    let http: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(http["result"], expected);
    let path = directory.path().join("retarget-request.json");
    fs::write(&path, serde_json::to_vec(&request).unwrap()).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["character", "--project"])
        .arg(directory.path())
        .arg("--request")
        .arg(path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let cli: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(cli["result"], expected);
}
#[test]
fn pending_authoring_recovery_is_refused_without_publication() {
    let (directory, project, request) = fixture();
    let pending = directory.path().join(".engine/transactions/pending.json");
    fs::create_dir_all(pending.parent().unwrap()).unwrap();
    let bytes = b"unprocessed decision must not be recovered by this read";
    fs::write(&pending, bytes).unwrap();
    let error = project
        .character(serde_json::from_value(request).unwrap())
        .unwrap_err();
    assert_eq!(error.code, "pending_recovery");
    assert_eq!(fs::read(pending).unwrap(), bytes);
}
#[test]
fn stale_application_is_refused_without_build_or_selection_side_effects() {
    let (directory, project, request) = fixture();
    let root = directory.path();
    project.create_scene("test.scene.json", "empty").unwrap();
    fs::create_dir_all(root.join("game")).unwrap();
    fs::create_dir_all(root.join("sdk/crates")).unwrap();
    fs::create_dir_all(root.join("sdk/web")).unwrap();
    fs::write(root.join("engine.toml"),"format_version = 1\nname = \"stale\"\nentry_scene = \"test.scene.json\"\ngame_crate = \"game\"\nengine_path = \"sdk\"\n").unwrap();
    fs::write(
        root.join("game/changed.rs"),
        "// Source changed after selected publication\n",
    )
    .unwrap();
    let status = root.join(".engine/build-status.json");
    let bytes=serde_json::to_vec(&json!({"status":"ready","profile":"dev","source_hash":"old","build_id":"old","native":"never-launch","web":"never-build"})).unwrap();
    fs::write(&status, &bytes).unwrap();
    let error = project
        .character(serde_json::from_value(request.clone()).unwrap())
        .unwrap_err();
    assert_eq!(error.code, "build_not_fresh", "{error}");
    assert_eq!(fs::read(&status).unwrap(), bytes);
    let path = root.join("request.json");
    fs::write(&path, serde_json::to_vec(&request).unwrap()).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["character", "--project"])
        .arg(root)
        .arg("--request")
        .arg(path)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["error"]["code"], "build_not_fresh");
    assert_eq!(fs::read(status).unwrap(), bytes);
    assert!(!root.join(".engine/target").exists());
    assert!(!root.join(".engine/build-status-dev.json").exists());
}
