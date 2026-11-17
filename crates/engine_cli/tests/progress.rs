use engine_cli::{project::Project, service::ProjectService};
use engine_core::{
    EngineBuilder, SystemDescriptor,
    progress::{DurableSection, ProgressContract, ProgressResources},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    sync::mpsc,
    time::Duration,
};

thread_local! {
    static STARTUPS: Cell<u32> = const { Cell::new(0) };
    static CALLBACK_ROOT: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

fn source_lock_is_released() -> Result<(), String> {
    let root = CALLBACK_ROOT.with(|root| root.borrow().clone());
    if let Some(root) = root {
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let result =
                Project::open(&root).and_then(|project| project.inspect("main.scene.json"));
            let _ = sender.send(result.is_ok());
        });
        if receiver.recv_timeout(Duration::from_secs(3)) != Ok(true) {
            return Err("Game callback retained a source lock".into());
        }
    }
    Ok(())
}
const GAME_ID: &str = "com.example.progress-tests";
const PROGRESS: &str = "fixture.progress@1";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Current {
    completed: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Historical {
    wins: u32,
}

fn application() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(engine_features::FeaturesPlugin)?;
    builder.set_application_identity(&"2".repeat(64))?;
    builder.register_session_resource(PROGRESS, Current::default(), |value| {
        if value.completed <= 100 {
            Ok(())
        } else {
            Err("Completed count exceeds 100".into())
        }
    })?;
    builder.register_action("complete", "Complete one objective", 0., 1.)?;
    builder.add_startup_system(SystemDescriptor::new("fixture.start"), |_, _| {
        source_lock_is_released()?;
        STARTUPS.with(|count| count.set(count.get() + 1));
        Ok(())
    })?;
    builder.add_system(
        SystemDescriptor::new("fixture.advance"),
        |world, context| {
            source_lock_is_released()?;
            if context.input.action("complete") > 0. {
                world.resource_mut::<Current>().unwrap().completed += 1;
            }
            Ok(())
        },
    )?;
    let mut contract = ProgressContract::new(
        GAME_ID,
        2,
        json!({"type":"object","required":["completed"],"properties":{"completed":{"type":"integer","minimum":0,"maximum":100}},"additionalProperties":false}),
        |value: &Current| {
            if value.completed <= 100 {
                Ok(())
            } else {
                Err("Completed count exceeds 100".into())
            }
        },
        |world| {
            source_lock_is_released()?;
            Ok(world
                .resource::<Current>()
                .ok_or("Missing progress")?
                .clone())
        },
        |value| {
            source_lock_is_released()?;
            let mut seeds = ProgressResources::new();
            seeds.insert(PROGRESS, value.clone())?;
            Ok(seeds)
        },
    )?;
    contract.add_migration(1, json!({"type":"object","required":["wins"],"properties":{"wins":{"type":"integer"}},"additionalProperties":false}),
        |data| {let old: Historical = serde_json::from_value(data.clone()).map_err(|error| error.to_string())?; if old.wins <= 100 {Ok(())} else {Err("Wins exceed 100".into())}},
        |data| {
            source_lock_is_released()?;
            Ok(json!({"completed":data["wins"]}))
        },
    )?;
    builder.register_progress(contract)?;
    Ok(builder)
}

fn fixture() -> (tempfile::TempDir, Project) {
    let directory = tempfile::tempdir().unwrap();
    let project = Project::open(directory.path()).unwrap();
    project.create_scene("main.scene.json", "empty").unwrap();
    STARTUPS.with(|count| count.set(0));
    (directory, project)
}
fn call(project: &Project, request: Value) -> Result<Value, engine_cli::CliError> {
    project.progress(serde_json::from_value(request).unwrap())
}
fn catalog(project: &Project, path: &str) -> Value {
    call(project, json!({"action":"catalog","path":path})).unwrap()
}
fn historical_save(project: &Project) -> String {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(engine_features::FeaturesPlugin).unwrap();
    builder.set_application_identity(&"1".repeat(64)).unwrap();
    builder
        .register_resource("fixture.old@1", Historical { wins: 3 }, |_| Ok(()))
        .unwrap();
    let contract = ProgressContract::new(
        GAME_ID,
        1,
        json!({"type":"object"}),
        |_: &Historical| Ok(()),
        |world| Ok(world.resource::<Historical>().unwrap().clone()),
        |_| Ok(ProgressResources::new()),
    )
    .unwrap();
    builder.register_progress(contract).unwrap();
    let scene = engine_model::Scene::from_json_with_registry(
        &fs::read_to_string(project.root().join("main.scene.json")).unwrap(),
        builder.model_registry(),
    )
    .unwrap();
    serde_json::to_string(
        &builder
            .build(scene, 7)
            .unwrap()
            .capture_progress("Old release")
            .unwrap(),
    )
    .unwrap()
}

