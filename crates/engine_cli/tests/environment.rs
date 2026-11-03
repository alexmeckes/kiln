//! Public dependency/export proof. Fake player bytes establish packaging only;
//! actual environment rendering is checked by the browser fixture.
use engine_cli::project::Project;
use engine_model::{ENVIRONMENT_LIGHTING, LIGHTMAP, REFLECTION_PROBE};
use serde_json::{Value, json};
fn id(n: u32) -> String {
    format!("e7500000-0000-4000-8000-{n:012}")
}
fn apply(
    project: &Project,
    observed: &Value,
    request_id: &str,
    operations: Value,
) -> Result<Value, engine_cli::CliError> {
    project.apply("scene.json",serde_json::from_value(json!({"protocol_version":"1.0","request_id":request_id,"method":"project.apply","params":{"documents":{observed["document_id"].as_str().unwrap():observed["document_revision"]},"validation_catalog":observed["validation_catalog"],"operations":operations}})).unwrap())
}
#[test]
fn image_dependencies_ship_even_for_dormant_probes_and_missing_assets_reject_atomically() {
    let dir = tempfile::tempdir().unwrap();
    let project = Project::open(dir.path()).unwrap();
    project.create_scene("scene.json", "empty").unwrap();
    let assets = [
        include_bytes!("../../../test-assets/environment/warm.png").as_slice(),
        include_bytes!("../../../test-assets/environment/cool.png").as_slice(),
        include_bytes!("../../../test-assets/environment/baked.png").as_slice(),
    ]
    .map(|bytes| {
        project.import_asset(bytes).unwrap()["asset_id"]
            .as_str()
            .unwrap()
            .to_owned()
    });
    let observed = project.inspect("scene.json").unwrap();
    let pose = json!({"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]});
    let components = [
        json!({ENVIRONMENT_LIGHTING:{"texture":assets[0]}}),
        json!({"engine.transform3d@1":pose,REFLECTION_PROBE:{"texture":assets[1],"enabled":false}}),
        json!({"engine.transform3d@1":pose,"engine.shape@1":{"kind":"box","color":[1,1,1]},LIGHTMAP:{"texture":assets[2]}}),
    ];
    let operations:Vec<_>=components.into_iter().enumerate().map(|(i,c)|json!({"op":"entity.create","document_id":observed["document_id"],"entity_id":id(i as u32+1),"entity":{"label":"Lighting fixture","parent":null,"components":c}})).collect();
    apply(&project, &observed, "create", json!(operations)).unwrap();
    let current = project.inspect("scene.json").unwrap();
    let before = std::fs::read(dir.path().join("scene.json")).unwrap();
    let missing=apply(&project,&current,"missing",json!([{"op":"component.set","document_id":current["document_id"],"entity_id":id(1),"component":ENVIRONMENT_LIGHTING,"pointer":"/texture","expected":assets[0],"value":"f".repeat(64)}])).unwrap_err();
    assert_eq!(missing.code, "asset_not_found");
    assert_eq!(
        before,
        std::fs::read(dir.path().join("scene.json")).unwrap()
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
    let output = dir.path().join("export");
    let exported = project.export("scene.json", web.path(), &output).unwrap();
    let ids = exported["manifest"]["assets"].as_array().unwrap();
    for asset in assets {
        assert!(ids.contains(&json!(asset)));
        assert!(output.join("assets").join(asset).is_file());
    }
}
