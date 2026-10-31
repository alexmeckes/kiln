use engine_cli::{project::Project, service::ProjectService};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    time::Duration,
};
const ENTITY: &str = "ca110000-0000-4000-8000-000000000001";
const SURFACE: &str = "engine.surface@1";
fn source(texture: Option<&str>) -> String {
    let textures = texture.map_or(
        json!({}),
        |id| json!({"albedo":{"asset":id,"role":"color"}}),
    );
    json!({
        "format":"engine-material-program", "version":1, "label":"Authoring fixture",
        "parameters":{"amount":{"type":"float","default":1}},
        "textures":textures,
        "source":"fn material_effect(input: MaterialInput) -> MaterialOutput { var output = material_default(input); output.base_color = input.base_color * param_amount(); return output; }"
    }).to_string()
}
fn material(project: &Project, request: Value) -> Value {
    project
        .material(serde_json::from_value(request).unwrap())
        .unwrap()
}
fn fixture() -> (tempfile::TempDir, Project, String) {
    let dir = tempfile::tempdir().unwrap();
    let project = Project::open(dir.path()).unwrap();
    project.create_scene("main.scene.json", "empty").unwrap();
    let texture = project
        .import_asset(include_bytes!("../../../test-assets/particles/atlas.png"))
        .unwrap()["asset_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let observed = project.inspect("main.scene.json").unwrap();
    project.apply("main.scene.json", serde_json::from_value(json!({
        "protocol_version":"1.0","request_id":"create-shape","method":"project.apply","params":{
            "documents":{observed["document_id"].as_str().unwrap():observed["document_revision"]},
            "validation_catalog":engine_cli::store::catalog_revision(),"operations":[{
                "op":"entity.create","document_id":observed["document_id"],"entity_id":ENTITY,
                "entity":{"label":"Surface owner","parent":null,"components":{
                    "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
                    "engine.shape@1":{"kind":"sphere","color":[1,1,1]}
                }}
            }]
        }
    })).unwrap()).unwrap();
    (dir, project, texture)
}
fn inspect(project: &Project, source: &str) -> Value {
    material(
        project,
        json!({"action":"inspect","scene":"main.scene.json","source":{"kind":"inline","source":source}}),
    )
}
fn prepare_request(observed: &Value, source: &str, action: &str) -> Value {
    json!({"action":action,"scene":"main.scene.json","entity_id":ENTITY,
        "source":{"kind":"inline","source":source},"parameters":{"amount":0.25},
        "document_revision":observed["document_revision"],"validation_catalog":observed["validation_catalog"]})
}
fn apply_request(prepared: &Value, request_id: &str) -> Value {
    json!({"protocol_version":"1.0","request_id":request_id,"method":"project.apply","params":{
        "documents":{prepared["document_id"].as_str().unwrap():prepared["document_revision"]},
        "validation_catalog":prepared["validation_catalog"],"operations":prepared["operations"]
    }})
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
    write!(stream,"POST /api/material HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).unwrap();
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
fn public_transports_share_read_only_source_compilation_preparation_and_preview() {
    let (dir, project, texture) = fixture();
    let source = source(Some(&texture));
    let observed = inspect(&project, &source);
    let before = fs::read(dir.path().join("main.scene.json")).unwrap();
    let assets = project.assets().unwrap();
    let requests = [
        json!({"action":"inspect","scene":"main.scene.json","source":{"kind":"inline","source":source}}),
        prepare_request(&observed, &source, "prepare"),
        prepare_request(&observed, &source, "preview"),
    ];
    for request in requests {
        let expected = material(&project, request.clone());
        assert_eq!(expected["read_only"], true);
        assert_eq!(expected["asset_import"]["source"], source);
        assert_eq!(expected["dependencies"][0]["asset_id"], texture);
        if request["action"] == "preview" {
            assert_eq!(expected["preview"]["gpu_verified"], false);
        }
        let mut mcp = engine_cli::mcp::McpAdapter::new(dir.path(), dir.path()).unwrap();
        mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
        mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        let reply = mcp.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"engine_material","arguments":{"request":request}}})).unwrap();
        assert_eq!(reply["result"]["structuredContent"]["result"], expected);
        assert_eq!(http(dir.path(), &request)["result"], expected);
        let path = dir.path().join("request.json");
        fs::write(&path, serde_json::to_vec(&request).unwrap()).unwrap();
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
            .args(["material", "--project"])
            .arg(dir.path())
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
            expected
        );
    }
    assert_eq!(
        fs::read(dir.path().join("main.scene.json")).unwrap(),
        before
    );
    assert_eq!(project.assets().unwrap(), assets);
}

