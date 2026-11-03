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
#[path = "tiles/animated.rs"]
mod animated;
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

#[test]
fn shaped_map_preparation_reports_collision_changes_and_preserves_guarded_ownership() {
    let (directory, project, candidate) = fixture();
    let initial = project
        .tiles(serde_json::from_value(prepare(&project, Some(candidate), json!([]))).unwrap())
        .unwrap();
    apply(
        &project,
        &initial,
        initial["operations"].clone(),
        "plain-collision-map",
    )
    .unwrap();
    let observed = project.inspect("scene.json").unwrap();
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    let mut shaped = observed["scene"]["entities"][MAP]["components"][LEVEL_MAP].clone();
    shaped["tileset"]["tiles"]["wall"]["collision"] =
        json!({"kind":"polygon","vertices":[[0.,-1.],[1.,-1.],[1.,0.]]});
    let request = prepare(&project, Some(shaped), json!([]));
    let prepared = project
        .tiles(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    assert_eq!(prepared["changes"]["solid_cells"], 4);
    assert_eq!(prepared["changes"]["visual_cells"], 0);
    assert_eq!(
        prepared["resolved_cells"][8]["collision"]["kind"],
        "polygon"
    );
    assert_eq!(http(directory.path(), &request)["result"], prepared);
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
    let only_source: Vec<_> = prepared["operations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|op| op["component"] == LEVEL_MAP)
        .cloned()
        .collect();
    assert!(
        apply(
            &project,
            &prepared,
            json!(only_source),
            "partial-shaped-map"
        )
        .is_err()
    );
    let receipt = apply(
        &project,
        &prepared,
        prepared["operations"].clone(),
        "shape-map",
    )
    .unwrap();
    assert_eq!(
        apply(
            &project,
            &prepared,
            prepared["operations"].clone(),
            "shape-map"
        )
        .unwrap(),
        receipt
    );
    assert_eq!(
        project
            .tiles(serde_json::from_value(request).unwrap())
            .unwrap_err()
            .code,
        "tiles_conflict"
    );
    let current = project.inspect("scene.json").unwrap();
    assert_eq!(
        current["scene"]["entities"][MAP]["components"]["engine.tile_collider2d@1"]["shapes"][8]["kind"],
        "polygon"
    );
    let noop = project
        .tiles(serde_json::from_value(prepare(&project, None, json!([]))).unwrap())
        .unwrap();
    assert_eq!(noop["operations"], json!([]));
    project
        .undo(
            "scene.json",
            receipt["transaction_id"].as_str().unwrap(),
            "undo-shape-map".into(),
        )
        .unwrap();
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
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

fn terrain_candidate(mut candidate: Value, mode: engine_features::TerrainMode) -> Value {
    let frames: serde_json::Map<_, _> = engine_features::legal_terrain_masks(mode)
        .into_iter()
        .map(|mask| (mask.to_string(), json!(mask)))
        .collect();
    candidate["tileset"]["atlas_columns"] = json!(16);
    candidate["tileset"]["atlas_rows"] = json!(16);
    for tile in ["wall", "floor"] {
        candidate["tileset"]["tiles"][tile]["terrain"] =
            json!({"group":"ground","mode":mode,"frames":frames});
    }
    candidate["size"] = json!([3, 3]);
    candidate["cells"] = json!([null, null, null, null, "wall", null, null, null, null]);
    candidate
}

fn publish_candidate(project: &Project, candidate: Value, request_id: &str) -> Value {
    let prepared = project
        .tiles(serde_json::from_value(prepare(project, Some(candidate), json!([]))).unwrap())
        .unwrap();
    apply(
        project,
        &prepared,
        prepared["operations"].clone(),
        request_id,
    )
    .unwrap();
    prepared
}

fn assert_transport_results(directory: &std::path::Path, request: &Value, expected: &Value) {
    assert_eq!(&http(directory, request)["result"], expected);
    let mut mcp = engine_cli::mcp::McpAdapter::new(directory, directory).unwrap();
    mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let reply = mcp.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"engine_tiles","arguments":{"request":request}}})).unwrap();
    assert_eq!(&reply["result"]["structuredContent"]["result"], expected);
    let request_path = directory.join("terrain-request.json");
    fs::write(&request_path, serde_json::to_vec(request).unwrap()).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["tiles", "--project"])
        .arg(directory)
        .arg("--request")
        .arg(request_path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert_eq!(
        &serde_json::from_slice::<Value>(&output.stdout).unwrap()["result"],
        expected
    );
}