fn http(
    root: &Path,
    request: &Value,
    factory: Option<engine_runtime::ApplicationFactory>,
) -> Value {
    http_bytes(root, &serde_json::to_vec(request).unwrap(), factory)
}

fn http_bytes(
    root: &Path,
    body: &[u8],
    factory: Option<engine_runtime::ApplicationFactory>,
) -> Value {
    let root = root.to_owned();
    let (sender, receiver) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        if let Some(factory) = factory {
            engine_runtime::install_application(factory).unwrap();
        }
        let server = ProjectService::bind(&root, &root, 0).unwrap();
        sender.send(server.address()).unwrap();
        server.serve_one(Duration::from_secs(20)).unwrap()
    });
    let address = receiver.recv_timeout(Duration::from_secs(20)).unwrap();
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    write!(stream,"POST /api/progress HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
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
        let mut output = String::new();
        loop {
            let (size, data) = rest.split_once("\r\n").unwrap();
            let count = usize::from_str_radix(size.split(';').next().unwrap(), 16).unwrap();
            if count == 0 {
                break;
            }
            output.push_str(&data[..count]);
            rest = &data[count + 2..];
        }
        output
    } else {
        body.into()
    };
    serde_json::from_str(&body).unwrap()
}
fn mcp(project: &Project, request: Value) -> Value {
    let mut adapter = engine_cli::mcp::McpAdapter::new(project.root(), project.root()).unwrap();
    adapter.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    adapter.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    adapter.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"engine_progress","arguments":{"request":request}}})).unwrap()["result"]["structuredContent"].clone()
}

#[test]
fn migration_previews_share_transports_without_startup_then_verify_fresh_entry() {
    engine_runtime::install_application(application).unwrap();
    let (directory, project) = fixture();
    let bytes = fs::read(directory.path().join("main.scene.json")).unwrap();
    let observed = catalog(&project, "main.scene.json");
    CALLBACK_ROOT.with(|root| *root.borrow_mut() = Some(project.root().to_owned()));
    assert_eq!(observed["supported"], true);
    assert_eq!(observed["catalog"]["schema_version"], 2);
    let save = historical_save(&project);
    let inspected = call(
        &project,
        json!({"action":"inspect","path":"main.scene.json","save_json":save}),
    )
    .unwrap();
    assert_eq!(
        inspected["save"]["compatibility"]["status"],
        "migration_requires_preparation"
    );
    let request = json!({"action":"prepare","path":"main.scene.json","guards":observed["guards"],"save_json":save});
    let prepared = call(&project, request.clone()).unwrap();
    assert_eq!(prepared["preparation"]["data"], json!({"completed":3}));
    assert_eq!(
        prepared["preparation"]["steps"].as_array().unwrap().len(),
        1
    );
    assert_eq!(STARTUPS.with(Cell::get), 0);
    assert_eq!(
        http(project.root(), &request, Some(application))["result"],
        prepared
    );
    assert_eq!(mcp(&project, request.clone())["result"], prepared);
    assert_eq!(STARTUPS.with(Cell::get), 0);
    let verification = call(&project,json!({"action":"verify","path":"main.scene.json","guards":observed["guards"],"save_json":save,
        "preparation_hash":prepared["preparation"]["preparation_hash"],"ticks":1,"actions":[{"actions":{"complete":1}}]})).unwrap();
    assert_eq!(verification["verification"]["passed"], true);
    let recaptured: Value =
        serde_json::from_str(verification["verification"]["save_json"].as_str().unwrap()).unwrap();
    assert_eq!(recaptured["data"], json!({"completed":4}));
    assert_eq!(recaptured["schema_version"], 2);
    assert_eq!(STARTUPS.with(Cell::get), 1);
    assert_eq!(
        fs::read(directory.path().join("main.scene.json")).unwrap(),
        bytes
    );
    assert!(!directory.path().join("saves").exists());
}

