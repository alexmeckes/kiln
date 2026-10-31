use engine_cli::{project::Project, service::ProjectService};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    time::Duration,
};

const OWNER: &str = "bf000000-0000-4000-8000-000000000001";
const SCENE: &str = "scene.json";
const BEHAVIOR: &str = "engine.behavior@1";

fn behavior(project: &Project, request: Value) -> Value {
    project
        .behavior(serde_json::from_value(request).unwrap())
        .unwrap()
}

fn publish(project: &Project, observation: &Value, operations: Value, id: &str) -> Value {
    project.apply(SCENE, serde_json::from_value(json!({
        "protocol_version":"1.0", "request_id":id, "method":"project.apply",
        "params":{
            "documents":{observation["document_id"].as_str().unwrap():observation["document_revision"]},
            "validation_catalog":observation["validation_catalog"], "operations":operations,
        }
    })).unwrap()).unwrap()
}

fn fixture() -> (tempfile::TempDir, Project) {
    let directory = tempfile::tempdir().unwrap();
    let project = Project::open(directory.path()).unwrap();
    project.create_scene(SCENE, "empty").unwrap();
    let observed = project.inspect(SCENE).unwrap();
    publish(
        &project,
        &observed,
        json!([{
            "op":"entity.create", "document_id":observed["document_id"], "entity_id":OWNER,
            "entity":{"label":"Behavior owner","parent":null,"components":{}},
        }]),
        "create-owner",
    );
    (directory, project)
}

fn candidate() -> Value {
    json!({
        "initial":"closed", "parameters":{"delay":{"type":"integer","value":3}},
        "states":[
            {"name":"closed","transitions":[{"to":"open","trigger":{"kind":"after","ticks":{"kind":"parameter","name":"delay"}}}]},
            {"name":"open"},
        ],
    })
}

fn prepare(observed: &Value) -> Value {
    json!({"action":"prepare","scene":SCENE,"entity_id":OWNER,
        "document_revision":observed["document_revision"],
        "validation_catalog":observed["validation_catalog"],"candidate":candidate()})
}

fn http(directory: &std::path::Path, request: &Value) -> Value {
    let service = ProjectService::bind(directory, directory, 0).unwrap();
    let address = service.address();
    let worker = std::thread::spawn(move || service.serve_one(Duration::from_secs(20)).unwrap());
    let body = serde_json::to_vec(request).unwrap();
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    write!(stream, "POST /api/behavior HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
    stream.write_all(&body).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(worker.join().unwrap());
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    let body = if headers
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        let mut remaining = body;
        let mut decoded = String::new();
        loop {
            let (size, data) = remaining.split_once("\r\n").unwrap();
            let size = usize::from_str_radix(size.split(';').next().unwrap(), 16).unwrap();
            if size == 0 {
                break;
            }
            decoded.push_str(&data[..size]);
            remaining = &data[size + 2..];
        }
        decoded
    } else {
        body.into()
    };
    serde_json::from_str(&body).unwrap()
}

#[test]
fn transport_discovery_and_preparation_are_equal_and_read_only() {
    let (directory, project) = fixture();
    let observed = behavior(&project, json!({"action":"inspect","scene":SCENE}));
    let before = fs::read(directory.path().join(SCENE)).unwrap();
    for request in [
        json!({"action":"inspect","scene":SCENE,"entity_id":OWNER}),
        prepare(&observed),
        json!({"action":"prepare_tree","scene":SCENE,"entity_id":OWNER,"document_revision":observed["document_revision"],"validation_catalog":observed["validation_catalog"],"candidate":{"root":"wait","nodes":{"wait":{"kind":"wait","trigger":{"kind":"after","ticks":{"kind":"literal","value":{"type":"integer","value":2}}}}}}}),
    ] {
        let expected = behavior(&project, request.clone());
        assert_eq!(expected["read_only"], true);
        assert_eq!(http(directory.path(), &request)["result"], expected);
        let mut mcp = engine_cli::mcp::McpAdapter::new(directory.path(), directory.path()).unwrap();
        mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
        mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        let reply = mcp.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"engine_behavior","arguments":{"request":request}}})).unwrap();
        assert_eq!(reply["result"]["structuredContent"]["result"], expected);
        let path = directory.path().join("request.json");
        fs::write(&path, serde_json::to_vec(&request).unwrap()).unwrap();
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
            .args(["behavior", "--project"])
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
    assert!(!observed["contracts"].is_null());
}

