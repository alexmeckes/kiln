use engine_cli::{project::Project, service::ProjectService};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    time::Duration,
};
const BODY: &str = "c7100000-0000-4000-8000-000000000001";
fn asset() -> Vec<u8> {
    let vertices: [[f32; 3]; 4] = [[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
    let mut binary: Vec<u8> = vertices
        .into_iter()
        .flatten()
        .flat_map(f32::to_le_bytes)
        .collect();
    for index in [0u16, 2, 1, 0, 1, 3, 0, 3, 2, 1, 2, 3] {
        binary.extend(index.to_le_bytes());
    }
    let document = json!({"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0,"translation":[2,0,0]}],"meshes":[{"primitives":[{"attributes":{"POSITION":0},"indices":1,"mode":4}]}],"buffers":[{"byteLength":binary.len()}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":48},{"buffer":0,"byteOffset":48,"byteLength":24}],"accessors":[{"bufferView":0,"componentType":5126,"count":4,"type":"VEC3","min":[0,0,0],"max":[1,1,1]},{"bufferView":1,"componentType":5123,"count":12,"type":"SCALAR"}]});
    let mut json = serde_json::to_vec(&document).unwrap();
    while !json.len().is_multiple_of(4) {
        json.push(b' ');
    }
    let mut bytes = b"glTF".to_vec();
    bytes.extend(2u32.to_le_bytes());
    bytes.extend((28 + json.len() as u32 + binary.len() as u32).to_le_bytes());
    bytes.extend((json.len() as u32).to_le_bytes());
    bytes.extend(0x4e4f534au32.to_le_bytes());
    bytes.extend(json);
    bytes.extend((binary.len() as u32).to_le_bytes());
    bytes.extend(0x004e4942u32.to_le_bytes());
    bytes.extend(binary);
    bytes
}
fn request(project: &Project, value: Value) -> Value {
    project
        .collider(serde_json::from_value(value).unwrap())
        .unwrap()
}
fn fixture() -> (tempfile::TempDir, Project, String) {
    let dir = tempfile::tempdir().unwrap();
    let project = Project::open(dir.path()).unwrap();
    project.create_scene("scene.json", "empty").unwrap();
    let asset = project.import_asset(&asset()).unwrap()["asset_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let observed = request(
        &project,
        json!({"action":"inspect","scene":"scene.json","asset_id":asset}),
    );
    let create = json!({"protocol_version":"1.0","request_id":"create-body","method":"project.apply","params":{"documents":{observed["document_id"].as_str().unwrap():observed["document_revision"]},"validation_catalog":observed["validation_catalog"],"operations":[{"op":"entity.create","document_id":observed["document_id"],"entity_id":BODY,"entity":{"label":"Body","parent":null,"components":{"engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},"engine.rigid_body@1":{"kind":"fixed","mass":1,"restitution":0,"friction":0.6,"velocity":[0,0,0],"gravity_scale":1},"engine.collider@1":{"shape":"box","sensor":false}}}}]}});
    project
        .apply("scene.json", serde_json::from_value(create).unwrap())
        .unwrap();
    (dir, project, asset)
}
fn prepare_request(project: &Project, asset: &str, kind: &str) -> Value {
    let observed = request(
        project,
        json!({"action":"inspect","scene":"scene.json","asset_id":asset}),
    );
    json!({"action":"prepare","scene":"scene.json","asset_id":asset,"entity_id":BODY,"kind":kind,"primitives":[{"node":0,"primitive":0}],"document_revision":observed["document_revision"],"validation_catalog":observed["validation_catalog"]})
}
fn apply(project: &Project, prepared: &Value, id: &str) -> Value {
    project.apply("scene.json",serde_json::from_value(json!({"protocol_version":"1.0","request_id":id,"method":"project.apply","params":{"documents":{prepared["document_id"].as_str().unwrap():prepared["document_revision"]},"validation_catalog":prepared["validation_catalog"],"operations":prepared["operations"]}})).unwrap()).unwrap()
}
fn http(dir: &std::path::Path, request: &Value) -> Value {
    let server = ProjectService::bind(dir, dir, 0).unwrap();
    let address = server.address();
    let thread = std::thread::spawn(move || server.serve_one(Duration::from_secs(20)).unwrap());
    let body = serde_json::to_vec(request).unwrap();
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    write!(stream,"POST /api/collider HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).unwrap();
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
        let mut output = String::new();
        loop {
            let (size, data) = rest.split_once("\r\n").unwrap();
            let n = usize::from_str_radix(size.split(';').next().unwrap(), 16).unwrap();
            if n == 0 {
                break;
            }
            output.push_str(&data[..n]);
            rest = &data[n + 2..];
        }
        output
    } else {
        body.into()
    };
    serde_json::from_str(&body).unwrap()
}
#[test]
fn transports_share_guarded_read_only_import_cooking() {
    let (dir, project, asset) = fixture();
    let before = fs::read(dir.path().join("scene.json")).unwrap();
    for query in [
        json!({"action":"inspect","scene":"scene.json","asset_id":asset}),
        prepare_request(&project, &asset, "convex_hull"),
        prepare_request(&project, &asset, "compound"),
        prepare_request(&project, &asset, "tri_mesh"),
    ] {
        let expected = request(&project, query.clone());
        assert_eq!(expected["read_only"], true);
        let mut adapter = engine_cli::mcp::McpAdapter::new(dir.path(), dir.path()).unwrap();
        adapter.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
        adapter.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        let result=adapter.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"engine_collider","arguments":{"request":query}}})).unwrap();
        assert_eq!(result["result"]["structuredContent"]["result"], expected);
        assert_eq!(http(dir.path(), &query)["result"], expected);
        let path = dir.path().join("request.json");
        fs::write(&path, serde_json::to_vec(&query).unwrap()).unwrap();
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
            .args(["collider", "--project"])
            .arg(dir.path())
            .arg("--request")
            .arg(path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["result"], expected);
    }
    assert_eq!(before, fs::read(dir.path().join("scene.json")).unwrap());
}
#[test]
fn prepared_geometry_preserves_source_frame_and_original_publication_guards() {
    let (_dir, project, asset) = fixture();
    let original = prepare_request(&project, &asset, "convex_hull");
    let prepared = request(&project, original.clone());
    let vertices = prepared["candidate_components"]["engine.convex_collider@1"]["vertices"]
        .as_array()
        .unwrap();
    assert_eq!(vertices.len(), 4);
    assert!(vertices.iter().all(|v| v[0].as_f64().unwrap() >= 2.));
    let first = apply(&project, &prepared, "publish-hull");
    let retried = apply(&project, &prepared, "publish-hull");
    assert_eq!(first, retried);
    assert_eq!(
        project
            .collider(serde_json::from_value(original).unwrap())
            .unwrap_err()
            .code,
        "collider_conflict"
    );
    let compound = request(&project, prepare_request(&project, &asset, "compound"));
    assert!(
        compound["operations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["op"] == "component.remove" && v["component"] == "engine.convex_collider@1")
    );
    apply(&project, &compound, "publish-compound");
}
#[test]
fn unsupported_selections_and_recovery_are_rejected_without_writes() {
    let (dir, project, asset) = fixture();
    let query = prepare_request(&project, &asset, "convex_hull");
    for primitive in [
        json!([]),
        json!([{"node":99,"primitive":0}]),
        json!([{"node":0,"primitive":0},{"node":0,"primitive":0}]),
    ] {
        let mut bad = query.clone();
        bad["primitives"] = primitive;
        assert!(
            project
                .collider(serde_json::from_value(bad).unwrap())
                .is_err()
        );
    }
    let pending = dir.path().join(".engine/transactions/pending.json");
    fs::create_dir_all(pending.parent().unwrap()).unwrap();
    fs::write(&pending, b"do not recover").unwrap();
    assert_eq!(
        project
            .collider(serde_json::from_value(query).unwrap())
            .unwrap_err()
            .code,
        "pending_recovery"
    );
    assert_eq!(fs::read(pending).unwrap(), b"do not recover");
}

#[test]
fn navigation_cooks_selected_static_asset_in_an_explicit_world_frame() {
    let (dir, project, asset) = fixture();
    let before = fs::read(dir.path().join("scene.json")).unwrap();
    let result = project
        .navigation(
            serde_json::from_value(json!({
                "action":"prepare_asset","scene":"scene.json","asset_id":asset,
                "primitives":[{"node":0,"primitive":0}],
                "world_transform":{"translation":[5,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
                "profile":{"radius":0.02,"height":0.1,"max_slope_degrees":60},"blockers":[]
            }))
            .unwrap(),
        )
        .unwrap();
    assert_eq!(result["read_only"], true);
    assert_eq!(result["preparation"]["input_triangles"], 4);
    let regions = result["candidate_component"]["engine.navigation_mesh@1"]["regions"]
        .as_object()
        .unwrap();
    assert!(!regions.is_empty());
    assert!(
        regions
            .values()
            .flat_map(|r| r["vertices"].as_array().unwrap())
            .all(|point| point[0].as_f64().unwrap() >= 7.)
    );
    assert_eq!(before, fs::read(dir.path().join("scene.json")).unwrap());
}