const SECTION: &str = "engine.test_section@1";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Section {
    gems: u32,
}

// The game above plus one engine-owned durable section that mirrors its progress.
fn sectioned_application() -> Result<EngineBuilder, String> {
    let mut builder = application()?;
    builder.register_resource(SECTION, Section::default(), |_| Ok(()))?;
    builder.register_durable_section(DurableSection {
        name: SECTION.into(),
        resource: SECTION.into(),
        version: 1,
        max_bytes: 1024,
        capture: |world| {
            Ok(json!({"gems":world.resource::<Current>().ok_or("Missing progress")?.completed}))
        },
        validate: |_, data| {
            if data["gems"].as_u64().is_some_and(|gems| gems <= 100) {
                Ok(())
            } else {
                Err("Gems exceed 100".into())
            }
        },
        migrations: BTreeMap::new(),
        seed: |data| Ok(data.clone()),
    })?;
    Ok(builder)
}

#[test]
fn version_two_saves_with_engine_sections_inspect_prepare_and_verify() {
    engine_runtime::install_application(sectioned_application).unwrap();
    let (_directory, project) = fixture();
    let observed = catalog(&project, "main.scene.json");
    let captured = call(&project, json!({"action":"capture","path":"main.scene.json","guards":observed["guards"],
        "ticks":2,"actions":[{"actions":{"complete":1}},{"actions":{"complete":1}}],"label":"Sections"}))
    .unwrap();
    let save_json = captured["capture"]["save_json"].as_str().unwrap();
    let save: Value = serde_json::from_str(save_json).unwrap();
    assert_eq!(save["version"], 2);
    assert_eq!(save["data"], json!({"completed":2}));
    assert_eq!(
        save["engine"],
        json!({SECTION:{"version":1,"data":{"gems":2}}})
    );
    let inspected = call(
        &project,
        json!({"action":"inspect","path":"main.scene.json","save_json":save_json}),
    )
    .unwrap();
    assert_eq!(
        inspected["save"]["compatibility"]["status"],
        "current_schema_requires_validation"
    );
    let prepared = call(&project, json!({"action":"prepare","path":"main.scene.json","guards":observed["guards"],"save_json":save_json})).unwrap();
    assert_eq!(
        prepared["preparation"]["resource_seeds"][SECTION],
        json!({"gems":2})
    );
    let verification = call(
        &project,
        json!({"action":"verify","path":"main.scene.json","guards":observed["guards"],
        "save_json":save_json,"preparation_hash":prepared["preparation"]["preparation_hash"]}),
    )
    .unwrap();
    let recaptured: Value =
        serde_json::from_str(verification["verification"]["save_json"].as_str().unwrap()).unwrap();
    assert_eq!(recaptured["engine"], save["engine"]);
    assert_eq!(recaptured["data"], save["data"]);
}

#[test]
fn capture_uses_scenario_actions_and_original_guards_without_exporting_checkpoints() {
    engine_runtime::install_application(application).unwrap();
    let (_directory, project) = fixture();
    let observed = catalog(&project, "main.scene.json");
    let request = json!({"action":"capture","path":"main.scene.json","guards":observed["guards"],"ticks":3,"actions":[{"actions":{"complete":1}},{"actions":{}},{"actions":{"complete":1}}],"seed":9,"label":"Captured"});
    let result = call(&project, request.clone()).unwrap();
    let save: Value =
        serde_json::from_str(result["capture"]["save_json"].as_str().unwrap()).unwrap();
    assert_eq!(result["capture"]["tick"], 3);
    assert_eq!(save["data"], json!({"completed":2}));
    assert_eq!(save["seed"], 9);
    assert!(save.get("checkpoint").is_none());
    assert_eq!(result["capture"]["exact_checkpoint"], false);
    for (pointer, value) in [
        ("/guards/runtime_catalog", json!("stale")),
        ("/guards/validation_catalog", json!("stale")),
    ] {
        let mut stale = request.clone();
        *stale.pointer_mut(pointer).unwrap() = value;
        assert_eq!(call(&project, stale).unwrap_err().code, "progress_conflict");
    }
    assert_eq!(STARTUPS.with(Cell::get), 1);
}