#[test]
fn source_errors_dependencies_and_parameter_types_fail_before_publication() {
    let (dir, project, texture) = fixture();
    let before = project.assets().unwrap();
    for source in [
        "{\"format\":\"engine-material-program\",\"format\":\"other\"}".to_string(),
        "{\"arbitrary\":\"json\"}".to_string(),
        source(Some(&"a".repeat(64))),
    ] {
        assert!(project.import_asset(source.as_bytes()).is_err());
    }
    assert_eq!(project.assets().unwrap(), before);
    let mut invalid: Value = serde_json::from_str(&source(None)).unwrap();
    invalid["source"] = json!(
        "fn material_effect(input: MaterialInput) -> MaterialOutput {
 invalid syntax
}"
    );
    let error = project
        .import_asset(invalid.to_string().as_bytes())
        .unwrap_err();
    assert_eq!(error.code, "material_program_invalid");
    assert!(
        error.details["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| {
                diagnostic["path"] == "/source" && diagnostic["location"]["line"].as_u64().is_some()
            })
    );
    let program = project.import_asset(source(None).as_bytes()).unwrap();
    let error = project
        .import_asset(source(Some(program["asset_id"].as_str().unwrap())).as_bytes())
        .unwrap_err();
    assert_eq!(error.code, "asset_kind_mismatch");
    let source = source(Some(&texture));
    let observed = inspect(&project, &source);
    let mut request = prepare_request(&observed, &source, "prepare");
    request["parameters"]["amount"] = json!([1, 2]);
    assert_eq!(
        project
            .material(serde_json::from_value(request).unwrap())
            .unwrap_err()
            .code,
        "material_parameters_invalid"
    );
    let request = prepare_request(&observed, &source, "prepare");
    fs::write(dir.path().join(format!("assets/{texture}.png")), b"corrupt").unwrap();
    assert_eq!(
        project
            .material(serde_json::from_value(request).unwrap())
            .unwrap_err()
            .code,
        "asset_corrupt"
    );
}

#[test]
fn exact_asset_import_and_guarded_scene_apply_recheck_dependencies_and_retries() {
    let (dir, project, texture) = fixture();
    let source = source(Some(&texture));
    let observed = inspect(&project, &source);
    let request = prepare_request(&observed, &source, "prepare");
    let prepared = material(&project, request.clone());
    let bytes = prepared["asset_import"]["source"]
        .as_str()
        .unwrap()
        .as_bytes();
    let imported = project.import_asset(bytes).unwrap();
    assert_eq!(imported["asset_id"], prepared["asset_id"]);
    assert_eq!(imported["kind"], "material_program");
    assert_eq!(project.import_asset(bytes).unwrap(), imported);
    let apply = apply_request(&prepared, "publish-material");
    let receipt = project
        .apply(
            "main.scene.json",
            serde_json::from_value(apply.clone()).unwrap(),
        )
        .unwrap();
    assert_eq!(
        project
            .apply("main.scene.json", serde_json::from_value(apply).unwrap())
            .unwrap(),
        receipt
    );
    let scene = project.inspect("main.scene.json").unwrap();
    assert_eq!(
        scene["scene"]["entities"][ENTITY]["components"][SURFACE]["program"],
        imported["asset_id"]
    );
    assert_eq!(
        project
            .material(serde_json::from_value(request).unwrap())
            .unwrap_err()
            .code,
        "material_conflict"
    );
    let direct = material(
        &project,
        json!({"action":"inspect","scene":"main.scene.json","source":{"kind":"asset","asset_id":imported["asset_id"]}}),
    );
    assert_eq!(direct["program"], prepared["program"]);
    let source_scene: engine_model::Scene = serde_json::from_value(scene["scene"].clone()).unwrap();
    fs::remove_file(dir.path().join(format!("assets/{texture}.png"))).unwrap();
    assert_eq!(
        project.validate_assets(&source_scene).unwrap_err().code,
        "asset_not_found"
    );
}

