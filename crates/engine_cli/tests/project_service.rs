use engine_cli::{project::Project, service::ProjectService, store::ApplyRequest};
use serde_json::{Value, json};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
use tempfile::TempDir;

const PARENT: &str = "de000000-0000-4000-8000-000000000001";
const CHILD: &str = "de000000-0000-4000-8000-000000000002";

#[test]
fn ui_layout_transports_observe_the_same_guarded_authored_scene_without_writes() {
    let fixture = Fixture::new();
    fixture
        .apply(fixture.request(
            "responsive-ui",
            vec![json!({"op":"entity.create","entity_id":PARENT,"entity":{
                "label":"Responsive panel","parent":null,"components":{
                    "engine.ui@1":{"kind":"panel","rect":[0,0,100,80],"anchor":"center"},
                    "engine.ui_layout@1":{"width":{"kind":"percent","value":50}}
                }
            }})],
        ))
        .unwrap();
    let before = fixture.inspected();
    let request = json!({"scene":"scenes/test.scene.json","viewport":[400,300]});
    let expected = fixture
        .project
        .ui_layout(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    assert_eq!(
        expected["layout"]["elements"][PARENT]["rect"],
        json!([100.0, 110.0, 200.0, 80.0])
    );
    assert_eq!(expected["scope"], "authored_ui_without_startup");
    let server = HttpServer::new(&fixture);
    let (status, bytes) = server.request(
        "POST",
        "/api/ui-layout",
        "application/json",
        &serde_json::to_vec(&request).unwrap(),
        "",
    );
    assert_eq!(status, 200);
    let http: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(http["result"], expected);
    let path = fixture.root.join("ui-query.json");
    fs::write(&path, serde_json::to_vec(&request).unwrap()).unwrap();
    let cli = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["ui-layout", "--project"])
        .arg(&fixture.root)
        .arg("--request")
        .arg(path)
        .output()
        .unwrap();
    assert!(
        cli.status.success(),
        "{}",
        String::from_utf8_lossy(&cli.stderr)
    );
    let cli: Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(cli["result"], expected);
    let mut mcp = engine_cli::mcp::McpAdapter::new(&fixture.root, &fixture.web).unwrap();
    mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let reply=mcp.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"engine_ui_layout","arguments":{"request":request}}})).unwrap();
    assert_eq!(reply["result"]["structuredContent"]["result"], expected);
    assert_eq!(fixture.inspected(), before);
    assert!(
        fixture
            .project
            .ui_layout(
                serde_json::from_value(
                    json!({"scene":"../outside.scene.json","viewport":[400,300]})
                )
                .unwrap()
            )
            .is_err()
    );
    assert!(
        fixture
            .project
            .ui_layout(
                serde_json::from_value(
                    json!({"scene":"scenes/test.scene.json","viewport":[0,300]})
                )
                .unwrap()
            )
            .is_err()
    );
}

#[test]
fn ui_layout_batch_matches_single_queries_and_rejects_stale_or_invalid_batches() {
    let fixture = Fixture::new();
    fixture
        .apply(fixture.request(
            "batch-panel",
            vec![json!({"op":"entity.create","entity_id":PARENT,"entity":{
                "label":"Oversized panel","parent":null,"components":{
                    "engine.ui@1":{"kind":"panel","rect":[0,0,2000,2000],"anchor":"top_left"}
                }
            }})],
        ))
        .unwrap();
    let queries = [[400, 300], [800, 600], [400, 300]]
        .map(|viewport| json!({"scene":"scenes/test.scene.json","viewport":viewport}));
    let expected: Vec<_> = queries
        .iter()
        .map(|query| {
            fixture
                .project
                .ui_layout(serde_json::from_value(query.clone()).unwrap())
                .unwrap()
        })
        .collect();
    assert!(
        !expected[0]["layout"]["diagnostics"]
            .as_array()
            .unwrap()
            .is_empty(),
        "Negative layout must actually produce diagnostics"
    );
    let request = json!({"validation_catalog":expected[0]["validation_catalog"],"queries":queries.iter().map(|query|json!({"query":query,"document_revision":expected[0]["document_revision"]})).collect::<Vec<_>>()});
    let before = fixture.inspected();
    let batch = fixture
        .project
        .ui_layout_batch(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    assert_eq!(batch["results"], json!(expected));
    let server = HttpServer::new(&fixture);
    let (status, bytes) = server.request(
        "POST",
        "/api/ui-layout-batch",
        "application/json",
        &serde_json::to_vec(&request).unwrap(),
        "",
    );
    assert_eq!(status, 200);
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap()["result"],
        batch
    );
    let path = fixture.root.join("ui-batch.json");
    fs::write(&path, serde_json::to_vec(&request).unwrap()).unwrap();
    let cli = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["ui-layout-batch", "--project"])
        .arg(&fixture.root)
        .arg("--request")
        .arg(path)
        .output()
        .unwrap();
    assert!(
        cli.status.success(),
        "{}",
        String::from_utf8_lossy(&cli.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&cli.stdout).unwrap()["result"],
        batch
    );
    let mut mcp = engine_cli::mcp::McpAdapter::new(&fixture.root, &fixture.web).unwrap();
    mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let reply=mcp.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"engine_ui_layout_batch","arguments":{"request":request}}})).unwrap();
    assert_eq!(reply["result"]["structuredContent"]["result"], batch);
    for (pointer, value, code) in [
        (
            "/validation_catalog",
            json!("stale"),
            "ui_batch_catalog_changed",
        ),
        (
            "/queries/1/document_revision",
            json!("stale"),
            "ui_batch_scene_changed",
        ),
        (
            "/queries/1/query/viewport",
            json!([0, 300]),
            "ui_layout_invalid",
        ),
        ("/queries", json!([]), "ui_batch_limit"),
        (
            "/queries",
            json!(vec![request["queries"][0].clone(); 17]),
            "ui_batch_limit",
        ),
        (
            "/queries/1/query/scene",
            json!("x".repeat(65536)),
            "ui_batch_limit",
        ),
    ] {
        let mut invalid = request.clone();
        *invalid.pointer_mut(pointer).unwrap() = value;
        let error = fixture
            .project
            .ui_layout_batch(serde_json::from_value(invalid).unwrap())
            .unwrap_err();
        assert_eq!(error.code, code);
    }
    let mut outside = request.clone();
    outside["queries"][1]["query"]["scene"] = json!("../outside.scene.json");
    assert!(
        fixture
            .project
            .ui_layout_batch(serde_json::from_value(outside).unwrap())
            .is_err()
    );
    assert_eq!(fixture.inspected(), before);
}

#[test]
fn character_http_and_cli_share_the_project_inspection_result() {
    let fixture = Fixture::new();
    let asset = fixture
        .project
        .import_asset(include_bytes!(
            "../../../test-assets/characters/CesiumMan/CesiumMan.glb"
        ))
        .unwrap();
    let request = json!({"operation":"inspect","asset_id":asset["asset_id"]});
    let expected = fixture
        .project
        .character(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    let server = HttpServer::new(&fixture);
    let (status, bytes) = server.request(
        "POST",
        "/api/character",
        "application/json",
        &serde_json::to_vec(&request).unwrap(),
        "",
    );
    assert_eq!(status, 200);
    let http: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(http["ok"], true);
    assert_eq!(http["result"], expected);
    let path = fixture.root.join("inspect-character.json");
    fs::write(&path, serde_json::to_vec(&request).unwrap()).unwrap();
    let cli = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["character", "--project"])
        .arg(&fixture.root)
        .arg("--request")
        .arg(path)
        .output()
        .unwrap();
    assert!(
        cli.status.success(),
        "{}",
        String::from_utf8_lossy(&cli.stderr)
    );
    let cli: Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(cli["result"], expected);
}

#[test]
fn export_retains_explicit_bounded_attribution_without_copying_project_documents() {
    let fixture = Fixture::new();
    fs::write(
        fixture.root.join("CREDITS.md"),
        "Model attribution and license URL\n",
    )
    .unwrap();
    fs::write(
        fixture.root.join("README.md"),
        "Authoring-only documentation",
    )
    .unwrap();
    let output = fixture.root.join("export-credits");
    fixture
        .project
        .export("scenes/test.scene.json", &fixture.web, &output)
        .unwrap();
    assert_eq!(
        fs::read_to_string(output.join("CREDITS.md")).unwrap(),
        "Model attribution and license URL\n"
    );
    assert!(!output.join("README.md").exists());
    let manifest: Value =
        serde_json::from_slice(&fs::read(output.join("export-manifest.json")).unwrap()).unwrap();
    assert!(
        manifest["payloads"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["path"] == "CREDITS.md" && p["sha256"].as_str().unwrap().len() == 64)
    );
    fs::write(fixture.root.join("CREDITS.md"), vec![b'a'; 64 * 1024 + 1]).unwrap();
    let rejected = fixture.root.join("export-too-large");
    assert!(
        fixture
            .project
            .export("scenes/test.scene.json", &fixture.web, &rejected)
            .is_err()
    );
    assert!(!rejected.exists());
}

#[test]
fn discovery_does_not_treat_exported_scene_copies_as_authored_documents() {
    let fixture = Fixture::new();
    fixture
        .project
        .export(
            "scenes/test.scene.json",
            &fixture.web,
            &fixture.root.join("exports/nested/release"),
        )
        .unwrap();
    let description = fixture.project.describe().unwrap();
    assert_eq!(description["scenes"].as_array().unwrap().len(), 1);
    assert_eq!(description["scenes"][0]["path"], "scenes/test.scene.json");
    assert!(
        fixture
            .root
            .join("exports/nested/release/scene.json")
            .is_file()
    );
}

struct Fixture {
    _directory: TempDir,
    root: PathBuf,
    web: PathBuf,
    project: Project,
}
impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("project");
        let web = directory.path().join("web");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&web).unwrap();
        fs::create_dir(web.join("pkg")).unwrap();
        fs::write(
            web.join("index.html"),
            "<!doctype html><title>Engine fixture</title>",
        )
        .unwrap();
        fs::write(web.join("app.js"), "fetch('./scene.json')").unwrap();
        fs::write(
            web.join("player.html"),
            "<!doctype html><title>Player fixture</title>",
        )
        .unwrap();
        for file in [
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
            "pkg/engine_web.js",
        ] {
            fs::write(web.join(file), "/* runtime fixture */").unwrap();
        }
        fs::write(web.join("package.json"), r#"{"type":"module"}"#).unwrap();
        fs::write(web.join("studio-secret.js"), "This must never ship").unwrap();
        fs::create_dir(web.join("api")).unwrap();
        fs::write(web.join("api/private.json"), "{}").unwrap();
        fs::write(web.join("pkg/engine_web_bg.wasm"), b"\0asm\x01\0\0\0").unwrap();
        let project = Project::open(&root).unwrap();
        project
            .create_scene("scenes/test.scene.json", "empty")
            .unwrap();
        Self {
            _directory: directory,
            root,
            web,
            project,
        }
    }
    fn inspected(&self) -> Value {
        self.project.inspect("scenes/test.scene.json").unwrap()
    }
    fn request(&self, id: &str, mut operations: Vec<Value>) -> Value {
        let inspected = self.inspected();
        for operation in &mut operations {
            operation["document_id"] = inspected["document_id"].clone();
        }
        json!({"protocol_version":"1.0","request_id":id,"method":"project.apply","params":{"documents":{inspected["document_id"].as_str().unwrap():inspected["document_revision"]},"operations":operations}})
    }
    fn apply(&self, request: Value) -> Result<Value, engine_cli::CliError> {
        self.project.apply(
            "scenes/test.scene.json",
            serde_json::from_value::<ApplyRequest>(request).unwrap(),
        )
    }
}
fn entity(label: &str, parent: Value) -> Value {
    json!({"label":label,"parent":parent,"components":{}})
}

