use engine_cli::{project::Project, service::ProjectService};
use engine_features::{TRAIL_EMITTER, TrailEmitter};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    time::Duration,
};

const OWNER: &str = "98010000-0000-4000-8000-000000000001";
const TARGET: &str = "98010000-0000-4000-8000-000000000002";

fn publish(
    project: &Project,
    observed: &Value,
    operations: Value,
    id: &str,
) -> Result<Value, engine_cli::CliError> {
    project.apply("scene.json", serde_json::from_value(json!({
        "protocol_version":"1.0", "request_id":id, "method":"project.apply", "params":{
            "documents":{observed["document_id"].as_str().unwrap():observed["document_revision"]},
            "validation_catalog":observed["validation_catalog"], "operations":operations
        }
    })).unwrap())
}

fn fixture() -> (tempfile::TempDir, Project) {
    let directory = tempfile::tempdir().unwrap();
    let project = Project::open(directory.path()).unwrap();
    project.create_scene("scene.json", "empty").unwrap();
    let observed = project.inspect("scene.json").unwrap();
    let transform = json!({"translation":[2,3,4],"rotation":[0,0,0,1],"scale":[1,1,1]});
    publish(&project, &observed, json!([
        {"op":"entity.create","document_id":observed["document_id"],"entity_id":OWNER,"entity":{
            "label":"Trail owner","parent":null,"components":{"engine.transform3d@1":transform}
        }},
        {"op":"entity.create","document_id":observed["document_id"],"entity_id":TARGET,"entity":{
            "label":"Moving tip","parent":OWNER,"components":{"engine.transform3d@1":transform}
        }}
    ]), "add-trail-frames").unwrap();
    (directory, project)
}

fn source() -> Value {
    let mut source = serde_json::to_value(TrailEmitter::default()).unwrap();
    source["capacity"] = json!(8);
    source["sample_target"] = json!(TARGET);
    source["autoplay"] = json!(false);
    source["min_distance"] = json!(0);
    source
}

fn observed(project: &Project) -> Value {
    project
        .trails(serde_json::from_value(json!({"action":"inspect","scene":"scene.json"})).unwrap())
        .unwrap()
}

fn request(action: &str, observed: &Value) -> Value {
    let mut request = json!({
        "action":action,"scene":"scene.json","emitter":OWNER,
        "document_revision":observed["document_revision"],
        "validation_catalog":observed["validation_catalog"],"candidate":source(),
    });
    if action == "preview" {
        request["preview"] = json!({"ticks":6,"motion":{"keys":[
            {"tick":0,"local_translation":[0,0,0]},
            {"tick":6,"local_translation":[3,0,0]}
        ]},"break_ticks":[3]});
    }
    request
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
    write!(stream,"POST /api/trails HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).unwrap();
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
fn transports_share_guarded_candidates_and_exact_isolated_history() {
    let (directory, project) = fixture();
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    let observation = observed(&project);
    assert_eq!(observation["emitters"], json!([]));
    for request in [
        json!({"action":"inspect","scene":"scene.json"}),
        request("prepare", &observation),
        request("preview", &observation),
    ] {
        let expected = project
            .trails(serde_json::from_value(request.clone()).unwrap())
            .unwrap();
        assert_eq!(expected["read_only"], true);
        assert_eq!(
            expected["document_revision"],
            observation["document_revision"]
        );
        assert_eq!(
            expected["validation_catalog"],
            observation["validation_catalog"]
        );
        assert_eq!(http(directory.path(), &request)["result"], expected);
        let mut mcp = engine_cli::mcp::McpAdapter::new(directory.path(), directory.path()).unwrap();
        mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
        mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        let reply=mcp.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"engine_trails","arguments":{"request":request}}})).unwrap();
        assert_eq!(reply["result"]["structuredContent"]["result"], expected);
        let path = directory.path().join("request.json");
        fs::write(&path, serde_json::to_vec(&request).unwrap()).unwrap();
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
            .args(["trails", "--project"])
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
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
    let preview_request = request("preview", &observation);
    let result = project
        .trails(serde_json::from_value(preview_request.clone()).unwrap())
        .unwrap();
    assert_eq!(
        result["candidate_component"][TRAIL_EMITTER]["autoplay"],
        false
    );
    assert_eq!(
        result["preview"]["scene"]["entities"][OWNER]["components"][TRAIL_EMITTER]["autoplay"],
        true
    );
    assert_eq!(result["preview"]["state"]["recorded"], 6);
    assert_eq!(
        result["preview"]["state"]["points"][0]["position"],
        json!([2.5, 3., 4.])
    );
    assert_eq!(
        result["preview"]["state"]["points"][5]["position"],
        json!([5., 3., 4.])
    );
    assert_eq!(result["preview"]["strips"].as_array().unwrap().len(), 2);
    let receipt = publish(
        &project,
        &result,
        result["operations"].clone(),
        "publish-trail",
    )
    .unwrap();
    assert_eq!(
        publish(
            &project,
            &result,
            result["operations"].clone(),
            "publish-trail"
        )
        .unwrap(),
        receipt
    );
    assert_eq!(
        project
            .trails(serde_json::from_value(preview_request).unwrap())
            .unwrap_err()
            .code,
        "trails_conflict"
    );
    let after = observed(&project);
    let prepared = project
        .trails(serde_json::from_value(request("prepare", &after)).unwrap())
        .unwrap();
    assert_eq!(prepared["operations"], json!([]));
    assert_eq!(after["emitters"][0]["component"]["autoplay"], false);
}

