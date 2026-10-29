use engine_cli::{project::Project, service::ProjectService};
use engine_features::{PARTICLE_EMITTER, ParticleEmitter};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    time::Duration,
};
const EMITTER: &str = "98000000-0000-4000-8000-000000000001";
fn apply(
    project: &Project,
    observed: &Value,
    scene: Value,
    id: &str,
) -> Result<Value, engine_cli::CliError> {
    project.apply("scene.json",serde_json::from_value(json!({"protocol_version":"1.0","request_id":id,"method":"project.apply","params":{
        "documents":{observed["document_id"].as_str().unwrap():observed["document_revision"]},"validation_catalog":observed["validation_catalog"],
        "operations":[{"op":"scene.replace","document_id":observed["document_id"],"value":scene}]
    }})).unwrap())
}
fn fixture() -> (tempfile::TempDir, Project) {
    let directory = tempfile::tempdir().unwrap();
    let project = Project::open(directory.path()).unwrap();
    project.create_scene("scene.json", "empty").unwrap();
    let observed = project.inspect("scene.json").unwrap();
    let mut scene: Value =
        serde_json::from_slice(&fs::read(directory.path().join("scene.json")).unwrap()).unwrap();
    scene["entities"][EMITTER] = json!({"label":"Sparks","parent":null,"components":{
        "engine.transform3d@1":{"translation":[2,3,4],"rotation":[0,0,0,1],"scale":[1,1,1]},
        PARTICLE_EMITTER:serde_json::to_value(ParticleEmitter{capacity:8,burst:20,lifetime_ticks:[60,60],..Default::default()}).unwrap()
    }});
    apply(&project, &observed, scene, "add-emitter").unwrap();
    (directory, project)
}
fn preview() -> Value {
    json!({"action":"preview","scene":"scene.json","emitter":EMITTER,"ticks":12,"seed":7})
}