#[test]
fn exploration_shares_counterexample_and_failure_status_across_transports() {
    let fixture = Fixture::new();
    let request = json!({"scenario":{"path":"scenes/test.scene.json","ticks":3,
        "invariants":[{"name":"early","check":{"path":"/tick","op":"ne","value":1}}],
        "assertions":[{"path":"/tick","op":"eq","value":3}]},
        "search":{"kind":"exhaustive","choices":[{"actions":{}}]}});
    let expected = fixture
        .project
        .explore(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    assert_eq!(expected["verdict"], "counterexample");
    let server = HttpServer::new(&fixture);
    let (status, http) = server.json("POST", "/api/explore", request.clone());
    assert_eq!(status, 200);
    assert_eq!(http["result"], expected);
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_kiln"))
        .args(["explore", "--project"])
        .arg(&fixture.root)
        .args(["--compact", "--request-json", &request.to_string()])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let cli: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(cli["result"], expected);
    let mut mcp = engine_cli::mcp::McpAdapter::new(&fixture.root, &fixture.web).unwrap();
    mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    for name in ["kiln_explore", "engine_explore"] {
        let reply=mcp.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":name,"arguments":{"request":request}}})).unwrap();
        assert_eq!(
            reply["result"]["structuredContent"]["result"], expected,
            "{reply}"
        );
    }
}

#[test]
fn changed_scenarios_share_the_service_and_recheck_when_the_binary_changes() {
    let fixture = Fixture::new();
    fs::write(
        fixture.root.join("engine.toml"),
        r#"format_version = 1
name = "Changing project"
runtime = "scripted"
entry_scene = "scenes/test.scene.json"
tests = ["case.json"]
"#,
    )
    .unwrap();
    let mut case = json!({"path":"scenes/test.scene.json","ticks":2,
        "assertions":[{"path":"/tick","op":"eq","value":2}]});
    let path = fixture.root.join("case.json");
    fs::write(&path, case.to_string()).unwrap();
    let server = HttpServer::new(&fixture);
    let (status, first) = server.json("POST", "/api/test-changed", json!({}));
    assert_eq!(status, 200, "{first}");
    assert_eq!(first["result"]["executed"], 1, "{first}");
    let mut mcp = engine_cli::mcp::McpAdapter::new(&fixture.root, &fixture.web).unwrap();
    mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    for name in ["kiln_test_changed", "engine_test_changed"] {
        let reply = mcp
            .handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":name,"arguments":{}}}))
            .unwrap();
        let result = &reply["result"]["structuredContent"]["result"];
        assert_eq!(result["skipped"], 1, "{reply}");
        assert_eq!(result["full_acceptance"], false);
    }
    let cli = |passed: bool| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_kiln"))
            .args(["test", "--changed", "--compact", "--project"])
            .arg(&fixture.root)
            .output()
            .unwrap();
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(output.status.success(), passed, "{value}");
        assert_eq!(value["result"]["passed"], passed, "{value}");
        value["result"].clone()
    };
    let fresh = cli(true);
    assert_eq!(fresh["cases"][0]["reasons"], json!(["runtime"]), "{fresh}");
    assert_eq!(cli(true)["skipped"], 1);
    case["assertions"][0]["value"] = json!(99);
    fs::write(path, case.to_string()).unwrap();
    assert_eq!(cli(false)["executed"], 1);
}

#[test]
fn compact_scenario_selection_is_shared_by_cli_http_and_mcp() {
    let fixture = Fixture::new();
    let request = json!({"path":"scenes/test.scene.json","ticks":2,"checkpoint_at":1,
        "assertions":[{"path":"/tick","op":"eq","value":2},{"path":"/tick","op":"eq","value":99}],
        "response":{"mode":"compact","paths":["/tick","/fault","/missing"]}});
    let expected = fixture
        .project
        .scenario(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    let mut full_request = request.clone();
    full_request["response"] = json!({"mode":"full"});
    let full = fixture
        .project
        .scenario(serde_json::from_value(full_request).unwrap())
        .unwrap();
    assert_eq!(expected["passed"], false);
    assert_eq!(expected["state_hash"], full["state_hash"]);
    assert_eq!(expected["assertions"][0]["index"], 1);
    assert_eq!(expected["assertions"][0]["actual"], 2);
    assert_eq!(expected["fields"][1]["exists"], true);
    assert_eq!(expected["fields"][2]["exists"], false);
    assert!(expected.get("snapshot").is_none());
    let server = HttpServer::new(&fixture);
    let (status, http) = server.json("POST", "/api/scenario", request.clone());
    assert_eq!(status, 200);
    assert_eq!(http["result"], expected);
    let path = fixture.root.join("compact.json");
    fs::write(&path, serde_json::to_vec(&request).unwrap()).unwrap();
    let cli = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["scenario", "--project"])
        .arg(&fixture.root)
        .arg("--request")
        .arg(path)
        .output()
        .unwrap();
    // Failed assertions retain a valid result envelope and a failing process status.
    assert!(!cli.status.success());
    let cli: Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(cli["result"], expected);
    let mut mcp = engine_cli::mcp::McpAdapter::new(&fixture.root, &fixture.web).unwrap();
    mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let reply=mcp.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"engine_scenario","arguments":{"request":request}}})).unwrap();
    assert_eq!(reply["result"]["structuredContent"]["result"], expected);
}

#[test]
fn generic_scenario_runs_physics_and_reports_missing_assertions_without_panicking() {
    let fixture = Fixture::new();
    let mut falling = transform();
    falling["translation"][1] = json!(5.0);
    fixture.apply(fixture.request("falling", vec![json!({"op":"entity.create","entity_id":PARENT,"entity":{"label":"Falling body","parent":null,"components":{
        "engine.transform3d@1":falling,
        "engine.rigid_body@1":{"kind":"dynamic","mass":1.0,"restitution":0.0,"friction":0.5,"velocity":[0.0,0.0,0.0],"gravity_scale":1.0},
        "engine.collider@1":{"shape":"box","sensor":false}
    }}})])).unwrap();
    let pointer = format!("/scene/entities/{PARENT}/components/engine.transform3d@1/translation/1");
    let request = json!({"path":"scenes/test.scene.json","ticks":30,"seed":8,"assertions":[{"path":pointer,"op":"lt","value":5.0},{"path":"/tick","op":"eq","value":30},{"path":"/fault","op":"eq","value":null}]});
    let report = fixture
        .project
        .scenario(serde_json::from_value(request.clone()).unwrap())
        .unwrap();
    assert_eq!(report["passed"], true, "{report}");
    assert!(report["assertions"][0]["actual"].as_f64().unwrap() < 5.0);
    let server = HttpServer::new(&fixture);
    let (status, http) = server.json("POST", "/api/scenario", request);
    assert_eq!(status, 200);
    assert_eq!(http["result"]["state_hash"], report["state_hash"]);
    let failed = fixture.project.scenario(serde_json::from_value(json!({"path":"scenes/test.scene.json","ticks":0,"assertions":[{"path":"/scene/entities/missing","op":"exists"},{"path":"/tick","op":"gt","value":2}]})).unwrap()).unwrap();
    assert_eq!(failed["passed"], false);
    assert_eq!(failed["assertions"][0]["actual_exists"], false);
    assert_eq!(failed["assertions"][0]["actual"], Value::Null);
    assert_eq!(failed["fault"], Value::Null);
}

#[test]
fn scenarios_accept_registered_named_actions_and_fail_unknown_actions_explicitly() {
    let fixture = Fixture::new();
    let scene = fixture
        .project
        .create_scene("scenes/arena.scene.json", "arena")
        .unwrap();
    let player = scene["scene"]["entities"]
        .as_object()
        .unwrap()
        .iter()
        .find(|(_, e)| e["components"].get("game.player@1").is_some())
        .unwrap()
        .0;
    let pointer = format!("/scene/entities/{player}/components/engine.transform3d@1/translation/0");
    let initial =
        scene["scene"]["entities"][player]["components"]["engine.transform3d@1"]["translation"][0]
            .clone();
    let request = json!({"path":"scenes/arena.scene.json","ticks":10,"actions":vec![json!({"actions":{"move_x":1.0}});10],"assertions":[{"path":pointer,"op":"gt","value":initial}]});
    let request_file = fixture.root.join("scenario-request.json");
    fs::write(&request_file, serde_json::to_vec(&request).unwrap()).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["scenario", "--project"])
        .arg(&fixture.root)
        .arg("--request")
        .arg(request_file)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["result"]["passed"], true, "{report}");
    let fault = fixture.project.scenario(serde_json::from_value(json!({"path":"scenes/arena.scene.json","ticks":1,"actions":[{"actions":{"undefined_action":1.0}}],"assertions":[{"path":"/tick","op":"eq","value":1}]})).unwrap()).unwrap();
    assert_eq!(fault["passed"], false);
    assert!(
        fault["fault"]
            .as_str()
            .unwrap()
            .contains("Unknown input action")
    );
    assert_eq!(fault["tick"], 0);
}
fn transform() -> Value {
    json!({"translation":[0.0,0.0,0.0],"rotation":[0.0,0.0,0.0,1.0],"scale":[1.0,1.0,1.0]})
}

#[test]
fn project_identity_is_stable_for_one_root_and_distinguishes_copied_scene_projects() {
    let original = Fixture::new();
    let copied = Fixture::new();
    fs::copy(
        original.root.join("scenes/test.scene.json"),
        copied.root.join("scenes/test.scene.json"),
    )
    .unwrap();
    let first = original.project.describe().unwrap();
    let alias = Project::open(&original.root.join("."))
        .unwrap()
        .describe()
        .unwrap();
    let other = copied.project.describe().unwrap();
    assert_eq!(first["name"], other["name"]);
    assert_eq!(first["project_revision"], other["project_revision"]);
    assert_eq!(first["project_id"], alias["project_id"]);
    assert_ne!(first["project_id"], other["project_id"]);
    assert_eq!(first["project_id"].as_str().unwrap().len(), 64);
}

