//! Animated map authoring uses the same complete projection transaction as tiles.
use super::*;

fn animated_candidate(mut candidate: Value) -> Value {
    candidate["tileset"]["frame_animations"] = json!([{
        "base_frame":0,
        "clip":{"looped":true,"frames":[
            {"frame":0,"duration_ticks":2},
            {"frame":2,"duration_ticks":3}
        ]}
    }]);
    candidate
}

fn preview_request(project: &Project, candidate: Value, ticks: u32) -> Value {
    let mut request = prepare(project, Some(candidate), json!([]));
    request.as_object_mut().unwrap().remove("edits");
    request["action"] = json!("preview");
    request["ticks"] = json!(ticks);
    request
}

#[test]
fn animated_preview_transports_preserve_source_and_original_publication_guards() {
    let (directory, project, candidate) = fixture();
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    let request = preview_request(&project, animated_candidate(candidate), 2);
    let expected = project
        .tiles(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    assert_eq!(expected["read_only"], true);
    assert_eq!(expected["document_revision"], request["document_revision"]);
    assert_eq!(
        expected["validation_catalog"],
        request["validation_catalog"]
    );
    assert_eq!(expected["preview"]["cells"][8]["base_frame"], 0);
    assert_eq!(expected["preview"]["cells"][8]["frame"], 2);
    assert_eq!(expected["preview"]["state"]["position_ticks"], 2);
    assert_eq!(expected["resolved_cells"][8]["frame"], 0);
    assert_eq!(
        expected["candidate_components"]["engine.tilemap@1"]["tiles"][8],
        0
    );
    let detached = &expected["preview"]["scene"]["entities"][MAP]["components"];
    assert_eq!(detached["engine.tilemap@1"]["tiles"][8], 2);
    assert!(detached.get(LEVEL_MAP).is_none());
    assert!(detached.get("engine.tile_collider2d@1").is_none());
    assert!(detached.get("engine.rigid_body2d@1").is_none());
    assert_eq!(http(directory.path(), &request)["result"], expected);
    let mut mcp = engine_cli::mcp::McpAdapter::new(directory.path(), directory.path()).unwrap();
    mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let reply = mcp.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"engine_tiles","arguments":{"request":request}}})).unwrap();
    assert_eq!(reply["result"]["structuredContent"]["result"], expected);
    let path = directory.path().join("animated-preview.json");
    fs::write(&path, serde_json::to_vec(&request).unwrap()).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["tiles", "--project"])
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
        "animated-map",
    )
    .unwrap();
    assert_eq!(
        apply(
            &project,
            &expected,
            expected["operations"].clone(),
            "animated-map"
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
    let inspected = project
        .tiles(
            serde_json::from_value(json!({"action":"inspect","scene":"scene.json","map":MAP}))
                .unwrap(),
        )
        .unwrap();
    assert_eq!(inspected["maps"][0]["animation_cells"][8]["frame"], 0);
    assert_eq!(inspected["maps"][0]["summary"]["solid_cells"], 4);
    project
        .undo(
            "scene.json",
            receipt["transaction_id"].as_str().unwrap(),
            "undo-animated-map".into(),
        )
        .unwrap();
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
}

#[test]
fn animation_only_edits_report_relevant_visual_cells_without_collision_changes() {
    let (_directory, project, candidate) = fixture();
    let initial = project
        .tiles(
            serde_json::from_value(prepare(&project, Some(candidate.clone()), json!([]))).unwrap(),
        )
        .unwrap();
    apply(
        &project,
        &initial,
        initial["operations"].clone(),
        "static-map",
    )
    .unwrap();
    let animated = project
        .tiles(
            serde_json::from_value(prepare(
                &project,
                Some(animated_candidate(candidate.clone())),
                json!([]),
            ))
            .unwrap(),
        )
        .unwrap();
    assert_eq!(animated["changes"]["source_cells"], 4);
    assert_eq!(animated["changes"]["visual_cells"], 4);
    assert_eq!(animated["changes"]["solid_cells"], 0);
    // A valid but unplaced animation changes source operations, not cell evidence.
    let mut dormant = candidate;
    dormant["tileset"]["frame_animations"] = json!([{
        "base_frame":3,"clip":{"looped":true,"frames":[
            {"frame":3,"duration_ticks":2},{"frame":2,"duration_ticks":3}
        ]}
    }]);
    let prepared = project
        .tiles(serde_json::from_value(prepare(&project, Some(dormant), json!([]))).unwrap())
        .unwrap();
    assert_eq!(prepared["changes"]["changed_cells"], 0);
    assert!(!prepared["operations"].as_array().unwrap().is_empty());
}

#[test]
fn preview_rejects_invalid_dormant_steps_bounds_and_catalog_without_writing() {
    let (directory, project, candidate) = fixture();
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    let request = preview_request(&project, animated_candidate(candidate), 2);
    let mut too_long = request.clone();
    too_long["ticks"] = json!(601);
    assert_eq!(
        project
            .tiles(serde_json::from_value(too_long).unwrap())
            .unwrap_err()
            .code,
        "tiles_invalid"
    );
    let mut bad_step = request.clone();
    bad_step["candidate"]["tileset"]["frame_animations"][0]["base_frame"] = json!(3);
    bad_step["candidate"]["tileset"]["frame_animations"][0]["clip"]["frames"][0]["frame"] =
        json!(3);
    bad_step["candidate"]["tileset"]["frame_animations"][0]["clip"]["frames"][1]["frame"] =
        json!(4);
    assert_eq!(
        project
            .tiles(serde_json::from_value(bad_step).unwrap())
            .unwrap_err()
            .code,
        "tiles_invalid"
    );
    let mut stale = request.clone();
    stale["validation_catalog"] = json!("0".repeat(64));
    assert_eq!(
        project
            .tiles(serde_json::from_value(stale).unwrap())
            .unwrap_err()
            .code,
        "tiles_conflict"
    );
    let mut unguarded = request;
    unguarded
        .as_object_mut()
        .unwrap()
        .remove("document_revision");
    assert!(serde_json::from_value::<engine_cli::tiles::TilesRequest>(unguarded).is_err());
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
}

#[test]
fn preview_respects_selected_application_policy_without_running_startup() {
    fn application() -> Result<engine_core::EngineBuilder, String> {
        let mut builder = engine_core::EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin)?;
        builder.add_startup_system(
            engine_core::SystemDescriptor::new("game.must_not_start"),
            |_, _| Err("Tile authoring must not start the game".into()),
        )?;
        builder
            .model_registry_mut()
            .register_scene_validator("game.tile_policy", |scene| {
                if scene.entities.values().any(|entity| {
                    entity.components.get(LEVEL_MAP).is_some_and(|map| {
                        map["tileset"]["frame_animations"]
                            .as_array()
                            .is_some_and(|clips| clips.len() > 1)
                    })
                }) {
                    vec![engine_model::Diagnostic::new(
                        "game.tile_policy",
                        "/entities",
                        "This game permits one tile animation per map",
                    )]
                } else {
                    vec![]
                }
            })?;
        Ok(builder)
    }
    engine_runtime::install_application(application).unwrap();
    let (_directory, project, candidate) = fixture();
    let mut candidate = animated_candidate(candidate);
    // This application deliberately installs only presentation features. Its
    // candidate has no fixed collision projection or dependency on physics.
    candidate["tileset"]["tiles"]["wall"]["solid"] = json!(false);
    assert!(
        project
            .tiles(serde_json::from_value(preview_request(&project, candidate.clone(), 2)).unwrap())
            .is_ok()
    );
    candidate["tileset"]["frame_animations"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "base_frame":1,"clip":{"frames":[{"frame":1,"duration_ticks":1}]}
        }));
    let error = project
        .tiles(serde_json::from_value(preview_request(&project, candidate, 2)).unwrap())
        .unwrap_err();
    assert_eq!(error.code, "tiles_unsupported");
    assert!(
        error.details["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "game.tile_policy")
    );
}