#[test]
fn pending_recovery_blocks_material_observation_without_repair() {
    let (dir, project, _) = fixture();
    let pending = dir.path().join(".engine/transactions/pending.json");
    fs::create_dir_all(pending.parent().unwrap()).unwrap();
    fs::write(&pending, b"unresolved decision").unwrap();
    let error=project.material(serde_json::from_value(json!({"action":"inspect","scene":"main.scene.json","source":{"kind":"inline","source":source(None)}})).unwrap()).unwrap_err();
    assert_eq!(error.code, "pending_recovery");
    assert_eq!(fs::read(&pending).unwrap(), b"unresolved decision");
}

fn fake_web(root: &std::path::Path) {
    fs::create_dir_all(root.join("pkg")).unwrap();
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
        fs::write(root.join(name), "fixture").unwrap();
    }
    fs::write(root.join("pkg/engine_web_bg.wasm"), b"\0asm\x01\0\0\0").unwrap();
}

#[test]
fn world_exports_include_dormant_programs_and_unused_textures_and_reject_missing_closure() {
    let (dir, project, texture) = fixture();
    replace_shape_with_effect(
        &project,
        "engine.particle_emitter@1",
        json!({"autoplay":false,"trail":{}}),
    );
    let source = source(Some(&texture));
    let observed = inspect(&project, &source);
    let prepared = material(&project, prepare_request(&observed, &source, "prepare"));
    project.import_asset(source.as_bytes()).unwrap();
    project
        .apply(
            "main.scene.json",
            serde_json::from_value(apply_request(&prepared, "publish-surface")).unwrap(),
        )
        .unwrap();
    // Only the dormant destination scene contains the material. Exporting the
    // empty entry scene still closes over every declared world member.
    let hub = project.create_scene("hub.scene.json", "empty").unwrap();
    let world = json!({
        "entry_scene":hub["document_id"],
        "scenes":{
            hub["document_id"].as_str().unwrap():{"path":"hub.scene.json"},
            prepared["document_id"].as_str().unwrap():{"path":"main.scene.json"}
        },
        "transitions":{"ca110000-0000-4000-8000-000000000011":{
            "label":"Visit material scene","from":hub["document_id"],"to":prepared["document_id"]
        }}
    });
    project.apply("hub.scene.json",serde_json::from_value(json!({
        "protocol_version":"1.0","request_id":"create-world","method":"project.apply","params":{
            "documents":{hub["document_id"].as_str().unwrap():hub["document_revision"]},
            "validation_catalog":engine_cli::store::catalog_revision(),
            "operations":[{"op":"entity.create","document_id":hub["document_id"],"entity_id":"ca110000-0000-4000-8000-000000000012","entity":{
                "label":"World","parent":null,"components":{"engine.world@1":world}
            }}]
        }
    })).unwrap()).unwrap();
    let web = tempfile::tempdir().unwrap();
    fake_web(web.path());
    let output = dir.path().join("export");
    let exported = project
        .export("hub.scene.json", web.path(), &output)
        .unwrap();
    let ids = exported["manifest"]["assets"].as_array().unwrap();
    assert_eq!(ids.len(), 2);
    assert!(ids.contains(&json!(texture)));
    assert!(ids.contains(&prepared["asset_id"]));
    assert_eq!(
        fs::read(output.join(format!(
            "assets/{}.material",
            prepared["asset_id"].as_str().unwrap()
        )))
        .unwrap(),
        source.as_bytes()
    );
    assert!(output.join(format!("assets/{texture}.png")).exists());
    fs::remove_file(dir.path().join(format!("assets/{texture}.png"))).unwrap();
    let failed = dir.path().join("failed-export");
    let error = project
        .export("hub.scene.json", web.path(), &failed)
        .unwrap_err();
    assert_eq!(error.code, "world_invalid");
    assert_eq!(error.details["cause"]["code"], "asset_not_found");
    assert!(!failed.exists());
}

