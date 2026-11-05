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

#[test]
fn prepare_with_pixel_scale_sets_the_field_and_keeps_the_authored_size() {
    let (directory, project, _) = fixture();
    let observed = project.inspect("scene.json").unwrap();
    let source: Value =
        serde_json::from_slice(&fs::read(directory.path().join("scene.json")).unwrap()).unwrap();
    let request = |pixel_scale: Value| {
        json!({"action":"prepare","scene":"scene.json","entity":ACTOR,
            "texture":source["entities"][ACTOR]["components"]["engine.sprite@1"]["texture"],
            "pixel_rect":[4,2,8,4],"size":[2,1],"pixel_scale":pixel_scale,
            "document_revision":observed["document_revision"],
            "validation_catalog":observed["validation_catalog"]})
    };
    let prepared = project
        .sprites(serde_json::from_value(request(json!(true))).unwrap())
        .unwrap();
    let sprite = &prepared["candidate_component"]["engine.sprite@1"];
    assert_eq!(sprite["pixel_scale"], json!(true));
    assert_eq!(sprite["size"], json!([2., 1.]));
    // Off is the default and is not serialized.
    let prepared = project
        .sprites(serde_json::from_value(request(json!(false))).unwrap())
        .unwrap();
    assert!(
        prepared["candidate_component"]["engine.sprite@1"]
            .get("pixel_scale")
            .is_none()
    );
}

#[test]
fn pixel_setup_preserves_style_and_original_guards_and_publishes_through_apply() {
    let (directory, project, _) = fixture();
    let observed = project.inspect("scene.json").unwrap();
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    let source: Value = serde_json::from_slice(&before).unwrap();
    let request = json!({"action":"prepare","scene":"scene.json","entity":ACTOR,
        "texture":source["entities"][ACTOR]["components"]["engine.sprite@1"]["texture"],
        "pixel_rect":[4,2,8,4],"size":[2,1],"anchor":[0.5,0],
        "document_revision":observed["document_revision"],"validation_catalog":observed["validation_catalog"]});
    let prepared = project
        .sprites(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    let sprite = &prepared["candidate_component"]["engine.sprite@1"];
    let width = prepared["texture"]["width"].as_f64().unwrap();
    let height = prepared["texture"]["height"].as_f64().unwrap();
    assert_eq!(
        sprite["uv_rect"],
        json!([4. / width, 2. / height, 12. / width, 6. / height])
    );
    assert_eq!(sprite["size"], json!([2., 1.]));
    assert_eq!(sprite["anchor"], json!([0.5, 0.]));
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
    assert_eq!(prepared["document_revision"], observed["document_revision"]);
    // MCP and CLI consume the same typed request and return exact candidates.
    let mut mcp = engine_cli::mcp::McpAdapter::new(directory.path(), directory.path()).unwrap();
    mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let reply = mcp.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"engine_sprites","arguments":{"request":request}}})).unwrap();
    assert_eq!(reply["result"]["structuredContent"]["result"], prepared);
    let path = directory.path().join("prepare.json");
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
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["result"],
        prepared
    );
    let publish = json!({"protocol_version":"1.0","request_id":"pixel-setup","method":"project.apply","params":{
        "documents":{observed["document_id"].as_str().unwrap():prepared["document_revision"]},
        "validation_catalog":prepared["validation_catalog"],"operations":prepared["operations"]}});
    let receipt = project
        .apply(
            "scene.json",
            serde_json::from_value(publish.clone()).unwrap(),
        )
        .unwrap();
    assert_eq!(
        project
            .apply("scene.json", serde_json::from_value(publish).unwrap())
            .unwrap(),
        receipt
    );
    assert_eq!(
        project
            .sprites(serde_json::from_value(request).unwrap())
            .unwrap_err()
            .code,
        "sprites_conflict"
    );
}

