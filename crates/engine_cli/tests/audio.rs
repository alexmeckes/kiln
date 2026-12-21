use engine_cli::{project::Project, service::ProjectService};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    time::Duration,
};
const MIXER: &str = "bd000000-0000-4000-8000-000000000001";
const SOURCE: &str = "engine.audio_mixer@1";
fn apply(
    project: &Project,
    observed: &Value,
    operations: Value,
    request_id: &str,
) -> Result<Value, engine_cli::CliError> {
    project.apply("scene.json",serde_json::from_value(json!({"protocol_version":"1.0","request_id":request_id,"method":"project.apply","params":{
        "documents":{observed["document_id"].as_str().unwrap():observed["document_revision"]},"validation_catalog":observed["validation_catalog"],"operations":operations
    }})).unwrap())
}
fn fixture() -> (tempfile::TempDir, Project, Value) {
    let directory = tempfile::tempdir().unwrap();
    let project = Project::open(directory.path()).unwrap();
    project.create_scene("scene.json", "empty").unwrap();
    let observed = project.inspect("scene.json").unwrap();
    apply(
        &project,
        &observed,
        json!([{"op":"entity.create","document_id":observed["document_id"],"entity_id":MIXER,
        "entity":{"label":"Audio","parent":null,"components":{}}}]),
        "create-anchor",
    )
    .unwrap();
    let asset = project
        .import_asset(include_bytes!(
            "../../../examples/action-game/content/relay.wav"
        ))
        .unwrap();
    let candidate = json!({"seed":7,"voice_limit":4,"buses":{"master":{},"effects":{"parent":"master"},"music":{"parent":"master","gain":0.5}},
        "cues":{"hit":{"bus":"effects","cooldown_ticks":3,"variants":[{"asset":asset["asset_id"],"duration_ticks":60}]},
            "bed":{"bus":"music","looped":true,"variants":[{"asset":asset["asset_id"],"duration_ticks":60}]}},
        "ducks":[{"source_bus":"effects","target_bus":"music","gain":0.3,"attack_ticks":6,"release_ticks":12}],
        "music":{"layers":{"bed":{"cue":"bed"}},"states":{"calm":{"bed":0.2},"combat":{"bed":1}},"initial_state":"calm"}});
    (directory, project, candidate)
}
fn preview(project: &Project, candidate: Value) -> Value {
    let observed = project.inspect("scene.json").unwrap();
    json!({"action":"preview","scene":"scene.json","entity":MIXER,
        "document_revision":observed["document_revision"],"validation_catalog":observed["validation_catalog"],
        "candidate":candidate,"ticks":12,"commands":[{"action":"play","at":0,"cue":"hit"},
            {"action":"play","at":1,"cue":"hit"},{"action":"music","at":2,"state":"combat","quantize_ticks":6,"fade_ticks":6},
            {"action":"bus","at":3,"bus":"effects","gain":0.5,"fade_ticks":6}]})
}
fn http(directory: &std::path::Path, request: &Value) -> Value {
    let server = ProjectService::bind(directory, directory, 0).unwrap();
    let address = server.address();
    let thread = std::thread::spawn(move || server.serve_one(Duration::from_secs(20)).unwrap());
    let body = serde_json::to_vec(request).unwrap();
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    write!(stream,"POST /api/audio HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).unwrap();
    stream.write_all(&body).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(thread.join().unwrap());
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    let body = if headers
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        let mut rest = body;
        let mut out = String::new();
        loop {
            let (size, data) = rest.split_once("\r\n").unwrap();
            let n = usize::from_str_radix(size.split(';').next().unwrap(), 16).unwrap();
            if n == 0 {
                break;
            }
            out.push_str(&data[..n]);
            rest = &data[n + 2..];
        }
        out
    } else {
        body.into()
    };
    serde_json::from_str(&body).unwrap()
}

