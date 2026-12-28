//! Focused discovery preserves selected application contracts without opening a world.
use engine_cli::{
    CliError, discovery::DiscoveryRequest, mcp::McpAdapter, project::Project,
    service::ProjectService,
};
use engine_core::{Component, EngineBuilder, SystemDescriptor};
use engine_model::{AssetKind, AssetPathSegment, AssetReferenceDeclaration};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    net::TcpStream,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

const DATA: &str = "fixture.discovery_data@1";
const TAG: &str = "fixture.discovery_tag@1";
const RESOURCE: &str = "fixture.discovery_counter@1";

thread_local! {
    static STARTUPS: Cell<u32> = const { Cell::new(0) };
    static CHANGED_CATALOG: Cell<bool> = const { Cell::new(false) };
}

#[derive(Component, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Data {
    audio: Option<String>,
}

#[derive(Component, Clone, Debug, Serialize, Deserialize)]
struct Tag {}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Counter {
    value: u32,
}

fn application() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.register_component::<Data>(
        DATA,
        json!({
            "description":"A custom sonorous contract",
            "fields":{"audio":{"type":"string","optional":true}},
            "nested":{"a/b~c":{"": [null, {"answer":42}]}}
        }),
        |_| Ok(()),
    )?;
    builder.register_component_asset_references(
        DATA,
        vec![AssetReferenceDeclaration::new(
            AssetKind::Audio,
            [AssetPathSegment::optional_field("audio")],
        )],
    )?;
    if CHANGED_CATALOG.with(Cell::get) {
        builder.register_component::<Tag>(
            TAG,
            json!({"description":"Changed registry"}),
            |_| Ok(()),
        )?;
    }
    builder.register_resource(RESOURCE, Counter::default(), |_| Ok(()))?;
    builder.register_action("fixture_signal", "Send the sonorous signal", 0., 1.)?;
    builder.add_system(SystemDescriptor::new("fixture.discovery_step"), |_, _| {
        Ok(())
    })?;
    let mut earlier = SystemDescriptor::new("aaa.discovery_step");
    earlier.before.push("fixture.discovery_step".into());
    builder.add_system(earlier, |_, _| Ok(()))?;
    builder.add_startup_system(
        SystemDescriptor::new("fixture.discovery_startup"),
        |_, _| {
            STARTUPS.with(|count| count.set(count.get() + 1));
            Ok(())
        },
    )?;
    Ok(builder)
}

fn with_application(test: impl FnOnce() + Send + 'static) {
    // Application installation is thread-local; leave other test registries alone.
    std::thread::spawn(move || {
        engine_runtime::install_application(application).unwrap();
        test();
    })
    .join()
    .unwrap();
}

fn fixture() -> (tempfile::TempDir, Project) {
    let directory = tempfile::tempdir().unwrap();
    fs::create_dir(directory.path().join("web")).unwrap();
    let project = Project::open(directory.path()).unwrap();
    (directory, project)
}

fn discover(project: &Project, request: &Value) -> Result<Value, CliError> {
    project.discover(DiscoveryRequest::from_json(
        &serde_json::to_vec(request).unwrap(),
    )?)
}

fn http(root: &Path, body: &[u8]) -> (u16, Value) {
    post(root, "discover", body)
}

pub(super) fn post(root: &Path, operation: &str, body: &[u8]) -> (u16, Value) {
    let service = ProjectService::bind(root, &root.join("web"), 0).unwrap();
    let address = service.address();
    let worker = std::thread::spawn(move || service.serve_one(Duration::from_secs(5)).unwrap());
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(
        stream,
        "POST /api/{operation} HTTP/1.0\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .unwrap();
    stream.write_all(body).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(worker.join().unwrap());
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    let status = headers.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, serde_json::from_str(body).unwrap())
}

fn cli(root: &Path, body: &[u8]) -> Value {
    let directory = tempfile::tempdir().unwrap();
    let request = directory.path().join("request.json");
    fs::write(&request, body).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["discover", "--project"])
        .arg(root)
        .arg("--request")
        .arg(request)
        .output()
        .unwrap();
    let value: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "Invalid CLI response: {error}; stderr={}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    assert_eq!(output.status.success(), value["ok"] == true);
    value
}