#[test]
fn missing_stale_guards_invalid_motion_and_missing_assets_leave_source_untouched() {
    let (directory, project) = fixture();
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    let observation = observed(&project);
    let valid = request("preview", &observation);
    for guard in ["document_revision", "validation_catalog"] {
        let mut missing = valid.clone();
        missing.as_object_mut().unwrap().remove(guard);
        assert!(serde_json::from_value::<engine_cli::trails::TrailsRequest>(missing).is_err());
        let mut stale = valid.clone();
        stale[guard] = json!("stale");
        assert_eq!(
            project
                .trails(serde_json::from_value(stale).unwrap())
                .unwrap_err()
                .code,
            "trails_conflict"
        );
    }
    for (path, value) in [
        ("/preview/ticks", json!(601)),
        ("/preview/break_ticks", json!([3, 2])),
        (
            "/preview/motion/keys",
            json!([{ "tick":1,"local_translation":[0,0,0]}]),
        ),
        ("/candidate/capacity", json!(1)),
        (
            "/candidate/sample_target",
            json!("98010000-0000-4000-8000-000000000099"),
        ),
        ("/candidate/texture", json!("a".repeat(64))),
    ] {
        let mut bad = valid.clone();
        *bad.pointer_mut(path).unwrap() = value;
        assert!(
            project
                .trails(serde_json::from_value(bad).unwrap())
                .is_err(),
            "{path}"
        );
    }
    let mut local = valid.clone();
    local["candidate"]["space"] = json!("local");
    local["candidate"]["sample_target"] = Value::Null;
    assert!(
        project
            .trails(serde_json::from_value(local).unwrap())
            .is_err()
    );
    let pending = directory.path().join(".engine/transactions/pending.json");
    fs::create_dir_all(pending.parent().unwrap()).unwrap();
    fs::write(&pending, b"must not recover").unwrap();
    assert_eq!(
        project
            .trails(serde_json::from_value(valid).unwrap())
            .unwrap_err()
            .code,
        "pending_recovery"
    );
    assert_eq!(fs::read(pending).unwrap(), b"must not recover");
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
}

#[test]
fn complete_selected_application_policy_precedes_isolation_and_never_starts_game() {
    fn application() -> Result<engine_core::EngineBuilder, String> {
        let mut builder = engine_core::EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin)?;
        builder.add_startup_system(
            engine_core::SystemDescriptor::new("game.must_not_start"),
            |_, _| Err("Trail authoring must not run game startup".into()),
        )?;
        builder
            .model_registry_mut()
            .register_scene_validator("game.trail_policy", |scene| {
                if scene.entities.values().any(|entity| {
                    entity.components.get(TRAIL_EMITTER).is_some_and(|source| {
                        source["capacity"]
                            .as_u64()
                            .is_some_and(|capacity| capacity > 16)
                    })
                }) {
                    vec![engine_model::Diagnostic::new(
                        "game.trail_policy",
                        "/entities",
                        "This game limits trail capacity to sixteen",
                    )]
                } else {
                    vec![]
                }
            })?;
        Ok(builder)
    }
    engine_runtime::install_application(application).unwrap();
    let (_directory, project) = fixture();
    let observation = observed(&project);
    for action in ["prepare", "preview"] {
        let mut candidate = request(action, &observation);
        assert!(
            project
                .trails(serde_json::from_value(candidate.clone()).unwrap())
                .is_ok()
        );
        candidate["candidate"]["capacity"] = json!(17);
        let error = project
            .trails(serde_json::from_value(candidate).unwrap())
            .unwrap_err();
        assert_eq!(error.code, "trails_unsupported");
        assert!(
            error.details["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|error| error["code"] == "game.trail_policy")
        );
    }
}

#[test]
fn candidate_preview_cannot_hide_incompatible_retained_history_by_isolating_it() {
    let (directory, project) = fixture();
    let observation = observed(&project);
    let prepared = project
        .trails(serde_json::from_value(request("prepare", &observation)).unwrap())
        .unwrap();
    publish(
        &project,
        &prepared,
        prepared["operations"].clone(),
        "add-source",
    )
    .unwrap();
    let source: engine_model::Scene =
        serde_json::from_slice(&fs::read(directory.path().join("scene.json")).unwrap()).unwrap();
    let mut builder = engine_core::EngineBuilder::new();
    builder.add_plugin(engine_features::FeaturesPlugin).unwrap();
    let engine = builder.build(source, 0).unwrap();
    let state = engine
        .world()
        .get::<engine_features::TrailState>(OWNER)
        .unwrap();
    let observation = observed(&project);
    publish(
        &project,
        &observation,
        json!([{
            "op":"component.add", "document_id":observation["document_id"], "entity_id":OWNER,
            "component":engine_features::TRAIL_STATE, "value":state
        }]),
        "retain-initial-history",
    )
    .unwrap();
    let observation = observed(&project);
    for action in ["prepare", "preview"] {
        let mut candidate = request(action, &observation);
        assert!(
            project
                .trails(serde_json::from_value(candidate.clone()).unwrap())
                .is_ok()
        );
        // This changes source identity while remaining a valid width curve.
        candidate["candidate"]["width"][0]["value"] = json!(0.35);
        let error = project
            .trails(serde_json::from_value(candidate).unwrap())
            .unwrap_err();
        assert_eq!(error.code, "trails_unsupported");
    }
}