#[test]
fn guarded_preview_transports_match_then_apply_retry_undo() {
    let (directory, project, candidate) = fixture();
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    let request = preview(&project, candidate);
    let expected = project
        .audio(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    assert_eq!(expected["read_only"], true);
    assert_eq!(expected["preview"]["mix"]["clock"], 12);
    assert!(
        expected["preview"]["decisions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["reason"] == "cooldown")
    );
    assert_eq!(http(directory.path(), &request)["result"], expected);
    let mut mcp = engine_cli::mcp::McpAdapter::new_with_surface(
        directory.path(),
        directory.path(),
        true,
        true,
    )
    .unwrap();
    mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let list = mcp
        .handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
        .unwrap();
    assert!(
        list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "kiln_audio")
    );
    let reply=mcp.handle(json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"engine_audio","arguments":{"request":request}}})).unwrap();
    assert_eq!(reply["result"]["structuredContent"]["result"], expected);
    let path = directory.path().join("request.json");
    fs::write(&path, serde_json::to_vec(&request).unwrap()).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["audio", "--project"])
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
    let actual: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(actual["result"], expected);
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
    let receipt = apply(
        &project,
        &expected,
        expected["operations"].clone(),
        "create-mixer",
    )
    .unwrap();
    assert_eq!(
        apply(
            &project,
            &expected,
            expected["operations"].clone(),
            "create-mixer"
        )
        .unwrap(),
        receipt
    );
    let inspected = project
        .audio(serde_json::from_value(json!({"action":"inspect","scene":"scene.json"})).unwrap())
        .unwrap();
    assert_eq!(
        inspected["mixers"][0]["component"]["buses"]["effects"]["gain"],
        1.
    );
    // Preview commands never become authored gain or adaptive music state.
    assert_eq!(
        inspected["mixers"][0]["component"]["music"]["initial_state"],
        "calm"
    );
    // An inspected source can be previewed again without manufacturing another
    // remove/add edit from default expansion or JSON number representation.
    let unchanged = project
        .audio(
            serde_json::from_value(preview(
                &project,
                inspected["mixers"][0]["component"].clone(),
            ))
            .unwrap(),
        )
        .unwrap();
    assert_eq!(unchanged["operations"], json!([]));
    project
        .undo(
            "scene.json",
            receipt["transaction_id"].as_str().unwrap(),
            "undo-mixer".into(),
        )
        .unwrap();
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
}

#[test]
fn stale_guards_bad_sources_missing_dormant_assets_and_limits_are_read_only() {
    let (directory, project, candidate) = fixture();
    let request = preview(&project, candidate);
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    for (pointer, value) in [
        ("/document_revision", json!("stale")),
        ("/validation_catalog", json!("stale")),
        ("/ticks", json!(601)),
        ("/candidate/cues/hit/bus", json!("missing")),
        (
            "/candidate/cues/bed/variants/0/asset",
            json!("a".repeat(64)),
        ),
        ("/commands/0/cue", json!("missing")),
        ("/commands/0/at", json!(13)),
    ] {
        let mut invalid = request.clone();
        *invalid.pointer_mut(pointer).unwrap() = value;
        assert!(
            project
                .audio(serde_json::from_value(invalid).unwrap())
                .is_err(),
            "{pointer}"
        );
    }
    let texture = project
        .import_asset(include_bytes!("../../../test-assets/particles/atlas.png"))
        .unwrap();
    let mut wrong_kind = request.clone();
    wrong_kind["candidate"]["cues"]["bed"]["variants"][0]["asset"] = texture["asset_id"].clone();
    assert_eq!(
        project
            .audio(serde_json::from_value(wrong_kind).unwrap())
            .unwrap_err()
            .code,
        "asset_kind_mismatch"
    );
    let mut unguarded = request.clone();
    unguarded
        .as_object_mut()
        .unwrap()
        .remove("document_revision");
    assert!(serde_json::from_value::<engine_cli::audio::AudioRequest>(unguarded).is_err());
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
    let mut scene: Value = serde_json::from_slice(&before).unwrap();
    scene["label"] = json!("External edit");
    let observed = project.inspect("scene.json").unwrap();
    apply(
        &project,
        &observed,
        json!([{"op":"scene.replace","document_id":observed["document_id"],"value":scene}]),
        "external",
    )
    .unwrap();
    assert_eq!(
        project
            .audio(serde_json::from_value(request).unwrap())
            .unwrap_err()
            .code,
        "audio_conflict"
    );
}

