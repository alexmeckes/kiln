use engine_cli::{asset_pipeline::AssetRequest, project::Project, service::ProjectService};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    path::Path,
    sync::mpsc,
    time::Duration,
};

const ENTITY: &str = "91000000-0000-4000-8000-000000000001";
const RECIPE: &str = "91000000-0000-4000-8000-000000000002";
const SCENE: &str = "91000000-0000-4000-8000-000000000003";
const RECIPE_PATH: &str = "asset-sources/sound.asset.json";

fn wave(sample: i16) -> Vec<u8> {
    let mut bytes = b"RIFF".to_vec();
    bytes.extend(38u32.to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(8000u32.to_le_bytes());
    bytes.extend(16000u32.to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(16u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend(2u32.to_le_bytes());
    bytes.extend(sample.to_le_bytes());
    bytes
}
fn call(project: &Project, value: Value) -> Result<Value, engine_cli::CliError> {
    project.asset_pipeline(serde_json::from_value(value).unwrap())
}
fn fixture() -> (tempfile::TempDir, Project, Value) {
    let dir = tempfile::tempdir().unwrap();
    let project = Project::open(dir.path()).unwrap();
    let asset = project.import_asset(&wave(1)).unwrap();
    fs::create_dir(dir.path().join("sources")).unwrap();
    fs::write(dir.path().join("sources/sound.wav"), wave(1)).unwrap();
    let scene = json!({"schema_version":1,"id":SCENE,"label":"Sound test","entities":{
        ENTITY:{"label":"Authored sound","parent":null,"components":{"engine.transform3d@1":engine_core::Transform::default(),"engine.audio_source@1":{"asset":asset["asset_id"],"gain":0.25,"duration_ticks":12}}}
    }});
    fs::write(
        dir.path().join("main.scene.json"),
        serde_json::to_vec_pretty(&scene).unwrap(),
    )
    .unwrap();
    let request = json!({"path":RECIPE_PATH,"expected_revision":null,"source_hash":asset["asset_id"],"track":{
        "id":RECIPE,"label":"Sound","source_path":"sources/sound.wav","asset_id":asset["asset_id"],"importer":{"kind":"copy"},
        "bindings":[{"kind":"reference","scene":"main.scene.json","entity_id":ENTITY,"component":"engine.audio_source@1","field":"/asset"}]
    }});
    (dir, project, request)
}
fn prepare(project: &Project, request: &Value) -> Value {
    call(project, json!({"operation":"prepare","request":request})).unwrap()
}
fn publish(project: &Project, request: &Value, plan: &Value, id: &str) -> Value {
    call(project,json!({"operation":"apply","request_id":id,"request":request,"preparation_hash":plan["preparation_hash"]})).unwrap()
}
fn next_request(project: &Project) -> Value {
    let observation = call(project, json!({"operation":"inspect","path":RECIPE_PATH})).unwrap();
    json!({"path":RECIPE_PATH,"expected_revision":observation["read_set"][RECIPE_PATH]["revision"],"source_hash":observation["source"]["hash"]})
}
fn scene(project: &Project) -> Value {
    serde_json::from_slice(&fs::read(project.root().join("main.scene.json")).unwrap()).unwrap()
}

#[test]
fn adoption_reimport_replay_and_grouped_undo_preserve_authored_values() {
    let (_dir, project, request) = fixture();
    let original = scene(&project);
    let plan = prepare(&project, &request);
    assert_eq!(plan["ready"], true);
    assert!(plan["candidate_documents"].is_null());
    assert!(plan["recipe"].get("generated").is_none());
    let mut detailed_request = request.clone();
    detailed_request["include_candidates"] = json!(true);
    let detailed = prepare(&project, &detailed_request);
    assert_eq!(plan["changes"], detailed["changes"]);
    for document in plan["documents"].as_array().unwrap() {
        let path = document["path"].as_str().unwrap();
        assert_eq!(
            document["candidate_hash"],
            engine_core::canonical_hash(&detailed["candidate_documents"][path]).unwrap()
        );
    }
    assert!(!project.root().join(RECIPE_PATH).exists());
    assert_eq!(scene(&project), original);
    let receipt = publish(&project, &request, &plan, "adopt");
    assert_eq!(publish(&project, &request, &plan, "adopt"), receipt);
    fs::write(project.root().join("sources/sound.wav"), wave(200)).unwrap();
    let request = next_request(&project);
    let plan = prepare(&project, &request);
    assert_eq!(plan["ready"], true);
    assert_eq!(scene(&project), original);
    assert!(
        project
            .asset_bytes(plan["source_hash"].as_str().unwrap())
            .is_err()
    );
    let receipt = publish(&project, &request, &plan, "reimport");
    let updated = scene(&project);
    let mut expected = original;
    expected["entities"][ENTITY]["components"]["engine.audio_source@1"]["asset"] =
        plan["source_hash"].clone();
    assert_eq!(updated, expected);
    assert_eq!(publish(&project, &request, &plan, "reimport"), receipt);
    let graph = call(&project, json!({"operation":"inspect"})).unwrap();
    project.transaction(serde_json::from_value(json!({"operation":"undo","request_id":"undo-import","transaction_id":receipt["transaction_id"],
        "validation_catalog":engine_cli::store::catalog_revision(),"read_set":graph["read_set"]})).unwrap()).unwrap();
    assert_eq!(
        scene(&project)["entities"][ENTITY]["components"]["engine.audio_source@1"]["asset"],
        json!(engine_cli::store::digest(&wave(1)))
    );
    // Replay is the historical receipt, never an implicit redo after undo.
    assert_eq!(publish(&project, &request, &plan, "reimport"), receipt);
    assert_eq!(
        scene(&project)["entities"][ENTITY]["components"]["engine.audio_source@1"]["gain"],
        0.25
    );
}

#[test]
fn source_changes_phantom_documents_and_overlapping_ownership_reject_before_publication() {
    let (_dir, project, request) = fixture();
    let plan = prepare(&project, &request);
    fs::write(project.root().join("sources/sound.wav"), wave(2)).unwrap();
    let apply = json!({"operation":"apply","request_id":"stale","request":request,"preparation_hash":plan["preparation_hash"]});
    assert_eq!(
        call(&project, apply.clone()).unwrap_err().code,
        "asset_source_conflict"
    );
    fs::write(project.root().join("sources/sound.wav"), wave(1)).unwrap();
    project.create_scene("new.scene.json", "empty").unwrap();
    assert_eq!(
        call(&project, apply).unwrap_err().code,
        "asset_preparation_conflict"
    );
    assert!(!project.root().join(RECIPE_PATH).exists());
    let fresh = prepare(&project, &request);
    publish(&project, &request, &fresh, "adopt");
    let mut competing = request;
    competing["path"] = json!("asset-sources/other.asset.json");
    competing["track"]["id"] = json!("91000000-0000-4000-8000-000000000099");
    assert_eq!(
        call(&project, json!({"operation":"prepare","request":competing}))
            .unwrap_err()
            .code,
        "asset_ownership_conflict"
    );
}

#[test]
fn edited_local_reference_is_an_explicit_merge_conflict_and_cannot_apply() {
    let (_dir, project, request) = fixture();
    let plan = prepare(&project, &request);
    publish(&project, &request, &plan, "adopt");
    let local = project.import_asset(&wave(3)).unwrap();
    let mut authored = scene(&project);
    authored["entities"][ENTITY]["components"]["engine.audio_source@1"]["asset"] =
        local["asset_id"].clone();
    fs::write(
        project.root().join("main.scene.json"),
        serde_json::to_vec_pretty(&authored).unwrap(),
    )
    .unwrap();
    fs::write(project.root().join("sources/sound.wav"), wave(4)).unwrap();
    let request = next_request(&project);
    let plan = prepare(&project, &request);
    assert_eq!(plan["ready"], false);
    assert_eq!(plan["conflicts"].as_array().unwrap().len(), 1);
    let error=call(&project,json!({"operation":"apply","request_id":"conflict","request":request,"preparation_hash":plan["preparation_hash"]})).unwrap_err();
    assert_eq!(error.code, "asset_merge_conflict");
    assert_eq!(scene(&project), authored);
    assert!(
        project
            .asset_bytes(plan["source_hash"].as_str().unwrap())
            .is_err()
    );
}

#[test]
fn absent_creation_guard_unknown_fields_and_duplicate_keys_are_rejected() {
    let (_dir, _project, mut request) = fixture();
    request.as_object_mut().unwrap().remove("expected_revision");
    assert!(
        serde_json::from_value::<AssetRequest>(json!({"operation":"prepare","request":request}))
            .is_err()
    );
    assert!(AssetRequest::from_json(br#"{"operation":"inspect","operation":"inspect"}"#).is_err());
    assert!(
        serde_json::from_value::<AssetRequest>(json!({"operation":"inspect","surprise":true}))
            .is_err()
    );
}

fn http(root: &Path, body: &[u8]) -> Value {
    let root = root.to_owned();
    let (sender, receiver) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        let server = ProjectService::bind(&root, &root, 0).unwrap();
        sender.send(server.address()).unwrap();
        server.serve_one(Duration::from_secs(20)).unwrap()
    });
    let address = receiver.recv_timeout(Duration::from_secs(20)).unwrap();
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    write!(stream,"POST /api/asset-pipeline HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).unwrap();
    stream.write_all(body).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(thread.join().unwrap());
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    let body = if headers
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        let mut rest = body;
        let mut out = String::new();
        loop {
            let (size, data) = rest.split_once("\r\n").unwrap();
            let count = usize::from_str_radix(size.split(';').next().unwrap(), 16).unwrap();
            if count == 0 {
                break;
            }
            out.push_str(&data[..count]);
            rest = &data[count + 2..];
        }
        out
    } else {
        body.to_string()
    };
    serde_json::from_str(&body).unwrap()
}
#[test]
fn cli_http_and_mcp_share_preparation_and_duplicate_body_validation() {
    let (dir, project, request) = fixture();
    let input = json!({"operation":"prepare","request":request});
    let prepared = call(&project, input.clone()).unwrap();
    assert_eq!(
        http(project.root(), &serde_json::to_vec(&input).unwrap())["result"],
        prepared
    );
    let mut mcp = engine_cli::mcp::McpAdapter::new(project.root(), project.root()).unwrap();
    mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let response=mcp.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"engine_asset_pipeline","arguments":{"request":input}}})).unwrap();
    assert_eq!(response["result"]["structuredContent"]["result"], prepared);
    let path = dir.path().join("request.json");
    fs::write(&path, serde_json::to_vec(&input).unwrap()).unwrap();
    assert_eq!(
        engine_cli::execute(engine_cli::Cli {
            command: engine_cli::Command::AssetPipeline {
                project: dir.path().to_owned(),
                request: path
            }
        })
        .unwrap(),
        prepared
    );
    assert_eq!(
        http(
            project.root(),
            br#"{"operation":"inspect","operation":"inspect"}"#
        )["ok"],
        false
    );
}