// Hold real game startup while a second author updates the same scene. A bounded
// wait lets the callback finish even if a regression keeps a source lock.
fn startup_allows_edit(
    relative: &str,
    run: impl FnOnce(&Project, &std::path::Path) -> Value + Send,
) {
    use std::cell::RefCell;
    use std::sync::mpsc::{Receiver, Sender, channel};

    thread_local! {
        static STARTUP: RefCell<Option<(Sender<()>, Receiver<()>)>> = const { RefCell::new(None) };
    }
    fn application() -> Result<engine_core::EngineBuilder, String> {
        let mut builder = engine_core::EngineBuilder::new();
        builder.add_startup_system(
            engine_core::SystemDescriptor::new("fixture.wait"),
            |_, _| {
                STARTUP.with(|slot| {
                    let (entered, resume) = slot.borrow_mut().take().ok_or("unexpected startup")?;
                    entered.send(()).map_err(|e| e.to_string())?;
                    resume
                        .recv_timeout(Duration::from_secs(15))
                        .map_err(|e| e.to_string())
                })
            },
        )?;
        Ok(builder)
    }
    let fixture = Fixture::new();
    let project = &fixture.project;
    let path = fixture.root.join(relative);
    let (entered, startup) = channel();
    let (resume, release) = channel();
    std::thread::scope(|scope| {
        let inspection = scope.spawn(|| {
            engine_runtime::install_application(application).unwrap();
            STARTUP.with(|slot| slot.replace(Some((entered, release))));
            run(project, &path)
        });
        startup
            .recv_timeout(Duration::from_secs(15))
            .expect("runtime did not enter startup");
        let before = fs::read(&path).unwrap();
        let authored: Value = serde_json::from_slice(&before).unwrap();
        let revision = engine_cli::store::digest(&before);
        let request = serde_json::from_value(json!({
            "protocol_version":"1.0", "request_id":"during-startup", "method":"project.apply",
            "params":{"documents":{authored["id"].as_str().unwrap():revision},"operations":[{
                "op":"entity.create","document_id":authored["id"],"entity_id":CHILD,
                "entity":entity("Published during startup",Value::Null)
            }]}
        }))
        .unwrap();
        let (sent, finished) = channel();
        let writer = scope.spawn(move || sent.send(project.apply(relative, request)).unwrap());
        let concurrent = finished.recv_timeout(Duration::from_secs(4));
        resume.send(()).unwrap();
        let observed = inspection.join().unwrap();
        writer.join().unwrap();
        concurrent
            .expect("authored edit waited on game startup")
            .unwrap();
        assert_eq!(observed["document_revision"], revision);
        if let Some(scene) = observed.get("scene") {
            assert_eq!(scene, &authored);
            assert!(observed["runtime_catalog"].is_object());
        } else {
            assert_eq!(observed["ticks"], 1);
        }
        let edited: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            edited["entities"][CHILD]["label"],
            "Published during startup"
        );
    });
}

#[test]
fn project_inspect_releases_source_locks_before_game_startup() {
    startup_allows_edit("scenes/test.scene.json", |project, _| {
        project.inspect("scenes/test.scene.json").unwrap()
    });
}

#[test]
fn scene_creation_releases_source_locks_before_game_startup() {
    startup_allows_edit("scenes/new.scene.json", |project, _| {
        project
            .create_scene("scenes/new.scene.json", "empty")
            .unwrap()
    });
}

#[test]
fn file_simulation_releases_source_locks_before_game_startup() {
    startup_allows_edit("scenes/test.scene.json", |_, path| {
        engine_cli::execute(engine_cli::Cli {
            command: engine_cli::Command::Simulate {
                scene: path.to_owned(),
                ticks: 1,
                seed: 1,
                inputs: None,
                output: None,
                paths: vec![],
                no_checkpoint: false,
            },
        })
        .unwrap()
    });
}