fn bridge(root: &Path, body: &[u8]) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["project-operation", "--project"])
        .arg(root)
        .args(["--operation", "discover"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(body).unwrap();
    let output = child.wait_with_output().unwrap();
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.status.success(), value["ok"] == true);
    value
}

pub(super) fn adapter(project: &Project) -> McpAdapter {
    let mut adapter = McpAdapter::new(project.root(), &project.root().join("web")).unwrap();
    adapter.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize",
        "params":{"protocolVersion":"2025-11-25"}}));
    adapter.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    adapter
}

fn mcp(adapter: &mut McpAdapter, request: Value) -> Value {
    adapter
        .handle(json!({
            "jsonrpc":"2.0","id":3,"method":"tools/call",
            "params":{"name":"engine_discover","arguments":{"request":request}}
        }))
        .unwrap()["result"]["structuredContent"]
        .clone()
}

fn files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn visit(root: &Path, directory: &Path, found: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                visit(root, &path, found);
            } else {
                found.insert(
                    path.strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                    fs::read(path).unwrap(),
                );
            }
        }
    }
    let mut found = BTreeMap::new();
    visit(root, root, &mut found);
    found
}

fn assert_transport_result(project: &Project, request: &Value, expected: &Value) {
    let envelope = json!({"ok":true,"result":expected});
    let bytes = serde_json::to_vec(request).unwrap();
    assert_eq!(cli(project.root(), &bytes), envelope);
    assert_eq!(bridge(project.root(), &bytes), envelope);
    assert_eq!(http(project.root(), &bytes), (200, envelope.clone()));
    assert_eq!(mcp(&mut adapter(project), request.clone()), envelope);
}

#[test]
fn all_transports_share_focused_pages_exact_details_and_discovery_contract() {
    let (_directory, project) = fixture();
    let protected = files(project.root());
    let request = json!({"operation":"list","kind":"component","search":"sprite","limit":1});
    let first = discover(&project, &request).unwrap();
    assert_eq!(first["rows"].as_array().unwrap().len(), 1);
    assert!(first["matched_count"].as_u64().unwrap() > 1);
    assert!(!first["next_cursor"].is_null());
    assert_eq!(first["read_only"], true);
    assert_eq!(first["effects"]["game_startup"], false);
    assert_eq!(first["effects"]["build"], false);
    assert_transport_result(&project, &request, &first);

    let mut next = request;
    next["cursor"] = first["next_cursor"].clone();
    next["limit"] = json!(3);
    let second = discover(&project, &next).unwrap();
    assert_ne!(second["rows"][0]["name"], first["rows"][0]["name"]);
    assert_eq!(second["catalog_revision"], first["catalog_revision"]);
    assert_transport_result(&project, &next, &second);

    let detail = json!({"operation":"get","kind":"component","name":"engine.sprite@1",
        "catalog_revision":first["catalog_revision"]});
    let exact = discover(&project, &detail).unwrap();
    let schema = project.schema().unwrap();
    assert_eq!(
        exact["value"],
        schema["schema"]["components"]["engine.sprite@1"]
    );
    assert_transport_result(&project, &detail, &exact);
    let operation_request = json!({"operation":"get","kind":"operation","name":"discover"});
    let operation = discover(&project, &operation_request).unwrap();
    assert_eq!(operation["value"], engine_cli::discovery::request_schema());
    assert_transport_result(&project, &operation_request, &operation);

    // Existing request schemas without a root description still have a useful
    // searchable purpose, without injecting that summary into the exact schema.
    let purpose = discover(
        &project,
        &json!({"operation":"list","kind":"operation","search":"publish guarded entity"}),
    )
    .unwrap();
    assert_eq!(purpose["matched_count"], 1);
    assert_eq!(purpose["rows"][0]["name"], "apply");

    for (name, legacy_field) in [
        ("apply", "request_schema"),
        ("scenario", "scenario_schema"),
        ("profile", "profile_schema"),
        ("debug", "debug_schema"),
        ("character", "character_schema"),
        ("material", "material_schema"),
        ("navigation", "navigation_schema"),
        ("navigation2d", "navigation2d_schema"),
        ("effects", "effects_schema"),
        ("trails", "trails_schema"),
        ("tiles", "tiles_schema"),
        ("sprites", "sprites_schema"),
        ("audio", "audio_schema"),
        ("asset-pipeline", "asset_pipeline_schema"),
        ("progress", "progress_schema"),
        ("query", "query_schema"),
        ("change", "change_schema"),
        ("world", "world_schema"),
        ("ui-layout", "ui_layout_schema"),
        ("transact", "transaction_schema"),
    ] {
        let detail = discover(
            &project,
            &json!({"operation":"get","kind":"operation","name":name}),
        )
        .unwrap();
        assert_eq!(
            detail["value"], schema[legacy_field],
            "Changed schema for {name}"
        );
    }

    let mut adapter = adapter(&project);
    let tools = adapter
        .handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
        .unwrap();
    let tool = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "kiln_discover")
        .unwrap();
    assert_eq!(
        tool["inputSchema"]["properties"]["request"],
        engine_cli::discovery::request_schema()
    );
    assert_eq!(tool["annotations"]["readOnlyHint"], true);
    assert_eq!(tool["annotations"]["destructiveHint"], false);
    assert_eq!(
        files(project.root()),
        protected,
        "Discovery wrote project files"
    );
    assert!(!project.root().join(".engine").exists());
}