#[test]
fn exact_prepared_operations_retry_and_undo_with_original_guards() {
    let (directory, project) = fixture();
    let before = fs::read(directory.path().join(SCENE)).unwrap();
    let observed = behavior(&project, json!({"action":"inspect","scene":SCENE}));
    let request = prepare(&observed);
    let prepared = behavior(&project, request.clone());
    let receipt = publish(
        &project,
        &prepared,
        prepared["operations"].clone(),
        "install-behavior",
    );
    assert_eq!(
        publish(
            &project,
            &prepared,
            prepared["operations"].clone(),
            "install-behavior"
        ),
        receipt
    );
    assert_eq!(
        project
            .behavior(serde_json::from_value(request).unwrap())
            .unwrap_err()
            .code,
        "behavior_conflict"
    );
    let current = behavior(
        &project,
        json!({"action":"inspect","scene":SCENE,"entity_id":OWNER}),
    );
    assert_eq!(current["entities"][0]["behavior"]["initial"], "closed");
    assert_eq!(
        behavior(&project, prepare(&current))["operations"],
        json!([])
    );
    project
        .undo(
            SCENE,
            receipt["transaction_id"].as_str().unwrap(),
            "undo-behavior".into(),
        )
        .unwrap();
    assert_eq!(fs::read(directory.path().join(SCENE)).unwrap(), before);
}

#[test]
fn bad_graphs_bindings_and_guards_never_change_source() {
    let (directory, project) = fixture();
    let before = fs::read(directory.path().join(SCENE)).unwrap();
    let observed = behavior(&project, json!({"action":"inspect","scene":SCENE}));
    for invalid in [
        {
            let mut v = candidate();
            v["initial"] = json!("absent");
            v
        },
        {
            let mut v = candidate();
            v["states"][0]["transitions"][0]["to"] = json!("absent");
            v
        },
        {
            let mut v = candidate();
            v["states"][0]["enter"] = json!([{"capability":"game.unknown"}]);
            v
        },
        {
            let mut v = candidate();
            v["states"][0]["transitions"][0]["trigger"] =
                json!({"kind":"input","action":"game.unknown"});
            v
        },
        {
            let mut v = candidate();
            v["bindings"] =
                json!([{"name":"missing","entity_id":"bf000000-0000-4000-8000-000000000002"}]);
            v
        },
    ] {
        let mut request = prepare(&observed);
        request["candidate"] = invalid;
        assert_eq!(
            project
                .behavior(serde_json::from_value(request).unwrap())
                .unwrap_err()
                .code,
            "behavior_candidate_invalid"
        );
    }
    let mut stale = prepare(&observed);
    stale["validation_catalog"] = json!("stale");
    assert_eq!(
        project
            .behavior(serde_json::from_value(stale).unwrap())
            .unwrap_err()
            .code,
        "behavior_conflict"
    );
    assert_eq!(fs::read(directory.path().join(SCENE)).unwrap(), before);
}

#[test]
fn pagination_requires_the_original_observation() {
    let (_directory, project) = fixture();
    let observed = behavior(&project, json!({"action":"inspect","scene":SCENE}));
    let prepared = behavior(&project, prepare(&observed));
    publish(
        &project,
        &prepared,
        prepared["operations"].clone(),
        "install-behavior",
    );
    let request = json!({"action":"inspect","scene":SCENE,"after_entity_id":OWNER});
    assert_eq!(
        project
            .behavior(serde_json::from_value(request).unwrap())
            .unwrap_err()
            .code,
        "behavior_invalid"
    );
    let request = json!({"action":"inspect","scene":SCENE,"after_entity_id":OWNER,
        "document_revision":observed["document_revision"],"validation_catalog":observed["validation_catalog"]});
    assert_eq!(
        project
            .behavior(serde_json::from_value(request).unwrap())
            .unwrap_err()
            .code,
        "behavior_conflict"
    );
}