#[test]
fn malformed_saves_preparation_hashes_and_execution_bounds_fail_without_source_writes() {
    engine_runtime::install_application(application).unwrap();
    let (_directory, project) = fixture();
    let observed = catalog(&project, "main.scene.json");
    let save = historical_save(&project);
    let request = json!({"action":"prepare","path":"main.scene.json","guards":observed["guards"],"save_json":save});
    let prepared = call(&project, request.clone()).unwrap();
    let mut corrupt = request.clone();
    corrupt["save_json"] = json!(save.replacen("\"version\":1", "\"version\":1,\"version\":1", 1));
    assert_eq!(call(&project, corrupt).unwrap_err().code, "progress_json");
    let mut corrupted_value: Value = serde_json::from_str(&save).unwrap();
    corrupted_value["data"]["wins"] = json!(4);
    let mut corrupt = request.clone();
    corrupt["save_json"] = json!(corrupted_value.to_string());
    assert_eq!(
        call(&project, corrupt).unwrap_err().code,
        "progress_checksum"
    );
    let error=call(&project,json!({"action":"verify","path":"main.scene.json","guards":observed["guards"],"save_json":save,"preparation_hash":"stale"})).unwrap_err();
    assert_eq!(error.code, "progress_preparation_conflict");
    for extra in [
        json!({"ticks":engine_cli::progress::MAX_TICKS + 1}),
        json!({"ticks":0,"actions":[{"actions":{}}]}),
        json!({"seed":4294967296_u64}),
    ] {
        let mut capture =
            json!({"action":"capture","path":"main.scene.json","guards":observed["guards"]});
        capture
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        assert_eq!(call(&project, capture).unwrap_err().code, "progress_limit");
    }
    assert_eq!(STARTUPS.with(Cell::get), 0);
    assert!(prepared["preparation"]["preparation_hash"].is_string());
}

#[test]
fn ei178_progress_plays_past_the_old_tick_limit() {
    use engine_cli::progress::MAX_TICKS;
    engine_runtime::install_application(application).unwrap();
    let (_directory, project) = fixture();
    let observed = catalog(&project, "main.scene.json");
    assert_eq!(observed["limits"]["max_ticks"], 100000);
    let schema = engine_cli::progress::request_schema();
    for operation in ["capture", "verify"] {
        let item = schema["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["properties"]["action"]["const"] == operation)
            .unwrap();
        assert_eq!(item["properties"]["ticks"]["maximum"], 100000);
        assert_eq!(item["properties"]["actions"]["maxItems"], 100000);
    }
    let capture = call(
        &project,
        json!({"action":"capture","path":"main.scene.json","guards":observed["guards"],
            "ticks":10001,"actions":[{"actions":{"complete":1}}]}),
    )
    .unwrap();
    assert_eq!(capture["capture"]["passed"], true);
    assert_eq!(capture["capture"]["tick"], 10001);
    assert_eq!(capture["capture"]["requested_ticks"], 10001);
    let save = capture["capture"]["save_json"].as_str().unwrap();
    let saved: Value = serde_json::from_str(save).unwrap();
    assert_eq!(saved["data"], json!({"completed":1}));
    let prepared = call(
        &project,
        json!({"action":"prepare","path":"main.scene.json","guards":observed["guards"],"save_json":save}),
    )
    .unwrap();
    let verification = call(
        &project,
        json!({"action":"verify","path":"main.scene.json","guards":observed["guards"],"save_json":save,
            "preparation_hash":prepared["preparation"]["preparation_hash"],"ticks":10001}),
    )
    .unwrap();
    assert_eq!(verification["verification"]["passed"], true);
    assert_eq!(verification["verification"]["requested_ticks"], 10001);
    let error = call(
        &project,
        json!({"action":"capture","path":"main.scene.json","guards":observed["guards"],"ticks":MAX_TICKS + 1}),
    )
    .unwrap_err();
    assert_eq!(error.code, "progress_limit");
    assert_eq!(error.details["evidence"]["limits"]["max_ticks"], 100000);
}

#[test]
fn ei178_http_progress_keeps_the_10000_tick_cap() {
    engine_runtime::install_application(application).unwrap();
    let (_directory, project) = fixture();
    let observed = catalog(&project, "main.scene.json");
    let over = http(
        project.root(),
        &json!({"action":"capture","path":"main.scene.json","guards":observed["guards"],"ticks":10001}),
        Some(application),
    );
    assert_eq!(over["ok"], false);
    assert_eq!(over["error"]["code"], "tick_limit");
    assert_eq!(over["error"]["details"]["maximum"], 10000);
    let at = http(
        project.root(),
        &json!({"action":"capture","path":"main.scene.json","guards":observed["guards"],"ticks":10000}),
        Some(application),
    );
    assert_eq!(at["ok"], true);
}

#[test]
fn unregistered_catalog_cli_http_and_mcp_match_and_capture_refuses_startup() {
    let (directory, project) = fixture();
    let request = json!({"action":"catalog","path":"main.scene.json"});
    let expected = call(&project, request.clone()).unwrap();
    assert_eq!(expected["supported"], false);
    assert_eq!(http(project.root(), &request, None)["result"], expected);
    assert_eq!(mcp(&project, request.clone())["result"], expected);
    let file = directory.path().join("request.json");
    fs::write(&file, serde_json::to_vec(&request).unwrap()).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["progress", "--project"])
        .arg(project.root())
        .arg("--request")
        .arg(file)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["result"],
        expected
    );
    assert_eq!(
        call(
            &project,
            json!({"action":"capture","path":"main.scene.json","guards":expected["guards"]})
        )
        .unwrap_err()
        .code,
        "progress_unavailable"
    );
}