#[test]
fn custom_contracts_and_json_pointer_values_are_exact_without_scene_scans_or_startup() {
    with_application(|| {
        let (_directory, project) = fixture();
        // Discovery must not need valid scene content, instantiate it, or recover it.
        fs::write(project.root().join("broken.scene.json"), "not a scene").unwrap();
        let protected = files(project.root());
        let catalog = engine_runtime::application_catalog().unwrap();
        let request =
            json!({"operation":"list","kind":"component","search":"fixture.","limit":100});
        let list = discover(&project, &request).unwrap();
        let rows = list["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["name"], DATA);
        assert!(
            !serde_json::to_string(&list)
                .unwrap()
                .contains("game.player@1")
        );
        assert_eq!(
            discover(
                &project,
                &json!({"operation":"get","kind":"component","name":"game.player@1"})
            )
            .unwrap_err()
            .code,
            "discovery_not_found"
        );

        let detail = discover(
            &project,
            &json!({"operation":"get","kind":"component","name":DATA}),
        )
        .unwrap();
        assert_eq!(detail["value"], catalog["components"][DATA]);
        assert_eq!(detail["value"]["asset_references"][0]["kind"], "audio");
        for (pointer, expected) in [
            ("/nested/a~1b~0c//0", Value::Null),
            ("/nested/a~1b~0c//1/answer", json!(42)),
        ] {
            let selected = discover(
                &project,
                &json!({"operation":"get","kind":"component",
                "name":DATA,"pointer":pointer,"catalog_revision":list["catalog_revision"]}),
            )
            .unwrap();
            assert_eq!(selected["value"], expected);
            assert_eq!(
                selected["descriptor_revision"],
                detail["descriptor_revision"]
            );
        }

        for (kind, name, expected) in [
            ("resource", RESOURCE, catalog["resources"][RESOURCE].clone()),
            (
                "action",
                "fixture_signal",
                catalog["actions"]["fixture_signal"].clone(),
            ),
            (
                "system",
                "fixture.discovery_step",
                catalog["systems"][0].clone(),
            ),
            (
                "startup",
                "fixture.discovery_startup",
                catalog["startup"][0].clone(),
            ),
        ] {
            let selected = discover(
                &project,
                &json!({"operation":"get","kind":kind,"name":name}),
            )
            .unwrap();
            assert_eq!(selected["value"], expected, "Wrong {kind} descriptor");
            if matches!(kind, "system" | "startup") {
                assert_eq!(selected["declaration_index"], 0);
            }
        }
        let reordered = discover(&project, &json!({"operation":"list","kind":"system"})).unwrap();
        assert_eq!(reordered["rows"][0]["name"], "aaa.discovery_step");
        assert_eq!(reordered["rows"][0]["declaration_index"], 1);
        assert_eq!(reordered["rows"][1]["name"], "fixture.discovery_step");
        assert_eq!(reordered["rows"][1]["declaration_index"], 0);

        let search = discover(&project, &json!({"operation":"list","search":"SONOROUS"})).unwrap();
        assert_eq!(
            search["matched_count"], 2,
            "Search should include names and descriptions"
        );
        assert_eq!(
            mcp(&mut adapter(&project), request),
            json!({"ok":true,"result":list})
        );
        assert_eq!(
            STARTUPS.with(Cell::get),
            0,
            "Discovery executed game startup"
        );
        assert_eq!(files(project.root()), protected);
        assert!(!project.root().join(".engine").exists());
    });
}

#[test]
fn stale_catalog_pins_and_changed_page_filters_conflict_across_transports() {
    let (_directory, project) = fixture();
    let first = discover(&project, &json!({"operation":"list","limit":1})).unwrap();
    let changed_filter = json!({"operation":"list","kind":"action","cursor":first["next_cursor"]});
    let stale_pin = json!({"operation":"get","kind":"component","name":"engine.sprite@1",
        "catalog_revision":"0".repeat(64)});
    for (request, code) in [
        (changed_filter, "stale_discovery_cursor"),
        (stale_pin, "stale_discovery_catalog"),
    ] {
        let error = discover(&project, &request).unwrap_err();
        assert_eq!(error.code, code);
        let expected = json!({"ok":false,"error":error});
        let bytes = serde_json::to_vec(&request).unwrap();
        assert_eq!(cli(project.root(), &bytes), expected);
        assert_eq!(bridge(project.root(), &bytes), expected);
        assert_eq!(http(project.root(), &bytes), (409, expected.clone()));
        assert_eq!(mcp(&mut adapter(&project), request), expected);
    }
}

#[test]
fn cursors_reject_changed_selection_and_catalog_without_silently_refreshing() {
    with_application(|| {
        let (_directory, project) = fixture();
        let first = discover(&project, &json!({"operation":"list","limit":1})).unwrap();
        assert!(!first["next_cursor"].is_null());
        let next = json!({"operation":"list","limit":1,"cursor":first["next_cursor"]});
        let expected = discover(&project, &next).unwrap();
        assert_eq!(
            discover(&project, &next).unwrap(),
            expected,
            "Page must be repeatable"
        );
        let changed_selection = json!({"operation":"list","kind":"component","limit":1,
            "cursor":first["next_cursor"]});
        assert_eq!(
            discover(&project, &changed_selection).unwrap_err().code,
            "stale_discovery_cursor"
        );

        CHANGED_CATALOG.with(|changed| changed.set(true));
        assert_eq!(
            discover(&project, &next).unwrap_err().code,
            "stale_discovery_cursor"
        );
        assert_eq!(
            discover(
                &project,
                &json!({"operation":"get","kind":"component","name":DATA,
            "catalog_revision":first["catalog_revision"]})
            )
            .unwrap_err()
            .code,
            "stale_discovery_catalog"
        );
        let observed = discover(
            &project,
            &json!({"operation":"list","kind":"component","search":"fixture."}),
        )
        .unwrap();
        assert_ne!(observed["catalog_revision"], first["catalog_revision"]);
        assert_eq!(observed["matched_count"], 2);
    });
}

#[test]
fn invalid_requests_and_unknown_targets_share_structured_transport_failures() {
    let (_directory, project) = fixture();
    let protected = files(project.root());
    for (request, expected_code, expected_status) in [
        (
            json!({"operation":"list","unexpected":true}),
            "invalid_discovery",
            400,
        ),
        (
            json!({"operation":"list","limit":0}),
            "discovery_limit",
            413,
        ),
        (
            json!({"operation":"list","limit":101}),
            "discovery_limit",
            413,
        ),
        (
            json!({"operation":"get","kind":"component","name":""}),
            "invalid_discovery",
            400,
        ),
        (
            json!({"operation":"get","kind":"component","name":"engine.sprite@1","pointer":"/bad~2escape"}),
            "invalid_discovery",
            400,
        ),
        (
            json!({"operation":"get","kind":"component","name":"not.registered@1"}),
            "discovery_not_found",
            404,
        ),
        (
            json!({"operation":"get","kind":"component","name":"engine.sprite@1","pointer":"/missing"}),
            "discovery_not_found",
            404,
        ),
    ] {
        let error = discover(&project, &request).unwrap_err();
        assert_eq!(error.code, expected_code);
        let expected = json!({"ok":false,"error":error});
        let bytes = serde_json::to_vec(&request).unwrap();
        assert_eq!(cli(project.root(), &bytes), expected);
        assert_eq!(bridge(project.root(), &bytes), expected);
        assert_eq!(
            http(project.root(), &bytes),
            (expected_status, expected.clone())
        );
        assert_eq!(mcp(&mut adapter(&project), request), expected);
    }
    assert_eq!(files(project.root()), protected);
}

#[test]
fn duplicate_json_keys_are_rejected_before_transport_dispatch() {
    let (_directory, project) = fixture();
    let duplicate = br#"{"operation":"list","limit":1,"limit":2}"#;
    assert!(DiscoveryRequest::from_json(duplicate).is_err());
    let expected = cli(project.root(), duplicate);
    assert_eq!(expected["error"]["code"], "invalid_discovery");
    assert_eq!(bridge(project.root(), duplicate), expected);
    assert_eq!(http(project.root(), duplicate), (400, expected));
}

#[test]
fn missing_or_stale_builds_never_compile_select_launch_or_write_metadata() {
    // A registered host must still check project freshness; its local factory
    // cannot become a fallback for the selected manifest application.
    with_application(|| {
        for stale in [false, true] {
            let (_directory, project) = fixture();
            let root = project.root();
            fs::create_dir_all(root.join("game")).unwrap();
            fs::create_dir_all(root.join("sdk/crates")).unwrap();
            fs::create_dir_all(root.join("sdk/web")).unwrap();
            fs::write(root.join("main.scene.json"), "{}").unwrap();
            fs::write(root.join("engine.toml"), "format_version = 1\nname = \"Discovery fixture\"\nentry_scene = \"main.scene.json\"\ngame_crate = \"game\"\nengine_path = \"sdk\"\n").unwrap();
            fs::write(root.join("game/changed.rs"), "// unpublished source\n").unwrap();
            if stale {
                fs::create_dir(root.join(".engine")).unwrap();
                fs::write(root.join(".engine/build-status.json"), serde_json::to_vec(&json!({
                    "status":"ready","profile":"dev","source_hash":"old-source","build_id":"old-build",
                    "native":"must-never-launch","web":"must-never-build"
                })).unwrap()).unwrap();
            }
            let protected = files(root);
            let request = json!({"operation":"list"});
            let bytes = serde_json::to_vec(&request).unwrap();
            let error = discover(&project, &request).unwrap_err();
            assert_eq!(error.code, "build_not_fresh");
            let expected = json!({"ok":false,"error":error});
            assert_eq!(cli(root, &bytes), expected);
            assert_eq!(bridge(root, &bytes), expected);
            assert_eq!(http(root, &bytes).1, expected);
            assert_eq!(mcp(&mut adapter(&project), request), expected);
            assert_eq!(files(root), protected);
            assert!(!root.join(".engine/target").exists());
            assert!(!root.join(".engine/build-status-dev.json").exists());
            assert_eq!(STARTUPS.with(Cell::get), 0);
        }
    });
}

#[test]
fn scripted_bindings_drive_discovery_and_pin_pages_across_edits() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("controls");
    engine_cli::scripted_runtime::scaffold_scripted(&root, false).unwrap();
    fs::create_dir(root.join("web")).unwrap();
    let project = Project::open(&root).unwrap();
    let actions = json!({"operation":"list","kind":"action"});
    let list = discover(&project, &actions).unwrap();
    let names: Vec<_> = list["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["dash", "move_down", "move_left", "move_right", "move_up"]
    );
    assert_eq!(list["effects"]["game_startup"], false);
    assert_eq!(list["effects"]["registration"], "scripted_entry_scene");
    let scene = engine_runtime::parse_scene(
        &fs::read_to_string(root.join("scenes/main.scene.json")).unwrap(),
    )
    .unwrap();
    let registered = engine_runtime::Simulation::scene_catalog(&scene).unwrap();
    let action = discover(
        &project,
        &json!({"operation":"get","kind":"action","name":"dash"}),
    )
    .unwrap();
    assert_eq!(action["value"], registered["actions"]["dash"]);
    assert_eq!(
        action["descriptor_revision"],
        list["rows"][0]["descriptor_revision"]
    );
    assert_eq!(
        list["rows"][0]["description"],
        "Bound input referenced by a scene script"
    );
    assert_transport_result(&project, &actions, &list);
    let ctx = engine_cli::context::build_project_context(&root).unwrap();
    assert_eq!(ctx["entry_scene"]["input_actions"], json!(names));
    assert_eq!(ctx["entry_scene"]["script_action_reads"], json!(names));
    assert!(
        ctx["entry_scene"]["entities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["role"] == "player")
    );
    assert!(
        ctx["entry_scene"]["script_state_paths"]
            .as_array()
            .unwrap()
            .contains(&json!("/resources/engine.script_state@1/globals/status"))
    );
    let page = discover(
        &project,
        &json!({"operation":"list","kind":"action","limit":1}),
    )
    .unwrap();
    for (term, expected) in [
        ("branch", "branch"),
        ("fork", "branch"),
        ("checkpoint", "branch"),
        ("playtest", "playtest"),
        ("last writer", "why"),
    ] {
        let result = discover(
            &project,
            &json!({"operation":"list","kind":"operation","search":term}),
        )
        .unwrap();
        assert!(
            result["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["name"] == expected),
            "{term}"
        );
    }
    let path = root.join("scenes/main.scene.json");
    let scene = fs::read_to_string(&path)
        .unwrap()
        .replace("move_left", "sail_west");
    fs::write(path, scene).unwrap();
    let current = discover(&project, &actions).unwrap();
    assert_ne!(current["catalog_revision"], list["catalog_revision"]);
    assert!(
        current["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["name"] == "sail_west")
    );
    assert_eq!(
        discover(
            &project,
            &json!({"operation":"list","kind":"action","cursor":page["next_cursor"]})
        )
        .unwrap_err()
        .code,
        "stale_discovery_cursor"
    );
}

#[test]
fn custom_application_starts_once_for_multiple_checkpoint_alternatives() {
    with_application(|| {
        let (_dir, project) = fixture();
        let scene = json!({"schema_version":1,"id":"12223000-0000-4000-8000-000000000000","label":"Branch fixture","entities":{}});
        fs::write(project.root().join("main.scene.json"), scene.to_string()).unwrap();
        let scenario = json!({"path":"main.scene.json","ticks":3,"actions":[],"assertions":[{"op":"eq","path":"/tick","value":3}]});
        fs::write(
            project.root().join("sample.scenario.json"),
            scenario.to_string(),
        )
        .unwrap();
        let report = project
            .branch(
                serde_json::from_value(json!({
                    "scenario":"sample.scenario.json","at":2,"candidates":[
                        {"id":"hold","actions":{"fixture_signal":1}},
                        {"id":"idle","actions":{}}
                    ]
                }))
                .unwrap(),
            )
            .unwrap();
        assert_eq!(report["passed"], true, "{report}");
        assert_eq!(report["checkpoint"]["tick"], 2);
        assert_eq!(STARTUPS.with(Cell::get), 1);
    })
}