#[test]
fn custom_application_validation_runs_without_startup() {
    fn factory() -> Result<engine_core::EngineBuilder, String> {
        let mut builder = engine_core::EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin)?;
        builder.register_action("interact", "Registered after feature types", 0., 1.)?;
        builder.add_startup_system(
            engine_core::SystemDescriptor::new("game.must_not_run"),
            |_, _| Err("Authoring invoked gameplay".into()),
        )?;
        builder.model_registry_mut().register_scene_validator(
            "game.behavior_policy@1",
            |scene| {
                if scene.entities.values().any(|e| {
                    e.components
                        .get(BEHAVIOR)
                        .is_some_and(|v| v["initial"] == "forbidden")
                }) {
                    vec![engine_model::Diagnostic::new(
                        "game.behavior_policy",
                        "/entities",
                        "Forbidden initial state",
                    )]
                } else {
                    vec![]
                }
            },
        )?;
        Ok(builder)
    }
    engine_runtime::install_application(factory).unwrap();
    let (_directory, project) = fixture();
    let observed = behavior(&project, json!({"action":"inspect","scene":SCENE}));
    assert_eq!(behavior(&project, prepare(&observed))["read_only"], true);
    let mut input = prepare(&observed);
    input["candidate"]["states"][0]["transitions"][0]["trigger"] =
        json!({"kind":"input","action":"interact"});
    assert_eq!(behavior(&project, input)["read_only"], true);
    let mut request = prepare(&observed);
    request["candidate"] = json!({"initial":"forbidden","states":[{"name":"forbidden"}]});
    let error = project
        .behavior(serde_json::from_value(request).unwrap())
        .unwrap_err();
    assert_eq!(error.code, "behavior_candidate_invalid");
    assert!(
        error.details["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "game.behavior_policy")
    );
}

#[test]
fn integration_capabilities_are_discoverable_and_prepare_checks_bound_entities() {
    let (directory, project) = fixture();
    let before = fs::read(directory.path().join(SCENE)).unwrap();
    let observed = behavior(&project, json!({"action":"inspect","scene":SCENE}));
    let commands = observed["contracts"]["commands"].as_array().unwrap();
    let conditions = observed["contracts"]["conditions"].as_array().unwrap();
    for name in [
        "navigation.move_to",
        "navigation.cancel",
        "sprite.set_clip",
        "rig.set_clip",
        "animation.text",
    ] {
        assert!(
            commands.iter().any(|item| item["name"] == name),
            "missing {name}"
        );
    }
    for name in [
        "navigation.arrived",
        "physics.sensor_entered",
        "physics2d.contact_exited",
        "sprite.marker",
        "rig.finished_event",
    ] {
        assert!(
            conditions.iter().any(|item| item["name"] == name),
            "missing {name}"
        );
    }
    let contact = conditions
        .iter()
        .find(|item| item["name"] == "physics2d.contact_touching")
        .unwrap();
    assert_eq!(contact["arguments"]["other"], "entity");
    // Discovery must expose the same admission contracts as preparation, with no
    // fallback to arbitrary UUID text or commands on missing target components.
    for call in [
        json!({"capability":"navigation.cancel"}),
        json!({"capability":"sprite.play"}),
        json!({"capability":"rig.play"}),
    ] {
        let mut request = prepare(&observed);
        request["candidate"]["states"][0]["enter"] = json!([call]);
        let error = project
            .behavior(serde_json::from_value(request).unwrap())
            .unwrap_err();
        assert_eq!(error.code, "behavior_candidate_invalid");
    }
    assert_eq!(fs::read(directory.path().join(SCENE)).unwrap(), before);
}

