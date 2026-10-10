use engine_cli::{project::Project, service::ProjectService};
use engine_features::{GRID_MAP, NAVIGATION_GRID2D};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    time::Duration,
};

const GRID: &str = "97000000-0000-4000-8000-000000000001";

fn apply(project: &Project, observed: &Value, operations: Value, request_id: &str) -> Value {
    project
        .apply(
            "scene.json",
            serde_json::from_value(json!({
                "protocol_version":"1.0", "request_id":request_id,
                "method":"project.apply", "params":{
                    "documents":{observed["document_id"].as_str().unwrap():observed["document_revision"]},
                    "validation_catalog":observed["validation_catalog"], "operations":operations
                }
            }))
            .unwrap(),
        )
        .unwrap()
}

fn fixture() -> (tempfile::TempDir, Project) {
    let directory = tempfile::tempdir().unwrap();
    let project = Project::open(directory.path()).unwrap();
    project.create_scene("scene.json", "empty").unwrap();
    let observed = project.inspect("scene.json").unwrap();
    apply(
        &project,
        &observed,
        json!([{
            "op":"entity.create", "document_id":observed["document_id"],
            "entity_id":GRID, "entity":{"label":"XY routes","parent":null,"components":{}}
        }]),
        "create-grid-entity",
    );
    (directory, project)
}

fn candidate() -> Value {
    let mut costs = vec![1; 35];
    for y in 1..4 {
        costs[y * 7 + 3] = 0;
    }
    json!({
        "map":{"width":7,"height":5,"costs":costs},
        "frame":{"origin":[0,0],"cell_size":[1,1]}
    })
}

fn query() -> Value {
    json!({
        "start":[1.5,2.5], "goal":[5.5,2.5],
        "profile":{"radius":0.2,"skin_width":0.02},
        "excluded_cells":[], "max_cost":100
    })
}

fn prepare(project: &Project, candidate: Value) -> Value {
    let observed = project.inspect("scene.json").unwrap();
    json!({
        "action":"prepare", "scene":"scene.json", "grid":GRID,
        "document_revision":observed["document_revision"],
        "validation_catalog":observed["validation_catalog"],
        "candidate":candidate, "query":query()
    })
}

fn execute(project: &Project, request: &Value) -> Result<Value, engine_cli::CliError> {
    project.navigation2d(serde_json::from_value(request.clone()).unwrap())
}

fn http(directory: &std::path::Path, request: &Value) -> Value {
    let service = ProjectService::bind(directory, directory, 0).unwrap();
    let address = service.address();
    assert_ne!(address.port(), 4180);
    let worker = std::thread::spawn(move || service.serve_one(Duration::from_secs(20)).unwrap());
    let body = serde_json::to_vec(request).unwrap();
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    // HTTP/1.0 has no chunked transfer coding; EOF bounds this small JSON reply.
    write!(stream, "POST /api/navigation2d HTTP/1.0\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
    stream.write_all(&body).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(worker.join().unwrap());
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    assert_eq!(headers.split_whitespace().nth(1), Some("200"), "{response}");
    serde_json::from_str(body).unwrap()
}

fn assert_transports(directory: &std::path::Path, request: &Value, expected: &Value) {
    assert_eq!(http(directory, request)["result"], *expected);
    let mut mcp = engine_cli::mcp::McpAdapter::new(directory, directory).unwrap();
    mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let reply = mcp
        .handle(json!({
            "jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":"engine_navigation2d","arguments":{"request":request}}
        }))
        .unwrap();
    assert_eq!(reply["result"]["structuredContent"]["result"], *expected);
    let path = directory.join("navigation2d-request.json");
    fs::write(&path, serde_json::to_vec(request).unwrap()).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["navigation2d", "--project"])
        .arg(directory)
        .arg("--request")
        .arg(path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let response: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(response["result"], *expected);
}

#[test]
fn public_transports_share_guarded_preparation_routes_and_retry_undo() {
    let (directory, project) = fixture();
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    let request = prepare(&project, candidate());
    let prepared = execute(&project, &request).unwrap();
    assert_eq!(prepared["read_only"], true);
    assert_eq!(prepared["document_revision"], request["document_revision"]);
    assert_eq!(
        prepared["validation_catalog"],
        request["validation_catalog"]
    );
    assert_eq!(prepared["route"]["status"], "found");
    assert_eq!(prepared["route"]["route"]["cost"], 8);
    assert_eq!(prepared["operations"].as_array().unwrap().len(), 2);
    assert_transports(directory.path(), &request, &prepared);
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );

    let receipt = apply(
        &project,
        &prepared,
        prepared["operations"].clone(),
        "publish-grid",
    );
    assert_eq!(
        apply(
            &project,
            &prepared,
            prepared["operations"].clone(),
            "publish-grid"
        ),
        receipt
    );
    assert_eq!(
        execute(&project, &request).unwrap_err().code,
        "navigation2d_conflict"
    );

    let observed = project.inspect("scene.json").unwrap();
    let route = json!({
        "action":"route", "scene":"scene.json", "grid":GRID, "query":query(),
        "document_revision":observed["document_revision"],
        "validation_catalog":observed["validation_catalog"]
    });
    let routed = execute(&project, &route).unwrap();
    assert_eq!(routed["route"], prepared["route"]);
    assert_transports(directory.path(), &route, &routed);
    let inspect = json!({
        "action":"inspect", "scene":"scene.json", "grid":GRID,
        "profile":query()["profile"], "excluded_cells":[]
    });
    let inspected = execute(&project, &inspect).unwrap();
    assert_eq!(inspected["source"]["map"]["width"], 7);
    assert_transports(directory.path(), &inspect, &inspected);
    let noop = execute(&project, &prepare(&project, candidate())).unwrap();
    assert_eq!(noop["operations"], json!([]));

    project
        .undo(
            "scene.json",
            receipt["transaction_id"].as_str().unwrap(),
            "undo-grid".into(),
        )
        .unwrap();
    assert_eq!(
        execute(&project, &route).unwrap_err().code,
        "navigation2d_conflict"
    );
    let restored = project.inspect("scene.json").unwrap();
    assert!(
        restored["scene"]["entities"][GRID]["components"]
            .get(GRID_MAP)
            .is_none()
    );
    assert!(
        restored["scene"]["entities"][GRID]["components"]
            .get(NAVIGATION_GRID2D)
            .is_none()
    );
}

