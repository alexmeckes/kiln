use engine_cli::{project::Project, service::ProjectService};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    time::Duration,
};

const OWNER: &str = "ca120000-0000-4000-8000-000000000001";
const TARGET: &str = "ca120000-0000-4000-8000-000000000002";
const OTHER: &str = "ca120000-0000-4000-8000-000000000003";
const SCENE: &str = "scene.json";
const SEQUENCE: &str = "engine.sequence@1";

fn sequence(project: &Project, request: Value) -> Value {
    project
        .sequence(serde_json::from_value(request).unwrap())
        .unwrap()
}

fn apply(project: &Project, observed: &Value, operations: Value, request_id: &str) -> Value {
    project
        .apply(
            SCENE,
            serde_json::from_value(json!({
                "protocol_version":"1.0", "request_id":request_id, "method":"project.apply",
                "params":{
                    "documents":{observed["document_id"].as_str().unwrap():observed["document_revision"]},
                    "validation_catalog":observed["validation_catalog"], "operations":operations,
                }
            }))
            .unwrap(),
        )
        .unwrap()
}

fn fixture() -> (tempfile::TempDir, Project) {
    let directory = tempfile::tempdir().unwrap();
    let project = Project::open(directory.path()).unwrap();
    project.create_scene(SCENE, "empty").unwrap();
    let observed = project.inspect(SCENE).unwrap();
    let components = json!({
        "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
        "engine.shape@1":{"kind":"sphere","color":[1,1,1]},
    });
    let operations = [OWNER, TARGET, OTHER]
        .iter()
        .map(|id| {
            json!({
                "op":"entity.create", "document_id":observed["document_id"], "entity_id":id,
                "entity":{"label":"Sequence fixture","parent":null,"components":components},
            })
        })
        .collect::<Vec<_>>();
    apply(
        &project,
        &observed,
        json!(operations),
        "create-sequence-anchors",
    );
    (directory, project)
}

fn candidate() -> Value {
    json!({
        "duration_ticks":60,
        "tracks":[{
            "target":{"entity_id":TARGET,"property":"transform.translation"},
            "keys":[
                {"tick":0,"value":{"type":"vec3","value":[0,0,0]},"easing":"smooth_step"},
                {"tick":60,"value":{"type":"vec3","value":[2,1,0]}},
            ],
        }],
        "sections":{"opening":{"start_tick":0,"end_tick":30}},
        "cues":[{"tick":30,"action":{"kind":"marker","name":"midpoint"}}],
    })
}

fn prepared_request(observed: &Value, action: &str) -> Value {
    json!({
        "action":action, "scene":SCENE, "entity_id":OWNER,
        "document_revision":observed["document_revision"],
        "validation_catalog":observed["validation_catalog"], "candidate":candidate(),
    })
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
    write!(stream,"POST /api/sequence HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).unwrap();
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
        let mut output = String::new();
        loop {
            let (size, data) = rest.split_once("\r\n").unwrap();
            let count = usize::from_str_radix(size.split(';').next().unwrap(), 16).unwrap();
            if count == 0 {
                break;
            }
            output.push_str(&data[..count]);
            rest = &data[count + 2..];
        }
        output
    } else {
        body.into()
    };
    serde_json::from_str(&body).unwrap()
}

#[test]
fn public_transports_share_typed_discovery_and_unexecuted_guarded_previews() {
    let (directory, project) = fixture();
    let observed = sequence(&project, json!({"action":"inspect","scene":SCENE}));
    let before = fs::read(directory.path().join(SCENE)).unwrap();
    for request in [
        json!({"action":"inspect","scene":SCENE,"entity_id":TARGET}),
        prepared_request(&observed, "prepare"),
        prepared_request(&observed, "preview"),
    ] {
        let expected = sequence(&project, request.clone());
        assert_eq!(expected["read_only"], true);
        if request["action"] == "preview" {
            assert_eq!(expected["preview"]["executed"], false);
            assert_eq!(expected["preview"]["gpu_verified"], false);
            assert_eq!(
                expected["preview"]["api"],
                "WasmSimulation.sequence_preview"
            );
            assert_eq!(
                expected["preview"]["candidate_scene"]["entities"][OWNER]["components"][SEQUENCE],
                expected["candidate_component"][SEQUENCE]
            );
            assert_eq!(
                expected["preview"]["document_revision"],
                observed["document_revision"]
            );
        }
        assert_eq!(http(directory.path(), &request)["result"], expected);
        let mut mcp = engine_cli::mcp::McpAdapter::new(directory.path(), directory.path()).unwrap();
        mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
        mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        let reply = mcp.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"engine_sequence","arguments":{"request":request}}})).unwrap();
        assert_eq!(reply["result"]["structuredContent"]["result"], expected);
        let path = directory.path().join("request.json");
        fs::write(&path, serde_json::to_vec(&request).unwrap()).unwrap();
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
            .args(["sequence", "--project"])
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
    }
    assert_eq!(fs::read(directory.path().join(SCENE)).unwrap(), before);
    assert!(
        observed["target_contracts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["property"] == "transform.translation")
    );
}

