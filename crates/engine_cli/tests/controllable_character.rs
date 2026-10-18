#[allow(dead_code)]
#[path = "../../engine_runtime/examples/support/controllable_character.rs"]
mod fixture;
use engine_cli::{character::CharacterRequest, discovery::DiscoveryRequest, project::Project};
use engine_runtime::recipes::CHARACTER_RECIPE;
use serde_json::{Value, json};
use std::{cell::Cell, fs};
thread_local! { static STARTUPS: Cell<u32> = const { Cell::new(0) }; }
fn application() -> Result<engine_core::EngineBuilder, String> {
    let mut b = fixture::builder()?;
    b.add_startup_system(
        engine_core::SystemDescriptor::new("fixture.startup"),
        |_, _| {
            STARTUPS.with(|s| s.set(s.get() + 1));
            Ok(())
        },
    )?;
    Ok(b)
}
fn discover(project: &Project, request: Value) -> Value {
    project
        .discover(DiscoveryRequest::from_json(&serde_json::to_vec(&request).unwrap()).unwrap())
        .unwrap()
}
fn character(project: &Project, request: Value) -> Result<Value, engine_cli::CliError> {
    project.character(serde_json::from_value::<CharacterRequest>(request).unwrap())
}
#[test]
fn absent_plugin_is_discoverable_but_never_silently_installed() {
    let folder = tempfile::tempdir().unwrap();
    let project = Project::open(folder.path()).unwrap();
    let descriptor = discover(
        &project,
        json!({"operation":"get","kind":"recipe","name":CHARACTER_RECIPE}),
    );
    assert_eq!(descriptor["value"]["available"], false);
    assert!(
        !descriptor["value"]["missing"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        character(
            &project,
            json!({"operation":"validate_controllable","scene":"missing.scene.json"})
        )
        .unwrap_err()
        .code,
        "character_recipe_unavailable"
    );
    assert!(!folder.path().join(".engine/target").exists());
}
#[test]
fn discovery_prepare_mcp_apply_retry_conflict_and_wiring_validation() {
    std::thread::spawn(authoring_workflow).join().unwrap();
}
fn authoring_workflow() {
    engine_runtime::install_application(application).unwrap();
    let folder = tempfile::tempdir().unwrap();
    let project = Project::open(folder.path()).unwrap();
    let mut source = fixture::scene();
    for id in [
        fixture::ACTOR,
        fixture::VISUAL,
        fixture::CAMERA,
        fixture::HUD,
    ] {
        source.entities.remove(id);
    }
    let path = folder.path().join("main.scene.json");
    fs::write(&path, serde_json::to_vec(&source).unwrap()).unwrap();
    let imported = project
        .import_asset(include_bytes!("../../../test-assets/environment/warm.png"))
        .unwrap();
    let mut options = serde_json::to_value(fixture::options()).unwrap();
    options["texture"] = imported["asset_id"].clone();
    let list = discover(
        &project,
        json!({"operation":"list","kind":"recipe","search":"controllable"}),
    );
    assert_eq!(list["matched_count"], 1);
    let descriptor = discover(
        &project,
        json!({"operation":"get","kind":"recipe","name":CHARACTER_RECIPE,"catalog_revision":list["catalog_revision"]}),
    );
    assert_eq!(descriptor["value"]["available"], true);
    let missing = character(
        &project,
        json!({"operation":"validate_controllable","scene":"main.scene.json"}),
    )
    .unwrap();
    assert_eq!(missing["passed"], false);
    assert!(
        missing["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "character_missing")
    );
    let observed = project.inspect_source("main.scene.json").unwrap();
    let before = fs::read(&path).unwrap();
    let request = json!({"operation":"prepare_controllable","scene":"main.scene.json","document_revision":observed["document_revision"],"validation_catalog":observed["validation_catalog"],"options":options});
    let prepared = character(&project, request.clone()).unwrap();
    assert_eq!(prepared["read_only"], true);
    assert_eq!(prepared["operations"].as_array().unwrap().len(), 4);
    assert_eq!(prepared, character(&project, request.clone()).unwrap());
    assert_eq!(fs::read(&path).unwrap(), before);
    let mut adapter = engine_cli::mcp::McpAdapter::new(folder.path(), folder.path()).unwrap();
    adapter.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    adapter.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let response=adapter.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"engine_character","arguments":{"request":request}}})).unwrap();
    assert_eq!(
        response["result"]["structuredContent"],
        json!({"ok":true,"result":prepared})
    );
    assert_eq!(
        http(&project, &request),
        (200, json!({"ok":true,"result":prepared}))
    );
    let apply = json!({"protocol_version":"1.0","request_id":"publish-character","method":"project.apply","params":{"documents":{observed["document_id"].as_str().unwrap():observed["document_revision"]},"validation_catalog":observed["validation_catalog"],"operations":prepared["operations"]}});
    let published = project
        .apply(
            "main.scene.json",
            serde_json::from_value(apply.clone()).unwrap(),
        )
        .unwrap();
    assert_eq!(
        published,
        project
            .apply("main.scene.json", serde_json::from_value(apply).unwrap())
            .unwrap()
    );
    assert_eq!(
        character(&project, request.clone()).unwrap_err().code,
        "character_recipe_conflict"
    );
    let (status, conflict) = http(&project, &request);
    assert_eq!(status, 409);
    assert_eq!(conflict["error"]["code"], "character_recipe_conflict");
    let valid = character(
        &project,
        json!({"operation":"validate_controllable","scene":"main.scene.json"}),
    )
    .unwrap();
    assert_eq!(valid["passed"], true, "{valid}");
    let current = project.inspect_source("main.scene.json").unwrap();
    let mut duplicate = request.clone();
    duplicate["document_revision"] = current["document_revision"].clone();
    assert!(character(&project, duplicate).is_err());
    let before = fs::read(&path).unwrap();
    let bad = json!({"protocol_version":"1.0","request_id":"break-character","method":"project.apply","params":{"documents":{current["document_id"].as_str().unwrap():current["document_revision"]},"validation_catalog":current["validation_catalog"],"operations":[{"op":"component.set","document_id":current["document_id"],"entity_id":fixture::HUD,"component":"engine.ui@1","pointer":"/binding/pointer","expected":"/respawns","value":"/missing"}]}});
    let error = project
        .apply("main.scene.json", serde_json::from_value(bad).unwrap())
        .unwrap_err();
    assert!(
        serde_json::to_string(&error)
            .unwrap()
            .contains("character_hud")
    );
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(
        STARTUPS.with(Cell::get),
        0,
        "Authoring executed game startup"
    );
    assert!(!folder.path().join(".engine/target").exists());
}

fn http(project: &Project, request: &Value) -> (u16, Value) {
    use std::io::{Read, Write};
    let service =
        engine_cli::service::ProjectService::bind(project.root(), project.root(), 0).unwrap();
    let address = service.address();
    let worker = std::thread::spawn(move || {
        engine_runtime::install_application(application).unwrap();
        let served = service
            .serve_one(std::time::Duration::from_secs(5))
            .unwrap();
        assert_eq!(STARTUPS.with(Cell::get), 0);
        served
    });
    let body = serde_json::to_vec(request).unwrap();
    let mut stream = std::net::TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    write!(stream, "POST /api/character HTTP/1.0\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n", body.len()).unwrap();
    stream.write_all(&body).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(worker.join().unwrap());
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    (
        headers.split_whitespace().nth(1).unwrap().parse().unwrap(),
        serde_json::from_str(body).unwrap(),
    )
}
