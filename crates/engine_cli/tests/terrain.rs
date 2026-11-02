use engine_cli::project::Project;
use engine_model::{TerrainDefinition, TerrainLayer};
use serde_json::{Value, json};
const ID: &str = "e7400000-0000-4000-8000-000000000001";
fn source() -> TerrainDefinition {
    TerrainDefinition {
        holes: vec![],
        lod_transition: 0.,
        samples: [5, 5],
        size: [4., 4.],
        heights: vec![0.; 25],
        layers: vec![TerrainLayer {
            texture: None,
            color: [0.2, 0.7, 0.1],
            roughness: 0.8,
            metallic: 0.,
        }],
        weights: vec![],
        lod_distances: vec![10., 20.],
    }
}
fn request(observed: &Value, id: &str, operations: Value) -> Value {
    serde_json::from_value(json!({"protocol_version":"1.0","request_id":id,"method":"project.apply","params":{"documents":{observed["document_id"].as_str().unwrap():observed["document_revision"]},"validation_catalog":observed["validation_catalog"],"operations":operations}})).unwrap()
}
#[test]
fn terrain_public_apply_keeps_original_guards_and_atomic_geometry_ownership() {
    let dir = tempfile::tempdir().unwrap();
    let project = Project::open(dir.path()).unwrap();
    project.create_scene("scene.json", "empty").unwrap();
    let before = project.inspect("scene.json").unwrap();
    let create = request(
        &before,
        "terrain-create",
        json!([{"op":"entity.create","document_id":before["document_id"],"entity_id":ID,"entity":{"label":"Terrain","parent":null,"components":{"engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},"engine.terrain@1":source()}}}]),
    );
    let published = project
        .apply(
            "scene.json",
            serde_json::from_value(create.clone()).unwrap(),
        )
        .unwrap();
    assert_eq!(
        published,
        project
            .apply("scene.json", serde_json::from_value(create).unwrap())
            .unwrap()
    );
    let stale = request(
        &before,
        "terrain-stale",
        json!([{"op":"component.add","document_id":before["document_id"],"entity_id":ID,"component":"engine.shape@1","value":{"kind":"box","color":[1,1,1]}}]),
    );
    assert!(
        project
            .apply("scene.json", serde_json::from_value(stale).unwrap())
            .is_err()
    );
    let current = project.inspect("scene.json").unwrap();
    let bytes = std::fs::read(dir.path().join("scene.json")).unwrap();
    let invalid = request(
        &current,
        "terrain-invalid",
        json!([{"op":"component.add","document_id":current["document_id"],"entity_id":ID,"component":"engine.shape@1","value":{"kind":"box","color":[1,1,1]}}]),
    );
    assert!(
        project
            .apply("scene.json", serde_json::from_value(invalid).unwrap())
            .is_err()
    );
    assert_eq!(bytes, std::fs::read(dir.path().join("scene.json")).unwrap());
}
#[test]
fn immutable_terrain_pages_validate_dormant_dependencies_and_scenario_admission() {
    use engine_features::terrain::stream::*;
    let directory = tempfile::tempdir().unwrap();
    let p = Project::open(directory.path()).unwrap();
    p.create_scene("scene.json", "empty").unwrap();
    let bytes = serde_json::to_vec(&TerrainPage::from_source(&source())).unwrap();
    let asset = p.import_asset(&bytes).unwrap();
    assert_eq!(asset["kind"], "terrain_page");
    let dormant = p.import_asset(&[bytes.as_slice(), b" "].concat()).unwrap();
    let s = TerrainStream {
        samples: [5, 5],
        size: [4., 4.],
        layers: source().layers,
        lod_distances: vec![10., 20.],
        lod_transition: 0.25,
        pages: std::collections::BTreeMap::from([
            ("0,0".into(), asset["asset_id"].as_str().unwrap().into()),
            ("2,0".into(), dormant["asset_id"].as_str().unwrap().into()),
        ]),
        origin: [0.; 3],
        focus: None,
        initial_center: [0, 0],
        load_radius: 0,
        keep_radius: 0,
        max_resident: 1,
        physics: true,
    };
    let observed = p.inspect("scene.json").unwrap();
    let req = request(
        &observed,
        "terrain-pages",
        json!([{"op":"entity.create","document_id":observed["document_id"],"entity_id":ID,"entity":{"label":"Stream","parent":null,"components":{"engine.transform3d@1":engine_core::Transform::default(),TERRAIN_STREAM:s}}}]),
    );
    p.apply("scene.json", serde_json::from_value(req).unwrap())
        .unwrap();
    let generated = terrain_chunk_id(ID, [0, 0]).unwrap();
    let result=p.scenario(serde_json::from_value(json!({"path":"scene.json","ticks":3,"checkpoint_at":1,"assertions":[{"path":format!("/scene/entities/{generated}"),"op":"exists"}]})).unwrap()).unwrap();
    assert_eq!(result["passed"], true, "{result}");
    let observed = p.inspect("scene.json").unwrap();
    let scene: engine_model::Scene = serde_json::from_value(observed["scene"].clone()).unwrap();
    let refs = engine_runtime::application_registry()
        .unwrap()
        .entity_asset_references(&scene.entities[ID])
        .unwrap();
    assert!(
        refs.iter()
            .any(|r| r.kind == engine_model::AssetKind::TerrainPage
                && r.asset_id == dormant["asset_id"].as_str().unwrap())
    );
    // Package membership proof; dummy player bytes do not claim browser execution.
    let web = tempfile::tempdir().unwrap();
    std::fs::create_dir(web.path().join("pkg")).unwrap();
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
        std::fs::write(web.path().join(name), "fixture").unwrap();
    }
    std::fs::write(
        web.path().join("pkg/engine_web_bg.wasm"),
        b"\0asm\x01\0\0\0",
    )
    .unwrap();
    let output = directory.path().join("export");
    let exported = p.export("scene.json", web.path(), &output).unwrap();
    for entry in [&asset, &dormant] {
        let id = entry["asset_id"].as_str().unwrap();
        assert!(
            exported["manifest"]["assets"]
                .as_array()
                .unwrap()
                .contains(&json!(id))
        );
        assert!(output.join("assets").join(id).is_file());
    }
    let before = std::fs::read(directory.path().join("scene.json")).unwrap();
    let mut wrong = s;
    wrong.samples = [9, 9];
    let req = request(
        &observed,
        "terrain-wrong-page",
        json!([{"op":"component.set","document_id":observed["document_id"],"entity_id":ID,"component":TERRAIN_STREAM,"pointer":"/samples","expected":[5,5],"value":wrong.samples}]),
    );
    assert!(
        p.apply("scene.json", serde_json::from_value(req).unwrap())
            .is_err()
    );
    assert_eq!(
        before,
        std::fs::read(directory.path().join("scene.json")).unwrap()
    );
}