#[test]
fn selected_worker_can_validate_with_the_same_guards_without_startup() {
    use std::process::{Command, Stdio};

    let fixture = Fixture::new();
    let inspect = |request: Value| {
        let mut worker = Command::new(env!("CARGO_BIN_EXE_engine"))
            .args(["project-operation", "--operation", "inspect", "--project"])
            .arg(&fixture.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        serde_json::to_writer(worker.stdin.take().unwrap(), &request).unwrap();
        let output = worker.wait_with_output().unwrap();
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let path = "scenes/test.scene.json";
    let mut full = inspect(json!({"path":path}));
    assert_eq!(full["ok"], true);
    assert!(
        full["result"]
            .as_object_mut()
            .unwrap()
            .remove("runtime_catalog")
            .is_some_and(|catalog| catalog.is_object())
    );
    assert!(
        full["result"]
            .as_object_mut()
            .unwrap()
            .remove("schedule_plan")
            .is_some_and(|plan| plan.is_object())
    );
    assert_eq!(inspect(json!({"path":path, "include_runtime":false})), full);
    let malformed = inspect(json!({"path":path, "include_runtime":"false"}));
    assert_eq!(malformed["error"]["code"], "invalid_request");
}

#[test]
fn cli_and_project_inspect_share_runtime_catalog_and_composition_diagnostics() {
    let fixture = Fixture::new();
    let compare = |relative: &str| {
        let project = fixture.project.inspect(relative).unwrap();
        let mut cli = engine_cli::execute(engine_cli::Cli {
            command: engine_cli::Command::Inspect {
                scene: fixture.root.join(relative),
                project: None,
                source_only: false,
                summary: false,
                entity_ids: Vec::new(),
                compact: false,
            },
        })
        .unwrap();
        cli["path"] = json!(relative);
        assert_eq!(cli, project);
        project
    };
    let empty = compare("scenes/test.scene.json");
    assert!(empty["runtime_catalog"].is_object());
    assert!(empty.get("runtime_diagnostic").is_none());

    let mut scene = engine_legacy::sample_scene();
    let parent = scene
        .entities
        .iter()
        .find(|(_, entity)| !entity.components.contains_key("engine.body@1"))
        .unwrap()
        .0
        .clone();
    scene
        .entities
        .values_mut()
        .find(|entity| entity.components.contains_key("game.player@1"))
        .unwrap()
        .parent = Some(parent);
    fs::write(
        fixture.root.join("scenes/parented.scene.json"),
        scene.to_pretty_json().unwrap(),
    )
    .unwrap();
    let diagnostic = compare("scenes/parented.scene.json");
    assert!(diagnostic["runtime_diagnostic"].is_string());
    assert!(diagnostic.get("runtime_catalog").is_none());
    assert_eq!(diagnostic["scene"]["id"], scene.id);
}

#[test]
fn structural_batch_persists_reloads_and_undo_restores_exact_scene() {
    let fixture = Fixture::new();
    let original = fs::read(fixture.root.join("scenes/test.scene.json")).unwrap();
    let request=fixture.request("structural-create",vec![
        json!({"op":"entity.create","entity_id":PARENT,"entity":entity("Group",Value::Null)}),
        json!({"op":"entity.create","entity_id":CHILD,"entity":entity("Child",json!(PARENT))}),
        json!({"op":"component.add","entity_id":PARENT,"component":"engine.transform3d@1","value":transform()}),
        json!({"op":"entity.rename","entity_id":CHILD,"expected":"Child","value":"Renamed child"}),
        json!({"op":"component.set","entity_id":PARENT,"component":"engine.transform3d@1","pointer":"/translation/0","expected":0.0,"value":3.0}),
    ]);
    let receipt = fixture.apply(request.clone()).unwrap();
    assert_eq!(fixture.apply(request).unwrap(), receipt);
    let reopened = Project::open(&fixture.root).unwrap();
    let inspection = reopened.inspect("scenes/test.scene.json").unwrap();
    assert_eq!(
        inspection["scene"]["entities"][CHILD]["label"],
        "Renamed child"
    );
    assert_eq!(
        inspection["scene"]["entities"][PARENT]["components"]["engine.transform3d@1"]["translation"]
            [0],
        3.0
    );
    reopened
        .undo(
            "scenes/test.scene.json",
            receipt["transaction_id"].as_str().unwrap(),
            "undo-structural".into(),
        )
        .unwrap();
    assert_eq!(
        fs::read(fixture.root.join("scenes/test.scene.json")).unwrap(),
        original
    );
}

#[test]
fn cycle_rejection_delete_policy_and_stale_structure_guards_are_atomic() {
    let fixture = Fixture::new();
    fixture.apply(fixture.request("tree",vec![json!({"op":"entity.create","entity_id":PARENT,"entity":entity("Group",Value::Null)}),json!({"op":"entity.create","entity_id":CHILD,"entity":entity("Child",json!(PARENT))})])).unwrap();
    let before = fixture.inspected();
    let cycle = fixture.request(
        "cycle",
        vec![json!({"op":"entity.reparent","entity_id":PARENT,"expected":null,"value":CHILD})],
    );
    assert_eq!(fixture.apply(cycle).unwrap_err().code, "validation_failed");
    assert_eq!(fixture.inspected(), before);
    let reject=fixture.request("reject-delete",vec![json!({"op":"entity.delete","entity_id":PARENT,"expected":before["scene"]["entities"][PARENT],"children":"reject"})]);
    assert_eq!(
        fixture.apply(reject).unwrap_err().code,
        "entity_has_children"
    );
    let stale = fixture.request(
        "stale-structure",
        vec![json!({"op":"entity.rename","entity_id":CHILD,"expected":"Child","value":"Too late"})],
    );
    fixture.apply(fixture.request("cascade",vec![json!({"op":"entity.delete","entity_id":PARENT,"expected":before["scene"]["entities"][PARENT],"children":"cascade"})])).unwrap();
    assert!(
        fixture.inspected()["scene"]["entities"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    assert_eq!(fixture.apply(stale).unwrap_err().code, "revision_conflict");
}

#[test]
fn component_remove_and_scene_replace_enforce_their_preconditions() {
    let fixture = Fixture::new();
    fixture.apply(fixture.request("add",vec![json!({"op":"entity.create","entity_id":PARENT,"entity":entity("Group",Value::Null)}),json!({"op":"component.add","entity_id":PARENT,"component":"engine.transform3d@1","value":transform()})])).unwrap();
    let bad=fixture.request("bad-remove",vec![json!({"op":"component.remove","entity_id":PARENT,"component":"engine.transform3d@1","expected":{}})]);
    assert_eq!(fixture.apply(bad).unwrap_err().code, "value_conflict");
    fixture.apply(fixture.request("remove",vec![json!({"op":"component.remove","entity_id":PARENT,"component":"engine.transform3d@1","expected":transform()})])).unwrap();
    let mut replacement = fixture.inspected()["scene"].clone();
    replacement["label"] = json!("Imported scene");
    fixture
        .apply(fixture.request(
            "replace",
            vec![json!({"op":"scene.replace","value":replacement})],
        ))
        .unwrap();
    assert_eq!(fixture.inspected()["scene"]["label"], "Imported scene");
    replacement["id"] = json!(uuid::Uuid::new_v4().to_string());
    assert_eq!(
        fixture
            .apply(fixture.request(
                "replace-id",
                vec![json!({"op":"scene.replace","value":replacement})]
            ))
            .unwrap_err()
            .code,
        "document_identity_conflict"
    );
}

pub fn triangle_glb() -> Vec<u8> {
    let value = json!({"asset":{"version":"2.0"},"buffers":[{"byteLength":44}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":6}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]},{"bufferView":1,"componentType":5123,"count":3,"type":"SCALAR"}],"meshes":[{"primitives":[{"attributes":{"POSITION":0},"indices":1}]}],"nodes":[{"mesh":0}],"scenes":[{"nodes":[0]}],"scene":0});
    let mut json = serde_json::to_vec(&value).unwrap();
    while !json.len().is_multiple_of(4) {
        json.push(b' ');
    }
    let mut bin = Vec::new();
    for number in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0] {
        bin.extend(number.to_le_bytes());
    }
    for index in [0u16, 1, 2] {
        bin.extend(index.to_le_bytes());
    }
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let mut bytes = b"glTF".to_vec();
    bytes.extend(2u32.to_le_bytes());
    bytes.extend((12u32 + 8 + json.len() as u32 + 8 + bin.len() as u32).to_le_bytes());
    bytes.extend((json.len() as u32).to_le_bytes());
    bytes.extend(0x4e4f534au32.to_le_bytes());
    bytes.extend(json);
    bytes.extend((bin.len() as u32).to_le_bytes());
    bytes.extend(0x004e4942u32.to_le_bytes());
    bytes.extend(bin);
    bytes
}

#[test]
fn glb_import_is_content_addressed_and_export_contains_selected_scene_and_assets() {
    let fixture = Fixture::new();
    let bytes = triangle_glb();
    let asset = fixture.project.import_asset(&bytes).unwrap();
    assert_eq!(fixture.project.import_asset(&bytes).unwrap(), asset);
    assert_eq!(
        fixture
            .project
            .asset_bytes(asset["asset_id"].as_str().unwrap())
            .unwrap(),
        bytes
    );
    fixture.apply(fixture.request("mesh",vec![json!({"op":"entity.create","entity_id":PARENT,"entity":{"label":"Triangle","parent":null,"components":{"engine.transform3d@1":transform(),"engine.mesh@1":{"asset":asset["asset_id"]}}}})])).unwrap();
    let output = fixture.root.join("exports/selected");
    let exported = fixture
        .project
        .export("scenes/test.scene.json", &fixture.web, &output)
        .unwrap();
    assert_eq!(
        fs::read(output.join("scene.json")).unwrap(),
        fs::read(fixture.root.join("scenes/test.scene.json")).unwrap()
    );
    assert_eq!(
        fs::read(output.join(asset["path"].as_str().unwrap())).unwrap(),
        bytes
    );
    assert_eq!(exported["manifest"]["development_service_required"], false);
    assert!(output.join("pkg/engine_web_bg.wasm").is_file());
    assert_eq!(exported["manifest"]["package_kind"], "standalone_player");
    assert_eq!(exported["manifest"]["studio_included"], false);
    assert!(!output.join("app.js").exists());
    assert!(!output.join("studio-secret.js").exists());
    assert!(!output.join("api").exists());
    assert!(
        fs::read_to_string(output.join("index.html"))
            .unwrap()
            .contains("Player fixture")
    );
    assert!(output.join("player.js").is_file());

    assert_eq!(
        fixture
            .project
            .export("scenes/test.scene.json", &fixture.web, &output)
            .unwrap_err()
            .code,
        "output_exists"
    );
    fs::remove_file(fixture.root.join(asset["path"].as_str().unwrap())).unwrap();
    let missing = fixture.root.join("exports/missing");
    assert!(
        fixture
            .project
            .export("scenes/test.scene.json", &fixture.web, &missing)
            .is_err()
    );
    assert!(!missing.exists());
}

#[test]
fn texture_and_audio_assets_serve_by_content_id_and_export_with_their_references() {
    let fixture = Fixture::new();
    let hex = "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000d49444154789c63f8efa0f01f000600025f34cd40c00000000049454e44ae426082";
    let png: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect();
    let mut wav = Vec::new();
    wav.extend(b"RIFF");
    wav.extend(40u32.to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(8000u32.to_le_bytes());
    wav.extend(16000u32.to_le_bytes());
    wav.extend(2u16.to_le_bytes());
    wav.extend(16u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(4u32.to_le_bytes());
    wav.extend([0, 0, 10, 0]);
    let texture = fixture.project.import_asset(&png).unwrap();
    let audio = fixture.project.import_asset(&wav).unwrap();
    assert_eq!(texture["kind"], "texture");
    assert_eq!(audio["mime"], "audio/wav");
    fixture.apply(fixture.request("texture-audio",vec![json!({"op":"entity.create","entity_id":PARENT,"entity":{"label":"Media","parent":null,"components":{"engine.material@1":{"color":[1,1,1],"roughness":0.5,"metallic":0,"color_texture":texture["asset_id"]},"engine.audio_source@1":{"asset":audio["asset_id"]}}}})])).unwrap();
    let sprite = json!({"texture": texture["asset_id"]});
    let tilemap = json!({"texture": texture["asset_id"], "tile_size":[1,1], "atlas_columns":1,"atlas_rows":1,"columns":1,"tiles":[0]});
    fixture.apply(fixture.request("sprite-atlas", vec![
        json!({"op":"entity.create","entity_id":CHILD,"entity":{"label":"Sprite","parent":null,"components":{"engine.transform3d@1":transform(),"engine.sprite@1":sprite}}}),
        json!({"op":"entity.create","entity_id":uuid::Uuid::new_v4().to_string(),"entity":{"label":"Tiles","parent":null,"components":{"engine.transform3d@1":transform(),"engine.tilemap@1":tilemap}}}),
    ])).unwrap();
    let server = HttpServer::new(&fixture);
    let (status, bytes) =
        server.request("GET", texture["content_url"].as_str().unwrap(), "", &[], "");
    assert_eq!(status, 200);
    assert_eq!(bytes, png);
    let output = fixture.root.join("exports/media");
    fixture
        .project
        .export("scenes/test.scene.json", &fixture.web, &output)
        .unwrap();
    let index: Value =
        serde_json::from_slice(&fs::read(output.join("assets.index.json")).unwrap()).unwrap();
    assert_eq!(index.as_array().unwrap().len(), 2);
    assert_eq!(
        fs::read(
            output
                .join("assets")
                .join(audio["asset_id"].as_str().unwrap())
        )
        .unwrap(),
        wav
    );
    assert!(output.join(texture["path"].as_str().unwrap()).is_file());
    let exported: Value =
        serde_json::from_slice(&fs::read(output.join("scene.json")).unwrap()).unwrap();
    assert_eq!(
        exported["entities"][CHILD]["components"]["engine.sprite@1"]["texture"],
        texture["asset_id"]
    );
}

#[test]
fn each_additional_material_map_is_an_independent_export_dependency() {
    let hex = "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000d49444154789c63f8efa0f01f000600025f34cd40c00000000049454e44ae426082";
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect();
    for field in [
        "normal_texture",
        "metallic_roughness_texture",
        "emissive_texture",
    ] {
        let fixture = Fixture::new();
        let texture = fixture.project.import_asset(&bytes).unwrap();
        let mut material = json!({"color":[1,1,1],"roughness":0.5,"metallic":0});
        material[field] = texture["asset_id"].clone();
        let operations = vec![json!({"op":"entity.create","entity_id":PARENT,"entity":{
            "label":"Mapped surface","parent":null,"components":{"engine.material@1":material}
        }})];
        fixture.apply(fixture.request(field, operations)).unwrap();
        let output = fixture.root.join(format!("exports/{field}"));
        fixture
            .project
            .export("scenes/test.scene.json", &fixture.web, &output)
            .unwrap();
        let index: Value =
            serde_json::from_slice(&fs::read(output.join("assets.index.json")).unwrap()).unwrap();
        assert_eq!(index.as_array().unwrap().len(), 1, "{field} was omitted");
        assert_eq!(
            fs::read(output.join(texture["path"].as_str().unwrap())).unwrap(),
            bytes
        );
    }
}

#[test]
fn game_scaffold_records_confined_manifest_paths_and_custom_sources() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("new-game");
    let result = engine_cli::toolchain::scaffold(&root).unwrap();
    assert_eq!(result["manifest"]["format_version"], 1);
    let (_, manifest) = engine_cli::toolchain::manifest(&root).unwrap();
    assert_eq!(manifest.entry_scene, "scenes/main.scene.json");
    assert!(
        fs::read_to_string(root.join("game/src/lib.rs"))
            .unwrap()
            .contains("my_game.counter@1")
    );
    assert!(
        fs::read_to_string(root.join("app_web/src/lib.rs"))
            .unwrap()
            .contains("link_application")
    );
    let text = fs::read_to_string(root.join("engine.toml"))
        .unwrap()
        .replace("scenes/main.scene.json", "../outside.scene.json");
    fs::write(root.join("engine.toml"), text).unwrap();
    assert_eq!(
        engine_cli::toolchain::manifest(&root).unwrap_err().code,
        "path_outside_project"
    );
}

#[test]
fn cli_project_apply_checks_assets_and_project_undo_restores_bytes() {
    let fixture = Fixture::new();
    let relative = "scenes/test.scene.json";
    let scene = fixture.root.join(relative);
    let original = fs::read(&scene).unwrap();
    let bytes = triangle_glb();
    let asset_id = engine_cli::store::digest(&bytes);
    let mut request = fixture.request("project-cli-mesh", vec![json!({"op":"entity.create","entity_id":PARENT,"entity":{"label":"Mesh","parent":null,"components":{"engine.transform3d@1":transform(),"engine.mesh@1":{"asset":asset_id}}}})]);
    let request_file = fixture.root.join("request.json");
    fs::write(&request_file, serde_json::to_vec(&request).unwrap()).unwrap();
    let apply = |path: &str| {
        let result = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
            .args(["apply", path, "--project"])
            .arg(&fixture.root)
            .arg("--request")
            .arg(&request_file)
            .output()
            .unwrap();
        let envelope: Value = serde_json::from_slice(&result.stdout).unwrap();
        (result.status.success(), envelope)
    };
    let (success, rejected) = apply(relative);
    assert!(!success);
    assert_eq!(rejected["ok"], false);
    assert_eq!(
        fs::read(&scene).unwrap(),
        original,
        "Missing asset must not produce a partial edit"
    );
    assert_eq!(
        apply("../outside.scene.json").1["error"]["code"],
        "path_outside_project"
    );

    fixture.project.import_asset(&bytes).unwrap();
    let (success, accepted) = apply(relative);
    assert!(success, "{accepted}");
    assert_eq!(
        apply(relative).1,
        accepted,
        "Project CLI must preserve receipt deduplication"
    );
    let undo = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["undo", relative, "--project"])
        .arg(&fixture.root)
        .arg("--transaction")
        .arg(accepted["result"]["transaction_id"].as_str().unwrap())
        .args(["--request-id", "project-cli-undo"])
        .output()
        .unwrap();
    assert!(
        undo.status.success(),
        "{}",
        String::from_utf8_lossy(&undo.stdout)
    );
    assert_eq!(fs::read(&scene).unwrap(), original);

    // The existing explicit single-file command keeps its asset-agnostic semantics.
    fs::remove_file(fixture.root.join(format!("assets/{asset_id}.glb"))).unwrap();
    request["request_id"] = json!("legacy-cli-mesh");
    fs::write(&request_file, serde_json::to_vec(&request).unwrap()).unwrap();
    let legacy = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .arg("apply")
        .arg(&scene)
        .arg("--request")
        .arg(&request_file)
        .output()
        .unwrap();
    assert!(
        legacy.status.success(),
        "{}",
        String::from_utf8_lossy(&legacy.stdout)
    );
}

#[test]
fn project_paths_and_assets_fail_closed() {
    let fixture = Fixture::new();
    assert_eq!(
        fixture.project.inspect("../scene.json").unwrap_err().code,
        "path_outside_project"
    );
    assert_eq!(
        fixture
            .project
            .create_scene(".engine/scene.json", "empty")
            .unwrap_err()
            .code,
        "reserved_path"
    );
    assert_eq!(
        fixture.project.import_asset(b"not a GLB").unwrap_err().code,
        "invalid_asset"
    );
    let before = fixture.inspected();
    let missing = "0".repeat(64);
    assert!(fixture.apply(fixture.request("missing-mesh",vec![json!({"op":"entity.create","entity_id":PARENT,"entity":{"label":"Missing","parent":null,"components":{"engine.transform3d@1":transform(),"engine.mesh@1":{"asset":missing}}}})])).is_err());
    assert_eq!(fixture.inspected(), before);
}

struct HttpServer {
    address: std::net::SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl HttpServer {
    fn new(fixture: &Fixture) -> Self {
        let service = ProjectService::bind(&fixture.root, &fixture.web, 0).unwrap();
        let address = service.address();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::spawn(move || {
            while !flag.load(Ordering::SeqCst) {
                service.serve_one(Duration::from_millis(50)).unwrap();
            }
        });
        Self {
            address,
            stop,
            thread: Some(thread),
        }
    }
    fn request(
        &self,
        method: &str,
        path: &str,
        content_type: &str,
        body: &[u8],
        extra: &str,
    ) -> (u16, Vec<u8>) {
        let mut stream = TcpStream::connect(self.address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let header = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n{extra}\r\n",
            self.address,
            body.len()
        );
        stream.write_all(header.as_bytes()).unwrap();
        stream.write_all(body).unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).unwrap();
        let split = response
            .windows(4)
            .position(|bytes| bytes == b"\r\n\r\n")
            .unwrap();
        let head = std::str::from_utf8(&response[..split]).unwrap();
        let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
        let mut body = response[split + 4..].to_vec();
        // tiny_http legitimately streams larger discovery schemas as chunks.
        if head
            .to_ascii_lowercase()
            .contains("transfer-encoding: chunked")
        {
            let mut decoded = Vec::new();
            let mut remaining = body.as_slice();
            loop {
                let line_end = remaining
                    .windows(2)
                    .position(|bytes| bytes == b"\r\n")
                    .unwrap();
                let length = usize::from_str_radix(
                    std::str::from_utf8(&remaining[..line_end])
                        .unwrap()
                        .split(';')
                        .next()
                        .unwrap(),
                    16,
                )
                .unwrap();
                remaining = &remaining[line_end + 2..];
                if length == 0 {
                    break;
                }
                decoded.extend_from_slice(&remaining[..length]);
                assert_eq!(&remaining[length..length + 2], b"\r\n");
                remaining = &remaining[length + 2..];
            }
            body = decoded;
        }
        (status, body)
    }
    fn json(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        let body = if method == "GET" {
            Vec::new()
        } else {
            serde_json::to_vec(&body).unwrap()
        };
        let (status, bytes) = self.request(method, path, "application/json", &body, "");
        (status, serde_json::from_slice(&bytes).unwrap())
    }
}
impl Drop for HttpServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.thread.take().unwrap().join().unwrap();
    }
}

#[test]
fn real_http_material_import_accepts_json_and_revalidates_source_and_dependencies() {
    let fixture = Fixture::new();
    let texture = fixture
        .project
        .import_asset(include_bytes!("../../../test-assets/particles/atlas.png"))
        .unwrap();
    let source = json!({
        "format":"engine-material-program",
        "version":1,
        "textures":{"albedo":{"asset":texture["asset_id"],"role":"color"}},
        "source":"fn material_effect(input: MaterialInput) -> MaterialOutput { return material_default(input); }"
    })
    .to_string();
    let expected_id = engine_cli::store::digest(source.as_bytes());
    let server = HttpServer::new(&fixture);
    let before = fixture.inspected();
    for content_type in ["application/json", "application/json; charset=utf-8"] {
        let (status, response) = server.request(
            "POST",
            "/api/assets/import",
            content_type,
            source.as_bytes(),
            "",
        );
        let response: Value = serde_json::from_slice(&response).unwrap();
        assert_eq!(status, 200, "{response}");
        assert_eq!(response["result"]["asset_id"], expected_id);
        assert_eq!(response["result"]["kind"], "material_program");
        assert_eq!(response["result"]["mime"], "application/json");
    }
    let (status, fetched) = server.request(
        "GET",
        &format!("/assets/{expected_id}"),
        "application/octet-stream",
        b"",
        "",
    );
    assert_eq!(status, 200);
    assert_eq!(fetched, source.as_bytes());

    let published = fixture.project.assets().unwrap();
    for invalid in [
        r#"{"arbitrary":"JSON is not a material asset"}"#,
        r#"{"format":"engine-material-program","version":1,"version":1}"#,
    ] {
        let (status, response) = server.request(
            "POST",
            "/api/assets/import",
            "application/json",
            invalid.as_bytes(),
            "",
        );
        let response: Value = serde_json::from_slice(&response).unwrap();
        assert!(status >= 400, "{response}");
        assert_eq!(response["error"]["code"], "material_program_invalid");
    }
    assert_eq!(fixture.project.assets().unwrap(), published);
    fs::remove_file(fixture.root.join(texture["path"].as_str().unwrap())).unwrap();
    let (status, response) = server.request(
        "POST",
        "/api/assets/import",
        "application/json",
        source.as_bytes(),
        "",
    );
    let response: Value = serde_json::from_slice(&response).unwrap();
    assert!(status >= 400, "{response}");
    assert_eq!(response["error"]["code"], "asset_not_found");
    assert_eq!(
        fixture.inspected(),
        before,
        "Asset import never edits a scene"
    );
}

#[test]
fn http_scene_inspection_distinguishes_validated_source_and_runtime_reads() {
    let fixture = Fixture::new();
    let server = HttpServer::new(&fixture);
    let read = |options: &str| {
        server.json(
            "GET",
            &format!("/api/scene?path=scenes%2Ftest.scene.json{options}"),
            Value::Null,
        )
    };
    let (status, mut full) = read("");
    assert_eq!(status, 200);
    assert_eq!(read("&include_runtime=true").1, full);
    assert!(
        full["result"]
            .as_object_mut()
            .unwrap()
            .remove("runtime_catalog")
            .is_some()
    );
    assert!(
        full["result"]
            .as_object_mut()
            .unwrap()
            .remove("schedule_plan")
            .is_some_and(|plan| plan.is_object())
    );
    assert_eq!(read("&include_runtime=false"), (200, full.clone()));
    let (status, source) = read("&source_only=true");
    assert_eq!(status, 200);
    assert_eq!(source["result"]["read_only"], true);
    assert_eq!(
        source["result"]["document_revision"],
        full["result"]["document_revision"]
    );
    assert_eq!(read("&source_only=true&include_runtime=false").1, source);
    for options in [
        "&source_only=true&include_runtime=true",
        "&include_runtime=none",
        "&include_runtime=false&include_runtime=false",
        "&source_only=true&source_only=false",
    ] {
        let (status, error) = read(options);
        assert!(status >= 400, "{options}");
        assert_eq!(error["error"]["code"], "invalid_query", "{options}");
    }
}

#[test]
fn real_http_loopback_supports_persistent_edits_undo_assets_and_confinement() {
    let fixture = Fixture::new();
    let server = HttpServer::new(&fixture);
    let (status, project) = server.json("GET", "/api/project", Value::Null);
    assert_eq!(status, 200);
    assert_eq!(project["result"]["scenes"].as_array().unwrap().len(), 1);
    let (_, schema) = server.json("GET", "/api/schema", Value::Null);
    assert_eq!(
        schema["result"]["authoring"]["operations"]
            .as_array()
            .unwrap()
            .len(),
        8
    );
    let request=fixture.request("http-create",vec![json!({"op":"entity.create","entity_id":PARENT,"entity":entity("HTTP entity",Value::Null)})]);
    let (status, receipt) = server.json(
        "POST",
        "/api/apply",
        json!({"path":"scenes/test.scene.json","request":request}),
    );
    assert_eq!(status, 200);
    let (_, inspection) = server.json(
        "GET",
        "/api/scene?path=scenes%2Ftest.scene.json",
        Value::Null,
    );
    assert_eq!(
        inspection["result"]["scene"]["entities"][PARENT]["label"],
        "HTTP entity"
    );
    let(status,_)=server.json("POST","/api/undo",json!({"path":"scenes/test.scene.json","transaction_id":receipt["result"]["transaction_id"],"request_id":"http-undo"}));
    assert_eq!(status, 200);
    assert!(
        fixture.inspected()["scene"]["entities"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    let bytes = triangle_glb();
    let (status, asset) = server.request(
        "POST",
        "/api/assets/import",
        "model/gltf-binary",
        &bytes,
        "",
    );
    assert_eq!(status, 200);
    let asset: Value = serde_json::from_slice(&asset).unwrap();
    let (status, fetched) = server.request(
        "GET",
        asset["result"]["url"].as_str().unwrap(),
        "application/json",
        b"",
        "",
    );
    assert_eq!(status, 200);
    assert_eq!(fetched, bytes);
    assert_eq!(
        server
            .json("GET", "/api/scene?path=..%2Fscene.json", Value::Null)
            .0,
        403
    );
    assert_eq!(
        server
            .request(
                "POST",
                "/api/scene/create",
                "application/json",
                br#"{"path":"evil.scene.json","template":"empty"}"#,
                "Origin: https://untrusted.example\r\n"
            )
            .0,
        403
    );
    assert!(!fixture.root.join("evil.scene.json").exists());
    assert_eq!(
        server
            .request("GET", "/../Cargo.toml", "application/json", b"", "")
            .0,
        403
    );
    assert_eq!(
        server.request("GET", "/", "application/json", b"", "").0,
        200
    );
}

#[test]
fn mcp_stdio_has_only_protocol_messages_and_shares_project_operations() {
    let fixture = Fixture::new();
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["mcp", "--project"])
        .arg(&fixture.root)
        .arg("--web")
        .arg(&fixture.web)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let messages = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"engine_scene_create","arguments":{"path":"mcp.scene.json","template":"empty"}}}),
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"engine_inspect","arguments":{"path":"mcp.scene.json"}}}),
        json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"engine_scenario","arguments":{"request":{"path":"mcp.scene.json","ticks":3,"assertions":[{"path":"/tick","op":"eq","value":3}]}}}}),
    ];
    {
        let mut input = child.stdin.take().unwrap();
        for message in messages {
            writeln!(input, "{message}").unwrap();
        }
    }
    let result = child.wait_with_output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let responses: Vec<Value> = String::from_utf8(result.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(responses.len(), 5);
    assert_eq!(responses[0]["result"]["protocolVersion"], "2025-11-25");
    assert!(
        responses[1]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "kiln_apply")
    );
    assert_eq!(responses[2]["result"]["isError"], false);
    assert_eq!(
        responses[3]["result"]["structuredContent"]["result"]["scene"]["label"],
        "Untitled scene"
    );
    assert_eq!(
        responses[4]["result"]["structuredContent"]["result"]["passed"],
        true
    );
    assert!(fixture.root.join("mcp.scene.json").is_file());
}