#[test]
fn pixel_setup_rejects_bounds_wrong_assets_and_stale_catalog_without_writes() {
    let (directory, project, _) = fixture();
    let observed = project.inspect("scene.json").unwrap();
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    let source: Value = serde_json::from_slice(&before).unwrap();
    let request = json!({"action":"prepare","scene":"scene.json","entity":ACTOR,
        "texture":source["entities"][ACTOR]["components"]["engine.sprite@1"]["texture"],"pixel_rect":[0,0,1,1],
        "document_revision":observed["document_revision"],"validation_catalog":observed["validation_catalog"]});
    for (field, value) in [
        ("pixel_rect", json!([0, 0, 0, 1])),
        ("pixel_rect", json!([4294967295u32, 0, 2, 1])),
        ("pixel_rect", json!([0, 0, 4097, 1])),
        ("texture", json!("bad")),
        ("size", json!([-1, 2])),
        ("validation_catalog", json!("stale")),
        ("document_revision", json!("stale")),
    ] {
        let mut invalid = request.clone();
        invalid[field] = value;
        assert!(
            project
                .sprites(serde_json::from_value(invalid).unwrap())
                .is_err()
        );
    }
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
}

#[test]
fn weighted_skin_preparation_is_read_only_guarded_and_preserves_texture_dependency() {
    let (directory, project, _) = fixture();
    let observed = project.inspect("scene.json").unwrap();
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    let source: Value = serde_json::from_slice(&before).unwrap();
    let texture = source["entities"][ACTOR]["components"]["engine.sprite@1"]["texture"].clone();
    let vertex = |p, uv| json!({"position":p,"uv":uv,"joints":[0,0,0,0],"weights":[1,0,0,0]});
    let request = json!({"action":"prepare_skin","scene":"scene.json","entity":ACTOR,"bones":[ACTOR],"vertices":[vertex([0.,0.],[0.,1.]),vertex([1.,0.],[1.,1.]),vertex([0.,1.],[0.,0.])],"triangles":[[0,1,2]],"document_revision":observed["document_revision"],"validation_catalog":observed["validation_catalog"]});
    let prepared = project
        .sprites(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    assert_eq!(
        before,
        fs::read(directory.path().join("scene.json")).unwrap()
    );
    assert_eq!(
        prepared["candidate_component"][engine_core::SPRITE_SKIN2D]["bones"][0]["inverse_bind"],
        json!([[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]])
    );
    for key in ["document_revision", "validation_catalog"] {
        let mut stale = request.clone();
        stale[key] = json!("stale");
        assert_eq!(
            project
                .sprites(serde_json::from_value(stale).unwrap())
                .unwrap_err()
                .code,
            "sprites_conflict"
        );
    }
    let mut invalid = request.clone();
    invalid["vertices"][0]["weights"] = json!([2., 0., 0., 0.]);
    assert!(
        project
            .sprites(serde_json::from_value(invalid).unwrap())
            .is_err()
    );
    let publish = json!({"protocol_version":"1.0","request_id":"weighted-binding","method":"project.apply","params":{"documents":{observed["document_id"].as_str().unwrap():prepared["document_revision"]},"validation_catalog":prepared["validation_catalog"],"operations":prepared["operations"]}});
    let receipt = project
        .apply(
            "scene.json",
            serde_json::from_value(publish.clone()).unwrap(),
        )
        .unwrap();
    assert_eq!(
        project
            .apply("scene.json", serde_json::from_value(publish).unwrap())
            .unwrap(),
        receipt
    );
    assert_eq!(
        project
            .sprites(serde_json::from_value(request).unwrap())
            .unwrap_err()
            .code,
        "sprites_conflict"
    );
    let after: Value =
        serde_json::from_slice(&fs::read(directory.path().join("scene.json")).unwrap()).unwrap();
    assert_eq!(
        after["entities"][ACTOR]["components"]["engine.sprite@1"]["texture"],
        texture
    );
    let inspection = project
        .sprites(
            serde_json::from_value(json!({"action":"inspect","scene":"scene.json","entity":ACTOR}))
                .unwrap(),
        )
        .unwrap();
    assert!(!inspection["sprites"][0]["skin"].is_null());
    let web = tempfile::tempdir().unwrap();
    fs::create_dir(web.path().join("pkg")).unwrap();
    for name in [
        "player.html",
        "player.js",
        "player.css",
        "player-runtime.js",
        "renderer-recovery.js",
        "playtest-recorder.js",
        "playtest-panel.js",
        "playtest.css",
        "game-host.js",
        "controller-device.js",
        "game-host-audio.js",
        "audio-reverb.js",
        "audio-stretch.js",
        "game-host-ui.js",
        "game-host-ui-masks.js",
        "game-host-ui-stylized.js",
        "game-host-ui-images.js",
        "game-host-widgets.js",
        "desktop-storage.js",
        "progress-storage.js",
        "progress-panel.js",
        "progress-cloud.js",
        "progress-cloud-panel.js",
        "package.json",
        "pkg/engine_web.js",
    ] {
        fs::write(web.path().join(name), "fixture").unwrap();
    }
    fs::write(
        web.path().join("pkg/engine_web_bg.wasm"),
        b"\0asm\x01\0\0\0",
    )
    .unwrap();
    let output = directory.path().join("export");
    let exported = project.export("scene.json", web.path(), &output).unwrap();
    assert!(
        exported["manifest"]["assets"]
            .as_array()
            .unwrap()
            .contains(&texture)
    );
    assert_eq!(
        fs::read(output.join("assets").join(texture.as_str().unwrap())).unwrap(),
        include_bytes!("../../../test-assets/particles/atlas.png")
    );
}

#[test]
fn atlas_pack_is_read_only_then_imports_publishes_retries_and_exports() {
    let (directory, project, _) = fixture();
    let observed = project.inspect("scene.json").unwrap();
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    let scene: Value = serde_json::from_slice(&before).unwrap();
    let texture = scene["entities"][ACTOR]["components"]["engine.sprite@1"]["texture"].clone();
    let request = json!({"action":"pack","scene":"scene.json","request":{"entity":ACTOR,"frames":{"a":{"asset_id":texture},"b":{"asset_id":texture,"pivot":[0.5,0]}},"options":{"padding":2,"trim":true,"max_size":256,"pixels_per_unit":32},"clips":{"idle":{"looped":true,"frames":[{"frame":"a","duration_ticks":2},{"frame":"b","duration_ticks":3}]}},"initial_clip":"idle","document_revision":observed["document_revision"],"validation_catalog":observed["validation_catalog"]}});
    let prepared = project
        .sprites(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    assert_eq!(prepared["read_only"], true);
    assert_eq!(
        project
            .sprites(serde_json::from_value(request.clone()).unwrap())
            .unwrap(),
        prepared
    );
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
    let id = prepared["atlas"]["asset_id"].as_str().unwrap();
    assert!(
        project.asset_bytes(id).is_err(),
        "Preparation must not import its output"
    );
    let hex = prepared["atlas"]["png_hex"].as_str().unwrap();
    let bytes: Vec<_> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect();
    assert_eq!(project.import_asset(&bytes).unwrap()["asset_id"], id);
    let publish = json!({"protocol_version":"1.0","request_id":"publish-atlas","method":"project.apply","params":{"documents":{prepared["document_id"].as_str().unwrap():prepared["document_revision"]},"validation_catalog":prepared["validation_catalog"],"operations":prepared["operations"]}});
    let receipt = project
        .apply(
            "scene.json",
            serde_json::from_value(publish.clone()).unwrap(),
        )
        .unwrap();
    assert_eq!(
        project
            .apply(
                "scene.json",
                serde_json::from_value(publish.clone()).unwrap()
            )
            .unwrap(),
        receipt
    );
    let mut stale = publish;
    stale["request_id"] = json!("stale-atlas");
    assert!(
        project
            .apply("scene.json", serde_json::from_value(stale).unwrap())
            .is_err()
    );
    assert!(
        project
            .sprites(serde_json::from_value(request).unwrap())
            .is_err()
    );
    let observed = project.inspect("scene.json").unwrap();
    let preview=project.sprites(serde_json::from_value(json!({"action":"preview","scene":"scene.json","entity":ACTOR,"ticks":3,"document_revision":observed["document_revision"],"validation_catalog":observed["validation_catalog"]})).unwrap()).unwrap();
    assert_eq!(preview["preview"]["frame"], "b");
    let web = tempfile::tempdir().unwrap();
    fs::create_dir(web.path().join("pkg")).unwrap();
    for name in [
        "player.html",
        "player.js",
        "player.css",
        "player-runtime.js",
        "renderer-recovery.js",
        "playtest-recorder.js",
        "playtest-panel.js",
        "playtest.css",
        "game-host.js",
        "controller-device.js",
        "game-host-audio.js",
        "audio-reverb.js",
        "audio-stretch.js",
        "game-host-ui.js",
        "game-host-ui-masks.js",
        "game-host-ui-stylized.js",
        "game-host-ui-images.js",
        "game-host-widgets.js",
        "desktop-storage.js",
        "progress-storage.js",
        "progress-panel.js",
        "progress-cloud.js",
        "progress-cloud-panel.js",
        "package.json",
        "pkg/engine_web.js",
    ] {
        fs::write(web.path().join(name), "fixture").unwrap();
    }
    fs::write(
        web.path().join("pkg/engine_web_bg.wasm"),
        b"\0asm\x01\0\0\0",
    )
    .unwrap();
    let output = directory.path().join("atlas-export");
    let exported = project.export("scene.json", web.path(), &output).unwrap();
    assert!(
        exported["manifest"]["assets"]
            .as_array()
            .unwrap()
            .contains(&json!(id))
    );
    assert!(
        !exported["manifest"]["assets"]
            .as_array()
            .unwrap()
            .contains(&texture)
    );
    assert_eq!(fs::read(output.join("assets").join(id)).unwrap(), bytes);
}

#[test]
fn automatic_rig_is_guarded_read_only_and_applies_as_one_complete_candidate() {
    let (directory, project, _) = fixture();
    let observed = project.inspect("scene.json").unwrap();
    let request = json!({"action":"auto_rig","scene":"scene.json","request":{"entity":ACTOR,"options":{"cells":[2,2],"joints":2,"axis":[0,1]},"document_revision":observed["document_revision"],"validation_catalog":observed["validation_catalog"]}});
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    let result = project
        .sprites(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    assert_eq!(
        result,
        project
            .sprites(serde_json::from_value(request.clone()).unwrap())
            .unwrap()
    );
    assert_eq!(result["review_required"], true);
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
    for field in ["document_revision", "validation_catalog"] {
        let mut stale = request.clone();
        stale["request"][field] = json!("stale");
        assert_eq!(
            project
                .sprites(serde_json::from_value(stale).unwrap())
                .unwrap_err()
                .code,
            "sprites_conflict"
        );
    }
    let payload = json!({"protocol_version":"1.0","request_id":"auto-rig-publish","method":"project.apply","params":{"documents":{observed["document_id"].as_str().unwrap():observed["document_revision"]},"validation_catalog":observed["validation_catalog"],"operations":result["operations"]}});
    let applied = project
        .apply(
            "scene.json",
            serde_json::from_value(payload.clone()).unwrap(),
        )
        .unwrap();
    assert_eq!(
        applied,
        project
            .apply(
                "scene.json",
                serde_json::from_value(payload.clone()).unwrap()
            )
            .unwrap()
    );
    assert_eq!(
        project
            .sprites(serde_json::from_value(request.clone()).unwrap())
            .unwrap_err()
            .code,
        "sprites_conflict"
    );
    let after = project.inspect("scene.json").unwrap();
    let mut existing = request;
    existing["request"]["document_revision"] = after["document_revision"].clone();
    assert!(
        project
            .sprites(serde_json::from_value(existing).unwrap())
            .unwrap_err()
            .message
            .contains("static sprite")
    );
    let scene: engine_model::Scene =
        serde_json::from_slice(&fs::read(directory.path().join("scene.json")).unwrap()).unwrap();
    assert!(
        scene.entities[ACTOR]
            .components
            .contains_key(engine_core::SPRITE_SKIN2D)
    );
    let mut runtime = engine_runtime::Simulation::new(scene, 9).unwrap();
    runtime.step(Default::default()).unwrap();
    let checkpoint = runtime.try_checkpoint().unwrap();
    runtime.step(Default::default()).unwrap();
    let expected = runtime.try_snapshot().unwrap();
    runtime.restore(checkpoint).unwrap();
    runtime.step(Default::default()).unwrap();
    assert_eq!(runtime.try_snapshot().unwrap(), expected);
}

#[test]
fn hidden_ui_images_export_as_declared_assets_with_the_image_host_module() {
    hidden_ui_export(false);
}

#[test]
fn offscreen_collection_images_export_as_declared_assets() {
    hidden_ui_export(true);
}

fn hidden_ui_export(collection: bool) {
    let (directory, project, _) = fixture();
    let observed = project.inspect("scene.json").unwrap();
    let mut scene: Value =
        serde_json::from_slice(&fs::read(directory.path().join("scene.json")).unwrap()).unwrap();
    let texture = scene["entities"][ACTOR]["components"]["engine.sprite@1"]["texture"].clone();
    scene["entities"][ACTOR]["components"] = json!({
        "engine.ui@1":{"visible":false,"rect":[0,0,300,100]},
        "engine.ui_image@1":{"texture":texture,"size":[128,32],"source":[0,0,128,32],"insets":[4,4,4,4]}
    });
    if collection {
        scene["entities"][ACTOR]["components"] = json!({
            "engine.ui@1":{"visible":false,"rect":[0,0,160,16]},
            "engine.ui_widget@1":{"control":{"kind":"collection","collection":{
                "items":[{"id":"first","label":"First"},{"id":"last","label":"Last"}],"columns":1,"row_height":32,"max_selected":1,
                "presentation":{"items":{"last":{"image":{"texture":texture,"size":[128,32],"source":[0,0,128,32]}}}}
            }}}
        });
    }
    apply(&project, &observed, scene, "ui-image-fixture").unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::create_dir(web.path().join("pkg")).unwrap();
    for name in [
        "player.html",
        "player.js",
        "player.css",
        "player-runtime.js",
        "renderer-recovery.js",
        "playtest-recorder.js",
        "playtest-panel.js",
        "playtest.css",
        "game-host.js",
        "controller-device.js",
        "game-host-audio.js",
        "audio-reverb.js",
        "audio-stretch.js",
        "game-host-ui.js",
        "game-host-ui-masks.js",
        "game-host-ui-stylized.js",
        "game-host-ui-images.js",
        "game-host-widgets.js",
        "desktop-storage.js",
        "progress-storage.js",
        "progress-panel.js",
        "progress-cloud.js",
        "progress-cloud-panel.js",
        "package.json",
        "pkg/engine_web.js",
    ] {
        fs::write(web.path().join(name), "fixture").unwrap();
    }
    fs::write(
        web.path().join("pkg/engine_web_bg.wasm"),
        b"\0asm\x01\0\0\0",
    )
    .unwrap();
    let output = directory.path().join("export-ui");
    let exported = project.export("scene.json", web.path(), &output).unwrap();
    assert!(
        exported["manifest"]["assets"]
            .as_array()
            .unwrap()
            .contains(&texture)
    );
    assert!(output.join("game-host-ui-images.js").is_file());
    assert_eq!(
        fs::read(output.join("assets").join(texture.as_str().unwrap())).unwrap(),
        include_bytes!("../../../test-assets/particles/atlas.png")
    );
}
