use engine_cli::project::{Project, asset_format};
use serde_json::json;
#[test]
fn stream_import_requires_complete_validated_dependencies() {
    let dir = tempfile::tempdir().unwrap();
    let project = Project::open(dir.path()).unwrap();
    let flac = include_bytes!("../../../scripts/fixtures/audio-stream/tone.flac");
    assert_eq!(asset_format(flac).unwrap(), ("flac", "audio/flac"));
    let imported = project.import_asset(flac).unwrap();
    let id = imported["asset_id"].as_str().unwrap();
    let source = json!({"format":"engine-audio-stream","version":1,"sample_rate":24000,"channels":1,
        "segments":[{"asset":id,"frames":24000},{"asset":id,"frames":24000}]});
    let report = project
        .import_asset(&serde_json::to_vec(&source).unwrap())
        .unwrap();
    assert_eq!(report["kind"], "audio");
    let stream_id = report["asset_id"].as_str().unwrap();
    assert_eq!(
        asset_format(&project.asset_bytes(stream_id).unwrap())
            .unwrap()
            .0,
        "audio"
    );
    let mut wrong = source.clone();
    wrong["segments"][1]["frames"] = json!(23999);
    assert_eq!(
        project
            .import_asset(&serde_json::to_vec(&wrong).unwrap())
            .unwrap_err()
            .code,
        "invalid_audio"
    );
    let mut missing = source.clone();
    missing["segments"][0]["asset"] = json!("f".repeat(64));
    assert!(
        project
            .import_asset(&serde_json::to_vec(&missing).unwrap())
            .is_err()
    );
    let mut nested = source;
    nested["segments"][0]["asset"] = json!(stream_id);
    assert_eq!(
        project
            .import_asset(&serde_json::to_vec(&nested).unwrap())
            .unwrap_err()
            .code,
        "invalid_audio"
    );
}

fn fake_web(root: &std::path::Path) {
    std::fs::create_dir_all(root.join("pkg")).unwrap();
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
        std::fs::write(root.join(name), "fixture").unwrap();
    }
    std::fs::write(root.join("pkg/engine_web_bg.wasm"), b"\0asm\x01\0\0\0").unwrap();
}

#[test]
fn stream_export_includes_all_segments_and_rejects_missing_dormant_data() {
    let dir = tempfile::tempdir().unwrap();
    let project = Project::open(dir.path()).unwrap();
    let first = project
        .import_asset(include_bytes!(
            "../../../scripts/fixtures/audio-stream/tone.flac"
        ))
        .unwrap();
    let second = project
        .import_asset(include_bytes!(
            "../../../scripts/fixtures/audio-stream/tone-1.flac"
        ))
        .unwrap();
    let stream = json!({"format":"engine-audio-stream","version":1,"sample_rate":24000,"channels":1,
        "segments":[{"asset":first["asset_id"],"frames":24000},{"asset":second["asset_id"],"frames":24000}]});
    let stream = project
        .import_asset(&serde_json::to_vec(&stream).unwrap())
        .unwrap();
    let observed = project.create_scene("main.scene.json", "empty").unwrap();
    project.apply("main.scene.json", serde_json::from_value(json!({
        "protocol_version":"1.0","request_id":"stream","method":"project.apply","params":{
            "documents":{observed["document_id"].as_str().unwrap():observed["document_revision"]},
            "validation_catalog":engine_cli::store::catalog_revision(),"operations":[{
                "op":"entity.create","document_id":observed["document_id"],"entity_id":"ad000000-0000-4000-8000-000000000001",
                "entity":{"label":"Dormant stream","parent":null,"components":{
                    "engine.audio_mixer@1":{"buses":{"master":{}},"cues":{"dormant":{"bus":"master","variants":[{"asset":stream["asset_id"],"duration_ticks":120}]}}}
                }}
            }]
        }
    })).unwrap()).unwrap();
    let web = tempfile::tempdir().unwrap();
    fake_web(web.path());
    let exported = project
        .export("main.scene.json", web.path(), &dir.path().join("export"))
        .unwrap();
    let assets = exported["manifest"]["assets"].as_array().unwrap();
    assert_eq!(assets.len(), 3);
    for id in [&first["asset_id"], &second["asset_id"], &stream["asset_id"]] {
        assert!(assets.contains(id));
    }
    std::fs::remove_file(dir.path().join(format!(
        "assets/{}.flac",
        second["asset_id"].as_str().unwrap()
    )))
    .unwrap();
    assert!(
        project
            .export("main.scene.json", web.path(), &dir.path().join("failed"))
            .is_err()
    );
    assert!(!dir.path().join("failed").exists());
}

#[test]
fn compressed_formats_and_dormant_impulses_use_public_asset_validation() {
    let dir = tempfile::tempdir().unwrap();
    let project = Project::open(dir.path()).unwrap();
    let mut ids = Vec::new();
    for (extension, bytes) in [
        (
            "mp3",
            include_bytes!("../../../test-assets/audio-codecs/tone.mp3").as_slice(),
        ),
        (
            "aac",
            include_bytes!("../../../test-assets/audio-codecs/tone.aac").as_slice(),
        ),
        (
            "opus",
            include_bytes!("../../../test-assets/audio-codecs/tone.opus").as_slice(),
        ),
    ] {
        assert_eq!(asset_format(bytes).unwrap().0, extension);
        let result = project.import_asset(bytes).unwrap();
        assert_eq!(result["kind"], "audio");
        ids.push(result["asset_id"].as_str().unwrap().to_owned());
    }
    let observed = project.create_scene("main.scene.json", "empty").unwrap();
    let request=serde_json::from_value(json!({"protocol_version":"1.0","request_id":"impulse","method":"project.apply","params":{
        "documents":{observed["document_id"].as_str().unwrap():observed["document_revision"]},"validation_catalog":engine_cli::store::catalog_revision(),"operations":[{
          "op":"entity.create","document_id":observed["document_id"],"entity_id":"ad000000-0000-4000-8000-000000000001","entity":{"label":"Dormant impulse","parent":null,"components":{
           "engine.audio_mixer@1":{"buses":{"master":{}},"cues":{"dormant":{"bus":"master","variants":[{"asset":ids[0],"duration_ticks":10}],"dsp":{"reverb":{"impulse":ids[2]}}}}}
        }}}]}})).unwrap();
    project.apply("main.scene.json", request).unwrap();
    let web = tempfile::tempdir().unwrap();
    fake_web(web.path());
    let exported = project
        .export("main.scene.json", web.path(), &dir.path().join("export"))
        .unwrap();
    let assets = exported["manifest"]["assets"].as_array().unwrap();
    assert!(assets.contains(&json!(ids[2])));
    assert!(dir.path().join("export/audio-reverb.js").is_file());
    assert!(dir.path().join("export/audio-stretch.js").is_file());
    std::fs::remove_file(dir.path().join(format!("assets/{}.opus", ids[2]))).unwrap();
    assert!(
        project
            .export("main.scene.json", web.path(), &dir.path().join("failed"))
            .is_err()
    );
}