#[test]
fn prefab_http_routes_persist_retry_and_undo_with_matching_mcp_schemas() {
    let fixture = Fixture::new();
    let server = HttpServer::new(&fixture);
    let source = json!({"request_id":"prefab-put-http","path":"prefabs/thing.prefab.json","expected_revision":null,"template":{"schema_version":1,"id":PARENT,"label":"Reusable thing","entities":{CHILD:entity("Child",Value::Null)}}});
    let (status, receipt) = server.json("POST", "/api/prefabs/put", source.clone());
    assert_eq!(status, 200, "{receipt}");
    assert_eq!(server.json("POST", "/api/prefabs/put", source).1, receipt);
    let (_, listed) = server.json("GET", "/api/prefabs", Value::Null);
    assert_eq!(listed["result"]["prefabs"][0]["id"], PARENT);
    let before = fixture.inspected();
    let request = json!({"request_id":"prefab-instance-http","scene":"scenes/test.scene.json","expected_revision":before["document_revision"],"source":"prefabs/thing.prefab.json","instance":{"id":"de000000-0000-4000-8000-000000000003","template_id":PARENT}});
    let (status, instantiated) = server.json("POST", "/api/prefabs/instantiate", request.clone());
    assert_eq!(status, 200, "{instantiated}");
    assert_eq!(
        server.json("POST", "/api/prefabs/instantiate", request).1,
        instantiated
    );
    assert_eq!(
        fixture.inspected()["scene"]["entities"]
            .as_object()
            .unwrap()
            .len(),
        2
    );
    let (status, undone) = server.json("POST", "/api/undo", json!({"path":"scenes/test.scene.json","transaction_id":instantiated["result"]["transaction_id"],"request_id":"undo-prefab-http"}));
    assert_eq!(status, 200, "{undone}");
    assert_eq!(
        fixture.inspected()["document_revision"],
        before["document_revision"]
    );
    let definitions = engine_cli::mcp::tool_definitions();
    for operation in ["list", "put", "capture", "instantiate", "rebase"] {
        let name = format!("kiln_prefab_{operation}");
        let tool = definitions
            .iter()
            .find(|value| value["name"] == name)
            .unwrap();
        assert_eq!(
            tool["inputSchema"],
            engine_cli::content::prefab_operation_schema(operation)
        );
    }
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["prefab", "list", "--project"])
        .arg(&fixture.root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["result"]["prefabs"][0]["id"], PARENT);
}