#[test]
fn pending_recovery_and_stale_build_are_observed_without_repair_or_compilation() {
    let (directory, project) = fixture();
    let request = json!({"action":"catalog","path":"main.scene.json"});
    let pending = directory.path().join(".engine/transactions/pending.json");
    fs::create_dir_all(pending.parent().unwrap()).unwrap();
    fs::write(&pending, "uncertain").unwrap();
    assert_eq!(
        call(&project, request.clone()).unwrap_err().code,
        "pending_recovery"
    );
    assert_eq!(fs::read_to_string(&pending).unwrap(), "uncertain");
    fs::remove_file(pending).unwrap();
    for folder in ["game", "sdk/crates", "sdk/web"] {
        fs::create_dir_all(directory.path().join(folder)).unwrap();
    }
    fs::write(directory.path().join("engine.toml"),"format_version=1\nname='stale'\nentry_scene='main.scene.json'\ngame_crate='game'\nengine_path='sdk'\n").unwrap();
    let status = directory.path().join(".engine/build-status.json");
    let bytes=json!({"status":"ready","profile":"dev","source_hash":"old","build_id":"old","native":"never-run","web":"never-build"}).to_string();
    fs::write(&status, &bytes).unwrap();
    assert_eq!(call(&project, request).unwrap_err().code, "build_not_fresh");
    assert_eq!(fs::read_to_string(status).unwrap(), bytes);
    assert!(!directory.path().join(".engine/target").exists());
}

