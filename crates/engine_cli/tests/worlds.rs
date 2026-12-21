use engine_cli::{project::Project, service::ProjectService, store::digest};
use engine_core::{EngineBuilder, EngineWorld, SystemDescriptor, TickContext};
use engine_features::{SessionContext, request_scene_transition};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::time::Duration;

const META: &str = "ac000000-0000-4000-8000-000000000001";
const GO: &str = "ac000000-0000-4000-8000-000000000002";
const BACK: &str = "ac000000-0000-4000-8000-000000000003";
const ANCHOR: &str = "ac000000-0000-4000-8000-000000000004";
const BAD: &str = "ac000000-0000-4000-8000-000000000005";
const HUB: &str = "scenes/hub.scene.json";
const MISSION: &str = "scenes/mission.scene.json";

struct Fixture {
    directory: tempfile::TempDir,
    project: Project,
    hub: String,
    mission: String,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        let hub = project.create_scene(HUB, "empty").unwrap()["document_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let mission = project.create_scene(MISSION, "empty").unwrap()["document_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let fixture = Self {
            directory,
            project,
            hub,
            mission,
        };
        fixture.replace_component(
            HUB,
            META,
            engine_features::WORLD,
            fixture.graph(),
            "world-create",
        );
        fixture
    }

    fn graph(&self) -> Value {
        json!({
            "entry_scene": self.hub,
            "scenes": {self.hub.clone(): {"path": HUB}, self.mission.clone(): {"path": MISSION}},
            "transitions": {
                GO: {"label": "Depart", "from": self.hub, "to": self.mission},
                BACK: {"label": "Return", "from": self.mission, "to": self.hub}
            }
        })
    }

    fn replace_component(
        &self,
        path: &str,
        entity: &str,
        component: &str,
        value: Value,
        id: &str,
    ) -> Value {
        let inspected = self.project.inspect(path).unwrap();
        let mut scene = inspected["scene"].clone();
        if scene["entities"].get(entity).is_none() {
            scene["entities"][entity] =
                json!({"label":"Fixture entity","parent":null,"components":{}});
        }
        scene["entities"][entity]["components"][component] = value;
        let request = json!({
            "protocol_version": "1.0",
            "request_id": id,
            "method": "project.apply",
            "params": {
                "documents": {inspected["document_id"].as_str().unwrap(): inspected["document_revision"]},
                "validation_catalog": inspected["validation_catalog"],
                "operations": [{"op":"scene.replace","document_id":inspected["document_id"],"value":scene}]
            }
        });
        self.project
            .apply(path, serde_json::from_value(request).unwrap())
            .unwrap()
    }

    fn world(&self, op: &str) -> Result<Value, engine_cli::CliError> {
        self.project
            .world(serde_json::from_value(json!({"path":HUB,"op":op})).unwrap())
    }

    fn web(&self) -> PathBuf {
        let web = self.directory.path().join("web");
        fs::create_dir_all(web.join("pkg")).unwrap();
        for file in [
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
            "pkg/engine_web_bg.wasm",
        ] {
            fs::write(web.join(file), b"fixture").unwrap();
        }
        web
    }
}

#[test]
fn archived_world_policy_uses_guarded_authoring_and_source_bound_session_saves() {
    let fixture = Fixture::new();
    fixture.replace_component(
        HUB,
        META,
        engine_features::WORLD_ARCHIVE,
        json!({"scenes":[fixture.hub, fixture.mission]}),
        "archive-policy",
    );
    let report = fixture.world("bundle").unwrap();
    assert_eq!(report["valid"], true);
    let bundle: engine_runtime::session::WorldBundle =
        serde_json::from_value(report["bundle"].clone()).unwrap();
    let mut session = engine_runtime::session::WorldSession::new(bundle, 7).unwrap();
    session.step(engine_core::InputState::default()).unwrap();
    session
        .prepare_transition(GO, session.status().epoch)
        .unwrap();
    session.activate_pending().unwrap();
    let save = session.save_game("authored archive").unwrap();
    assert!(save.archives.contains_key(&fixture.hub));
    fixture.replace_component(
        HUB,
        META,
        engine_features::WORLD_ARCHIVE,
        json!({"scenes":[fixture.hub]}),
        "revised-archive-policy",
    );
    let changed = fixture.world("bundle").unwrap();
    let bundle = serde_json::from_value(changed["bundle"].clone()).unwrap();
    assert!(engine_runtime::session::WorldSession::from_save(bundle, save).is_err());
}