#[test]
fn asset_kind_mismatch_rejects_scene_edits_atomically() {
    let fixture = Fixture::new();
    let imported = fixture.project.import_asset(&triangle_glb()).unwrap();
    let before = fixture.inspected();
    for field in [
        "color_texture",
        "normal_texture",
        "metallic_roughness_texture",
        "emissive_texture",
    ] {
        let mut material = json!({"color":[1.0,1.0,1.0],"roughness":0.5,"metallic":0.0});
        material[field] = imported["asset_id"].clone();
        let request = fixture.request(&format!("wrong-{field}"), vec![json!({"op":"entity.create","entity_id":PARENT,"entity":{"label":"Wrong texture","parent":null,"components":{"engine.material@1":material}}})]);
        assert_eq!(
            fixture.apply(request).unwrap_err().code,
            "asset_kind_mismatch"
        );
    }
    assert_eq!(
        fixture.inspected()["document_revision"],
        before["document_revision"]
    );
}

#[test]
fn dormant_particle_atlases_are_validated_and_exported() {
    let fixture = Fixture::new();
    let hex = "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000d49444154789c63f8efa0f01f000600025f34cd40c00000000049454e44ae426082";
    let png: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect();
    let texture = fixture.project.import_asset(&png).unwrap();
    let mesh = fixture.project.import_asset(&triangle_glb()).unwrap();
    let create = |id: &Value| {
        json!({"op":"entity.create","entity_id":PARENT,"entity":{"label":"Dormant effect","parent":null,"components":{
            "engine.transform3d@1":transform(),
            "engine.particle_emitter@1":{"autoplay":false,"texture":{"asset":id,"columns":1,"rows":1,"frame_ticks":1}}
        }}})
    };
    let before = fixture.inspected();
    let error = fixture
        .apply(fixture.request("wrong-atlas", vec![create(&mesh["asset_id"])]))
        .unwrap_err();
    assert_eq!(error.code, "asset_kind_mismatch");
    assert_eq!(
        fixture.inspected()["document_revision"],
        before["document_revision"]
    );
    fixture
        .apply(fixture.request("dormant-atlas", vec![create(&texture["asset_id"])]))
        .unwrap();
    let output = fixture.root.join("exports/particles");
    fixture
        .project
        .export("scenes/test.scene.json", &fixture.web, &output)
        .unwrap();
    assert_eq!(
        fs::read(
            output
                .join("assets")
                .join(texture["asset_id"].as_str().unwrap())
        )
        .unwrap(),
        png
    );
    let index: Value =
        serde_json::from_slice(&fs::read(output.join("assets.index.json")).unwrap()).unwrap();
    assert_eq!(index.as_array().unwrap().len(), 1);
}

#[test]
fn export_targets_are_discoverable_and_transport_rejections_match() {
    let fixture = Fixture::new();
    let discovery = fixture.project.describe().unwrap();
    let targets = &discovery["capabilities"]["export_targets"];
    assert_eq!(targets["default"], "web");
    let mut names: Vec<_> = targets["targets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|target| target["target"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        ["android", "ios", "linux", "macos", "web", "windows"]
    );
    let unavailable = if cfg!(target_os = "macos") {
        "windows"
    } else {
        "macos"
    };
    let request = json!({"path":"scenes/test.scene.json","output":"exports/desktop","target":unavailable,"app_id":"com.example.game","app_name":"Example Game","backend":"webgl"});
    let server = HttpServer::new(&fixture);
    let (_, bytes) = server.request(
        "POST",
        "/api/export",
        "application/json",
        &serde_json::to_vec(&request).unwrap(),
        "",
    );
    let http: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(http["error"]["code"], "export_target_unavailable", "{http}");
    let mut mcp = engine_cli::mcp::McpAdapter::new(&fixture.root, &fixture.web).unwrap();
    mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let reply = mcp.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"engine_export","arguments":request}})).unwrap();
    assert_eq!(
        reply["result"]["structuredContent"]["error"]["code"], "export_target_unavailable",
        "{reply}"
    );
    let cli = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["export", "--project"])
        .arg(&fixture.root)
        .args(["--scene", "scenes/test.scene.json", "--output"])
        .arg(fixture.root.join("exports/desktop"))
        .args(["--target", unavailable, "--app-id", "com.example.game"])
        .output()
        .unwrap();
    let cli: Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(cli["error"]["code"], "export_target_unavailable", "{cli}");
    assert!(!fixture.root.join("exports/desktop").exists());
    assert!(!fixture.root.join(".engine/desktop-target").exists());
}

#[test]
fn export_icon_is_confined_to_the_project_over_http_and_mcp() {
    let fixture = Fixture::new();
    let server = HttpServer::new(&fixture);
    let mut mcp = engine_cli::mcp::McpAdapter::new(&fixture.root, &fixture.web).unwrap();
    mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    for icon in ["/etc", "../outside"] {
        let request = json!({"path":"scenes/test.scene.json","output":"exports/icon","target":"android","app_id":"com.example.game","icon":icon});
        let (_, bytes) = server.request(
            "POST",
            "/api/export",
            "application/json",
            &serde_json::to_vec(&request).unwrap(),
            "",
        );
        let http: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(http["error"]["code"], "path_outside_project", "{http}");
        let reply = mcp.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"engine_export","arguments":request}})).unwrap();
        assert_eq!(
            reply["result"]["structuredContent"]["error"]["code"], "path_outside_project",
            "{reply}"
        );
    }
}

#[test]
fn default_web_export_still_matches_http_and_mcp() {
    let fixture = Fixture::new();
    let server = HttpServer::new(&fixture);
    let (status, bytes) = server.request(
        "POST",
        "/api/export",
        "application/json",
        &serde_json::to_vec(&json!({"path":"scenes/test.scene.json","output":"exports/http"}))
            .unwrap(),
        "",
    );
    let http: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(status, 200, "{http}");
    assert_eq!(
        http["result"]["manifest"]["package_kind"],
        "standalone_player"
    );
    let mut mcp = engine_cli::mcp::McpAdapter::new(&fixture.root, &fixture.web).unwrap();
    mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let reply = mcp.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"engine_export","arguments":{"path":"scenes/test.scene.json","output":"exports/mcp"}}})).unwrap();
    assert_eq!(
        reply["result"]["structuredContent"]["result"]["manifest"], http["result"]["manifest"],
        "{reply}"
    );
    let (_, bytes) = server.request("POST", "/api/export", "application/json", &serde_json::to_vec(&json!({"path":"scenes/test.scene.json","output":"exports/unknown","unknown_option":true})).unwrap(), "");
    let rejected: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(rejected["ok"], false, "{rejected}");
    assert!(!fixture.root.join("exports/unknown").exists());
}