#[test]
fn world_verification_guards_every_consumed_member_and_observes_no_startup_on_conflict() {
    engine_runtime::install_application(application).unwrap();
    let (_directory, project) = fixture();
    project
        .create_scene("destination.scene.json", "empty")
        .unwrap();
    let hub = project.inspect("main.scene.json").unwrap();
    let destination = project.inspect("destination.scene.json").unwrap();
    let root_id = hub["document_id"].as_str().unwrap();
    let destination_id = destination["document_id"].as_str().unwrap();
    let request = json!({"protocol_version":"1.0","request_id":"create-world","method":"project.apply","params":{
        "documents":{root_id:hub["document_revision"]},"validation_catalog":hub["validation_catalog"],"operations":[{
            "op":"entity.create","document_id":root_id,"entity_id":"a4000000-0000-4000-8000-000000000001",
            "entity":{"label":"World","parent":null,"components":{"engine.world@1":{
                "entry_scene":root_id,"scenes":{root_id:{"path":"main.scene.json"},destination_id:{"path":"destination.scene.json"}},
                "transitions":{"a4000000-0000-4000-8000-000000000002":{"label":"Travel","from":root_id,"to":destination_id}}
            }}}
        }]
    }});
    project
        .apply("main.scene.json", serde_json::from_value(request).unwrap())
        .unwrap();
    let observed = catalog(&project, "main.scene.json");
    STARTUPS.with(|count| count.set(0));
    assert_eq!(
        observed["guards"]["documents"].as_object().unwrap().len(),
        2
    );
    let save = historical_save(&project);
    let request = json!({"action":"prepare","path":"main.scene.json","guards":observed["guards"],"save_json":save});
    let mut incomplete = request.clone();
    incomplete["guards"]["documents"]
        .as_object_mut()
        .unwrap()
        .remove(destination_id);
    assert_eq!(
        call(&project, incomplete).unwrap_err().code,
        "progress_conflict"
    );
    let prepared = call(&project, request.clone()).unwrap();
    let verify = json!({"action":"verify","path":"main.scene.json","guards":observed["guards"],"save_json":save,"preparation_hash":prepared["preparation"]["preparation_hash"],"ticks":1});
    let result = call(&project, verify.clone()).unwrap();
    assert_eq!(result["verification"]["passed"], true);
    let recaptured: Value =
        serde_json::from_str(result["verification"]["save_json"].as_str().unwrap()).unwrap();
    assert_eq!(recaptured["data"], json!({"completed":3}));
    let mut changed = destination["scene"].clone();
    changed["label"] = json!("Edited destination");
    project.apply("destination.scene.json",serde_json::from_value(json!({"protocol_version":"1.0","request_id":"change-destination","method":"project.apply","params":{
        "documents":{destination_id:destination["document_revision"]},"validation_catalog":destination["validation_catalog"],"operations":[{"op":"scene.replace","document_id":destination_id,"value":changed}]
    }})).unwrap()).unwrap();
    assert_eq!(
        call(&project, verify).unwrap_err().code,
        "progress_conflict"
    );
    assert_eq!(STARTUPS.with(Cell::get), 1);
}

#[test]
fn oversized_conflict_diagnostics_retain_a_digest_within_the_error_budget() {
    engine_runtime::install_application(application).unwrap();
    let (_directory, project) = fixture();
    let observed = catalog(&project, "main.scene.json");
    let mut request =
        json!({"action":"capture","path":"main.scene.json","guards":observed["guards"]});
    request["guards"]["runtime_catalog"] = json!("x".repeat(128 * 1024));
    let error = call(&project, request).unwrap_err();
    assert_eq!(error.code, "progress_conflict");
    assert_eq!(error.details["truncated"], true);
    assert!(error.details["original_bytes"].as_u64().unwrap() > 128 * 1024);
    assert_eq!(error.details["original_sha256"].as_str().unwrap().len(), 64);
    assert!(serde_json::to_vec(&error).unwrap().len() <= engine_cli::progress::MAX_ERROR_BYTES);
    assert_eq!(STARTUPS.with(Cell::get), 0);
}

#[test]
fn duplicate_request_keys_are_rejected_before_transports_discard_the_original_text() {
    let (directory, project) = fixture();
    let bytes = br#"{"action":"catalog","path":"main.scene.json","path":"other.scene.json"}"#;
    assert_eq!(
        engine_cli::progress::ProgressRequest::from_json(bytes)
            .unwrap_err()
            .code,
        "invalid_request"
    );
    assert_eq!(
        http_bytes(project.root(), bytes, None)["error"]["code"],
        "invalid_request"
    );
    let request = directory.path().join("request.json");
    fs::write(&request, bytes).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["progress", "--project"])
        .arg(project.root())
        .arg("--request")
        .arg(request)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["error"]["code"],
        "invalid_request"
    );

    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["mcp", "--project"])
        .arg(project.root())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"id\":2,\"method\":\"ping\"}\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["error"]["code"],
        -32700
    );
}
