use engine_cli::project::Project;
use engine_features::SPRITE_ANIMATION;
use serde_json::{Value, json};
use std::fs;

const ACTOR: &str = "b1000000-0000-4000-8000-000000000001";

fn apply(
    project: &Project,
    observed: &Value,
    scene: Value,
    request: &str,
) -> Result<Value, engine_cli::CliError> {
    project.apply("scene.json", serde_json::from_value(json!({"protocol_version":"1.0","request_id":request,
        "method":"project.apply","params":{"documents":{observed["document_id"].as_str().unwrap():observed["document_revision"]},
        "validation_catalog":observed["validation_catalog"],"operations":[{"op":"scene.replace","document_id":observed["document_id"],"value":scene}]}
    })).unwrap())
}
fn fixture() -> (tempfile::TempDir, Project, Value) {
    let directory = tempfile::tempdir().unwrap();
    let project = Project::open(directory.path()).unwrap();
    project.create_scene("scene.json", "empty").unwrap();
    let asset = project
        .import_asset(include_bytes!("../../../test-assets/particles/atlas.png"))
        .unwrap();
    let observed = project.inspect("scene.json").unwrap();
    let mut scene: Value =
        serde_json::from_slice(&fs::read(directory.path().join("scene.json")).unwrap()).unwrap();
    scene["entities"][ACTOR] = json!({"label":"Static actor","parent":null,"components":{
        "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
        "engine.sprite@1":{"texture":asset["asset_id"]}
    }});
    apply(&project, &observed, scene, "create-static").unwrap();
    let candidate = json!({"frames":{"left":{"uv_rect":[0,0,0.5,1]},"right":{"uv_rect":[0.5,0,1,1],"flip_x":true}},
        "clips":{"idle":{"looped":true,"frames":[{"frame":"left","duration_ticks":4},{"frame":"right","duration_ticks":4,"marker":"step"}]}},
        "initial_clip":"idle"});
    (directory, project, candidate)
}
fn preview(project: &Project, candidate: Value) -> Value {
    let observed = project.inspect("scene.json").unwrap();
    json!({"action":"preview","scene":"scene.json","entity":ACTOR,"candidate":candidate,"ticks":5,
        "document_revision":observed["document_revision"],"validation_catalog":observed["validation_catalog"]})
}

#[test]
fn static_sprite_candidate_preview_is_read_only_and_transports_agree() {
    let (directory, project, candidate) = fixture();
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    let inspected = project
        .sprites(serde_json::from_value(json!({"action":"inspect","scene":"scene.json"})).unwrap())
        .unwrap();
    assert!(inspected["sprites"][0]["component"].is_null());
    let request = preview(&project, candidate);
    let expected = project
        .sprites(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    assert_eq!(expected["preview"]["frame"], "right");
    let sampled = &expected["preview"]["scene"]["entities"][ACTOR]["components"];
    assert_eq!(
        sampled["engine.sprite@1"]["uv_rect"],
        json!([0.5, 0., 1., 1.])
    );
    assert!(sampled.get(SPRITE_ANIMATION).is_none());
    assert!(sampled.get("engine.sprite_animation_state@1").is_none());
    assert_eq!(
        expected["candidate_component"][SPRITE_ANIMATION]["initial_clip"],
        "idle"
    );
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );

    let mut mcp = engine_cli::mcp::McpAdapter::new(directory.path(), directory.path()).unwrap();
    mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let reply = mcp.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"engine_sprites","arguments":{"request":request}}})).unwrap();
    assert_eq!(reply["result"]["structuredContent"]["result"], expected);
    let path = directory.path().join("request.json");
    fs::write(&path, serde_json::to_vec(&request).unwrap()).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["sprites", "--project"])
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
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["result"], expected);
}

#[test]
fn source_catalog_bounds_and_candidate_guards_are_enforced() {
    let (directory, project, candidate) = fixture();
    let request = preview(&project, candidate);
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    for (field, value) in [
        ("document_revision", json!("stale")),
        ("validation_catalog", json!("stale")),
        ("ticks", json!(601)),
        ("clip", json!("missing")),
    ] {
        let mut invalid = request.clone();
        invalid[field] = value;
        assert!(
            project
                .sprites(serde_json::from_value(invalid).unwrap())
                .is_err()
        );
    }
    let mut invalid = request.clone();
    invalid["candidate"]["clips"]["idle"]["frames"][0]["frame"] = json!("missing");
    assert!(
        project
            .sprites(serde_json::from_value(invalid).unwrap())
            .is_err()
    );
    let mut missing_guard = request.clone();
    missing_guard
        .as_object_mut()
        .unwrap()
        .remove("document_revision");
    assert!(serde_json::from_value::<engine_cli::sprites::SpritesRequest>(missing_guard).is_err());
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
    let observed = project.inspect("scene.json").unwrap();
    let mut source: Value = serde_json::from_slice(&before).unwrap();
    source["label"] = json!("External author");
    apply(&project, &observed, source, "external-edit").unwrap();
    assert_eq!(
        project
            .sprites(serde_json::from_value(request).unwrap())
            .unwrap_err()
            .code,
        "sprites_conflict"
    );
}

#[test]
fn sprite_inspection_does_not_recover_pending_transactions() {
    let (directory, project, _) = fixture();
    let pending = directory.path().join(".engine/transactions/pending.json");
    fs::create_dir_all(pending.parent().unwrap()).unwrap();
    fs::write(&pending, b"retained uncertain decision").unwrap();
    assert_eq!(
        project
            .sprites(
                serde_json::from_value(json!({"action":"inspect","scene":"scene.json"})).unwrap()
            )
            .unwrap_err()
            .code,
        "pending_recovery"
    );
    assert_eq!(fs::read(pending).unwrap(), b"retained uncertain decision");
}