#[test]
fn interaction_preparation_preserves_entity_bindings_and_original_publication_guards() {
    let (directory, project) = fixture();
    let other = "bf000000-0000-4000-8000-000000000002";
    let observed = project.inspect(SCENE).unwrap();
    let transform = json!(engine_core::Transform::default());
    // Public authored JSON exercises the selected runtime registry without
    // coupling this transport test to the optional solver crate.
    let body = json!({"kind":"dynamic"});
    let collider = json!({"shape":"box","sensor":false});
    publish(
        &project,
        &observed,
        json!([
            {"op":"component.add","document_id":observed["document_id"],"entity_id":OWNER,"component":"engine.transform3d@1","value":transform},
            {"op":"component.add","document_id":observed["document_id"],"entity_id":OWNER,"component":"engine.rigid_body2d@1","value":body},
            {"op":"component.add","document_id":observed["document_id"],"entity_id":OWNER,"component":"engine.collider2d@1","value":collider},
            {"op":"entity.create","document_id":observed["document_id"],"entity_id":other,"entity":{"label":"Other body","parent":null,"components":{
                "engine.transform3d@1":transform, "engine.rigid_body2d@1":body, "engine.collider2d@1":collider
            }}}
        ]),
        "create-interaction-pair",
    );
    let observed = behavior(&project, json!({"action":"inspect","scene":SCENE}));
    let before = fs::read(directory.path().join(SCENE)).unwrap();
    let mut request = prepare(&observed);
    request["candidate"] = json!({"initial":"waiting","bindings":[{"name":"other","entity_id":other}],"states":[
        {"name":"waiting","transitions":[{"to":"touching","trigger":{"kind":"always"},"conditions":[{
            "capability":"physics2d.contact_touching","arguments":{"other":{"kind":"binding","name":"other"}}
        }]}]}, {"name":"touching"}
    ]});
    let prepared = behavior(&project, request.clone());
    assert_eq!(prepared["document_revision"], observed["document_revision"]);
    assert_eq!(
        prepared["validation_catalog"],
        observed["validation_catalog"]
    );
    assert_eq!(
        prepared["candidate_component"][BEHAVIOR]["bindings"][0]["entity_id"],
        other
    );
    assert_eq!(fs::read(directory.path().join(SCENE)).unwrap(), before);
    let mut hidden = request.clone();
    hidden["candidate"]["states"][0]["transitions"][0]["conditions"][0]["arguments"]["other"] =
        json!({"kind":"literal","value":{"type":"text","value":other}});
    assert_eq!(
        project
            .behavior(serde_json::from_value(hidden).unwrap())
            .unwrap_err()
            .code,
        "behavior_candidate_invalid"
    );
    publish(
        &project,
        &observed,
        prepared["operations"].clone(),
        "publish-interaction-behavior",
    );
    assert_eq!(
        project
            .behavior(serde_json::from_value(request).unwrap())
            .unwrap_err()
            .code,
        "behavior_conflict"
    );
}
#[test]
fn hierarchy_and_tree_prepare_are_guarded_source_only_and_shared_across_transports() {
    for kind in ["fsm", "memory", "reactive", "parallel"] {
        let tree = kind != "fsm";
        let (directory, project) = fixture();
        let observed = behavior(&project, json!({"action":"inspect","scene":SCENE}));
        let candidate = if kind == "reactive" {
            json!({"root":"wait","nodes":{"wait":{"kind":"reactive_selector","branches":[{"conditions":[],"child":"work"}]},"work":{"kind":"task","start":[{"capability":"signal.broadcast","arguments":{"name":{"kind":"literal","value":{"type":"text","value":"never_run_in_prepare"}}}}],"timeout_ticks":2}}})
        } else if kind == "parallel" {
            json!({"root":"wait","nodes":{"wait":{"kind":"parallel","children":["a","b"],"success":"any"},"a":{"kind":"task","timeout_ticks":2},"b":{"kind":"task","timeout_ticks":2}}})
        } else if tree {
            json!({"root":"wait","nodes":{"wait":{"kind":"wait","trigger":{"kind":"after","ticks":{"kind":"literal","value":{"type":"integer","value":2}}}}}})
        } else {
            json!({"initial":"alive","states":[{"name":"alive","initial":"idle"},{"name":"idle","parent":"alive"}]})
        };
        let request = json!({"action":if tree{"prepare_tree"}else{"prepare"},"scene":SCENE,"entity_id":OWNER,"candidate":candidate,"document_revision":observed["document_revision"],"validation_catalog":observed["validation_catalog"]});
        let before = fs::read(directory.path().join(SCENE)).unwrap();
        let prepared = behavior(&project, request.clone());
        assert_eq!(prepared["read_only"], true);
        assert_eq!(http(directory.path(), &request)["result"], prepared);
        assert_eq!(fs::read(directory.path().join(SCENE)).unwrap(), before);
        let receipt = publish(
            &project,
            &prepared,
            prepared["operations"].clone(),
            "new-composition",
        );
        assert_eq!(
            publish(
                &project,
                &prepared,
                prepared["operations"].clone(),
                "new-composition"
            ),
            receipt
        );
        assert_eq!(
            project
                .behavior(serde_json::from_value(request).unwrap())
                .unwrap_err()
                .code,
            "behavior_conflict"
        );
        let inspected = behavior(&project, json!({"action":"inspect","scene":SCENE}));
        assert_eq!(inspected["entities"].as_array().unwrap().len(), 1);
        assert_eq!(
            inspected["entities"][0][if tree { "behavior_tree" } else { "behavior" }]
                [if tree { "root" } else { "initial" }],
            if tree { "wait" } else { "alive" }
        );
    }
}