#[test]
fn shaped_schedule_preview_preserves_candidate_and_only_overrides_startup_burst() {
    let (directory, project) = fixture();
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    let observed = project
        .effects(serde_json::from_value(json!({"action":"inspect","scene":"scene.json"})).unwrap())
        .unwrap();
    let candidate = json!({
        "capacity":32, "seed":37, "burst":9,
        "shape":{"kind":"disk","inner_radius":1,"outer_radius":1},
        "velocity_shape":{"kind":"cone","axis":[0,1,0],"half_angle_radians":0,"speed":[0,0]},
        "timed_bursts":[{"tick":0,"count":3},{"tick":2,"count":2}],
        "burst_period_ticks":4, "lifetime_ticks":[60,60]
    });
    let request = json!({"action":"preview","scene":"scene.json","emitter":EMITTER,
        "ticks":3,"burst":0,"seed":7,"candidate":candidate,
        "document_revision":observed["document_revision"],"validation_catalog":observed["validation_catalog"]});
    let result = project
        .effects(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    assert_eq!(result["document_revision"], observed["document_revision"]);
    assert_eq!(result["validation_catalog"], observed["validation_catalog"]);
    assert_eq!(result["candidate_component"][PARTICLE_EMITTER]["seed"], 37);
    assert_eq!(result["candidate_component"][PARTICLE_EMITTER]["burst"], 9);
    assert_eq!(
        result["candidate_component"][PARTICLE_EMITTER]["timed_bursts"],
        candidate["timed_bursts"]
    );
    assert_eq!(result["preview"]["state"]["emission_ticks"], 3);
    assert_eq!(result["preview"]["instances"].as_array().unwrap().len(), 5);
    assert_eq!(result["preview"]["state"]["dropped"], 0);
    assert_eq!(http(directory.path(), &request)["result"], result);
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
    let mut scene: Value = serde_json::from_slice(&before).unwrap();
    scene["entities"][EMITTER]["components"][PARTICLE_EMITTER] =
        result["candidate_component"][PARTICLE_EMITTER].clone();
    let receipt = apply(&project, &result, scene.clone(), "publish-shaped-effect").unwrap();
    assert_eq!(
        apply(&project, &result, scene, "publish-shaped-effect").unwrap(),
        receipt
    );
    assert_eq!(
        project
            .effects(serde_json::from_value(request).unwrap())
            .unwrap_err()
            .code,
        "effects_conflict"
    );
}

#[test]
fn shaped_preview_rejects_conflicting_box_authority_and_invalid_schedules() {
    let (directory, project) = fixture();
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    let observed = project.inspect("scene.json").unwrap();
    for candidate in [
        json!({"shape":{"kind":"sphere","inner_radius":0,"outer_radius":1},"position_min":[-1,0,0]}),
        json!({"timed_bursts":[{"tick":2,"count":1},{"tick":1,"count":1}]}),
        json!({"timed_bursts":[{"tick":2,"count":1}],"burst_period_ticks":2}),
        json!({"velocity_shape":{"kind":"cone","axis":[0,0,0],"half_angle_radians":0.5,"speed":[1,2]}}),
    ] {
        let request = json!({"action":"preview","scene":"scene.json","emitter":EMITTER,"ticks":1,
            "candidate":candidate,"document_revision":observed["document_revision"],"validation_catalog":observed["validation_catalog"]});
        assert_eq!(
            project
                .effects(serde_json::from_value(request).unwrap())
                .unwrap_err()
                .code,
            "effects_unsupported"
        );
    }
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
}

#[test]
fn shaped_preview_respects_selected_scene_policy_without_game_startup() {
    fn application() -> Result<engine_core::EngineBuilder, String> {
        let mut builder = engine_core::EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin)?;
        builder.add_startup_system(
            engine_core::SystemDescriptor::new("game.must_not_start"),
            |_, _| Err("Effects authoring must not start the game".into()),
        )?;
        builder
            .model_registry_mut()
            .register_scene_validator("game.effect_policy", |scene| {
                if scene.entities.values().any(|entity| {
                    entity
                        .components
                        .get(PARTICLE_EMITTER)
                        .is_some_and(|effect| {
                            effect["burst_period_ticks"]
                                .as_u64()
                                .is_some_and(|period| period < 10)
                        })
                }) {
                    vec![engine_model::Diagnostic::new(
                        "game.effect_policy",
                        "/entities",
                        "This game requires at least ten ticks between schedules",
                    )]
                } else {
                    vec![]
                }
            })?;
        Ok(builder)
    }
    engine_runtime::install_application(application).unwrap();
    let (_directory, project) = fixture();
    let observed = project.inspect("scene.json").unwrap();
    let mut request = json!({"action":"preview","scene":"scene.json","emitter":EMITTER,"ticks":2,
        "document_revision":observed["document_revision"],"validation_catalog":observed["validation_catalog"],
        "candidate":{"shape":{"kind":"sphere","inner_radius":0,"outer_radius":1},
            "timed_bursts":[{"tick":0,"count":2}],"burst_period_ticks":10}});
    assert!(
        project
            .effects(serde_json::from_value(request.clone()).unwrap())
            .is_ok()
    );
    request["candidate"]["burst_period_ticks"] = json!(5);
    let error = project
        .effects(serde_json::from_value(request).unwrap())
        .unwrap_err();
    assert_eq!(error.code, "effects_unsupported");
    assert!(
        error.details["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "game.effect_policy")
    );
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
    write!(stream,"POST /api/effects HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).unwrap();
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
fn isolated_preview_transports_match_and_preserve_original_guards() {
    let (directory, project) = fixture();
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    for request in [json!({"action":"inspect","scene":"scene.json"}), preview()] {
        let expected = project
            .effects(serde_json::from_value(request.clone()).unwrap())
            .unwrap();
        assert_eq!(expected["read_only"], true);
        assert_eq!(http(directory.path(), &request)["result"], expected);
        let mut mcp = engine_cli::mcp::McpAdapter::new(directory.path(), directory.path()).unwrap();
        mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
        mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        let reply=mcp.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"engine_effects","arguments":{"request":request}}})).unwrap();
        assert_eq!(reply["result"]["structuredContent"]["result"], expected);
        let path = directory.path().join("request.json");
        fs::write(&path, serde_json::to_vec(&request).unwrap()).unwrap();
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
            .args(["effects", "--project"])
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
    let result = project
        .effects(serde_json::from_value(preview()).unwrap())
        .unwrap();
    assert_eq!(result["preview"]["instances"].as_array().unwrap().len(), 8);
    assert_eq!(result["preview"]["state"]["dropped"], 12);
    assert_eq!(
        result["preview"]["scene"]["entities"]
            .as_object()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(result["candidate_component"][PARTICLE_EMITTER]["seed"], 1);
    assert_eq!(
        result["preview"]["scene"]["entities"][EMITTER]["components"][PARTICLE_EMITTER]["seed"],
        7
    );
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
    // A later edit invalidates the returned guards, even if the effect itself was untouched.
    let mut changed: Value = serde_json::from_slice(&before).unwrap();
    changed["label"] = json!("Changed externally");
    apply(&project, &result, changed.clone(), "external").unwrap();
    changed["entities"][EMITTER]["components"][PARTICLE_EMITTER]["capacity"] = json!(10);
    assert!(apply(&project, &result, changed, "stale-effect").is_err());
}
#[test]
fn preview_bounds_missing_sources_assets_and_recovery_are_rejected_without_writes() {
    let (directory, project) = fixture();
    for request in [
        json!({"action":"preview","scene":"scene.json","emitter":EMITTER,"ticks":601}),
        json!({"action":"preview","scene":"scene.json","emitter":"missing","ticks":1}),
        json!({"action":"preview","scene":"scene.json","emitter":EMITTER,"ticks":1,"candidate":{"capacity":0}}),
        json!({"action":"preview","scene":"scene.json","emitter":EMITTER,"ticks":1,"candidate":{"texture":{"asset":"a".repeat(64),"columns":2,"rows":1,"frame_ticks":4}}}),
    ] {
        assert!(
            project
                .effects(serde_json::from_value(request).unwrap())
                .is_err()
        );
    }
    let pending = directory.path().join(".engine/transactions/pending.json");
    fs::create_dir_all(pending.parent().unwrap()).unwrap();
    fs::write(&pending, b"do not recover").unwrap();
    assert_eq!(
        project
            .effects(serde_json::from_value(preview()).unwrap())
            .unwrap_err()
            .code,
        "pending_recovery"
    );
    assert_eq!(fs::read(pending).unwrap(), b"do not recover");
}

#[test]
fn candidate_previews_cannot_rebase_old_edits_onto_a_new_observation() {
    let (directory, project) = fixture();
    let observed = project
        .effects(serde_json::from_value(json!({"action":"inspect","scene":"scene.json"})).unwrap())
        .unwrap();
    let mut request = preview();
    request["candidate"] = observed["emitters"][0]["component"].clone();
    assert_eq!(
        project
            .effects(serde_json::from_value(request.clone()).unwrap())
            .unwrap_err()
            .code,
        "effects_guards_required"
    );
    request["document_revision"] = observed["document_revision"].clone();
    request["validation_catalog"] = observed["validation_catalog"].clone();
    assert!(
        project
            .effects(serde_json::from_value(request.clone()).unwrap())
            .is_ok()
    );
    let mut scene: Value =
        serde_json::from_slice(&fs::read(directory.path().join("scene.json")).unwrap()).unwrap();
    scene["entities"][EMITTER]["components"][PARTICLE_EMITTER]["capacity"] = json!(12);
    apply(&project, &observed, scene, "external-before-preview").unwrap();
    assert_eq!(
        project
            .effects(serde_json::from_value(request).unwrap())
            .unwrap_err()
            .code,
        "effects_conflict"
    );
}

#[test]
fn complete_scene_preview_preserves_guards_and_rejects_stale_requests() {
    let (directory, project) = fixture();
    let before = fs::read(directory.path().join("scene.json")).unwrap();
    let observed = project
        .effects(serde_json::from_value(json!({"action":"inspect","scene":"scene.json"})).unwrap())
        .unwrap();
    let request = json!({"action":"preview_scene","scene":"scene.json","ticks":12,"seed":7,"document_revision":observed["document_revision"],"validation_catalog":observed["validation_catalog"]});
    let response = project
        .effects(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    assert_eq!(response["document_revision"], observed["document_revision"]);
    assert_eq!(response["preview"]["snapshot"]["tick"], 12);
    assert_eq!(response["preview"]["gpu_verified"], false);
    assert_eq!(
        fs::read(directory.path().join("scene.json")).unwrap(),
        before
    );
    let mut stale = request;
    stale["document_revision"] = json!("stale");
    assert_eq!(
        project
            .effects(serde_json::from_value(stale).unwrap())
            .unwrap_err()
            .code,
        "effects_conflict"
    );
}

#[test]
fn complete_scene_preview_uses_direct_runtime_float_serialization() {
    let (directory, project) = fixture();
    let observed = project.inspect("scene.json").unwrap();
    let mut source: Value =
        serde_json::from_slice(&fs::read(directory.path().join("scene.json")).unwrap()).unwrap();
    source["entities"][EMITTER]["components"]["engine.transform3d@1"]["translation"] =
        json!([2.1, 3.2, -0.65]);
    apply(&project, &observed, source.clone(), "fractional-position").unwrap();
    let observed = project
        .effects(
            serde_json::from_value(json!({
                "action":"inspect", "scene":"scene.json"
            }))
            .unwrap(),
        )
        .unwrap();
    let response = project
        .effects(
            serde_json::from_value(json!({
                "action":"preview_scene", "scene":"scene.json", "ticks":12, "seed":7,
                "document_revision":observed["document_revision"],
                "validation_catalog":observed["validation_catalog"]
            }))
            .unwrap(),
        )
        .unwrap();
    let simulation =
        engine_runtime::effects_preview(serde_json::from_value(source).unwrap(), 12, 7).unwrap();
    let snapshot = simulation.engine().snapshot().unwrap();
    // This is the direct serialization used by the Wasm state_json transport.
    let expected: Value = serde_json::from_slice(&serde_json::to_vec(&snapshot).unwrap()).unwrap();
    assert_ne!(
        serde_json::to_value(&snapshot).unwrap(),
        expected,
        "The fixture must exercise f32 widening, not only exactly representable values"
    );
    assert_eq!(response["preview"]["snapshot"], expected);
    let particles = engine_features::extract_particles(simulation.engine().world()).unwrap();
    let expected_particles: Value =
        serde_json::from_slice(&serde_json::to_vec(&particles).unwrap()).unwrap();
    assert_eq!(response["preview"]["particles"], expected_particles);
    let checkpoint = simulation.engine().checkpoint().unwrap();
    let expected_checkpoint: Value =
        serde_json::from_slice(&serde_json::to_vec(&checkpoint).unwrap()).unwrap();
    assert_eq!(response["preview"]["checkpoint"], expected_checkpoint);
}