#[test]
fn decals_and_dormant_mesh_particles_export_typed_assets_with_original_guards() {
    let fixture = Fixture::new();
    let mesh = fixture.project.import_asset(&triangle_glb()).unwrap()["asset_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let texture = fixture
        .project
        .import_asset(include_bytes!("../../../test-assets/particles/atlas.png"))
        .unwrap()["asset_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let emitter = "de000000-0000-4000-8000-000000000003";
    let request=fixture.request("expanded-effects",vec![
        json!({"op":"entity.create","entity_id":PARENT,"entity":{"label":"Receiver","parent":null,"components":{"engine.transform3d@1":transform(),"engine.shape@1":{"kind":"box","color":[1,1,1]}}}}),
        json!({"op":"entity.create","entity_id":CHILD,"entity":{"label":"Mark","parent":null,"components":{"engine.transform3d@1":transform(),engine_model::DECAL:{"receiver":PARENT,"texture":texture,"size":[1,1,1],"color":[1,1,1,1],"normal_cos":0.2,"offset":0.001}}}}),
        json!({"op":"entity.create","entity_id":emitter,"entity":{"label":"Dormant mesh effect","parent":null,"components":{"engine.transform3d@1":transform(),engine_features::PARTICLE_EMITTER:{"mesh":mesh,"capacity":8,"autoplay":false}}}}),
    ]);
    let receipt = fixture.apply(request.clone()).unwrap();
    assert_eq!(fixture.apply(request).unwrap(), receipt);
    let before = fs::read(fixture.root.join("scenes/test.scene.json")).unwrap();
    let missing=fixture.request("missing-mesh",vec![json!({"op":"component.set","entity_id":emitter,"component":engine_features::PARTICLE_EMITTER,"pointer":"/mesh","expected":mesh,"value":"f".repeat(64)})]);
    assert_eq!(fixture.apply(missing).unwrap_err().code, "asset_not_found");
    assert_eq!(
        before,
        fs::read(fixture.root.join("scenes/test.scene.json")).unwrap()
    );
    let output = fixture.root.join("exports/effects");
    let exported = fixture
        .project
        .export("scenes/test.scene.json", &fixture.web, &output)
        .unwrap();
    for asset in [mesh, texture] {
        assert!(
            exported["manifest"]["assets"]
                .as_array()
                .unwrap()
                .contains(&json!(asset))
        );
        assert!(output.join("assets").join(asset).is_file());
    }
}
#[path = "../../engine_physics/examples/support/physical_characters.rs"]
mod physical_fixture;
#[test]
fn physical_rig_and_vehicle_publish_as_one_guarded_closed_group() {
    let fixture = Fixture::new();
    let scene = physical_fixture::scene();
    let ops = scene
        .entities
        .into_iter()
        .map(|(id, entity)| json!({"op":"entity.create","entity_id":id,"entity":entity}))
        .collect();
    let request = fixture.request("physical-group", ops);
    let receipt = fixture.apply(request.clone()).unwrap();
    assert_eq!(fixture.apply(request).unwrap(), receipt);
    let before = fs::read(fixture.root.join("scenes/test.scene.json")).unwrap();
    let invalid=fixture.request("open-ragdoll",vec![json!({"op":"component.set","entity_id":physical_fixture::RIG_ID,"component":engine_physics::RAGDOLL,"pointer":"/constraints","expected":[physical_fixture::JOINT_ID],"value":[]})]);
    assert!(fixture.apply(invalid).is_err());
    assert_eq!(
        before,
        fs::read(fixture.root.join("scenes/test.scene.json")).unwrap()
    );
    let invalid=fixture.request("invalid-chassis",vec![json!({"op":"component.set","entity_id":physical_fixture::CAR,"component":engine_physics::RIGID_BODY,"pointer":"/kind","expected":"dynamic","value":"kinematic"})]);
    assert!(fixture.apply(invalid).is_err());
    assert_eq!(
        before,
        fs::read(fixture.root.join("scenes/test.scene.json")).unwrap()
    );
}
#[test]
fn network_ownership_is_guarded_and_optional_host_module_exports() {
    let fixture = Fixture::new();
    fs::write(
        fixture.web.join("network-host.js"),
        "// production network adapter fixture",
    )
    .unwrap();
    fs::write(
        fixture.web.join("network-view-runtime.js"),
        "// authenticated view asset adapter fixture",
    )
    .unwrap();
    let request=fixture.request("network-owner",vec![json!({"op":"entity.create","entity_id":PARENT,"entity":{"label":"Owned entity","components":{"engine.transform3d@1":transform(),engine_runtime::network::NETWORK_OWNER:{"peer":"alice"}}}})]);
    let receipt = fixture.apply(request.clone()).unwrap();
    assert_eq!(fixture.apply(request).unwrap(), receipt);
    let before = fixture.inspected();
    let invalid=fixture.request("invalid-peer",vec![json!({"op":"component.set","entity_id":PARENT,"component":engine_runtime::network::NETWORK_OWNER,"pointer":"/peer","expected":"alice","value":"invalid peer"})]);
    assert!(fixture.apply(invalid).is_err());
    assert_eq!(fixture.inspected(), before);
    let output = fixture.root.join("exports/network");
    fixture
        .project
        .export("scenes/test.scene.json", &fixture.web, &output)
        .unwrap();
    assert_eq!(
        fs::read(output.join("network-host.js")).unwrap(),
        fs::read(fixture.web.join("network-host.js")).unwrap()
    );
    assert_eq!(
        fs::read(output.join("network-view-runtime.js")).unwrap(),
        fs::read(fixture.web.join("network-view-runtime.js")).unwrap()
    );
}

#[test]
fn network_visibility_has_guarded_authoring_and_rejects_invalid_audiences() {
    let fixture = Fixture::new();
    let request=fixture.request("network-visibility",vec![json!({"op":"entity.create","entity_id":PARENT,"entity":{"label":"Private-aware entity","components":{"engine.transform3d@1":transform(),engine_runtime::network::NETWORK_OWNER:{"peer":"alice"},engine_runtime::network::NETWORK_VISIBILITY:{"audience":"owner","presentation":true,"groups":1}}}})]);
    let receipt = fixture.apply(request.clone()).unwrap();
    assert_eq!(fixture.apply(request.clone()).unwrap(), receipt);
    let before = fixture.inspected();
    let bad=fixture.request("bad-visibility",vec![json!({"op":"component.set","entity_id":PARENT,"component":engine_runtime::network::NETWORK_VISIBILITY,"pointer":"/audience","expected":"owner","value":"everyone_even_private"})]);
    assert!(fixture.apply(bad).is_err());
    assert_eq!(fixture.inspected(), before);
    let changed=fixture.request("public-visibility",vec![json!({"op":"component.set","entity_id":PARENT,"component":engine_runtime::network::NETWORK_VISIBILITY,"pointer":"/audience","expected":"owner","value":"public"})]);
    fixture.apply(changed).unwrap();
    let mut stale = request;
    stale["request_id"] = json!("stale-visibility");
    assert!(fixture.apply(stale).is_err());
}

#[test]
fn native_feedback_transports_share_preflight_and_discovery() {
    let fixture = Fixture::new();
    let before = fixture.inspected();
    let scenario = json!({"path":"scenes/test.scene.json","ticks":1,"assertions":[{"path":"/tick","op":"eq","value":1}]});
    let request = json!({"scenario":scenario,"timeout_ms":99});
    let expected = fixture
        .project
        .feedback(serde_json::from_value(request.clone()).unwrap())
        .unwrap_err();
    assert_eq!(expected.code, "invalid_timeout");
    let server = HttpServer::new(&fixture);
    let (_, http) = server.json("POST", "/api/feedback", request.clone());
    assert_eq!(http["ok"], false);
    assert_eq!(http["error"]["code"], expected.code);
    let mut mcp =
        engine_cli::mcp::McpAdapter::new_with_options(&fixture.root, &fixture.web, false).unwrap();
    mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let tools = mcp
        .handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
        .unwrap();
    let tool = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "kiln_feedback")
        .unwrap();
    assert_eq!(tool["annotations"]["readOnlyHint"], false);
    assert_eq!(
        tool["inputSchema"]["properties"]["request"]["properties"]["captures"]["maxItems"],
        16
    );
    let reply = mcp.handle(json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"engine_feedback","arguments":{"request":request}}})).unwrap();
    assert_eq!(
        reply["result"]["structuredContent"]["error"]["code"],
        expected.code
    );
    let path = fixture.root.join("feedback-request.json");
    fs::write(&path, serde_json::to_vec(&scenario).unwrap()).unwrap();
    let cli = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["feedback", "--project"])
        .arg(&fixture.root)
        .arg("--request")
        .arg(&path)
        .args(["--timeout-ms", "99"])
        .output()
        .unwrap();
    assert!(!cli.status.success());
    let response: Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(response["error"]["code"], expected.code);
    let captures =
        json!([{"at":0,"output":fixture.root.join("capture.png"),"width":0,"height":17}]);
    let capture_request = json!({"scenario":scenario,"captures":captures});
    let capture_error = fixture
        .project
        .feedback(serde_json::from_value(capture_request.clone()).unwrap())
        .unwrap_err();
    assert_eq!(capture_error.code, "invalid_feedback_capture");
    let (_, http) = server.json("POST", "/api/feedback", capture_request.clone());
    assert_eq!(http["error"]["code"], capture_error.code);
    let reply = mcp.handle(json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"engine_feedback","arguments":{"request":capture_request}}})).unwrap();
    assert_eq!(
        reply["result"]["structuredContent"]["error"]["code"],
        capture_error.code
    );
    let capture_path = fixture.root.join("captures.json");
    fs::write(&capture_path, serde_json::to_vec(&captures).unwrap()).unwrap();
    let cli = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["feedback", "--project"])
        .arg(&fixture.root)
        .arg("--request")
        .arg(&path)
        .arg("--captures")
        .arg(&capture_path)
        .output()
        .unwrap();
    assert!(!cli.status.success());
    let response: Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(response["error"]["code"], capture_error.code);
    let batch_cli = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["feedback", "--batch", "--project"])
        .arg(&fixture.root)
        .arg("--request")
        .arg(&path)
        .arg("--captures")
        .arg(&capture_path)
        .output()
        .unwrap();
    let response: Value = serde_json::from_slice(&batch_cli.stdout).unwrap();
    assert_eq!(response["error"]["code"], "invalid_feedback_capture");
    assert!(!fixture.root.join("capture.png").exists());
    assert_eq!(fixture.inspected(), before);
    assert!(!fixture.root.join(".engine/target").exists());
}

#[test]
fn native_authoring_transports_share_preflight_and_exact_request_contract() {
    use engine_cli::toolchain::native_authoring::{NativeAuthoringRequest, request_schema};

    let fixture = Fixture::new();
    let before = fixture.inspected();
    let server = HttpServer::new(&fixture);
    let mut mcp =
        engine_cli::mcp::McpAdapter::new_with_options(&fixture.root, &fixture.web, false).unwrap();
    mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let tools = mcp
        .handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
        .unwrap();
    let tool = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "kiln_native_authoring")
        .unwrap();
    assert_eq!(tool["annotations"]["readOnlyHint"], false);
    assert_eq!(
        tool["inputSchema"]["properties"]["request"],
        request_schema()
    );
    assert_eq!(
        fixture.project.schema().unwrap()["native_authoring_schema"],
        request_schema()
    );
    let discovered = fixture
        .project
        .discover(
            engine_cli::discovery::DiscoveryRequest::from_json(
                br#"{"operation":"get","kind":"operation","name":"native-authoring"}"#,
            )
            .unwrap(),
        )
        .unwrap();
    assert_eq!(discovered["value"], request_schema());

    let mut apply = fixture.request("native-context-conflict", vec![]);
    apply["params"]["validation_catalog"] = before["validation_catalog"].clone();
    let mismatched_context = json!({
        "operation":"apply",
        "path":"scenes/test.scene.json",
        "context":{
            "project_id":"0".repeat(64),
            "source_hash":"0".repeat(64),
            "native_sha256":"0".repeat(64),
            "identities":{}
        },
        "request":apply
    });
    let batch = json!({"operation":"ui_layout_batch","context":mismatched_context["context"],"request":{
        "validation_catalog":before["validation_catalog"],"queries":[{
            "query":{"scene":"scenes/test.scene.json","viewport":[390,844]},
            "document_revision":before["document_revision"]
        }]
    }});
    let mut missing_catalog = batch.clone();
    missing_catalog["request"]
        .as_object_mut()
        .unwrap()
        .remove("validation_catalog");
    let mut missing_document = batch.clone();
    missing_document["request"]["queries"][0]
        .as_object_mut()
        .unwrap()
        .remove("document_revision");
    let mut empty_batch = batch.clone();
    empty_batch["request"]["queries"] = json!([]);
    let mut oversized_batch = batch.clone();
    oversized_batch["request"]["queries"] = json!(vec![batch["request"]["queries"][0].clone(); 17]);
    let mut unsupported_query = batch.clone();
    unsupported_query["request"]["queries"][0]["query"]["operation"] = json!("scenario");

    // These fail before Cargo or factory registration in every transport.
    // The ordinary scene authoring surfaces remain available on this fixture.
    for request in [
        json!({"operation":"discover","request":{"operation":"list"},"timeout_ms":99}),
        json!({"operation":"inspect","path":"scenes/test.scene.json","timeout_ms":120001}),
        json!({"operation":"scenario","path":"scenes/test.scene.json"}),
        json!({"operation":"inspect","path":"scenes/test.scene.json","unexpected":true}),
        mismatched_context,
        batch,
        missing_catalog,
        missing_document,
        empty_batch,
        oversized_batch,
        unsupported_query,
    ] {
        let bytes = serde_json::to_vec(&request).unwrap();
        let expected = NativeAuthoringRequest::from_json(&bytes)
            .and_then(|request| fixture.project.native_authoring(request))
            .unwrap_err();
        let (status, http) = server.json("POST", "/api/native-authoring", request.clone());
        assert_eq!(
            status,
            if expected.code == "native_authoring_context_conflict" {
                409
            } else {
                400
            }
        );
        assert_eq!(http["ok"], false);
        assert_eq!(http["error"]["code"], expected.code);
        let reply = mcp.handle(json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"engine_native_authoring","arguments":{"request":request}}})).unwrap();
        assert_eq!(
            reply["result"]["structuredContent"]["error"]["code"],
            expected.code
        );
        let path = fixture.root.join("native-authoring-request.json");
        fs::write(&path, &bytes).unwrap();
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
            .args(["native-authoring", "--project"])
            .arg(&fixture.root)
            .arg("--request")
            .arg(path)
            .output()
            .unwrap();
        assert!(!output.status.success());
        let response: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(response["error"]["code"], expected.code);
    }
    assert_eq!(fixture.inspected(), before);
    assert!(!fixture.root.join(".engine/target").exists());
}