#[test]
fn preparation_publishes_exactly_once_and_preserves_original_guards_for_undo() {
    let (directory, project) = fixture();
    let before = fs::read(directory.path().join(SCENE)).unwrap();
    let observed = sequence(&project, json!({"action":"inspect","scene":SCENE}));
    let request = prepared_request(&observed, "prepare");
    let prepared = sequence(&project, request.clone());
    let receipt = apply(
        &project,
        &prepared,
        prepared["operations"].clone(),
        "publish-sequence",
    );
    assert_eq!(
        apply(
            &project,
            &prepared,
            prepared["operations"].clone(),
            "publish-sequence"
        ),
        receipt
    );
    assert_eq!(
        project
            .sequence(serde_json::from_value(request).unwrap())
            .unwrap_err()
            .code,
        "sequence_conflict"
    );
    let current = sequence(
        &project,
        json!({"action":"inspect","scene":SCENE,"entity_id":OWNER}),
    );
    let preview = sequence(
        &project,
        json!({
            "action":"preview","scene":SCENE,"entity_id":OWNER,"ticks":30,
            "document_revision":current["document_revision"],"validation_catalog":current["validation_catalog"],
        }),
    );
    assert_eq!(preview["operations"], json!([]));
    assert_eq!(preview["preview"]["ticks"], 30);
    project
        .undo(
            SCENE,
            receipt["transaction_id"].as_str().unwrap(),
            "undo-sequence".into(),
        )
        .unwrap();
    assert_eq!(fs::read(directory.path().join(SCENE)).unwrap(), before);
}

#[test]
fn invalid_types_owners_references_and_guards_never_write_the_scene() {
    let (directory, project) = fixture();
    let observed = sequence(&project, json!({"action":"inspect","scene":SCENE}));
    let before = fs::read(directory.path().join(SCENE)).unwrap();
    let request = prepared_request(&observed, "prepare");
    for (pointer, replacement) in [
        ("/document_revision", json!("old")),
        ("/validation_catalog", json!("old")),
        (
            "/candidate/tracks/0/target/entity_id",
            json!("ca120000-0000-4000-8000-000000000099"),
        ),
        (
            "/candidate/tracks/0/target/property",
            json!("arbitrary.json.pointer"),
        ),
        (
            "/candidate/tracks/0/keys/0/value",
            json!({"type":"scalar","value":1}),
        ),
        (
            "/candidate/tracks/0/keys/1/value",
            json!({"type":"vec3","value":[200000,0,0]}),
        ),
        (
            "/candidate/cues/0/action",
            json!({"kind":"audio","entity_id":TARGET,"cue":"missing"}),
        ),
    ] {
        let mut invalid = request.clone();
        *invalid.pointer_mut(pointer).unwrap() = replacement;
        assert!(
            project
                .sequence(serde_json::from_value(invalid).unwrap())
                .is_err(),
            "{pointer}"
        );
    }
    let mut excessive = prepared_request(&observed, "preview");
    excessive["ticks"] = json!(601);
    assert_eq!(
        project
            .sequence(serde_json::from_value(excessive).unwrap())
            .unwrap_err()
            .code,
        "sequence_invalid"
    );
    assert_eq!(fs::read(directory.path().join(SCENE)).unwrap(), before);

    let prepared = sequence(&project, request);
    apply(
        &project,
        &prepared,
        prepared["operations"].clone(),
        "publish-owner",
    );
    let current = sequence(&project, json!({"action":"inspect","scene":SCENE}));
    let mut competing = prepared_request(&current, "prepare");
    competing["entity_id"] = json!(OTHER);
    let error = project
        .sequence(serde_json::from_value(competing).unwrap())
        .unwrap_err();
    assert_eq!(error.code, "sequence_candidate_invalid");
    assert!(!error.details["diagnostics"].as_array().unwrap().is_empty());
}

