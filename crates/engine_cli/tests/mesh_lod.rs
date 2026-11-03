#[allow(dead_code)]
#[path = "../../engine_assets/examples/support/simplification.rs"]
mod fixture;
use engine_cli::{character::CharacterRequest, project::Project};
use serde_json::json;
#[test]
fn public_simplification_and_guarded_lod_publication_validate_dormant_assets() {
    let root = tempfile::tempdir().unwrap();
    let project = Project::open(root.path()).unwrap();
    project.create_scene("scene.json", "empty").unwrap();
    let original = project.import_asset(&fixture::grid()).unwrap();
    let source = original["asset_id"].as_str().unwrap();
    let before = std::fs::read(root.path().join("scene.json")).unwrap();
    let prepared = project
        .character(CharacterRequest::SimplifyMesh {
            asset_id: source.into(),
            node: 0,
            primitive: 0,
            options: engine_assets::simplify::SimplifyOptions {
                target_triangles: 64,
                max_error: 2.,
            },
        })
        .unwrap();
    assert_eq!(prepared["read_only"], true);
    assert_eq!(
        before,
        std::fs::read(root.path().join("scene.json")).unwrap()
    );
    let text = prepared["glb_hex"].as_str().unwrap();
    let bytes: Vec<u8> = (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect();
    let imported = project.import_asset(&bytes).unwrap();
    assert_eq!(imported["asset_id"], prepared["asset_id"]);
    let observed = project.inspect("scene.json").unwrap();
    let entity = "e7430000-0000-4000-8000-000000000001";
    let request = json!({"request_id":"mesh-lod-publish","document_revision":observed["document_revision"],"validation_catalog":observed["validation_catalog"],"operations":[{"op":"entity.create","document_id":observed["document_id"],"entity_id":entity,"entity":{"label":"Mesh detail fixture","parent":null,"components":{"engine.transform3d@1":engine_core::Transform::default(),"engine.mesh@1":{"asset":imported["asset_id"],"node_index":0},"engine.mesh_lod@1":{"levels":[{"asset":source,"node_index":0,"min_distance":0},{"asset":imported["asset_id"],"node_index":0,"min_distance":20}],"transition":0.25}}}}]});
    let request = json!({"protocol_version":"1.0","request_id":"mesh-lod-publish","method":"project.apply","params":{"documents":{observed["document_id"].as_str().unwrap():observed["document_revision"]},"validation_catalog":observed["validation_catalog"],"operations":request["operations"]}});
    project
        .apply("scene.json", serde_json::from_value(request).unwrap())
        .unwrap();
    let current = project.inspect("scene.json").unwrap();
    assert!(current["scene"]["entities"][entity]["components"]["engine.mesh_lod@1"].is_object());
    let before = std::fs::read(root.path().join("scene.json")).unwrap();
    let invalid = json!({"protocol_version":"1.0","request_id":"mesh-lod-invalid","method":"project.apply","params":{"documents":{current["document_id"].as_str().unwrap():current["document_revision"]},"validation_catalog":current["validation_catalog"],"operations":[{"op":"component.set","document_id":current["document_id"],"entity_id":entity,"component":"engine.mesh_lod@1","pointer":"/levels/0/node_index","expected":0,"value":999}]}});
    assert!(
        project
            .apply("scene.json", serde_json::from_value(invalid).unwrap())
            .is_err()
    );
    assert_eq!(
        before,
        std::fs::read(root.path().join("scene.json")).unwrap()
    );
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
    let output = root.path().join("export");
    let exported = project.export("scene.json", web.path(), &output).unwrap();
    for asset in [source, imported["asset_id"].as_str().unwrap()] {
        assert!(
            exported["manifest"]["assets"]
                .as_array()
                .unwrap()
                .contains(&json!(asset))
        );
        assert!(output.join("assets").join(asset).is_file());
    }
}