#[test]
fn native_authoring_rejects_duplicate_wire_fields_before_compilation() {
    use engine_cli::toolchain::native_authoring::NativeAuthoringRequest;

    let fixture = Fixture::new();
    let before = fixture.inspected();
    let bytes = br#"{"operation":"inspect","path":"scenes/test.scene.json","timeout_ms":100,"timeout_ms":10000}"#;
    let expected = NativeAuthoringRequest::from_json(bytes).unwrap_err();
    let server = HttpServer::new(&fixture);
    let (_, response) = server.request(
        "POST",
        "/api/native-authoring",
        "application/json",
        bytes,
        "",
    );
    let response: Value = serde_json::from_slice(&response).unwrap();
    assert_eq!(response["error"]["code"], expected.code);
    let path = fixture.root.join("native-authoring-duplicate.json");
    fs::write(&path, bytes).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["native-authoring", "--project"])
        .arg(&fixture.root)
        .arg("--request")
        .arg(path)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let response: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(response["error"]["code"], expected.code);
    assert_eq!(fixture.inspected(), before);
    assert!(!fixture.root.join(".engine/target").exists());
}

#[test]
fn native_feedback_batch_transports_share_bounds_and_discovery() {
    let fixture = Fixture::new();
    let request = json!({"cases":[]});
    let expected = fixture
        .project
        .feedback_batch(serde_json::from_value(request.clone()).unwrap())
        .unwrap_err();
    assert_eq!(expected.code, "invalid_feedback_batch");
    let server = HttpServer::new(&fixture);
    let (_, http) = server.json("POST", "/api/feedback/batch", request.clone());
    assert_eq!(http["error"]["code"], expected.code);
    let mut mcp =
        engine_cli::mcp::McpAdapter::new_with_options(&fixture.root, &fixture.web, false).unwrap();
    mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let tools = mcp
        .handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
        .unwrap();
    let tool = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "kiln_feedback_batch")
        .unwrap();
    assert_eq!(tool["annotations"]["readOnlyHint"], false);
    assert_eq!(
        tool["inputSchema"]["properties"]["request"]["properties"]["cases"]["maxItems"],
        engine_cli::toolchain::feedback::MAX_BATCH_CASES
    );
    let reply = mcp.handle(json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"engine_feedback_batch","arguments":{"request":request}}})).unwrap();
    assert_eq!(
        reply["result"]["structuredContent"]["error"]["code"],
        expected.code
    );
    let path = fixture.root.join("feedback-batch.json");
    fs::write(&path, serde_json::to_vec(&request).unwrap()).unwrap();
    let cli = std::process::Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["feedback", "--batch", "--project"])
        .arg(&fixture.root)
        .arg("--request")
        .arg(path)
        .output()
        .unwrap();
    assert!(!cli.status.success());
    let response: Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(response["error"]["code"], expected.code);
    let scenario = json!({"path":"scenes/test.scene.json","ticks":100_000,"assertions":[{"path":"/tick","op":"eq","value":100_000}]});
    let over_budget_cases: Vec<Value> = (0..11)
        .map(|i| json!({"id": format!("case-{i}"), "scenario": scenario}))
        .collect();
    let (_, http) = server.json(
        "POST",
        "/api/feedback/batch",
        json!({"cases": over_budget_cases}),
    );
    assert_eq!(http["error"]["code"], "invalid_ticks");
    assert!(!fixture.root.join(".engine/target").exists());
}

#[test]
fn export_one_command_mobile_cli_parses_without_output_web_or_app_id() {
    use clap::Parser;
    use engine_cli::export::{DesktopBackend, ExportTarget};

    for (target_str, expected_target) in [
        ("ios", ExportTarget::Ios),
        ("android", ExportTarget::Android),
    ] {
        let cli = engine_cli::Cli::try_parse_from([
            "kiln",
            "export",
            "--project",
            ".",
            "--target",
            target_str,
        ])
        .unwrap();
        let engine_cli::Command::Export {
            scene,
            web,
            output,
            options,
            ..
        } = cli.command
        else {
            panic!("expected export command");
        };
        assert!(scene.is_none());
        assert!(web.is_none());
        assert!(output.is_none());
        assert!(!options.overwrite);
        assert!(options.app_id.is_none());
        assert!(options.app_name.is_none());
        assert_eq!(options.target, expected_target);
        assert_eq!(options.resolved_backend(), DesktopBackend::Native);
    }

    let overwrite_cli = engine_cli::Cli::try_parse_from([
        "kiln",
        "export",
        "--project",
        ".",
        "--target",
        "ios",
        "--overwrite",
    ])
    .unwrap();
    let engine_cli::Command::Export { options, .. } = overwrite_cli.command else {
        panic!("expected export command");
    };
    assert!(options.overwrite);

    let verify_cli = engine_cli::Cli::try_parse_from([
        "kiln",
        "verify-package",
        "--package",
        "exports/ios",
        "--target",
        "ios",
    ])
    .unwrap();
    let engine_cli::Command::VerifyPackage(args) = verify_cli.command else {
        panic!("expected verify-package command");
    };
    assert_eq!(args.target, Some(ExportTarget::Ios));
}

#[test]
fn export_default_output_and_safe_overwrite_guard_work_end_to_end() {
    use engine_cli::export::ExportOptions;

    let fixture = Fixture::new();
    let default_out = fixture.root.join(".engine/exports/web");
    assert!(!default_out.exists());

    // First export with omitted --output writes to `<project>/.engine/exports/web`.
    let first = engine_cli::execute(engine_cli::Cli {
        command: engine_cli::Command::Export {
            project: fixture.root.clone(),
            scene: Some("scenes/test.scene.json".into()),
            web: Some(fixture.web.clone()),
            output: None,
            cook: false,
            cook_profile: None,
            compress_textures: false,
            texture_format: None,
            max_texture_dim: None,
            options: ExportOptions::default(),
        },
    })
    .unwrap();
    assert!(default_out.join("export-manifest.json").is_file());
    assert_eq!(first["manifest"]["source_scene"], "scenes/test.scene.json");

    // Re-exporting without --overwrite fails with output_exists.
    let err = engine_cli::execute(engine_cli::Cli {
        command: engine_cli::Command::Export {
            project: fixture.root.clone(),
            scene: Some("scenes/test.scene.json".into()),
            web: Some(fixture.web.clone()),
            output: None,
            cook: false,
            cook_profile: None,
            compress_textures: false,
            texture_format: None,
            max_texture_dim: None,
            options: ExportOptions::default(),
        },
    })
    .unwrap_err();
    assert_eq!(err.code, "output_exists");

    // Re-exporting with --overwrite succeeds because the existing dir holds export-manifest.json.
    let second = engine_cli::execute(engine_cli::Cli {
        command: engine_cli::Command::Export {
            project: fixture.root.clone(),
            scene: Some("scenes/test.scene.json".into()),
            web: Some(fixture.web.clone()),
            output: None,
            cook: false,
            cook_profile: None,
            compress_textures: false,
            texture_format: None,
            max_texture_dim: None,
            options: ExportOptions {
                overwrite: true,
                ..ExportOptions::default()
            },
        },
    })
    .unwrap();
    assert_eq!(second["manifest"]["source_scene"], "scenes/test.scene.json");
    assert!(default_out.join("export-manifest.json").is_file());

    // Refuses --overwrite on an arbitrary non-export directory and preserves its files.
    let arbitrary = fixture.root.join("my-precious-dir");
    fs::create_dir(&arbitrary).unwrap();
    fs::write(arbitrary.join("notes.txt"), "do not delete").unwrap();
    let refused = engine_cli::execute(engine_cli::Cli {
        command: engine_cli::Command::Export {
            project: fixture.root.clone(),
            scene: Some("scenes/test.scene.json".into()),
            web: Some(fixture.web.clone()),
            output: Some(arbitrary.clone()),
            cook: false,
            cook_profile: None,
            compress_textures: false,
            texture_format: None,
            max_texture_dim: None,
            options: ExportOptions {
                overwrite: true,
                ..ExportOptions::default()
            },
        },
    })
    .unwrap_err();
    assert_eq!(refused.code, "unsafe_overwrite");
    assert_eq!(
        fs::read_to_string(arbitrary.join("notes.txt")).unwrap(),
        "do not delete"
    );
}

#[test]
fn export_auto_derives_mobile_identity_and_stages_native_content_without_web() {
    use engine_cli::export::{ExportOptions, ExportTarget, android, desktop_config};

    let dir = TempDir::new().unwrap();
    let project_root = dir.path().join("space-invaders_99");
    fs::create_dir(&project_root).unwrap();
    let project = Project::open(&project_root).unwrap();
    project.create_scene("scene.json", "empty").unwrap();

    // Auto-derives title-cased app_name and valid reverse-DNS app_id when omitted.
    let ios_cfg = desktop_config(
        &project,
        &ExportOptions {
            target: ExportTarget::Ios,
            ..ExportOptions::default()
        },
    )
    .unwrap();
    assert_eq!(ios_cfg.app_name, "Space Invaders 99");
    assert_eq!(ios_cfg.app_id, "dev.kiln.spaceinvaders99");
    android::validate_id(&ios_cfg.app_id).unwrap();

    // Honors release/release.toml identity when present and flags are omitted.
    fs::create_dir_all(project_root.join("release")).unwrap();
    fs::write(
        project_root.join("release/release.toml"),
        "[app]\nid = \"com.studio.invaders\"\nname = \"Invaders Prime\"\n",
    )
    .unwrap();
    let from_release = desktop_config(
        &project,
        &ExportOptions {
            target: ExportTarget::Android,
            ..ExportOptions::default()
        },
    )
    .unwrap();
    assert_eq!(from_release.app_name, "Invaders Prime");
    assert_eq!(from_release.app_id, "com.studio.invaders");

    // Explicit --app-id and --app-name always override derived & release.toml defaults.
    let explicit = desktop_config(
        &project,
        &ExportOptions {
            target: ExportTarget::Android,
            app_name: Some("Override App".into()),
            app_id: Some("org.custom.overrideapp".into()),
            ..ExportOptions::default()
        },
    )
    .unwrap();
    assert_eq!(explicit.app_name, "Override App");
    assert_eq!(explicit.app_id, "org.custom.overrideapp");

    // Native mobile content staging needs no `--web` directory on disk.
    let staged_out = dir.path().join("native-mobile-content");
    let staged = engine_cli::export::ExportHost::export_bundled_native_content(
        &project,
        "scene.json",
        &staged_out,
    )
    .unwrap();
    assert_eq!(staged["manifest"]["package_kind"], "native_content");
    assert!(staged_out.join("scene.json").is_file());
    assert!(!staged_out.join("index.html").exists());
}