#[test]
fn preview_operations_keep_original_guards_and_admission_revalidates_parameter_types() {
    let (dir, project, texture) = fixture();
    let source = source(None);
    let observed = inspect(&project, &source);
    let preview = material(&project, prepare_request(&observed, &source, "preview"));
    project.import_asset(source.as_bytes()).unwrap();
    let mut invalid = apply_request(&preview, "invalid-parameters");
    invalid["params"]["operations"][0]["value"]["parameters"]["amount"] = json!([1, 2]);
    let before = fs::read(dir.path().join("main.scene.json")).unwrap();
    assert_eq!(
        project
            .apply("main.scene.json", serde_json::from_value(invalid).unwrap())
            .unwrap_err()
            .code,
        "material_parameters_invalid"
    );
    assert_eq!(
        fs::read(dir.path().join("main.scene.json")).unwrap(),
        before
    );
    let mut wrong_kind = apply_request(&preview, "texture-is-not-program");
    wrong_kind["params"]["operations"][0]["value"]["program"] = json!(texture);
    assert_eq!(
        project
            .apply(
                "main.scene.json",
                serde_json::from_value(wrong_kind).unwrap()
            )
            .unwrap_err()
            .code,
        "asset_kind_mismatch"
    );
    let mut changed: Value = serde_json::from_slice(&before).unwrap();
    changed["label"] = json!("Changed after preview");
    project.apply("main.scene.json",serde_json::from_value(json!({
        "protocol_version":"1.0","request_id":"concurrent-edit","method":"project.apply","params":{
            "documents":{observed["document_id"].as_str().unwrap():observed["document_revision"]},
            "validation_catalog":observed["validation_catalog"],
            "operations":[{"op":"scene.replace","document_id":observed["document_id"],"value":changed}]
        }
    })).unwrap()).unwrap();
    assert_eq!(
        project
            .apply(
                "main.scene.json",
                serde_json::from_value(apply_request(&preview, "stale-preview")).unwrap()
            )
            .unwrap_err()
            .code,
        "revision_conflict"
    );
}

#[test]
fn tracked_program_reimport_publishes_new_bytes_and_rechecks_texture_integrity() {
    use engine_cli::store::digest;
    let (dir, project, texture) = fixture();
    let source = source(Some(&texture));
    let observed = inspect(&project, &source);
    let prepared = material(&project, prepare_request(&observed, &source, "prepare"));
    let imported = project.import_asset(source.as_bytes()).unwrap();
    project
        .apply(
            "main.scene.json",
            serde_json::from_value(apply_request(&prepared, "publish-tracked")).unwrap(),
        )
        .unwrap();
    fs::create_dir(dir.path().join("sources")).unwrap();
    fs::write(dir.path().join("sources/program.material"), &source).unwrap();
    let call = |request: Value| project.asset_pipeline(serde_json::from_value(request).unwrap());
    let track = json!({"path":"asset-sources/program.asset.json","expected_revision":null,"source_hash":imported["asset_id"],"track":{
        "id":"ca110000-0000-4000-8000-000000000020","label":"Tracked shader",
        "source_path":"sources/program.material","asset_id":imported["asset_id"],"importer":{"kind":"copy"},
        "bindings":[{"kind":"reference","scene":"main.scene.json","entity_id":ENTITY,"component":SURFACE,"field":"/program"}]
    }});
    let adoption = call(json!({"operation":"prepare","request":track})).unwrap();
    call(json!({"operation":"apply","request_id":"track-program","request":track,"preparation_hash":adoption["preparation_hash"]})).unwrap();
    let recipe = fs::read(dir.path().join("asset-sources/program.asset.json")).unwrap();
    let mut next: Value = serde_json::from_str(&source).unwrap();
    next["label"] = json!("Reviewed next program");
    let next = next.to_string();
    fs::write(dir.path().join("sources/program.material"), &next).unwrap();
    let request = json!({"path":"asset-sources/program.asset.json","expected_revision":digest(&recipe),"source_hash":digest(next.as_bytes())});
    let preparation = call(json!({"operation":"prepare","request":request})).unwrap();
    let texture_path = dir.path().join(format!("assets/{texture}.png"));
    let texture_bytes = fs::read(&texture_path).unwrap();
    fs::write(&texture_path, b"corrupt dependency").unwrap();
    let publication = json!({"operation":"apply","request_id":"reimport-program","request":request,"preparation_hash":preparation["preparation_hash"]});
    assert!(call(publication.clone()).is_err());
    assert_eq!(
        project.inspect("main.scene.json").unwrap()["scene"]["entities"][ENTITY]["components"]
            [SURFACE]["program"],
        imported["asset_id"]
    );
    fs::write(texture_path, texture_bytes).unwrap();
    call(publication).unwrap();
    assert_eq!(
        project.inspect("main.scene.json").unwrap()["scene"]["entities"][ENTITY]["components"]
            [SURFACE]["program"],
        digest(next.as_bytes())
    );
    assert_eq!(
        project
            .asset_bytes(imported["asset_id"].as_str().unwrap())
            .unwrap(),
        source.as_bytes()
    );
}

