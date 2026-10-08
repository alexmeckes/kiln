use engine_cli::{project::Project, service::ProjectService};
use engine_features::{PARTICLE_EMITTER, ParticleEmitter};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    time::Duration,
};
const EMITTER: &str = "98000000-0000-4000-8000-000000000001";
fn apply(
    project: &Project,
    observed: &Value,
    scene: Value,
    id: &str,
) -> Result<Value, engine_cli::CliError> {
    project.apply("scene.json",serde_json::from_value(json!({"protocol_version":"1.0","request_id":id,"method":"project.apply","params":{
        "documents":{observed["document_id"].as_str().unwrap():observed["document_revision"]},"validation_catalog":observed["validation_catalog"],
        "operations":[{"op":"scene.replace","document_id":observed["document_id"],"value":scene}]
    }})).unwrap())
}
fn fixture() -> (tempfile::TempDir, Project) {
    let directory = tempfile::tempdir().unwrap();
    let project = Project::open(directory.path()).unwrap();
    project.create_scene("scene.json", "empty").unwrap();
    let observed = project.inspect("scene.json").unwrap();
    let mut scene: Value =
        serde_json::from_slice(&fs::read(directory.path().join("scene.json")).unwrap()).unwrap();
    scene["entities"][EMITTER] = json!({"label":"Sparks","parent":null,"components":{
        "engine.transform3d@1":{"translation":[2,3,4],"rotation":[0,0,0,1],"scale":[1,1,1]},
        PARTICLE_EMITTER:serde_json::to_value(ParticleEmitter{capacity:8,burst:20,lifetime_ticks:[60,60],..Default::default()}).unwrap()
    }});
    apply(&project, &observed, scene, "add-emitter").unwrap();
    (directory, project)
}
fn preview() -> Value {
    json!({"action":"preview","scene":"scene.json","emitter":EMITTER,"ticks":12,"seed":7})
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
    write!(stream,"POST /api/effects HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).unwrap();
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
fn isolated_preview_transports_match_and_preserve_original_guards() {
    let (directory, project) = fixture();
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    for request in [json!({"action":"inspect","scene":"scene.json"}), preview()] {
        let expected = project
            .effects(serde_json::from_value(request.clone()).unwrap())
            .unwrap();
        assert_eq!(expected["read_only"], true);
        assert_eq!(http(directory.path(), &request)["result"], expected);
        let mut mcp = engine_cli::mcp::McpAdapter::new(directory.path(), directory.path()).unwrap();
        mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
        mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        let reply=mcp.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"engine_effects","arguments":{"request":request}}})).unwrap();
        assert_eq!(reply["result"]["structuredContent"]["result"], expected);
        let path = directory.path().join("request.json");
        fs::write(&path, serde_json::to_vec(&request).unwrap()).unwrap();
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
            .args(["effects", "--project"])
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
        let actual: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(actual["result"], expected);
    }
    let result = project
        .effects(serde_json::from_value(preview()).unwrap())
        .unwrap();
    assert_eq!(result["preview"]["instances"].as_array().unwrap().len(), 8);
    assert_eq!(result["preview"]["state"]["dropped"], 12);
    assert_eq!(
        result["preview"]["scene"]["entities"]
            .as_object()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(result["candidate_component"][PARTICLE_EMITTER]["seed"], 1);
    assert_eq!(
        result["preview"]["scene"]["entities"][EMITTER]["components"][PARTICLE_EMITTER]["seed"],
        7
    );
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
    // A later edit invalidates the returned guards, even if the effect itself was untouched.
    let mut changed: Value = serde_json::from_slice(&before).unwrap();
    changed["label"] = json!("Changed externally");
    apply(&project, &result, changed.clone(), "external").unwrap();
    changed["entities"][EMITTER]["components"][PARTICLE_EMITTER]["capacity"] = json!(10);
    assert!(apply(&project, &result, changed, "stale-effect").is_err());
}
#[test]
fn preview_bounds_missing_sources_assets_and_recovery_are_rejected_without_writes() {
    let (directory, project) = fixture();
    for request in [
        json!({"action":"preview","scene":"scene.json","emitter":EMITTER,"ticks":601}),
        json!({"action":"preview","scene":"scene.json","emitter":"missing","ticks":1}),
        json!({"action":"preview","scene":"scene.json","emitter":EMITTER,"ticks":1,"candidate":{"capacity":0}}),
        json!({"action":"preview","scene":"scene.json","emitter":EMITTER,"ticks":1,"candidate":{"texture":{"asset":"a".repeat(64),"columns":2,"rows":1,"frame_ticks":4}}}),
    ] {
        assert!(
            project
                .effects(serde_json::from_value(request).unwrap())
                .is_err()
        );
    }
    let pending = directory.path().join(".engine/transactions/pending.json");
    fs::create_dir_all(pending.parent().unwrap()).unwrap();
    fs::write(&pending, b"do not recover").unwrap();
    assert_eq!(
        project
            .effects(serde_json::from_value(preview()).unwrap())
            .unwrap_err()
            .code,
        "pending_recovery"
    );
    assert_eq!(fs::read(pending).unwrap(), b"do not recover");
}

#[test]
fn candidate_previews_cannot_rebase_old_edits_onto_a_new_observation() {
    let (directory, project) = fixture();
    let observed = project
        .effects(serde_json::from_value(json!({"action":"inspect","scene":"scene.json"})).unwrap())
        .unwrap();
    let mut request = preview();
    request["candidate"] = observed["emitters"][0]["component"].clone();
    assert_eq!(
        project
            .effects(serde_json::from_value(request.clone()).unwrap())
            .unwrap_err()
            .code,
        "effects_guards_required"
    );
    request["document_revision"] = observed["document_revision"].clone();
    request["validation_catalog"] = observed["validation_catalog"].clone();
    assert!(
        project
            .effects(serde_json::from_value(request.clone()).unwrap())
            .is_ok()
    );
    let mut scene: Value =
        serde_json::from_slice(&fs::read(directory.path().join("scene.json")).unwrap()).unwrap();
    scene["entities"][EMITTER]["components"][PARTICLE_EMITTER]["capacity"] = json!(12);
    apply(&project, &observed, scene, "external-before-preview").unwrap();
    assert_eq!(
        project
            .effects(serde_json::from_value(request).unwrap())
            .unwrap_err()
            .code,
        "effects_conflict"
    );
}