#[test]
fn pending_recovery_and_stale_build_are_never_repaired_by_observation() {
    let (directory, project, _) = fixture();
    let root = directory.path();
    let request = json!({"action":"inspect","scene":"scene.json"});
    let pending = root.join(".engine/transactions/pending.json");
    fs::create_dir_all(pending.parent().unwrap()).unwrap();
    fs::write(&pending, b"uncertain").unwrap();
    assert_eq!(
        project
            .audio(serde_json::from_value(request.clone()).unwrap())
            .unwrap_err()
            .code,
        "pending_recovery"
    );
    assert_eq!(fs::read(&pending).unwrap(), b"uncertain");
    fs::remove_file(pending).unwrap();
    for folder in ["game", "sdk/crates", "sdk/web"] {
        fs::create_dir_all(root.join(folder)).unwrap();
    }
    fs::write(root.join("engine.toml"),"format_version = 1\nname = \"stale\"\nentry_scene = \"scene.json\"\ngame_crate = \"game\"\nengine_path = \"sdk\"\n").unwrap();
    fs::write(root.join("game/changed.rs"), "// changed\n").unwrap();
    let status = root.join(".engine/build-status.json");
    let bytes=serde_json::to_vec(&json!({"status":"ready","profile":"dev","source_hash":"old","build_id":"old","native":"never-launch","web":"never-build"})).unwrap();
    fs::write(&status, &bytes).unwrap();
    assert_eq!(
        project
            .audio(serde_json::from_value(request).unwrap())
            .unwrap_err()
            .code,
        "build_not_fresh"
    );
    assert_eq!(fs::read(status).unwrap(), bytes);
    assert!(!root.join(".engine/target").exists());
}

#[test]
fn complete_candidate_validation_runs_without_game_startup() {
    fn application() -> Result<engine_core::EngineBuilder, String> {
        let mut builder = engine_core::EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin)?;
        builder.add_startup_system(
            engine_core::SystemDescriptor::new("game.must_not_start"),
            |_, _| Err("Game startup must not run".into()),
        )?;
        builder.model_registry_mut().register_scene_validator(
            "game.reject_loud_master",
            |scene| {
                if scene.entities.values().any(|entity| {
                    entity.components.get(SOURCE).is_some_and(|v| {
                        v["buses"]["master"]["gain"]
                            .as_f64()
                            .is_some_and(|v| v > 1.)
                    })
                }) {
                    vec![engine_model::Diagnostic::new(
                        "game_audio_policy",
                        "/entities",
                        "Game limits master gain to one",
                    )]
                } else {
                    vec![]
                }
            },
        )?;
        Ok(builder)
    }
    engine_runtime::install_application(application).unwrap();
    let (_directory, project, mut candidate) = fixture();
    assert!(
        project
            .audio(serde_json::from_value(preview(&project, candidate.clone())).unwrap())
            .is_ok()
    );
    candidate["buses"]["master"]["gain"] = json!(2);
    let error = project
        .audio(serde_json::from_value(preview(&project, candidate)).unwrap())
        .unwrap_err();
    assert_eq!(error.code, "audio_unsupported");
    assert_eq!(error.details["diagnostics"][0]["code"], "game_audio_policy");
}