#[test]
fn dormant_toon_palette_requires_existing_texture_with_matching_dimensions() {
    let (_dir, project, texture) = fixture();
    let mut scene = engine_model::Scene::from_json(
        &fs::read_to_string(project.root().join("main.scene.json")).unwrap(),
    )
    .unwrap();
    scene.entities.get_mut(ENTITY).unwrap().components.insert(
        "engine.material@1".into(),
        json!({"color":[1,1,1],"roughness":0.5,"metallic":0,"shading":"pbr",
            "toon":{"thresholds":[0,1],"palette":texture}}),
    );
    let error = project.validate_assets(&scene).unwrap_err();
    assert_eq!(error.code, "invalid_toon_palette");
    scene
        .entities
        .get_mut(ENTITY)
        .unwrap()
        .components
        .get_mut("engine.material@1")
        .unwrap()["toon"]["palette"] = json!("f".repeat(64));
    assert!(project.validate_assets(&scene).is_err());
}

#[test]
fn post_effect_assets_use_guarded_apply_and_reject_wrong_domains_and_parameters() {
    let (dir, project, texture) = fixture();
    let source = json!({"format":"engine-material-program","version":1,"domain":"post","textures":{"noise":{"asset":texture,"role":"data"}},"parameters":{"amount":{"type":"float","default":0.25}},"source":"fn post_effect(input: PostInput) -> vec4<f32> { return screen_color(input.uv + vec2<f32>(param_amount(),0.)); }"}).to_string();
    let observed = inspect(&project, &source);
    assert_eq!(observed["program"]["domain"], "post");
    assert_eq!(
        project
            .material(
                serde_json::from_value(prepare_request(&observed, &source, "prepare")).unwrap()
            )
            .unwrap_err()
            .code,
        "material_domain_mismatch"
    );
    let imported = project.import_asset(source.as_bytes()).unwrap();
    let inspect = project.inspect("main.scene.json").unwrap();
    let request = |component: &str, value: Value, id: &str| {
        json!({
            "protocol_version":"1.0","request_id":id,"method":"project.apply","params":{
                "documents":{inspect["document_id"].as_str().unwrap():inspect["document_revision"]},
                "validation_catalog":engine_cli::store::catalog_revision(),
                "operations":[{"op":"component.add","document_id":inspect["document_id"],"entity_id":ENTITY,"component":component,"value":value}]
            }
        })
    };
    for (component, value, id) in [
        (
            SURFACE,
            json!({"program":imported["asset_id"]}),
            "wrong-domain",
        ),
        (
            "engine.render_pipeline@1",
            json!({"post":{"effects":[{"program":imported["asset_id"],"parameters":{"unknown":0.5}}]}}),
            "wrong-parameter",
        ),
        (
            "engine.render_pipeline@1",
            json!({"post":{"effects":[{"program":"f".repeat(64)}]}}),
            "missing-program",
        ),
    ] {
        assert!(
            project
                .apply(
                    "main.scene.json",
                    serde_json::from_value(request(component, value, id)).unwrap()
                )
                .is_err()
        );
        assert_eq!(
            project.inspect("main.scene.json").unwrap()["document_revision"],
            inspect["document_revision"]
        );
    }
    let request = request(
        "engine.render_pipeline@1",
        json!({"post":{"effects":[{"program":imported["asset_id"],"parameters":{"amount":0.1}}]}}),
        "post-publish",
    );
    project
        .apply(
            "main.scene.json",
            serde_json::from_value(request.clone()).unwrap(),
        )
        .unwrap();
    project
        .apply("main.scene.json", serde_json::from_value(request).unwrap())
        .unwrap();
    let web = tempfile::tempdir().unwrap();
    fake_web(web.path());
    let output = dir.path().join("post-export");
    let exported = project
        .export("main.scene.json", web.path(), &output)
        .unwrap();
    let assets = exported["manifest"]["assets"].as_array().unwrap();
    assert!(assets.contains(&imported["asset_id"]));
    assert!(assets.contains(&json!(texture)));
    fs::remove_file(dir.path().join(format!("assets/{texture}.png"))).unwrap();
    assert!(
        project
            .export(
                "main.scene.json",
                web.path(),
                &dir.path().join("missing-texture-export")
            )
            .is_err()
    );
}