#[test]
fn invalid_candidates_and_queries_retain_observations_without_writing() {
    let (directory, project) = fixture();
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    let request = prepare(&project, candidate());
    for field in ["document_revision", "validation_catalog"] {
        let mut missing = request.clone();
        missing.as_object_mut().unwrap().remove(field);
        assert!(
            serde_json::from_value::<engine_cli::navigation2d::Navigation2dRequest>(missing)
                .is_err()
        );
        let mut stale = request.clone();
        stale[field] = json!("0".repeat(64));
        assert_eq!(
            execute(&project, &stale).unwrap_err().code,
            "navigation2d_conflict"
        );
    }
    let mut invalid = request.clone();
    invalid["candidate"]["frame"]["cell_size"] = json!([0.001, 1]);
    assert_eq!(
        execute(&project, &invalid).unwrap_err().code,
        "navigation2d_unsupported"
    );
    invalid = request.clone();
    invalid["candidate"]["map"]["costs"] = json!([1]);
    assert_eq!(
        execute(&project, &invalid).unwrap_err().code,
        "navigation2d_unsupported"
    );
    invalid = request.clone();
    invalid["query"]["excluded_cells"] = json!([[1, 2]]);
    assert_eq!(
        execute(&project, &invalid).unwrap()["route"]["status"],
        "start_blocked"
    );
    invalid = request;
    invalid["query"]["profile"]["radius"] = json!(-1);
    assert_eq!(
        execute(&project, &invalid).unwrap_err().code,
        "navigation2d_invalid"
    );
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
}

#[test]
fn preparation_rejects_a_grid_edit_that_orphans_an_existing_tactical_occupant() {
    let (directory, project) = fixture();
    let prepared = execute(&project, &prepare(&project, candidate())).unwrap();
    apply(
        &project,
        &prepared,
        prepared["operations"].clone(),
        "publish-occupied-grid",
    );
    let observed = project.inspect("scene.json").unwrap();
    apply(
        &project,
        &observed,
        json!([{
            "op":"entity.create", "document_id":observed["document_id"],
            "entity_id":"97000000-0000-4000-8000-000000000002",
            "entity":{"label":"Tactical occupant","parent":null,"components":{
                "engine.grid_occupant@1":{"map":GRID,"cell":[6,4],"blocking":true}
            }}
        }]),
        "create-occupant",
    );
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    let mut smaller = candidate();
    smaller["map"] = json!({"width":6,"height":5,"costs":vec![1;30]});
    let error = execute(&project, &prepare(&project, smaller)).unwrap_err();
    assert_eq!(error.code, "navigation2d_unsupported");
    assert!(
        error.details["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| {
                diagnostic["path"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("engine.grid_occupant@1")
            })
    );
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
}

#[test]
fn preparation_admits_the_selected_app_complete_scene_without_startup() {
    fn application() -> Result<engine_core::EngineBuilder, String> {
        let mut builder = engine_core::EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin)?;
        builder.add_startup_system(
            engine_core::SystemDescriptor::new("game.must_not_start"),
            |_, _| Err("Navigation authoring must not start the game".into()),
        )?;
        builder
            .model_registry_mut()
            .register_scene_validator("game.grid_policy", |scene| {
                if scene.entities.values().any(|entity| {
                    entity
                        .components
                        .get(GRID_MAP)
                        .is_some_and(|map| map["width"].as_u64().is_some_and(|width| width > 7))
                }) {
                    vec![engine_model::Diagnostic::new(
                        "game.grid_policy",
                        "/entities",
                        "This game permits grids up to seven columns",
                    )]
                } else {
                    vec![]
                }
            })?;
        Ok(builder)
    }
    engine_runtime::install_application(application).unwrap();
    let (_directory, project) = fixture();
    assert!(execute(&project, &prepare(&project, candidate())).is_ok());
    let mut wider = candidate();
    wider["map"] = json!({"width":8,"height":5,"costs":vec![1;40]});
    let error = execute(&project, &prepare(&project, wider)).unwrap_err();
    assert_eq!(error.code, "navigation2d_unsupported");
    assert!(
        error.details["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| diagnostic["code"] == "game.grid_policy")
    );
}