#[test]
fn graph_discovery_is_read_only_and_graph_edits_keep_guard_retry_and_undo_contracts() {
    let fixture = Fixture::new();
    let before = fs::read(fixture.directory.path().join(HUB)).unwrap();
    let report = fixture.world("inspect").unwrap();
    assert_eq!(report["valid"], true);
    assert_eq!(report["scenes"].as_array().unwrap().len(), 2);
    assert!(report.get("bundle").is_none());
    let bundle = fixture.world("bundle").unwrap();
    assert_eq!(bundle["bundle"]["root_scene"], fixture.hub);
    assert_eq!(
        bundle["bundle"]["scenes"][&fixture.mission]["id"],
        fixture.mission
    );
    assert_eq!(
        before,
        fs::read(fixture.directory.path().join(HUB)).unwrap()
    );
    let description = fixture.project.describe().unwrap();
    assert_eq!(
        description["scenes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["world_root"] == true)
            .count(),
        1
    );

    let inspected = fixture.project.inspect(HUB).unwrap();
    let request = json!({
        "protocol_version":"1.0", "request_id":"rename-edge", "method":"project.apply",
        "params": {
            "documents": {fixture.hub.clone():inspected["document_revision"]},
            "validation_catalog":inspected["validation_catalog"],
            "operations":[{
                "op":"component.set", "document_id":fixture.hub, "entity_id":META,
                "component":engine_features::WORLD, "pointer":format!("/transitions/{GO}/label"),
                "expected":"Depart", "value":"Launch mission"
            }]
        }
    });
    let receipt = fixture
        .project
        .apply(HUB, serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    assert_eq!(
        receipt,
        fixture
            .project
            .apply(HUB, serde_json::from_value(request.clone()).unwrap())
            .unwrap()
    );
    assert_ne!(
        fixture.world("inspect").unwrap()["world_revision"],
        report["world_revision"]
    );
    let mut stale = request;
    stale["request_id"] = json!("stale-edge");
    assert_eq!(
        fixture
            .project
            .apply(HUB, serde_json::from_value(stale).unwrap())
            .unwrap_err()
            .code,
        "revision_conflict"
    );
    fixture
        .project
        .undo(
            HUB,
            receipt["transaction_id"].as_str().unwrap(),
            "undo-edge".into(),
        )
        .unwrap();
    assert_eq!(
        before,
        fs::read(fixture.directory.path().join(HUB)).unwrap()
    );
    assert_eq!(
        fixture.world("inspect").unwrap()["world_revision"],
        report["world_revision"]
    );
}

#[test]
fn graph_resolution_rejects_unreachable_duplicate_missing_and_misbound_scenes() {
    let fixture = Fixture::new();
    let mut graph = fixture.graph();
    graph["transitions"] = json!({});
    fixture.replace_component(HUB, META, engine_features::WORLD, graph, "unreachable");
    assert_eq!(fixture.world("inspect").unwrap_err().code, "world_invalid");

    let mut graph = fixture.graph();
    graph["scenes"][&fixture.mission]["path"] = json!(HUB);
    fixture.replace_component(HUB, META, engine_features::WORLD, graph, "duplicate-path");
    assert_eq!(fixture.world("inspect").unwrap_err().code, "world_invalid");

    let mut graph = fixture.graph();
    graph["transitions"][GO]["entry_anchor"] = json!(ANCHOR);
    fixture.replace_component(HUB, META, engine_features::WORLD, graph, "missing-anchor");
    assert_eq!(fixture.world("inspect").unwrap_err().code, "world_invalid");
    fixture.replace_component(
        MISSION,
        ANCHOR,
        "engine.transform3d@1",
        json!({"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}),
        "anchor",
    );
    assert!(fixture.world("inspect").is_ok());

    // Deliberate uncontrolled external writer fixture: a file's declared UUID
    // must not silently replace a different graph identity.
    let path = fixture.directory.path().join(MISSION);
    let mut source: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    source["id"] = json!(BAD);
    fs::write(&path, serde_json::to_vec(&source).unwrap()).unwrap();
    assert_eq!(fixture.world("inspect").unwrap_err().code, "world_invalid");
    fs::remove_file(&path).unwrap();
    assert!(fixture.world("inspect").is_err());
}

#[test]
fn concurrent_cross_referencing_world_roots_reject_without_lock_order_deadlock() {
    let fixture = Fixture::new();
    // Both documents are locally valid, but each full bundle contains another
    // world root. Graph readers must acquire the same sorted lock set before
    // returning that diagnostic, irrespective of their selected root.
    fixture.replace_component(
        MISSION,
        META,
        engine_features::WORLD,
        fixture.graph(),
        "nested-world",
    );
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(3));
    let (sender, receiver) = std::sync::mpsc::channel();
    let mut workers = Vec::new();
    for path in [HUB, MISSION] {
        let project = fixture.project.clone();
        let barrier = barrier.clone();
        let sender = sender.clone();
        workers.push(std::thread::spawn(move || {
            barrier.wait();
            let error = project
                .world(serde_json::from_value(json!({"path":path})).unwrap())
                .unwrap_err();
            sender.send(error.code).unwrap();
        }));
    }
    barrier.wait();
    for _ in 0..2 {
        assert_eq!(
            receiver.recv_timeout(Duration::from_secs(5)).unwrap(),
            "world_invalid"
        );
    }
    for worker in workers {
        worker.join().unwrap();
    }
}

#[test]
fn world_requests_share_cli_http_mcp_results_and_reject_plain_scenes() {
    let fixture = Fixture::new();
    let request = json!({"path":HUB,"op":"bundle"});
    let expected = fixture.world("bundle").unwrap();
    let no_world = fixture
        .project
        .world(serde_json::from_value(json!({"path":MISSION})).unwrap())
        .unwrap_err();
    assert_eq!(no_world.code, "no_world_definition");
    let request_path = fixture.directory.path().join("world-request.json");
    fs::write(&request_path, serde_json::to_vec(&request).unwrap()).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["world", "--project"])
        .arg(fixture.directory.path())
        .arg("--request")
        .arg(request_path)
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

    let mut adapter = engine_cli::mcp::McpAdapter::new_with_surface(
        fixture.directory.path(),
        fixture.directory.path(),
        true,
        true,
    )
    .unwrap();
    adapter.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    adapter.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let list = adapter
        .handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
        .unwrap();
    assert!(
        list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "kiln_world")
    );
    let response = adapter.handle(json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"engine_world","arguments":{"request":request}}})).unwrap();
    assert_eq!(response["result"]["structuredContent"]["result"], expected);

    let service =
        ProjectService::bind(fixture.directory.path(), fixture.directory.path(), 0).unwrap();
    let address = service.address();
    let worker = std::thread::spawn(move || service.serve_one(Duration::from_secs(5)).unwrap());
    let body = serde_json::to_vec(&request).unwrap();
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(stream, "POST /api/world HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
    stream.write_all(&body).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(worker.join().unwrap());
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    let response: Value = serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(response["result"], expected);
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Progress {
    ticks: u32,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Local {
    ticks: u32,
}

fn application() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(engine_features::FeaturesPlugin)?;
    builder.register_session_resource("fixture.progress@1", Progress::default(), |_| Ok(()))?;
    builder.register_resource("fixture.local@1", Local::default(), |_| Ok(()))?;
    for name in ["go", "back", "bad"] {
        builder.register_action(name, "Fixture transition", 0., 1.)?;
    }
    builder.add_system(SystemDescriptor::new("fixture.play"), play)?;
    Ok(builder)
}

fn play(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    world.resource_mut::<Progress>().unwrap().ticks += 1;
    world.resource_mut::<Local>().unwrap().ticks += 1;
    let edge = if context.input.action("go") > 0. {
        Some(GO)
    } else if context.input.action("back") > 0. {
        Some(BACK)
    } else if context.input.action("bad") > 0. {
        Some(BAD)
    } else {
        None
    };
    if let Some(edge) = edge {
        assert!(
            !world
                .resource::<SessionContext>()
                .unwrap()
                .world_id
                .is_empty()
        );
        request_scene_transition(world, edge)?;
    }
    Ok(())
}

#[test]
fn session_scenario_follows_input_transitions_carries_only_session_resources_and_reports_faults() {
    engine_runtime::install_application(application).unwrap();
    let fixture = Fixture::new();
    let request = json!({
        "mode":"session", "path":HUB, "ticks":3,
        "actions":[{"actions":{"go":1}},{"actions":{"back":1}}],
        "assertions":[
            {"path":"/session_tick","op":"eq","value":3},
            {"path":"/transition_sequence","op":"eq","value":2},
            {"path":"/active_scene","op":"eq","value":fixture.hub},
            {"path":"/active/resources/fixture.progress@1/ticks","op":"eq","value":3},
            {"path":"/active/resources/fixture.local@1/ticks","op":"eq","value":1}
        ]
    });
    let report = fixture
        .project
        .scenario(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    assert_eq!(report["passed"], true, "{report}");
    assert_eq!(report["scenes"].as_array().unwrap().len(), 2);
    let mut compact_request = request.clone();
    compact_request["checkpoint_at"] = json!(1);
    compact_request["response"] = json!({"mode":"compact","paths":["/active/resources/fixture.progress@1/ticks","/active_scene"]});
    let compact = fixture
        .project
        .scenario(serde_json::from_value(compact_request).unwrap())
        .unwrap();
    assert_eq!(compact["passed"], true);
    assert_eq!(compact["state_hash"], report["state_hash"]);
    assert_eq!(compact["world_revision"], report["world_revision"]);
    assert_eq!(compact["fields"][0]["value"], 3);
    assert_eq!(compact["fields"][1]["value"], fixture.hub);
    assert_eq!(compact["continuation"]["passed"], true);
    assert!(compact.get("snapshot").is_none());
    // Checkpoints before travel, at each destination, and at the final boundary.
    for boundary in 0..=3 {
        let mut continued = request.clone();
        continued["checkpoint_at"] = json!(boundary);
        let checked = fixture
            .project
            .scenario(serde_json::from_value(continued).unwrap())
            .unwrap();
        assert_eq!(checked["continuation"]["passed"], true, "{checked}");
        assert_eq!(
            checked["continuation"]["restored_snapshot"],
            report["snapshot"]
        );
    }

    let profiled = fixture
        .project
        .profile(
            serde_json::from_value(json!({
                "scenario":request,"runs":2,"warmup_runs":1,"max_samples":6
            }))
            .unwrap(),
        )
        .unwrap();
    assert_eq!(profiled["passed"], true, "{profiled}");
    assert_eq!(profiled["reference"]["state_hash"], report["state_hash"]);
    assert_eq!(profiled["validation"]["exact_snapshot_replay"], true);
    assert_eq!(
        profiled["identity"]["source"]["scenes"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(profiled["timings"]["session.step_total"]["count"], 6);
    assert_eq!(profiled["timings"]["system.fixture.play"]["count"], 6);
    assert!(
        profiled["slow_ticks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tick| tick["scene_id"] == fixture.mission)
    );
    assert_eq!(
        report["snapshot"],
        fixture
            .project
            .scenario(serde_json::from_value(request).unwrap())
            .unwrap()["snapshot"]
    );
    let failure = fixture
        .project
        .scenario(
            serde_json::from_value(json!({
                "mode":"session", "path":HUB, "ticks":3,
                "actions":[{"actions":{"bad":1}}],
                "assertions":[{"path":"/active_scene","op":"eq","value":fixture.hub}]
            }))
            .unwrap(),
        )
        .unwrap();
    assert_eq!(failure["passed"], false);
    assert!(failure["fault"]["code"].is_string(), "{failure}");
    assert_eq!(failure["snapshot"]["active_scene"], fixture.hub);
    assert_eq!(failure["assertions"][0]["passed"], false);
}

#[test]
fn world_export_contains_all_scene_content_and_destination_only_assets_with_verified_hashes() {
    let fixture = Fixture::new();
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&38u32.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&8000u32.to_le_bytes());
    wav.extend_from_slice(&16000u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&2u32.to_le_bytes());
    wav.extend_from_slice(&0i16.to_le_bytes());
    let asset = fixture.project.import_asset(&wav).unwrap()["asset_id"]
        .as_str()
        .unwrap()
        .to_owned();
    fixture.replace_component(
        MISSION,
        ANCHOR,
        "engine.audio_source@1",
        json!({"asset":asset}),
        "mission-audio",
    );
    let output = fixture.directory.path().join("exports/world");
    let result = fixture
        .project
        .export(HUB, &fixture.web(), &output)
        .unwrap();
    let manifest = &result["manifest"];
    assert_eq!(manifest["entry_kind"], "world");
    assert_eq!(manifest["entry_world"], "world.json");
    assert_eq!(manifest["world_scenes"].as_array().unwrap().len(), 2);
    assert_eq!(manifest["assets"], json!([asset]));
    assert_eq!(fs::read(output.join("assets").join(&asset)).unwrap(), wav);
    let bundle: Value =
        serde_json::from_slice(&fs::read(output.join("world.json")).unwrap()).unwrap();
    assert_eq!(
        bundle["scenes"][&fixture.mission]["entities"][ANCHOR]["components"]["engine.audio_source@1"]
            ["asset"],
        asset
    );
    for payload in manifest["payloads"].as_array().unwrap() {
        assert_eq!(
            digest(&fs::read(output.join(payload["path"].as_str().unwrap())).unwrap()),
            payload["sha256"]
        );
    }
    assert_eq!(
        fixture
            .project
            .export(HUB, &fixture.web(), &output)
            .unwrap_err()
            .code,
        "output_exists"
    );
}