#[test]
fn regions_prepare_inspect_and_stale_publication_share_existing_guards() {
    let (_dir, project) = fixture();
    let observed = behavior(
        &project,
        json!({"action":"inspect","scene":SCENE,"entity_id":OWNER}),
    );
    let request = json!({"action":"prepare_regions","scene":SCENE,"entity_id":OWNER,
        "document_revision":observed["document_revision"],"validation_catalog":observed["validation_catalog"],
        "candidate":{"regions":[{"name":"movement","behavior":candidate()},{"name":"action","behavior":candidate()}]}});
    let prepared = behavior(&project, request.clone());
    assert_eq!(
        project.inspect(SCENE).unwrap()["document_revision"],
        observed["document_revision"]
    );
    let invalid = {
        let mut v = request.clone();
        v["candidate"]["regions"][1]["name"] = json!("movement");
        v
    };
    assert!(
        project
            .behavior(serde_json::from_value(invalid).unwrap())
            .is_err()
    );
    publish(
        &project,
        &observed,
        prepared["operations"].clone(),
        "install-regions",
    );
    let current = behavior(&project, json!({"action":"inspect","scene":SCENE}));
    assert_eq!(
        current["entities"][0]["behavior_regions"]["regions"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(
        current["contracts"]["commands"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "behavior.region_signal")
    );
    let error = project
        .behavior(serde_json::from_value(request).unwrap())
        .unwrap_err();
    assert_eq!(error.code, "behavior_conflict");
    let mut bad = json!({"action":"prepare_regions","scene":SCENE,"entity_id":OWNER,
        "document_revision":current["document_revision"],"validation_catalog":current["validation_catalog"],
        "candidate":{"regions":[{"name":"movement","behavior":candidate()}]}});
    bad["candidate"]["regions"][0]["behavior"]["states"][0]["transitions"][0]["trigger"] =
        json!({"kind":"input","action":"unknown.region.action"});
    assert!(
        project
            .behavior(serde_json::from_value(bad).unwrap())
            .is_err()
    );
}