#[test]
fn terrain_neighbors_are_explained_across_transports_and_publish_with_original_guards() {
    let (directory, project, candidate) = fixture();
    let candidate = terrain_candidate(candidate, engine_features::TerrainMode::Cardinal);
    publish_candidate(&project, candidate, "terrain-initial");
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    let inspect_request = json!({"action":"inspect","scene":"scene.json","map":MAP});
    let inspected = project
        .tiles(serde_json::from_value(inspect_request.clone()).unwrap())
        .unwrap();
    assert_eq!(
        inspected["maps"][0]["resolved_cells"]
            .as_array()
            .unwrap()
            .len(),
        9
    );
    assert_eq!(
        inspected["maps"][0]["resolved_cells"][4]["terrain"]["mask"],
        0
    );
    assert_transport_results(directory.path(), &inspect_request, &inspected);

    let request = prepare(
        &project,
        None,
        json!([{"op":"paint","cell":[2,1],"tile":"floor"}]),
    );
    let prepared = project
        .tiles(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    assert_eq!(prepared["read_only"], true);
    assert_eq!(prepared["resolved_cells"][4]["frame"], 2);
    assert_eq!(prepared["resolved_cells"][4]["terrain"]["mask"], 2);
    assert_eq!(prepared["resolved_cells"][5]["frame"], 8);
    assert_eq!(prepared["resolved_cells"][5]["tile"], "floor");
    assert_eq!(prepared["changes"]["changed_cells"], 2);
    assert_eq!(prepared["changes"]["source_cells"], 1);
    assert_eq!(prepared["changes"]["visual_cells"], 2);
    assert_eq!(prepared["changes"]["solid_cells"], 0);
    assert_eq!(prepared["changes"]["resolution_cells"], 2);
    assert_eq!(prepared["changes"]["cells"][0]["cell"], json!([1, 1]));
    assert_eq!(prepared["changes"]["cells"][0]["source_changed"], false);
    assert_eq!(prepared["changes"]["cells"][0]["visual_changed"], true);
    assert_transport_results(directory.path(), &request, &prepared);
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );

    let partial = prepared["operations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|operation| operation["component"] == LEVEL_MAP)
        .cloned()
        .collect::<Vec<_>>();
    assert!(apply(&project, &prepared, json!(partial), "terrain-source-only").is_err());
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
    let mut stale_catalog = request.clone();
    stale_catalog["validation_catalog"] = json!("0".repeat(64));
    assert_eq!(
        project
            .tiles(serde_json::from_value(stale_catalog).unwrap())
            .unwrap_err()
            .code,
        "tiles_conflict"
    );

    let receipt = apply(
        &project,
        &prepared,
        prepared["operations"].clone(),
        "terrain-paint",
    )
    .unwrap();
    assert_eq!(
        apply(
            &project,
            &prepared,
            prepared["operations"].clone(),
            "terrain-paint"
        )
        .unwrap(),
        receipt
    );
    assert_eq!(
        project
            .tiles(serde_json::from_value(request).unwrap())
            .unwrap_err()
            .code,
        "tiles_conflict"
    );
    let published = project
        .tiles(serde_json::from_value(inspect_request).unwrap())
        .unwrap();
    assert_eq!(
        published["maps"][0]["resolved_cells"],
        prepared["resolved_cells"]
    );
    assert_eq!(published["maps"][0]["component"]["cells"][4], "wall");
    assert_eq!(published["maps"][0]["component"]["cells"][5], "floor");
    let unchanged = project
        .tiles(serde_json::from_value(prepare(&project, None, json!([]))).unwrap())
        .unwrap();
    assert_eq!(unchanged["changes"]["cells"], json!([]));
    assert_eq!(unchanged["operations"], json!([]));
    project
        .undo(
            "scene.json",
            receipt["transaction_id"].as_str().unwrap(),
            "terrain-undo".into(),
        )
        .unwrap();
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
}

#[test]
fn repeated_frames_still_expose_neighbor_masks_and_blob_diagonals_are_gated() {
    let (_directory, project, candidate) = fixture();
    let mut candidate = terrain_candidate(candidate, engine_features::TerrainMode::Blob);
    candidate["cells"][2] = json!("floor"); // NE alone must not connect diagonally.
    for tile in ["wall", "floor"] {
        for frame in candidate["tileset"]["tiles"][tile]["terrain"]["frames"]
            .as_object_mut()
            .unwrap()
            .values_mut()
        {
            *frame = json!(3);
        }
    }
    // Group connectivity crosses definition names and modes.
    candidate["tileset"]["tiles"]["floor"]["terrain"] = json!({"group":"ground","mode":"cardinal","frames":
        (0..16).map(|mask|(mask.to_string(),json!(3))).collect::<serde_json::Map<_,_>>()});
    let original = publish_candidate(&project, candidate, "blob-initial");
    assert_eq!(original["resolved_cells"][4]["terrain"]["mask"], 0);
    let request = prepare(
        &project,
        None,
        json!([
            {"op":"paint","cell":[1,0],"tile":"wall"},
            {"op":"paint","cell":[2,1],"tile":"floor"}
        ]),
    );
    let prepared = project
        .tiles(serde_json::from_value(request).unwrap())
        .unwrap();
    assert_eq!(prepared["resolved_cells"][4]["terrain"]["mask"], 19); // N + E + NE.
    let center = prepared["changes"]["cells"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["cell"] == json!([1, 1]))
        .unwrap();
    assert_eq!(center["source_changed"], false);
    assert_eq!(center["visual_changed"], false);
    assert_eq!(center["resolution_changed"], true);
    let north_only = project
        .tiles(
            serde_json::from_value(prepare(
                &project,
                None,
                json!([
                    {"op":"paint","cell":[1,0],"tile":"wall"}
                ]),
            ))
            .unwrap(),
        )
        .unwrap();
    assert_eq!(north_only["resolved_cells"][4]["terrain"]["mask"], 1);
}

#[test]
fn terrain_replacement_and_resizing_report_source_visual_and_solid_changes_separately() {
    let (_directory, project, candidate) = fixture();
    let mut candidate = terrain_candidate(candidate, engine_features::TerrainMode::Cardinal);
    candidate["size"] = json!([2, 1]);
    candidate["cells"] = json!(["wall", "floor"]);
    let initial = publish_candidate(&project, candidate.clone(), "resize-initial");
    assert_eq!(initial["resolved_cells"][0]["frame"], 2);
    candidate["tileset"]["tiles"]["wall"]["frame"] = json!(9); // Unused manual frame.
    candidate["tileset"]["tiles"]["floor"]["solid"] = json!(true);
    let prepared = project
        .tiles(
            serde_json::from_value(prepare(&project, Some(candidate.clone()), json!([]))).unwrap(),
        )
        .unwrap();
    assert_eq!(prepared["changes"]["source_cells"], 2);
    assert_eq!(prepared["changes"]["visual_cells"], 0);
    assert_eq!(prepared["changes"]["solid_cells"], 1);
    assert_eq!(prepared["changes"]["resolution_cells"], 0);
    candidate["size"] = json!([1, 2]);
    let resized = project
        .tiles(serde_json::from_value(prepare(&project, Some(candidate), json!([]))).unwrap())
        .unwrap();
    assert_eq!(resized["changes"]["compared_cells"], 3);
    let changes = resized["changes"]["cells"].as_array().unwrap();
    assert_eq!(
        changes
            .iter()
            .map(|row| row["cell"].clone())
            .collect::<Vec<_>>(),
        vec![json!([0, 0]), json!([1, 0]), json!([0, 1])]
    );
    assert_eq!(changes[1]["after"], Value::Null);
    assert_eq!(changes[2]["before"], Value::Null);
    assert_eq!(resized["resolved_cells"][0]["frame"], 4);
    assert_eq!(resized["resolved_cells"][1]["frame"], 1);
}

#[test]
fn incomplete_terrain_lookup_rejects_without_writes_and_schema_describes_complete_rules() {
    let (directory, project, candidate) = fixture();
    let mut candidate = terrain_candidate(candidate, engine_features::TerrainMode::Cardinal);
    candidate["tileset"]["tiles"]["wall"]["terrain"]["frames"]
        .as_object_mut()
        .unwrap()
        .remove("15");
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    let request = prepare(&project, Some(candidate), json!([]));
    let error = project
        .tiles(serde_json::from_value(request).unwrap())
        .unwrap_err();
    assert_eq!(error.code, "tiles_invalid");
    assert!(
        error.details["diagnostic"]["path"]
            .as_str()
            .unwrap()
            .contains("/terrain/frames")
    );
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
    let schema = engine_cli::tiles::request_schema();
    let prepare_schema = schema["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["properties"]["action"]["const"] == "prepare")
        .unwrap();
    let rule = &prepare_schema["properties"]["candidate"]["properties"]["tileset"]["properties"]["tiles"]
        ["additionalProperties"]["properties"]["terrain"]["oneOf"][1];
    assert_eq!(
        rule["oneOf"][0]["properties"]["frames"]["required"]
            .as_array()
            .unwrap()
            .len(),
        16
    );
    assert_eq!(
        rule["oneOf"][1]["properties"]["frames"]["required"]
            .as_array()
            .unwrap()
            .len(),
        47
    );
    assert_eq!(
        schema["x-response"]["prepare"]["resolved_cells"]["maxItems"],
        4096
    );
    assert_eq!(
        schema["x-response"]["prepare"]["changes"]["properties"]["cells"]["maxItems"],
        8192
    );
}

#[test]
fn chunk_preparation_pins_complete_source_and_returns_detached_preview() {
    let (directory, project, base) = fixture();
    let observed = project.inspect("scene.json").unwrap();
    let candidate = json!({"tileset":base["tileset"],"chunk_size":[2,2],"cell_size":[1,1],"chunks":{"-1,0":[null,null,"wall","wall"],"0,0":[null,null,"wall","wall"],"1,0":[null,null,"wall","wall"]},"origin":[0,0],"initial_center":[0,0],"focus":null,"load_radius":0,"keep_radius":1,"max_resident":1,"layer":0,"tint":[1,1,1,1],"filter":"nearest","animation_autoplay":true});
    let request = json!({"action":"chunk_prepare","scene":"scene.json","map":MAP,"document_revision":observed["document_revision"],"validation_catalog":observed["validation_catalog"],"candidate":candidate});
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    let prepared = project
        .tiles(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    assert_eq!(prepared["summary"]["chunk_count"], 3);
    assert_eq!(prepared["preview"]["detached"], true);
    assert_eq!(prepared["preview"]["persistable"], false);
    assert_eq!(http(directory.path(), &request)["result"], prepared);
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
    apply(
        &project,
        &prepared,
        prepared["operations"].clone(),
        "chunk-source",
    )
    .unwrap();
    let current = project.inspect("scene.json").unwrap();
    assert_eq!(current["scene"]["entities"].as_object().unwrap().len(), 1);
    assert!(
        current["scene"]["entities"][MAP]["components"]
            .get(engine_features::CHUNK_STREAM_STATE)
            .is_none()
    );
    let result = project
        .tiles(
            serde_json::from_value(
                json!({"action":"chunk_inspect","scene":"scene.json","map":MAP,"center":[1,0]}),
            )
            .unwrap(),
        )
        .unwrap();
    assert_eq!(result["summary"]["selected"], json!([[1, 0]]));
    assert_eq!(
        project
            .tiles(serde_json::from_value(request).unwrap())
            .unwrap_err()
            .code,
        "tiles_conflict"
    );
}

#[test]
fn external_chunk_assets_validate_prepare_export_and_run_through_scenarios() {
    let (directory, project, base) = fixture();
    let page = json!({"format":"engine-tile-chunk","version":1,"size":[2,2],"cells":[null,null,"wall","wall"]});
    let asset = project
        .import_asset(&serde_json::to_vec(&page).unwrap())
        .unwrap();
    assert_eq!(asset["kind"], "tile_chunk");
    let id = asset["asset_id"].as_str().unwrap();
    let dormant_bytes = format!("{} ", page);
    let dormant = project.import_asset(dormant_bytes.as_bytes()).unwrap();
    let dormant_id = dormant["asset_id"].as_str().unwrap();
    let observed = project.inspect("scene.json").unwrap();
    let candidate = json!({"tileset":base["tileset"],"chunk_size":[2,2],"cell_size":[1,1],"chunks":{},"chunk_assets":{"0,0":id,"1,0":id,"5,0":dormant_id},"origin":[0,0],"initial_center":[0,0],"focus":null,"load_radius":0,"keep_radius":1,"max_resident":1,"layer":0,"tint":[1,1,1,1],"filter":"nearest","animation_autoplay":true});
    let request = json!({"action":"chunk_prepare","scene":"scene.json","map":MAP,"document_revision":observed["document_revision"],"validation_catalog":observed["validation_catalog"],"candidate":candidate});
    let prepared = project
        .tiles(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    assert_eq!(
        prepared["preview"]["scene"]["entities"]
            .as_object()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        prepared["summary"]["source_residency"],
        "on_demand_with_terrain_halo"
    );
    apply(
        &project,
        &prepared,
        prepared["operations"].clone(),
        "paged-source",
    )
    .unwrap();
    let generated = engine_features::chunk_entity_id(MAP, [0, 0]).unwrap();
    let result=project.scenario(serde_json::from_value(json!({"path":"scene.json","ticks":3,"checkpoint_at":1,"assertions":[{"path":format!("/scene/entities/{generated}"),"op":"exists"}]})).unwrap()).unwrap();
    assert_eq!(result["passed"], true, "{result}");
    assert!(
        project
            .tiles(serde_json::from_value(request).unwrap())
            .is_err()
    );
    let catalog = project.inspect("scene.json").unwrap();
    assert!(catalog.to_string().contains(id));
    // Dormant source pages are declared dependencies even when not resident.
    let registry = engine_runtime::application_registry().unwrap();
    let scene: engine_model::Scene = serde_json::from_value(catalog["scene"].clone()).unwrap();
    let references = registry.entity_asset_references(&scene.entities[MAP]);
    assert!(
        references
            .unwrap()
            .iter()
            .any(|r| r.kind == engine_model::AssetKind::TileChunk && r.asset_id == id)
    );
    assert!(
        directory
            .path()
            .join(asset["path"].as_str().unwrap())
            .exists()
    );
    let web = tempfile::tempdir().unwrap();
    fs::create_dir(web.path().join("pkg")).unwrap();
    for name in [
        "player.html",
        "player.js",
        "player.css",
        "player-runtime.js",
        "renderer-recovery.js",
        "playtest-recorder.js",
        "playtest-panel.js",
        "playtest.css",
        "game-host.js",
        "controller-device.js",
        "game-host-audio.js",
        "audio-reverb.js",
        "audio-stretch.js",
        "game-host-ui.js",
        "game-host-ui-masks.js",
        "game-host-ui-stylized.js",
        "game-host-ui-images.js",
        "game-host-widgets.js",
        "desktop-storage.js",
        "progress-storage.js",
        "progress-panel.js",
        "progress-cloud.js",
        "progress-cloud-panel.js",
        "package.json",
        "pkg/engine_web.js",
    ] {
        fs::write(web.path().join(name), "fixture").unwrap();
    }
    fs::write(
        web.path().join("pkg/engine_web_bg.wasm"),
        b"\0asm\x01\0\0\0",
    )
    .unwrap();
    let output = directory.path().join("export");
    let exported = project.export("scene.json", web.path(), &output).unwrap();
    assert!(
        exported["manifest"]["assets"]
            .as_array()
            .unwrap()
            .contains(&dormant["asset_id"])
    );
    assert_eq!(
        fs::read(output.join("assets").join(dormant_id)).unwrap(),
        dormant_bytes.as_bytes()
    );
    fs::remove_file(directory.path().join(dormant["path"].as_str().unwrap())).unwrap();
    let rejected = directory.path().join("rejected-export");
    assert!(project.export("scene.json", web.path(), &rejected).is_err());
    assert!(!rejected.exists());
}