#[test]
fn dormant_cue_variants_are_in_export_manifest_and_verified_payload() {
    let (directory, project, mut candidate) = fixture();
    let mut bytes = include_bytes!("../../../examples/action-game/content/relay.wav").to_vec();
    *bytes.last_mut().unwrap() ^= 1;
    let alternate = project.import_asset(&bytes).unwrap();
    candidate["cues"]["hit"]["variants"]
        .as_array_mut()
        .unwrap()
        .push(json!({"asset":alternate["asset_id"],"duration_ticks":60}));
    let prepared = project
        .audio(serde_json::from_value(preview(&project, candidate)).unwrap())
        .unwrap();
    apply(
        &project,
        &prepared,
        prepared["operations"].clone(),
        "export-source",
    )
    .unwrap();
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
    project.export("scene.json", web.path(), &output).unwrap();
    let manifest: Value =
        serde_json::from_slice(&fs::read(output.join("export-manifest.json")).unwrap()).unwrap();
    assert!(
        manifest["assets"]
            .as_array()
            .unwrap()
            .contains(&alternate["asset_id"])
    );
    assert_eq!(
        fs::read(
            output
                .join("assets")
                .join(alternate["asset_id"].as_str().unwrap())
        )
        .unwrap(),
        bytes
    );
}

#[test]
fn guarded_preview_preserves_pitch_fraction_and_dsp_source() {
    let (directory, project, mut candidate) = fixture();
    candidate["cues"]["hit"]["pitch"] = json!([1.5, 1.5]);
    candidate["cues"]["hit"]["dsp"] =
        json!({"low_pass_hz":1000,"high_pass_hz":100,"compressor":{"threshold_db":-20}});
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    let mut request = preview(&project, candidate.clone());
    request["ticks"] = json!(5);
    request["commands"] = json!([{"action":"play","at":0,"cue":"hit"}]);
    let result = project
        .audio(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    let voices = result["preview"]["mix"]["voices"].as_array().unwrap();
    let voice = voices.iter().find(|v| v["cue"] == "hit").unwrap();
    assert_eq!(voice["pitch_q8"], 384);
    assert_eq!(voice["position_ticks"], 7);
    assert_eq!(voice["position_fraction"], 128);
    assert_eq!(voice["dsp"]["low_pass_hz"], 1000.);
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
    let observed = project.inspect("scene.json").unwrap();
    apply(
        &project,
        &observed,
        result["operations"].clone(),
        "publish-pitch-dsp",
    )
    .unwrap();
    let stored: Value =
        serde_json::from_slice(&fs::read(directory.path().join("scene.json")).unwrap()).unwrap();
    assert_eq!(
        stored["entities"][MIXER]["components"][SOURCE]["cues"]["hit"]["pitch"],
        candidate["cues"]["hit"]["pitch"]
    );
    assert!(
        project
            .audio(serde_json::from_value(request).unwrap())
            .is_err(),
        "old preparation guards must conflict"
    );
}

#[test]
fn reverb_preview_preserves_original_guards_and_rejects_excess_capacity() {
    let (directory, project, mut candidate) = fixture();
    candidate["cues"]["hit"]["dsp"] = json!({"reverb":{"wet":0.4,"decay_seconds":0.6}});
    let request = preview(&project, candidate.clone());
    let prepared = project
        .audio(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    let voice = prepared["preview"]["mix"]["voices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["cue"] == "hit")
        .unwrap();
    assert_eq!(voice["dsp"]["reverb"]["seed"], 0);
    let receipt = apply(
        &project,
        &prepared,
        prepared["operations"].clone(),
        "publish-reverb",
    )
    .unwrap();
    assert_eq!(
        apply(
            &project,
            &prepared,
            prepared["operations"].clone(),
            "publish-reverb"
        )
        .unwrap(),
        receipt
    );
    assert!(
        project
            .audio(serde_json::from_value(request).unwrap())
            .is_err()
    );
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    candidate["cues"]["bed"]["dsp"] = json!({"reverb":{}});
    assert!(
        project
            .audio(serde_json::from_value(preview(&project, candidate)).unwrap())
            .is_err()
    );
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
}