#[test]
fn paged_discovery_requires_one_original_observation() {
    let (_directory, project) = fixture();
    let first = sequence(
        &project,
        json!({"action":"inspect","scene":SCENE,"limit":1}),
    );
    assert_eq!(first["page"]["returned"], 1);
    assert_eq!(first["page"]["truncated"], true);
    let focused = sequence(
        &project,
        json!({
            "action":"inspect","scene":SCENE,"entity_id":TARGET,"property":"transform.translation",
        }),
    );
    assert_eq!(
        focused["entities"][0]["targets"].as_array().unwrap().len(),
        1
    );
    assert_eq!(focused["entities"][0]["targets_truncated"], false);
    let mut request = json!({
        "action":"inspect", "scene":SCENE, "limit":1,
        "after_entity_id":first["page"]["next_after_entity_id"],
        "document_revision":first["document_revision"], "validation_catalog":first["validation_catalog"],
    });
    let second = sequence(&project, request.clone());
    assert!(
        second["entities"][0]["entity_id"].as_str().unwrap()
            > first["entities"][0]["entity_id"].as_str().unwrap()
    );
    request
        .as_object_mut()
        .unwrap()
        .remove("validation_catalog");
    assert_eq!(
        project
            .sequence(serde_json::from_value(request.clone()).unwrap())
            .unwrap_err()
            .code,
        "sequence_invalid"
    );
    request["validation_catalog"] = first["validation_catalog"].clone();
    request["document_revision"] = json!("changed");
    assert_eq!(
        project
            .sequence(serde_json::from_value(request).unwrap())
            .unwrap_err()
            .code,
        "sequence_conflict"
    );
}