fn replace_shape_with_effect(project: &Project, component: &str, value: Value) {
    let observed = project.inspect("main.scene.json").unwrap();
    project.apply("main.scene.json", serde_json::from_value(json!({
        "protocol_version":"1.0","request_id":"effect-owner","method":"project.apply","params":{
            "documents":{observed["document_id"].as_str().unwrap():observed["document_revision"]},
            "validation_catalog":engine_cli::store::catalog_revision(),
            "operations":[
                {"op":"component.remove","document_id":observed["document_id"],"entity_id":ENTITY,"component":"engine.shape@1","expected":observed["scene"]["entities"][ENTITY]["components"]["engine.shape@1"]},
                {"op":"component.add","document_id":observed["document_id"],"entity_id":ENTITY,"component":component,"value":value}
            ]
        }
    })).unwrap()).unwrap();
}

#[test]
fn effect_materials_use_guarded_authoring_and_reject_vertex_or_mesh_bindings() {
    for (component, value) in [
        (
            "engine.particle_emitter@1",
            json!({"autoplay":false,"trail":{}}),
        ),
        ("engine.trail_emitter@1", json!({"autoplay":false})),
    ] {
        let (_dir, project, texture) = fixture();
        replace_shape_with_effect(&project, component, value);
        let source = source(Some(&texture));
        let observed = inspect(&project, &source);
        let prepared = material(&project, prepare_request(&observed, &source, "prepare"));
        project.import_asset(source.as_bytes()).unwrap();
        project
            .apply(
                "main.scene.json",
                serde_json::from_value(apply_request(&prepared, "publish-effect")).unwrap(),
            )
            .unwrap();
        let saved = project.inspect("main.scene.json").unwrap();
        assert_ne!(saved["document_revision"], observed["document_revision"]);
        let mut bad = prepare_request(&saved, &source, "prepare");
        bad["validation_catalog"] = observed["validation_catalog"].clone();
        bad["parameters"] = json!({"not_declared":1});
        assert!(
            project
                .material(serde_json::from_value(bad).unwrap())
                .is_err()
        );
        let vertex = json!({"format":"engine-material-program","version":1,"vertex":{"max_displacement":1},"parameters":{"amount":{"type":"float","default":1}},"source":"fn vertex_effect(input: VertexInput) -> VertexOutput { return vertex_default(input); } fn material_effect(input: MaterialInput) -> MaterialOutput { return material_default(input); }"}).to_string();
        let current = inspect(&project, &vertex);
        let result = project.material(
            serde_json::from_value(prepare_request(&current, &vertex, "prepare")).unwrap(),
        );
        assert!(
            result.is_err(),
            "Effect vertex program admitted: {result:?}"
        );
        assert_eq!(
            project.inspect("main.scene.json").unwrap()["document_revision"],
            saved["document_revision"]
        );
    }
}
