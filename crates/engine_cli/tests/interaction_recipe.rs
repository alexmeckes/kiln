#[allow(dead_code)]
#[path = "../../engine_runtime/examples/support/interaction_recipe.rs"]
mod fixture;
use engine_cli::{character::CharacterRequest, discovery::DiscoveryRequest, project::Project};
use engine_runtime::recipes::*;
use serde_json::{Value, json};
use std::{cell::Cell, fs};
thread_local! {static STARTUPS:Cell<u32>=const {Cell::new(0)};}
fn application() -> Result<engine_core::EngineBuilder, String> {
    let mut b = fixture::builder()?;
    b.add_startup_system(
        engine_core::SystemDescriptor::new("fixture.count"),
        |_, _| {
            STARTUPS.with(|n| n.set(n.get() + 1));
            Ok(())
        },
    )?;
    Ok(b)
}
fn character(p: &Project, r: Value) -> Result<Value, engine_cli::CliError> {
    p.character(serde_json::from_value::<CharacterRequest>(r).unwrap())
}
fn discovery(p: &Project) -> Value {
    p.discover(
        DiscoveryRequest::from_json(
            &serde_json::to_vec(
                &json!({"operation":"get","kind":"recipe","name":INTERACTION_RECIPE}),
            )
            .unwrap(),
        )
        .unwrap(),
    )
    .unwrap()
}
#[test]
fn unavailable_recipe_is_explicit() {
    let dir = tempfile::tempdir().unwrap();
    let p = Project::open(dir.path()).unwrap();
    assert_eq!(discovery(&p)["value"]["available"], false);
    assert_eq!(
        character(
            &p,
            json!({"operation":"validate_interaction","scene":"missing.scene.json"})
        )
        .unwrap_err()
        .code,
        "interaction_recipe_unavailable"
    );
}
#[test]
fn public_preparation_validation_guards_retry_and_transports() {
    std::thread::spawn(workflow).join().unwrap();
}
fn workflow() {
    engine_runtime::install_application(application).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let p = Project::open(dir.path()).unwrap();
    let mut scene = fixture::scene();
    scene.entities.remove(fixture::HUD);
    let actor = scene.entities.get_mut(fixture::character::ACTOR).unwrap();
    actor.components.remove(INTERACTOR);
    actor.components.get_mut("engine.input_map@1").unwrap()["bindings"]
        .as_array_mut()
        .unwrap()
        .pop();
    for id in [fixture::A, fixture::B] {
        scene
            .entities
            .get_mut(id)
            .unwrap()
            .components
            .remove(INTERACTION_TARGET);
    }
    let path = dir.path().join("main.scene.json");
    fs::write(&path, serde_json::to_vec(&scene).unwrap()).unwrap();
    p.import_asset(include_bytes!("../../../test-assets/environment/warm.png"))
        .unwrap();
    assert_eq!(discovery(&p)["value"]["available"], true);
    let missing = character(
        &p,
        json!({"operation":"validate_interaction","scene":"main.scene.json"}),
    )
    .unwrap();
    assert_eq!(missing["passed"], false);
    let observed = p.inspect_source("main.scene.json").unwrap();
    let request = json!({"operation":"prepare_interaction","scene":"main.scene.json","document_revision":observed["document_revision"],"validation_catalog":observed["validation_catalog"],"options":{"actor":fixture::character::ACTOR,"hud":fixture::HUD,"key":"KeyE","targets":{fixture::A:fixture::target(false),fixture::B:fixture::target(true)}}});
    let before = fs::read(&path).unwrap();
    for fault in [
        "key",
        "command",
        "condition",
        "binding",
        "duplicate_hud",
        "catalog",
    ] {
        let mut bad = request.clone();
        match fault {
            "key" => bad["options"]["key"] = json!("KeyD"),
            "command" => {
                bad["options"]["targets"][fixture::A]["completion"]["call"]["capability"] =
                    json!("unknown")
            }
            "condition" => {
                bad["options"]["targets"][fixture::B]["eligibility"]["call"]["capability"] =
                    json!("unknown")
            }
            "binding" => {
                bad["options"]["targets"][fixture::A]["completion"]["call"]["target"] =
                    json!(fixture::DOOR)
            }
            "duplicate_hud" => bad["options"]["hud"] = json!(fixture::character::HUD),
            "catalog" => bad["validation_catalog"] = json!("0".repeat(64)),
            _ => unreachable!(),
        }
        assert!(character(&p, bad).is_err(), "{fault}");
        assert_eq!(fs::read(&path).unwrap(), before);
    }
    let prepared = character(&p, request.clone()).unwrap();
    assert_eq!(prepared["read_only"], true);
    assert_eq!(prepared["operations"].as_array().unwrap().len(), 5);
    assert_eq!(character(&p, request.clone()).unwrap(), prepared);
    assert_eq!(fs::read(&path).unwrap(), before);
    let mut mcp = engine_cli::mcp::McpAdapter::new(dir.path(), dir.path()).unwrap();
    mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let answer=mcp.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"engine_character","arguments":{"request":request}}})).unwrap();
    assert_eq!(
        answer["result"]["structuredContent"],
        json!({"ok":true,"result":prepared})
    );
    assert_eq!(
        http(&p, &request),
        (200, json!({"ok":true,"result":prepared}))
    );
    let apply = json!({"protocol_version":"1.0","request_id":"publish-interaction","method":"project.apply","params":{"documents":{observed["document_id"].as_str().unwrap():observed["document_revision"]},"validation_catalog":observed["validation_catalog"],"operations":prepared["operations"]}});
    let result = p
        .apply(
            "main.scene.json",
            serde_json::from_value(apply.clone()).unwrap(),
        )
        .unwrap();
    assert_eq!(
        result,
        p.apply("main.scene.json", serde_json::from_value(apply).unwrap())
            .unwrap()
    );
    assert_eq!(
        character(&p, request.clone()).unwrap_err().code,
        "interaction_recipe_conflict"
    );
    assert_eq!(http(&p, &request).0, 409);
    let valid = character(
        &p,
        json!({"operation":"validate_interaction","scene":"main.scene.json"}),
    )
    .unwrap();
    assert_eq!(valid["passed"], true);
    let current = p.inspect_source("main.scene.json").unwrap();
    let before = fs::read(&path).unwrap();
    let bad = json!({"protocol_version":"1.0","request_id":"break-interaction","method":"project.apply","params":{"documents":{current["document_id"].as_str().unwrap():current["document_revision"]},"validation_catalog":current["validation_catalog"],"operations":[{"op":"component.set","document_id":current["document_id"],"entity_id":fixture::HUD,"component":"engine.ui@1","pointer":"/binding/pointer","expected":"/prompt","value":"/unknown"}]}});
    let error = p
        .apply("main.scene.json", serde_json::from_value(bad).unwrap())
        .unwrap_err();
    assert!(
        serde_json::to_string(&error)
            .unwrap()
            .contains("interaction_hud")
    );
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(STARTUPS.with(Cell::get), 0);
}
fn http(project: &Project, request: &Value) -> (u16, Value) {
    use std::io::{Read, Write};
    let service =
        engine_cli::service::ProjectService::bind(project.root(), project.root(), 0).unwrap();
    let address = service.address();
    let worker = std::thread::spawn(move || {
        engine_runtime::install_application(application).unwrap();
        let result = service
            .serve_one(std::time::Duration::from_secs(5))
            .unwrap();
        assert_eq!(STARTUPS.with(Cell::get), 0);
        result
    });
    let body = serde_json::to_vec(request).unwrap();
    let mut stream = std::net::TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    write!(stream,"POST /api/character HTTP/1.0\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",body.len()).unwrap();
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