#[test]
fn discovery_explains_physics_ownership_and_preparation_rejects_the_write() {
    let (_directory, project) = fixture();
    let observed = project.inspect(SCENE).unwrap();
    apply(
        &project,
        &observed,
        json!([{
            "op":"component.add", "document_id":observed["document_id"],"entity_id":TARGET,
            "component":"engine.rigid_body@1",
            "value":{"kind":"fixed","mass":1,"restitution":0,"friction":0.6,"velocity":[0,0,0],"gravity_scale":1},
        },{
            "op":"component.add", "document_id":observed["document_id"],"entity_id":TARGET,
            "component":"engine.collider@1", "value":{"shape":"box","sensor":false},
        }]),
        "add-physics-owner",
    );
    let inspected = sequence(
        &project,
        json!({"action":"inspect","scene":SCENE,"entity_id":TARGET}),
    );
    let target = inspected["entities"][0]["targets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["target"]["property"] == "transform.translation")
        .unwrap();
    assert_eq!(target["available"], false);
    assert!(
        target["reason"]
            .as_str()
            .unwrap()
            .contains("owns this transform")
    );
    let error = project
        .sequence(serde_json::from_value(prepared_request(&inspected, "prepare")).unwrap())
        .unwrap_err();
    assert_eq!(error.code, "sequence_candidate_invalid");
}

#[test]
fn pending_recovery_blocks_observation_without_repair() {
    let (directory, project) = fixture();
    let pending = directory.path().join(".engine/transactions/pending.json");
    fs::create_dir_all(pending.parent().unwrap()).unwrap();
    fs::write(&pending, b"unresolved decision").unwrap();
    let error = project
        .sequence(serde_json::from_value(json!({"action":"inspect","scene":SCENE})).unwrap())
        .unwrap_err();
    assert_eq!(error.code, "pending_recovery");
    assert_eq!(fs::read(pending).unwrap(), b"unresolved decision");
}

#[test]
fn selected_application_validates_candidates_without_starting_gameplay() {
    fn application() -> Result<engine_core::EngineBuilder, String> {
        let mut builder = engine_core::EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin)?;
        builder.add_startup_system(
            engine_core::SystemDescriptor::new("game.must_not_start"),
            |_, _| Err("Sequence authoring must never run game startup".into()),
        )?;
        builder.model_registry_mut().register_scene_validator(
            "game.sequence_duration_policy",
            |scene| {
                if scene.entities.values().any(|entity| {
                    entity.components.get(SEQUENCE).is_some_and(|sequence| {
                        sequence["duration_ticks"]
                            .as_u64()
                            .is_some_and(|ticks| ticks > 90)
                    })
                }) {
                    vec![engine_model::Diagnostic::new(
                        "game_sequence_duration",
                        "/entities",
                        "This application admits sequences up to 90 ticks",
                    )]
                } else {
                    vec![]
                }
            },
        )?;
        Ok(builder)
    }
    engine_runtime::install_application(application).unwrap();
    let (_directory, project) = fixture();
    let observed = sequence(&project, json!({"action":"inspect","scene":SCENE}));
    let mut request = prepared_request(&observed, "preview");
    assert_eq!(
        sequence(&project, request.clone())["preview"]["executed"],
        false
    );
    request["candidate"]["duration_ticks"] = json!(120);
    let error = project
        .sequence(serde_json::from_value(request).unwrap())
        .unwrap_err();
    assert_eq!(error.code, "sequence_candidate_invalid");
    assert!(
        error.details["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| diagnostic["code"] == "game_sequence_duration")
    );
}

#[test]
fn stale_selected_build_is_observed_without_compilation_or_status_rewrite() {
    let (directory, project) = fixture();
    let root = directory.path();
    for folder in ["game", "sdk/crates", "sdk/web"] {
        fs::create_dir_all(root.join(folder)).unwrap();
    }
    fs::write(root.join("engine.toml"), "format_version = 1\nname = \"stale\"\nentry_scene = \"scene.json\"\ngame_crate = \"game\"\nengine_path = \"sdk\"\n").unwrap();
    fs::write(root.join("game/changed.rs"), "// changed\n").unwrap();
    let status = root.join(".engine/build-status.json");
    let bytes = serde_json::to_vec(&json!({
        "status":"ready", "profile":"dev", "source_hash":"old", "build_id":"old",
        "native":"never-launch", "web":"never-build",
    }))
    .unwrap();
    fs::write(&status, &bytes).unwrap();
    let error = project
        .sequence(serde_json::from_value(json!({"action":"inspect","scene":SCENE})).unwrap())
        .unwrap_err();
    assert_eq!(error.code, "build_not_fresh");
    assert_eq!(fs::read(status).unwrap(), bytes);
    assert!(!root.join(".engine/target").exists());
}

#[test]
fn preparation_rechecks_dormant_cue_asset_integrity() {
    let (directory, project) = fixture();
    let imported = project
        .import_asset(include_bytes!(
            "../../../examples/action-game/content/relay.wav"
        ))
        .unwrap();
    let observed = project.inspect(SCENE).unwrap();
    apply(
        &project,
        &observed,
        json!([{
            "op":"component.add", "document_id":observed["document_id"], "entity_id":OTHER,
            "component":"engine.audio_mixer@1",
            "value":{"buses":{"master":{}},"cues":{"hit":{"bus":"master","variants":[{"asset":imported["asset_id"],"duration_ticks":60}]}}},
        }]),
        "add-cue-destination",
    );
    let observed = sequence(&project, json!({"action":"inspect","scene":SCENE}));
    let mut request = prepared_request(&observed, "prepare");
    request["candidate"]["cues"][0]["action"] =
        json!({"kind":"audio","entity_id":OTHER,"cue":"hit"});
    assert_eq!(sequence(&project, request.clone())["read_only"], true);
    let before = fs::read(directory.path().join(SCENE)).unwrap();
    let asset = imported["asset_id"].as_str().unwrap();
    fs::write(
        directory.path().join(format!("assets/{asset}.wav")),
        b"corrupt",
    )
    .unwrap();
    let error = project
        .sequence(serde_json::from_value(request).unwrap())
        .unwrap_err();
    assert_eq!(error.code, "asset_corrupt");
    assert_eq!(fs::read(directory.path().join(SCENE)).unwrap(), before);
}

#[test]
fn trail_cue_candidates_preserve_guards_and_reject_wrong_recipients() {
    let (directory, project) = fixture();
    let observed = project.inspect(SCENE).unwrap();
    apply(
        &project,
        &observed,
        json!([{
            "op":"component.add","document_id":observed["document_id"],"entity_id":OTHER,
            "component":engine_features::TRAIL_EMITTER,"value":{"sample_target":TARGET}
        }]),
        "add-trail-recipient",
    );
    let observed = sequence(&project, json!({"action":"inspect","scene":SCENE}));
    let mut source = candidate();
    source["cues"] =
        json!([{"tick":0,"action":{"kind":"trail","entity_id":OTHER,"control":"play"}}]);
    let mut request = prepared_request(&observed, "preview");
    request["candidate"] = source.clone();
    let original = fs::read(directory.path().join(SCENE)).unwrap();
    let preview = sequence(&project, request.clone());
    assert_eq!(preview["preview"]["executed"], false);
    assert_eq!(
        preview["preview"]["candidate_scene"]["entities"][OTHER]["components"]
            [engine_features::TRAIL_EMITTER]["sample_target"],
        TARGET
    );
    assert_eq!(preview["document_revision"], observed["document_revision"]);
    assert_eq!(fs::read(directory.path().join(SCENE)).unwrap(), original);
    for wrong in [TARGET, "ca120000-0000-4000-8000-000000000099"] {
        let mut invalid = request.clone();
        invalid["candidate"]["cues"][0]["action"]["entity_id"] = json!(wrong);
        assert_eq!(
            project
                .sequence(serde_json::from_value(invalid).unwrap())
                .unwrap_err()
                .code,
            "sequence_candidate_invalid"
        );
    }
    apply(
        &project,
        &preview,
        preview["operations"].clone(),
        "publish-trail-sequence",
    );
    assert_eq!(
        project
            .sequence(serde_json::from_value(request).unwrap())
            .unwrap_err()
            .code,
        "sequence_conflict"
    );
}

#[test]
fn sequence_candidate_cannot_rebind_retained_source_state_before_preview() {
    use engine_features::{
        SEQUENCE_STATE, Sequence, SequenceState, SequenceValue, sequence_source_hash,
    };
    let (directory, project) = fixture();
    let observed = sequence(&project, json!({"action":"inspect","scene":SCENE}));
    let source: Sequence = serde_json::from_value(candidate()).unwrap();
    let state = SequenceState {
        source_hash: sequence_source_hash(&source).unwrap(),
        playing: true,
        position_ticks: 0,
        cycles: 0,
        section: None,
        weight: 1.,
        bases: vec![SequenceValue::Vec3([0., 0., 0.])],
        entry_pending: true,
        delivered_cues: 0,
    };
    apply(
        &project,
        &observed,
        json!([
            {"op":"component.add","document_id":observed["document_id"],"entity_id":OWNER,"component":SEQUENCE,"value":source},
            {"op":"component.add","document_id":observed["document_id"],"entity_id":OWNER,"component":SEQUENCE_STATE,"value":state}
        ]),
        "publish-source-bound-sequence-state",
    );
    let observed = sequence(&project, json!({"action":"inspect","scene":SCENE}));
    let original = fs::read(directory.path().join(SCENE)).unwrap();
    for action in ["prepare", "preview"] {
        let request = prepared_request(&observed, action);
        assert_eq!(sequence(&project, request.clone())["operations"], json!([]));
        let mut changed = request;
        changed["candidate"]["duration_ticks"] = json!(61);
        let error = project
            .sequence(serde_json::from_value(changed).unwrap())
            .unwrap_err();
        assert_eq!(error.code, "sequence_candidate_invalid");
        assert!(
            error.details["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["code"] == "sequence_source_state")
        );
    }
    assert_eq!(fs::read(directory.path().join(SCENE)).unwrap(), original);
}

#[test]
fn trail_cue_preparation_checks_dormant_texture_bytes_before_preview_isolation() {
    let (directory, project) = fixture();
    let imported = project
        .import_asset(include_bytes!(
            "../../../examples/engine-lab/content/box.png"
        ))
        .unwrap();
    let observed = project.inspect(SCENE).unwrap();
    apply(
        &project,
        &observed,
        json!([{
            "op":"component.add","document_id":observed["document_id"],"entity_id":OTHER,
            "component":engine_features::TRAIL_EMITTER,
            "value":{"autoplay":false,"sample_target":TARGET,"texture":imported["asset_id"]}
        }]),
        "add-textured-trail-recipient",
    );
    let observed = sequence(&project, json!({"action":"inspect","scene":SCENE}));
    let mut request = prepared_request(&observed, "preview");
    request["candidate"]["cues"] =
        json!([{"tick":0,"action":{"kind":"trail","entity_id":OTHER,"control":"play"}}]);
    assert_eq!(
        sequence(&project, request.clone())["preview"]["executed"],
        false
    );
    let original = fs::read(directory.path().join(SCENE)).unwrap();
    let asset = imported["asset_id"].as_str().unwrap();
    fs::write(
        directory.path().join(format!("assets/{asset}.png")),
        b"corrupt",
    )
    .unwrap();
    assert_eq!(
        project
            .sequence(serde_json::from_value(request).unwrap())
            .unwrap_err()
            .code,
        "asset_corrupt"
    );
    assert_eq!(fs::read(directory.path().join(SCENE)).unwrap(), original);
}

#[test]
fn gpu_controls_prepare_preview_and_publish_through_guarded_operations() {
    let (directory, project) = fixture();
    let catalog = project
        .behavior(serde_json::from_value(json!({"action":"inspect","scene":SCENE})).unwrap())
        .unwrap();
    for name in [
        "gpu_particles.burst",
        "gpu_particles.drain",
        "gpu_particles.stop",
        "gpu_particles.restart",
    ] {
        assert!(
            catalog["contracts"]["commands"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["name"] == name)
        );
    }
    assert!(
        catalog["contracts"]["conditions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["name"] == "gpu_particles.finished")
    );
    let observed = project.inspect(SCENE).unwrap();
    apply(
        &project,
        &observed,
        json!([{
            "op":"component.add","document_id":observed["document_id"],"entity_id":TARGET,
            "component":"engine.gpu_particle_emitter@1",
            "value":{"count":32,"lifetime_ticks":8,"seed":42,"position_extent":[0,0,0],"velocity_min":[0,0,0],"velocity_max":[0,0,0],"acceleration":[0,0,0],"size":0.1,"color":[1,1,1,1],"emission":{"autoplay":false}}
        }]),
        "add-gpu-target",
    );
    let observed = sequence(&project, json!({"action":"inspect","scene":SCENE}));
    let mut request = prepared_request(&observed, "preview");
    request["candidate"]["cues"] = json!([
        {"tick":3,"action":{"kind":"gpu_particles","entity_id":TARGET,"control":{"kind":"burst","count":4}}},
        {"tick":6,"action":{"kind":"gpu_particles","entity_id":TARGET,"control":{"kind":"drain"}}}
    ]);
    request["ticks"] = json!(4);
    let before = fs::read(directory.path().join(SCENE)).unwrap();
    let preview = sequence(&project, request.clone());
    assert_eq!(preview["preview"]["executed"], false);
    assert_eq!(
        preview["preview"]["candidate_scene"]["entities"][OWNER]["components"][SEQUENCE]["cues"],
        request["candidate"]["cues"]
    );
    assert_eq!(fs::read(directory.path().join(SCENE)).unwrap(), before);
    let mut invalid = request.clone();
    invalid["candidate"]["cues"][0]["action"]["entity_id"] = json!(OTHER);
    assert!(
        project
            .sequence(serde_json::from_value(invalid).unwrap())
            .is_err()
    );
    assert_eq!(fs::read(directory.path().join(SCENE)).unwrap(), before);
    request["action"] = json!("prepare");
    request.as_object_mut().unwrap().remove("ticks");
    let prepared = sequence(&project, request.clone());
    let receipt = apply(
        &project,
        &prepared,
        prepared["operations"].clone(),
        "publish-gpu-sequence",
    );
    assert_eq!(
        apply(
            &project,
            &prepared,
            prepared["operations"].clone(),
            "publish-gpu-sequence"
        ),
        receipt
    );
    assert_eq!(
        project
            .sequence(serde_json::from_value(request).unwrap())
            .unwrap_err()
            .code,
        "sequence_conflict"
    );
}
