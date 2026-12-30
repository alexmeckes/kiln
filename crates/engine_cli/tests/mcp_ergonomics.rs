use engine_cli::doctor::DoctorRequest;
use engine_cli::mcp::{
    McpAdapter, compact_tool_definitions, core_tool_definitions, tool_definitions,
};
use engine_cli::project::Project;
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

const E1: &str = "11111111-1111-4111-8111-111111111111";
const E2: &str = "22222222-2222-4222-8222-222222222222";
const E3: &str = "33333333-3333-4333-8333-333333333333";

fn write_scene(root: &Path, relative: &str, entities: Value) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let scene = json!({
        "schema_version": 1,
        "id": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
        "label": relative,
        "entities": entities
    });
    fs::write(path, serde_json::to_vec_pretty(&scene).unwrap()).unwrap();
}

fn sample_entities() -> Value {
    json!({
        E1: {
            "label": "player",
            "parent": null,
            "components": {
                "engine.transform3d@1": {"translation": [1.0, 2.0, 3.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0]}
            }
        },
        E2: {
            "label": "camera",
            "parent": E1,
            "components": {
                "engine.transform3d@1": {"translation": [0.0, 5.0, 10.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0]}
            }
        }
    })
}

fn init_mcp(adapter: &mut McpAdapter) -> Value {
    let init = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {"protocolVersion": "2025-11-25"}
        }))
        .unwrap();
    adapter.handle(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    init
}

#[test]
fn mcp_compact_schemas_cuts_payload_and_preserves_discover_and_error_hints() {
    let dir = tempfile::tempdir().unwrap();
    write_scene(dir.path(), "scenes/main.scene.json", sample_entities());

    let full = tool_definitions();
    let compact = compact_tool_definitions();
    assert_eq!(full.len(), compact.len());
    let full_bytes = serde_json::to_vec(&full).unwrap().len();
    let compact_bytes = serde_json::to_vec(&compact).unwrap().len();
    assert!(
        compact_bytes * 4 < full_bytes,
        "expected compact schemas ({compact_bytes} B) to be <25% of full ({full_bytes} B)"
    );

    let mut adapter = McpAdapter::new_with_surface(dir.path(), dir.path(), true, true).unwrap();
    let init = init_mcp(&mut adapter);
    assert!(
        init["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("Compact tool schemas")
    );
    let listed = adapter
        .handle(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}))
        .unwrap();
    let tools = listed["result"]["tools"].as_array().unwrap();
    let discover = tools.iter().find(|t| t["name"] == "kiln_discover").unwrap();
    assert_eq!(
        discover["inputSchema"]["properties"]["request"],
        engine_cli::discovery::request_schema()
    );
    let tiles = tools.iter().find(|t| t["name"] == "kiln_tiles").unwrap();
    assert!(
        tiles["inputSchema"]["properties"]["request"]["description"]
            .as_str()
            .unwrap()
            .contains("kiln_discover")
    );
    let actions = tiles["inputSchema"]["properties"]["request"]["properties"]["action"]["enum"]
        .as_array()
        .unwrap();
    assert!(actions.iter().any(|v| v == "prepare"));

    // Unknown arguments report both unknown_fields and allowed_fields.
    let unknown = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {"name": "engine_inspect", "arguments": {"path": "scenes/main.scene.json", "bogus": 1}}
        }))
        .unwrap();
    let err = &unknown["result"]["structuredContent"]["error"];
    assert_eq!(err["code"], "invalid_arguments");
    assert_eq!(err["details"]["unknown_fields"], json!(["bogus"]));
    let allowed = err["details"]["allowed_fields"].as_array().unwrap();
    assert!(allowed.iter().any(|v| v == "summary"));
    assert!(allowed.iter().any(|v| v == "entity_ids"));

    // Missing required arguments report missing_fields.
    let missing = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {"name": "engine_inspect", "arguments": {}}
        }))
        .unwrap();
    let err = &missing["result"]["structuredContent"]["error"];
    assert_eq!(err["code"], "invalid_arguments");
    assert_eq!(err["details"]["missing_fields"], json!(["path"]));

    // Malformed nested request includes self-correcting discover hint.
    let malformed = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {"name": "engine_tiles", "arguments": {"request": {"action": "not_real"}}}
        }))
        .unwrap();
    let err = &malformed["result"]["structuredContent"]["error"];
    assert_eq!(err["code"], "serialization_error");
    assert_eq!(
        err["details"]["discover"],
        json!({"operation": "get", "kind": "operation", "name": "tiles"})
    );
}

#[test]
fn cli_stdin_inline_json_and_compact_output_work_without_temp_files() {
    let dir = tempfile::tempdir().unwrap();
    write_scene(dir.path(), "scenes/main.scene.json", sample_entities());

    let request = r#"{"operation":"list","kind":"operation","search":"doctor","limit":5}"#;

    // 1. Piped stdin via --request - with top-level --compact.
    let mut child = Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["--compact", "discover", "--project"])
        .arg(dir.path())
        .args(["--request", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(request.as_bytes())
        .unwrap();
    let stdin_out = child.wait_with_output().unwrap();
    assert!(
        stdin_out.status.success(),
        "{}",
        String::from_utf8_lossy(&stdin_out.stdout)
    );
    let stdin_text = String::from_utf8(stdin_out.stdout).unwrap();
    assert_eq!(
        stdin_text.trim_end().lines().count(),
        1,
        "expected single-line compact JSON"
    );
    let stdin_json: Value = serde_json::from_str(&stdin_text).unwrap();
    assert_eq!(stdin_json["ok"], true);
    assert!(
        stdin_json["result"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["name"] == "doctor")
    );

    // 2. Inline JSON via --request-json + global --compact-json.
    let inline_out = Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["discover", "--project"])
        .arg(dir.path())
        .args(["--request-json", request, "--compact-json"])
        .output()
        .unwrap();
    assert!(inline_out.status.success());
    let inline_text = String::from_utf8(inline_out.stdout).unwrap();
    assert_eq!(inline_text.trim_end().lines().count(), 1);
    let inline_json: Value = serde_json::from_str(&inline_text).unwrap();
    assert_eq!(inline_json["result"]["rows"], stdin_json["result"]["rows"]);

    // 3. ENGINE_CLI_COMPACT=1 env var produces single-line JSON.
    let env_out = Command::new(env!("CARGO_BIN_EXE_engine"))
        .env("ENGINE_CLI_COMPACT", "1")
        .args(["project", "--project"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(env_out.status.success());
    let env_text = String::from_utf8(env_out.stdout).unwrap();
    assert_eq!(env_text.trim_end().lines().count(), 1);

    // 4. Malformed CLI request returns discover remediation hint.
    let bad_out = Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["--compact", "tiles", "--project"])
        .arg(dir.path())
        .args(["--request-json", r#"{"action":"invalid"}"#])
        .output()
        .unwrap();
    assert!(!bad_out.status.success());
    let bad_json: Value = serde_json::from_slice(&bad_out.stdout).unwrap();
    assert_eq!(bad_json["ok"], false);
    assert_eq!(
        bad_json["error"]["details"]["discover"],
        json!({"operation": "get", "kind": "operation", "name": "tiles"})
    );
}

#[test]
fn inspect_summary_and_entity_ids_preserve_guards_across_cli_and_mcp() {
    let dir = tempfile::tempdir().unwrap();
    write_scene(dir.path(), "scenes/main.scene.json", sample_entities());

    let project = Project::open(dir.path()).unwrap();
    let full = project.inspect_source("scenes/main.scene.json").unwrap();
    let summary = project
        .inspect_filtered("scenes/main.scene.json", true, true, &[])
        .unwrap();
    assert_eq!(summary["document_revision"], full["document_revision"]);
    assert_eq!(summary["validation_catalog"], full["validation_catalog"]);
    assert_eq!(summary["summary"], true);
    assert_eq!(summary["entity_count"], 2);
    assert_eq!(summary["matched_entity_count"], 2);
    assert!(summary.get("scene").is_none());
    let entities = summary["entities"].as_array().unwrap();
    assert_eq!(entities.len(), 2);
    assert_eq!(entities[0]["id"], E1);
    assert_eq!(entities[0]["label"], "player");
    assert_eq!(entities[0]["components"], json!(["engine.transform3d@1"]));

    // Filtered full entities report missing IDs cleanly.
    let filtered = project
        .inspect_filtered(
            "scenes/main.scene.json",
            true,
            false,
            &[E2.to_owned(), E3.to_owned()],
        )
        .unwrap();
    assert_eq!(filtered["document_revision"], full["document_revision"]);
    assert_eq!(filtered["entity_count"], 2);
    assert_eq!(filtered["matched_entity_count"], 1);
    assert_eq!(filtered["missing_entity_ids"], json!([E3]));
    let kept = filtered["scene"]["entities"].as_object().unwrap();
    assert_eq!(kept.len(), 1);
    assert!(kept.contains_key(E2));

    // MCP engine_inspect supports summary + entity_ids.
    let mut adapter = McpAdapter::new(dir.path(), dir.path()).unwrap();
    init_mcp(&mut adapter);
    let mcp = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "engine_inspect",
                "arguments": {
                    "path": "scenes/main.scene.json",
                    "source_only": true,
                    "summary": true,
                    "entity_ids": [E1]
                }
            }
        }))
        .unwrap();
    let res = &mcp["result"]["structuredContent"]["result"];
    assert_eq!(res["document_revision"], full["document_revision"]);
    assert_eq!(res["matched_entity_count"], 1);
    assert_eq!(res["entities"][0]["id"], E1);

    // CLI inspect --summary --entity-id works end-to-end.
    let cli_out = Command::new(env!("CARGO_BIN_EXE_engine"))
        .args([
            "--compact",
            "inspect",
            "scenes/main.scene.json",
            "--project",
        ])
        .arg(dir.path())
        .args(["--source-only", "--summary", "--entity-id", E2])
        .output()
        .unwrap();
    assert!(cli_out.status.success());
    let cli_json: Value = serde_json::from_slice(&cli_out.stdout).unwrap();
    assert_eq!(
        cli_json["result"]["document_revision"],
        full["document_revision"]
    );
    assert_eq!(cli_json["result"]["entities"][0]["id"], E2);

    // A summary should stay small even when startup runs. Full inspection
    // remains the opt-in route to the runtime catalog and scheduler.
    let runtime = project.inspect("scenes/main.scene.json").unwrap();
    let summarized = adapter
        .handle(json!({
            "jsonrpc":"2.0", "id":3, "method":"tools/call",
            "params":{"name":"kiln_inspect","arguments":{"path":"scenes/main.scene.json","summary":true}}
        }))
        .unwrap();
    let result = &summarized["result"]["structuredContent"]["result"];
    assert_eq!(result["entities"], summary["entities"]);
    for key in ["document_revision", "scene_revision", "validation_catalog"] {
        assert_eq!(result[key], runtime[key]);
    }
    assert_eq!(
        result["omitted_runtime"],
        json!(["runtime_catalog", "schedule_plan"])
    );
    for key in ["runtime_catalog", "schedule_plan"] {
        assert!(runtime[key].is_object());
        assert!(result.get(key).is_none());
    }
    assert!(serde_json::to_vec(result).unwrap().len() < 4096);
}

#[test]
fn doctor_scene_filter_and_compact_deduplication_preserve_honesty() {
    let dir = tempfile::tempdir().unwrap();
    write_scene(dir.path(), "scenes/good.scene.json", sample_entities());
    fs::write(
        dir.path().join("scenes/bad.scene.json"),
        "{\"entities\":{},\"entities\":{}}",
    )
    .unwrap();

    let project = Project::open(dir.path()).unwrap();

    // Filtering to only the good scene passes and records unselected scenes in not_checked (non-compact).
    let scoped = project
        .doctor(DoctorRequest {
            scenes: vec!["scenes/good.scene.json".into()],
            ..DoctorRequest::default()
        })
        .unwrap();
    assert_eq!(scoped["passed"], true);
    assert_eq!(
        scoped["observations"]["scenes"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        vec!["scenes/good.scene.json"]
    );
    assert!(
        scoped["not_checked"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s.as_str().unwrap().contains("request.scenes"))
    );

    // Compact passing report omits static not_checked prose.
    let compact_pass = project
        .doctor(DoctorRequest {
            scenes: vec!["scenes/good.scene.json".into()],
            compact: true,
            ..DoctorRequest::default()
        })
        .unwrap();
    assert_eq!(compact_pass["passed"], true);
    assert!(compact_pass.get("not_checked").is_none());

    // Compact failing report deduplicates summary/guide into remediations_by_stage.
    let compact_fail = project
        .doctor(DoctorRequest {
            scenes: vec!["scenes/bad.scene.json".into()],
            compact: true,
            ..DoctorRequest::default()
        })
        .unwrap();
    assert_eq!(compact_fail["passed"], false);
    assert!(compact_fail["remediations_by_stage"]["scene_validation"]["summary"].is_string());
    assert!(
        compact_fail["findings"][0]["remediation"]
            .get("summary")
            .is_none()
    );
    assert!(compact_fail["not_checked"].is_array());

    // CLI doctor --scene --compact works end-to-end.
    let cli_out = Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["--compact", "doctor", "--project"])
        .arg(dir.path())
        .args(["--scene", "scenes/good.scene.json", "--compact"])
        .output()
        .unwrap();
    assert!(cli_out.status.success());
    let cli_json: Value = serde_json::from_slice(&cli_out.stdout).unwrap();
    assert_eq!(cli_json["result"]["passed"], true);
    assert!(cli_json["result"].get("not_checked").is_none());
}

#[test]
fn operation_session_reuses_warm_worker_invalidates_on_build_change_and_matches_one_shot() {
    let dir = tempfile::tempdir().unwrap();
    write_scene(dir.path(), "scenes/main.scene.json", sample_entities());
    let engine = Path::new(env!("CARGO_BIN_EXE_engine"));
    let session = engine_cli::toolchain::operation_session::OperationSession::new();
    assert_eq!(session.worker_pid(dir.path()), None);

    let discover_args =
        json!({"operation": "list", "kind": "operation", "search": "doctor", "limit": 5});
    let first = session
        .invoke(
            dir.path(),
            "build-aaa",
            engine,
            "discover",
            &discover_args,
            true,
        )
        .unwrap();
    let pid_a = session.worker_pid(dir.path()).expect("warm worker started");

    // Second call with the same build_id reuses the exact same warm worker PID.
    let second = session
        .invoke(
            dir.path(),
            "build-aaa",
            engine,
            "discover",
            &discover_args,
            true,
        )
        .unwrap();
    assert_eq!(session.worker_pid(dir.path()), Some(pid_a));
    assert_eq!(first, second);

    // Exact parity with one-shot `project-operation`.
    let mut one_shot = Command::new(engine)
        .args(["project-operation", "--project"])
        .arg(dir.path())
        .args(["--operation", "discover"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    one_shot
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&discover_args).unwrap())
        .unwrap();
    let one_shot_out = one_shot.wait_with_output().unwrap();
    assert!(one_shot_out.status.success());
    let one_shot_json: Value = serde_json::from_slice(&one_shot_out.stdout).unwrap();
    assert_eq!(first, one_shot_json["result"]);

    // Inspect call + application error keep the same warm worker alive.
    let inspected = session
        .invoke(
            dir.path(),
            "build-aaa",
            engine,
            "inspect_source",
            &json!({"path": "scenes/main.scene.json"}),
            true,
        )
        .unwrap();
    assert_eq!(session.worker_pid(dir.path()), Some(pid_a));
    assert!(inspected["document_revision"].is_string());

    let app_err = session
        .invoke(
            dir.path(),
            "build-aaa",
            engine,
            "no_such_operation",
            &json!({}),
            true,
        )
        .unwrap_err();
    assert_eq!(app_err.code, "unknown_operation");
    assert_eq!(session.worker_pid(dir.path()), Some(pid_a));

    // Changing build_id terminates the old worker and spawns a fresh PID.
    let after_rebuild = session
        .invoke(
            dir.path(),
            "build-bbb",
            engine,
            "discover",
            &discover_args,
            true,
        )
        .unwrap();
    let pid_b = session.worker_pid(dir.path()).expect("restarted worker");
    assert_ne!(pid_a, pid_b);
    assert_eq!(after_rebuild, first);

    // Explicit invalidation reaps the worker cleanly.
    session.invalidate(dir.path());
    assert_eq!(session.worker_pid(dir.path()), None);
}

#[test]
fn operation_session_worker_exits_on_stdin_eof_and_rejects_unsupervised() {
    use std::io::BufRead;

    let dir = tempfile::tempdir().unwrap();
    write_scene(dir.path(), "scenes/main.scene.json", sample_entities());
    let engine = Path::new(env!("CARGO_BIN_EXE_engine"));

    // Unsupervised invocation fails without starting a session (Streaming writes error to stderr).
    let unsupervised = Command::new(engine)
        .args(["project-operation-worker", "--project"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(!unsupervised.status.success());
    let err_json: Value = serde_json::from_slice(&unsupervised.stderr).unwrap();
    assert_eq!(err_json["error"]["code"], "operation_session_protocol");

    // Supervised worker emits ready handshake, serves NDJSON requests, and exits 74 on EOF.
    let mut child = Command::new(engine)
        .args(["project-operation-worker", "--project"])
        .arg(dir.path())
        .arg("--parent-watch")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = std::io::BufReader::new(child.stdout.take().unwrap());

    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    let handshake: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(handshake, json!({"ready": true, "protocol": 1}));

    writeln!(
        stdin,
        "{}",
        json!({"operation": "inspect_source", "args": {"path": "scenes/main.scene.json"}})
    )
    .unwrap();
    stdin.flush().unwrap();
    line.clear();
    stdout.read_line(&mut line).unwrap();
    let reply: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(reply["ok"], true);
    assert_eq!(reply["result"]["path"], "scenes/main.scene.json");

    // Closing stdin immediately terminates the child via `--parent-watch` (exit code 74).
    drop(stdin);
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(74));
}

#[test]
fn project_summary_http_scene_filter_test_suite_and_prefab_404() {
    use engine_cli::service::ProjectService;
    use std::io::Read;
    use std::net::TcpStream;
    use std::time::Duration;

    let dir = tempfile::tempdir().unwrap();
    write_scene(dir.path(), "scenes/main.scene.json", sample_entities());

    let project = Project::open(dir.path()).unwrap();
    let full = project.describe().unwrap();
    let summary = project.describe_summary().unwrap();
    let full_bytes = serde_json::to_vec(&full).unwrap().len();
    let summary_bytes = serde_json::to_vec(&summary).unwrap().len();
    assert!(
        summary_bytes * 10 < full_bytes,
        "expected project summary ({summary_bytes} B) to be <10% of full ({full_bytes} B)"
    );
    assert_eq!(summary["summary"], true);
    assert_eq!(summary["read_only"], true);
    assert!(summary.get("capabilities").is_none());
    assert_eq!(summary["scenes"][0]["entity_count"], 2);
    let mut listed_scene = summary["scenes"][0].clone();
    listed_scene.as_object_mut().unwrap().remove("entity_count");
    assert_eq!(listed_scene, full["scenes"][0]);
    assert_eq!(summary["asset_count"], 0);
    assert_eq!(summary["prefab_count"], 0);

    // CLI `engine --compact project --summary` matches.
    let cli_out = Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["--compact", "project", "--project"])
        .arg(dir.path())
        .arg("--summary")
        .output()
        .unwrap();
    assert!(cli_out.status.success());
    let cli_json: Value = serde_json::from_slice(&cli_out.stdout).unwrap();
    assert_eq!(cli_json["result"]["summary"], true);
    assert_eq!(cli_json["result"]["scenes"][0]["entity_count"], 2);

    // MCP `engine_project {summary: true}` and `engine_test_suite`.
    let mut adapter = McpAdapter::new(dir.path(), dir.path()).unwrap();
    init_mcp(&mut adapter);
    let mcp_summary = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {"name": "engine_project", "arguments": {"summary": true}}
        }))
        .unwrap();
    assert_eq!(
        mcp_summary["result"]["structuredContent"]["result"]["scenes"][0]["entity_count"],
        2
    );
    let mcp_suite = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {"name": "engine_test_suite", "arguments": {}}
        }))
        .unwrap();
    assert_eq!(
        mcp_suite["result"]["structuredContent"]["result"]["case_count"],
        0
    );

    // HTTP `/api/project?summary=true`, `/api/test-suite`, `/api/scene?summary=true&entity_ids=...`, and `/api/prefabs/unknown` -> 404.
    let service = ProjectService::bind(dir.path(), dir.path(), 0).unwrap();
    let address = service.address();
    let http_call = |method: &str, target: &str, body: Option<&str>| -> (String, Value) {
        let mut stream = TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        if let Some(body) = body {
            write!(
                stream,
                "{method} {target} HTTP/1.0\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        } else {
            write!(
                stream,
                "{method} {target} HTTP/1.0\r\nHost: {address}\r\n\r\n"
            )
            .unwrap();
        }
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        (
            headers.lines().next().unwrap().to_owned(),
            serde_json::from_str(body).unwrap(),
        )
    };
    let handle = std::thread::spawn(move || {
        for _ in 0..5 {
            assert!(service.serve_one(Duration::from_secs(5)).unwrap());
        }
    });

    let (status, proj_json) = http_call("GET", "/api/project?summary=true", None);
    assert!(status.contains("200"), "{status}");
    assert_eq!(proj_json["result"]["summary"], true);
    assert!(proj_json["result"].get("capabilities").is_none());

    let (status, suite_json) = http_call("GET", "/api/test-suite", None);
    assert!(status.contains("200"), "{status}");
    assert_eq!(suite_json["result"]["case_count"], 0);

    let (status, scene_json) = http_call(
        "GET",
        &format!(
            "/api/scene?path=scenes/main.scene.json&source_only=true&summary=true&entity_ids={E1}"
        ),
        None,
    );
    assert!(status.contains("200"), "{status}");
    assert_eq!(scene_json["result"]["summary"], true);
    assert_eq!(scene_json["result"]["matched_entity_count"], 1);
    assert_eq!(scene_json["result"]["entities"][0]["id"], E1);
    let (status, runtime) = http_call(
        "GET",
        "/api/scene?path=scenes/main.scene.json&summary=true",
        None,
    );
    assert!(status.contains("200"), "{status}");
    assert_eq!(
        runtime["result"]["document_revision"],
        scene_json["result"]["document_revision"]
    );
    assert!(runtime["result"].get("schedule_plan").is_none());
    assert!(runtime["result"].get("runtime_catalog").is_none());

    let (status, prefab_err) = http_call("POST", "/api/prefabs/no_such_op", Some("{}"));
    assert!(status.contains("404"), "{status}");
    assert_eq!(prefab_err["error"]["code"], "route_not_found");

    handle.join().unwrap();
}

#[test]
fn discover_exposes_feedback_and_prefab_schemas_and_compact_mcp_shrinks_export() {
    let dir = tempfile::tempdir().unwrap();
    write_scene(dir.path(), "scenes/main.scene.json", sample_entities());

    let project = Project::open(dir.path()).unwrap();
    for op in ["feedback", "feedback-batch", "prefab.instantiate"] {
        let contract = project
            .discover(
                engine_cli::discovery::DiscoveryRequest::from_json(
                    &serde_json::to_vec(&json!({
                        "operation": "get",
                        "kind": "operation",
                        "name": op
                    }))
                    .unwrap(),
                )
                .unwrap(),
            )
            .unwrap();
        assert_eq!(contract["name"], op);
        assert!(contract["value"].is_object());
    }

    let compact = compact_tool_definitions();
    let compact_bytes = serde_json::to_vec(&compact).unwrap().len();
    assert!(
        compact_bytes < 30_000,
        "expected compact MCP tool list < 30 KiB, got {compact_bytes} B"
    );
    let export_tool = compact.iter().find(|t| t["name"] == "kiln_export").unwrap();
    let export_bytes = serde_json::to_vec(export_tool).unwrap().len();
    assert!(
        export_bytes < 1_500,
        "expected compact kiln_export < 1500 B, got {export_bytes} B"
    );
    let prefab_tool = compact
        .iter()
        .find(|t| t["name"] == "kiln_prefab_instantiate")
        .unwrap();
    assert!(
        prefab_tool["inputSchema"]["description"]
            .as_str()
            .unwrap()
            .contains("prefab.instantiate")
    );

    // Malformed engine_feedback / engine_feedback_batch point to exact discover operation names.
    let mut adapter = McpAdapter::new(dir.path(), dir.path()).unwrap();
    init_mcp(&mut adapter);
    let bad_fb = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {"name": "engine_feedback", "arguments": {"request": {}}}
        }))
        .unwrap();
    assert_eq!(
        bad_fb["result"]["structuredContent"]["error"]["details"]["discover"]["name"],
        "feedback"
    );
    let bad_batch = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {"name": "engine_feedback_batch", "arguments": {"request": {}}}
        }))
        .unwrap();
    assert_eq!(
        bad_batch["result"]["structuredContent"]["error"]["details"]["discover"]["name"],
        "feedback-batch"
    );
}

#[test]
fn apply_dry_run_validates_without_mutating_scene_or_consuming_request_id() {
    let dir = tempfile::tempdir().unwrap();
    write_scene(dir.path(), "scenes/main.scene.json", sample_entities());
    let scene_path = dir.path().join("scenes/main.scene.json");
    let before_bytes = fs::read(&scene_path).unwrap();

    let project = Project::open(dir.path()).unwrap();
    let inspected = project.inspect("scenes/main.scene.json").unwrap();
    let doc_id = inspected["document_id"].as_str().unwrap().to_string();
    let doc_rev = inspected["document_revision"].as_str().unwrap().to_string();
    let catalog = inspected["validation_catalog"]
        .as_str()
        .unwrap()
        .to_string();

    let req_id = "w5-dry-run-req-001";
    let base_request = json!({
        "protocol_version": "1.0",
        "request_id": req_id,
        "method": "project.apply",
        "params": {
            "documents": { doc_id.clone(): doc_rev.clone() },
            "validation_catalog": catalog.clone(),
            "operations": [{
                "op": "entity.rename",
                "document_id": doc_id.clone(),
                "entity_id": E1,
                "expected": "player",
                "value": "player_renamed"
            }]
        }
    });

    // 1) CLI --dry-run validates without mutating disk or consuming request_id.
    let bin = env!("CARGO_BIN_EXE_engine");
    let cli_out = Command::new(bin)
        .args([
            "--compact",
            "apply",
            "--project",
            dir.path().to_str().unwrap(),
            "scenes/main.scene.json",
            "--dry-run",
            "--request-json",
            &serde_json::to_string(&base_request).unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        cli_out.status.success(),
        "cli dry-run failed: stdout={} stderr={}",
        String::from_utf8_lossy(&cli_out.stdout),
        String::from_utf8_lossy(&cli_out.stderr)
    );
    let cli_json: Value = serde_json::from_slice(&cli_out.stdout).unwrap();
    assert_eq!(cli_json["ok"], true);
    let preview = &cli_json["result"];
    assert_eq!(preview["dry_run"], true);
    assert_eq!(preview["valid"], true);
    assert_eq!(preview["document_id"], doc_id);
    assert_eq!(preview["before_revision"], doc_rev);
    assert_ne!(preview["after_revision"], doc_rev);
    assert_eq!(preview["validation_catalog"], catalog);
    assert_eq!(preview["operation_count"], 1);
    assert_eq!(fs::read(&scene_path).unwrap(), before_bytes);

    // 2) MCP engine_apply with params.dry_run: true works and rejects invalid candidates without writes.
    let mut adapter = McpAdapter::new(dir.path(), dir.path()).unwrap();
    init_mcp(&mut adapter);

    let mut dry_req = base_request.clone();
    dry_req["params"]["dry_run"] = json!(true);
    let mcp_dry = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "engine_apply",
                "arguments": {"path": "scenes/main.scene.json", "request": dry_req}
            }
        }))
        .unwrap();
    let mcp_preview = &mcp_dry["result"]["structuredContent"]["result"];
    assert_eq!(mcp_preview["dry_run"], true);
    assert_eq!(mcp_preview["valid"], true);
    assert_eq!(mcp_preview["after_revision"], preview["after_revision"]);
    assert_eq!(mcp_preview["scene_revision"], preview["scene_revision"]);
    assert_eq!(fs::read(&scene_path).unwrap(), before_bytes);

    let invalid_dry = json!({
        "protocol_version": "1.0",
        "request_id": req_id,
        "method": "project.apply",
        "params": {
            "documents": { doc_id.clone(): doc_rev.clone() },
            "validation_catalog": catalog.clone(),
            "dry_run": true,
            "operations": [{
                "op": "component.set",
                "document_id": doc_id.clone(),
                "entity_id": E1,
                "component": "engine.transform3d@1",
                "pointer": "/translation",
                "expected": [1.0, 2.0, 3.0],
                "value": "not-a-vec3"
            }]
        }
    });
    let mcp_invalid = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "engine_apply",
                "arguments": {"path": "scenes/main.scene.json", "request": invalid_dry}
            }
        }))
        .unwrap();
    assert_eq!(mcp_invalid["result"]["isError"], true);
    assert_eq!(
        mcp_invalid["result"]["structuredContent"]["error"]["code"],
        "validation_failed"
    );
    assert_eq!(fs::read(&scene_path).unwrap(), before_bytes);

    // 3) Real apply reusing the exact same request_id commits and matches dry-run revisions.
    let mcp_real = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "engine_apply",
                "arguments": {"path": "scenes/main.scene.json", "request": base_request}
            }
        }))
        .unwrap();
    let committed = &mcp_real["result"]["structuredContent"]["result"];
    assert_eq!(committed["status"], "committed");
    assert_eq!(committed["request_id"], req_id);
    assert_eq!(committed["after_revision"], preview["after_revision"]);
    assert_eq!(committed["scene_revision"], preview["scene_revision"]);
    assert_ne!(fs::read(&scene_path).unwrap(), before_bytes);
}

#[test]
fn ui_layout_entity_ids_and_diagnostics_only_preserve_guards_and_diagnostics() {
    use engine_cli::ui::{UiBatchItem, UiBatchRequest, UiQueryRequest};
    use engine_features::{UI, UI_LAYOUT};
    use std::collections::BTreeMap;

    let dir = tempfile::tempdir().unwrap();
    write_scene(
        dir.path(),
        "scenes/ui.scene.json",
        json!({
            E1: {
                "label": "hud_root",
                "parent": null,
                "components": {
                    UI: {"kind": "panel", "rect": [0, 0, 200, 100]},
                    UI_LAYOUT: {"parent": null, "direction": "row"}
                }
            },
            E2: {
                "label": "hud_badge",
                "parent": null,
                "components": {
                    UI: {"kind": "panel", "rect": [0, 0, 50, 40]},
                    UI_LAYOUT: {"parent": E1}
                }
            }
        }),
    );

    let project = Project::open(dir.path()).unwrap();
    let full = project
        .ui_layout(UiQueryRequest {
            device: None,
            scene: "scenes/ui.scene.json".into(),
            viewport: [640.0, 360.0],
            scroll: BTreeMap::new(),
            input: None,
            entity_ids: Vec::new(),
            diagnostics_only: false,
        })
        .unwrap();
    assert_eq!(full["layout"]["elements"].as_object().unwrap().len(), 2);

    // Scoped entity_ids filter preserves revisions, diagnostics, input, and exact box geometry.
    let scoped = project
        .ui_layout(UiQueryRequest {
            device: None,
            scene: "scenes/ui.scene.json".into(),
            viewport: [640.0, 360.0],
            scroll: BTreeMap::new(),
            input: None,
            entity_ids: vec![E2.into(), E3.into(), E2.into()],
            diagnostics_only: false,
        })
        .unwrap();
    assert_eq!(scoped["document_revision"], full["document_revision"]);
    assert_eq!(scoped["scene_revision"], full["scene_revision"]);
    assert_eq!(scoped["validation_catalog"], full["validation_catalog"]);
    assert_eq!(
        scoped["layout"]["diagnostics"],
        full["layout"]["diagnostics"]
    );
    assert_eq!(scoped["input"], full["input"]);
    assert_eq!(scoped["element_count"], 2);
    assert_eq!(scoped["matched_element_count"], 1);
    assert_eq!(scoped["missing_entity_ids"], json!([E3]));
    let scoped_elements = scoped["layout"]["elements"].as_object().unwrap();
    assert_eq!(scoped_elements.len(), 1);
    assert_eq!(scoped_elements[E2], full["layout"]["elements"][E2]);

    // diagnostics_only omits resolved element boxes and focus_order while preserving metadata.
    let diag = project
        .ui_layout(UiQueryRequest {
            device: None,
            scene: "scenes/ui.scene.json".into(),
            viewport: [640.0, 360.0],
            scroll: BTreeMap::new(),
            input: None,
            entity_ids: Vec::new(),
            diagnostics_only: true,
        })
        .unwrap();
    assert_eq!(diag["document_revision"], full["document_revision"]);
    assert_eq!(diag["scene_revision"], full["scene_revision"]);
    assert_eq!(diag["validation_catalog"], full["validation_catalog"]);
    assert_eq!(diag["layout"]["diagnostics"], full["layout"]["diagnostics"]);
    assert_eq!(diag["input"], full["input"]);
    assert_eq!(diag["diagnostics_only"], true);
    assert_eq!(diag["element_count"], 2);
    assert!(diag["layout"].get("elements").is_none());
    assert!(diag["layout"].get("focus_order").is_none());

    // Batch queries support both modes and preserve guards.
    let batch = project
        .ui_layout_batch(UiBatchRequest {
            validation_catalog: Some(full["validation_catalog"].as_str().unwrap().into()),
            queries: vec![
                UiBatchItem {
                    query: UiQueryRequest {
                        device: None,
                        scene: "scenes/ui.scene.json".into(),
                        viewport: [640.0, 360.0],
                        scroll: BTreeMap::new(),
                        input: None,
                        entity_ids: vec![E1.into()],
                        diagnostics_only: false,
                    },
                    document_revision: Some(full["document_revision"].as_str().unwrap().into()),
                },
                UiBatchItem {
                    query: UiQueryRequest {
                        device: None,
                        scene: "scenes/ui.scene.json".into(),
                        viewport: [320.0, 240.0],
                        scroll: BTreeMap::new(),
                        input: None,
                        entity_ids: Vec::new(),
                        diagnostics_only: true,
                    },
                    document_revision: Some(full["document_revision"].as_str().unwrap().into()),
                },
            ],
        })
        .unwrap();
    assert_eq!(batch["results"][0]["matched_element_count"], 1);
    assert_eq!(batch["results"][1]["diagnostics_only"], true);
    assert!(batch["results"][1]["layout"].get("elements").is_none());

    // Cap entity_ids at 256 for both single and batch queries.
    let too_many: Vec<String> = (0..257).map(|i| format!("id-{i}")).collect();
    let single_err = project
        .ui_layout(UiQueryRequest {
            device: None,
            scene: "scenes/ui.scene.json".into(),
            viewport: [640.0, 360.0],
            scroll: BTreeMap::new(),
            input: None,
            entity_ids: too_many.clone(),
            diagnostics_only: false,
        })
        .unwrap_err();
    assert_eq!(single_err.code, "ui_query_limit");
    let batch_err = project
        .ui_layout_batch(UiBatchRequest {
            validation_catalog: None,
            queries: vec![UiBatchItem {
                query: UiQueryRequest {
                    device: None,
                    scene: "scenes/ui.scene.json".into(),
                    viewport: [640.0, 360.0],
                    scroll: BTreeMap::new(),
                    input: None,
                    entity_ids: too_many,
                    diagnostics_only: false,
                },
                document_revision: None,
            }],
        })
        .unwrap_err();
    assert_eq!(batch_err.code, "ui_query_limit");

    // MCP engine_ui_layout accepts entity_ids and diagnostics_only.
    let mut adapter = McpAdapter::new(dir.path(), dir.path()).unwrap();
    init_mcp(&mut adapter);
    let mcp_diag = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "engine_ui_layout",
                "arguments": {
                    "request": {
                        "scene": "scenes/ui.scene.json",
                        "viewport": [640.0, 360.0],
                        "diagnostics_only": true
                    }
                }
            }
        }))
        .unwrap();
    let mcp_res = &mcp_diag["result"]["structuredContent"]["result"];
    assert_eq!(mcp_res["diagnostics_only"], true);
    assert_eq!(mcp_res["element_count"], 2);
    assert!(mcp_res["layout"].get("elements").is_none());
}

#[test]
fn mcp_engine_scene_diff_returns_compact_diff_and_enforces_project_confinement() {
    let dir = tempfile::tempdir().unwrap();
    write_scene(dir.path(), "scenes/before.scene.json", sample_entities());
    write_scene(
        dir.path(),
        "scenes/after.scene.json",
        json!({
            E1: {
                "label": "player_renamed",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {"translation": [7.0, 2.0, 3.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0]}
                }
            },
            E3: {
                "label": "spawned",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {"translation": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0]}
                }
            }
        }),
    );

    let mut adapter = McpAdapter::new_with_options(dir.path(), dir.path(), true).unwrap();
    init_mcp(&mut adapter);

    let diff = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "engine_scene_diff",
                "arguments": {
                    "from": "scenes/before.scene.json",
                    "to": "scenes/after.scene.json",
                    "max_changes": 32
                }
            }
        }))
        .unwrap();
    let res = &diff["result"]["structuredContent"]["result"];
    assert_eq!(res["from_path"], "scenes/before.scene.json");
    assert_eq!(res["to_path"], "scenes/after.scene.json");
    assert_eq!(res["truncated"], false);
    assert_eq!(res["summary"]["added_entities"], 1);
    assert_eq!(res["summary"]["removed_entities"], 1);
    assert_eq!(res["summary"]["modified_entities"], 1);
    assert_eq!(res["summary"]["changed_components"], 1);
    assert_eq!(res["entities_added"][0]["id"], E3);
    assert_eq!(res["entities_removed"][0]["id"], E2);
    assert_eq!(res["entities_modified"][0]["label"]["to"], "player_renamed");
    assert_eq!(
        res["entities_modified"][0]["components_changed"][0]["changes"][0]["path"],
        "/translation/0"
    );

    // Path traversal outside the project root is refused.
    let escape = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "engine_scene_diff",
                "arguments": {
                    "from": "../outside.scene.json",
                    "to": "scenes/after.scene.json"
                }
            }
        }))
        .unwrap();
    assert_eq!(escape["result"]["isError"], true);
}

#[test]
fn mcp_engine_image_diff_computes_metrics_writes_heatmap_and_enforces_confinement() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("captures")).unwrap();
    write_scene(dir.path(), "scenes/main.scene.json", sample_entities());

    let mut before_rgba = vec![0u8; 8 * 8 * 4];
    for px in before_rgba.as_chunks_mut::<4>().0 {
        *px = [30, 60, 90, 255];
    }
    let mut after_rgba = before_rgba.clone();
    // Mutate pixel (3, 2) and (4, 5).
    let idx1 = (2 * 8 + 3) * 4;
    after_rgba[idx1..idx1 + 4].copy_from_slice(&[200, 60, 90, 255]);
    let idx2 = (5 * 8 + 4) * 4;
    after_rgba[idx2..idx2 + 4].copy_from_slice(&[30, 180, 90, 255]);

    let from_png = engine_cli::image_diff::encode_png_rgba(8, 8, &before_rgba).unwrap();
    let to_png = engine_cli::image_diff::encode_png_rgba(8, 8, &after_rgba).unwrap();
    fs::write(dir.path().join("captures/before.png"), &from_png).unwrap();
    fs::write(dir.path().join("captures/after.png"), &to_png).unwrap();

    let mut adapter = McpAdapter::new_with_options(dir.path(), dir.path(), true).unwrap();
    init_mcp(&mut adapter);

    // Tool is listed in compact schema registry.
    let listed = adapter
        .handle(json!({"jsonrpc": "2.0", "id": 20, "method": "tools/list"}))
        .unwrap();
    let tools = listed["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|t| t["name"] == "kiln_image_diff"));

    // MCP engine_image_diff returns exact metrics, tight bounds, and writes confined heatmap PNG.
    let diff = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 21,
            "method": "tools/call",
            "params": {
                "name": "engine_image_diff",
                "arguments": {
                    "from": "captures/before.png",
                    "to": "captures/after.png",
                    "channel_tolerance": 0,
                    "heatmap": "captures/heatmap.png"
                }
            }
        }))
        .unwrap();
    let res = &diff["result"]["structuredContent"]["result"];
    assert_eq!(res["matched"], false);
    assert_eq!(res["dimensions_match"], true);
    assert_eq!(res["from_dimensions"], json!([8, 8]));
    assert_eq!(res["to_dimensions"], json!([8, 8]));
    assert_eq!(res["total_pixels"], 64);
    assert_eq!(res["changed_pixels"], 2);
    assert_eq!(res["max_channel_delta"], 170);
    assert!(res["psnr_db"].as_f64().is_some());
    assert_eq!(
        res["changed_bounds"],
        json!({"x": 3, "y": 2, "width": 2, "height": 4})
    );
    assert_eq!(res["heatmap_path"], "captures/heatmap.png");
    let hm_bytes = fs::read(dir.path().join("captures/heatmap.png")).unwrap();
    let hm_info = engine_assets::inspect_texture(&hm_bytes).unwrap();
    assert_eq!((hm_info.width, hm_info.height), (8, 8));

    // Path traversal on `from` or `heatmap` is rejected.
    let escape_from = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 22,
            "method": "tools/call",
            "params": {
                "name": "engine_image_diff",
                "arguments": {
                    "from": "../outside.png",
                    "to": "captures/after.png"
                }
            }
        }))
        .unwrap();
    assert_eq!(escape_from["result"]["isError"], true);

    let escape_heatmap = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 23,
            "method": "tools/call",
            "params": {
                "name": "engine_image_diff",
                "arguments": {
                    "from": "captures/before.png",
                    "to": "captures/after.png",
                    "heatmap": "../escape.png"
                }
            }
        }))
        .unwrap();
    assert_eq!(escape_heatmap["result"]["isError"], true);

    // CLI binary `engine image-diff --compact` emits single-line compact JSON.
    let out = Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["image-diff", "--from"])
        .arg(dir.path().join("captures/before.png"))
        .arg("--to")
        .arg(dir.path().join("captures/after.png"))
        .arg("--compact")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stdout_text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout_text.trim_end().lines().count(), 1);
    let parsed: Value = serde_json::from_str(&stdout_text).unwrap();
    assert_eq!(parsed["ok"], true);
    assert_eq!(parsed["result"]["changed_pixels"], 2);

    // `engine_inspect` surfaces additive `schedule_plan` alongside `runtime_catalog`.
    let inspected = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 24,
            "method": "tools/call",
            "params": {
                "name": "engine_inspect",
                "arguments": {
                    "path": "scenes/main.scene.json"
                }
            }
        }))
        .unwrap();
    let inspect_res = &inspected["result"]["structuredContent"]["result"];
    assert!(inspect_res["schedule_plan"]["waves"].is_array());
    assert!(inspect_res["schedule_plan"]["waves_count"].is_u64());
    assert!(inspect_res["schedule_plan"]["conflicts"].is_array());
}

#[test]
fn mcp_engine_script_check_validates_source_file_scene_and_enforces_confinement() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("scripts")).unwrap();
    write_scene(dir.path(), "scenes/main.scene.json", sample_entities());
    fs::write(
        dir.path().join("scripts/orbit.ks"),
        "let a = get_var(\"a\", 0.0) + dt(); set_var(\"a\", a); set_pos(cos(a), 0.0, sin(a)); play_cue(\"hum\");",
    )
    .unwrap();

    let mut adapter = McpAdapter::new_with_options(dir.path(), dir.path(), true).unwrap();
    init_mcp(&mut adapter);

    let list = adapter
        .handle(json!({"jsonrpc":"2.0","id":30,"method":"tools/list","params":{}}))
        .unwrap();
    let tools = list["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|t| t["name"] == "kiln_script_check"));

    // 1. Inline source with dry_run_ticks & params.
    let inline = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 31,
            "method": "tools/call",
            "params": {
                "name": "engine_script_check",
                "arguments": {
                    "source": "let s = get_param(\"step\", 1.0); translate(s, 0.0, 0.0); emit_event(\"moved\", tick());",
                    "dry_run_ticks": 3,
                    "fuel_limit": 512,
                    "params": { "step": 2.0 }
                }
            }
        }))
        .unwrap();
    assert_ne!(inline["result"]["isError"], true, "{inline}");
    let res = &inline["result"]["structuredContent"]["result"];
    assert_eq!(res["passed"], true);
    assert_eq!(res["report"]["ticks_run"], 3);
    assert_eq!(res["report"]["final_pos"], json!([6.0, 0.0, 0.0]));
    assert_eq!(res["report"]["events"].as_array().unwrap().len(), 3);

    // 2. Project-confined file check.
    let file_check = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 32,
            "method": "tools/call",
            "params": {
                "name": "engine_script_check",
                "arguments": {
                    "file": "scripts/orbit.ks",
                    "dry_run_ticks": 4
                }
            }
        }))
        .unwrap();
    assert_ne!(file_check["result"]["isError"], true, "{file_check}");
    let file_res = &file_check["result"]["structuredContent"]["result"];
    assert_eq!(file_res["passed"], true);
    assert_eq!(file_res["report"]["cues"].as_array().unwrap().len(), 4);

    // 3. Path traversal is rejected.
    let escape = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 33,
            "method": "tools/call",
            "params": {
                "name": "engine_script_check",
                "arguments": {
                    "file": "../outside.ks"
                }
            }
        }))
        .unwrap();
    assert_eq!(escape["result"]["isError"], true);

    // 4. `kiln script-check --compact` CLI binary emits single-line compact JSON.
    let out = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .args([
            "script-check",
            "--source",
            "translate(1.0, 0.0, 0.0);",
            "--dry-run-ticks",
            "2",
            "--compact",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stdout_text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout_text.trim_end().lines().count(), 1);
    let parsed: Value = serde_json::from_str(&stdout_text).unwrap();
    assert_eq!(parsed["ok"], true);
    assert_eq!(parsed["result"]["passed"], true);
    assert_eq!(
        parsed["result"]["report"]["final_pos"],
        json!([2.0, 0.0, 0.0])
    );

    // 5. Whole-project `all_scenes: true` via MCP and `kiln script-check --all-scenes --compact` CLI.
    let mut second_scene = sample_entities();
    second_scene["00000000-0000-4000-8000-000000000004"] = json!({
        "label": "patrol",
        "components": {
            "engine.transform3d@1": {"translation": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0]},
            "engine.script@1": {
                "enabled": true,
                "source": "let t = tick(); set_var(\"t\", t);",
                "fuel_limit": 256
            }
        }
    });
    write_scene(dir.path(), "scenes/second.scene.json", second_scene);

    let all_out = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 34,
            "method": "tools/call",
            "params": {
                "name": "engine_script_check",
                "arguments": { "all_scenes": true, "dry_run_ticks": 3 }
            }
        }))
        .unwrap();
    assert_ne!(all_out["result"]["isError"], true, "{all_out}");
    let all_res = &all_out["result"]["structuredContent"]["result"];
    assert_eq!(all_res["mode"], "all_scenes");
    assert_eq!(all_res["ok"], true);
    assert_eq!(all_res["scenes_checked"], 2);
    assert_eq!(all_res["total_scripts"], 1);
    assert_eq!(all_res["passed_scripts"], 1);
    assert_eq!(all_res["failed_scripts"], 0);

    let conflict_out = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 35,
            "method": "tools/call",
            "params": {
                "name": "engine_script_check",
                "arguments": { "all_scenes": true, "source": "let x = 1;" }
            }
        }))
        .unwrap();
    assert_eq!(conflict_out["result"]["isError"], true);
    assert_eq!(
        conflict_out["result"]["structuredContent"]["error"]["code"],
        "invalid_arguments"
    );

    let cli_all = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .args(["script-check", "--project"])
        .arg(dir.path())
        .args(["--all-scenes", "--dry-run-ticks", "3", "--compact"])
        .output()
        .unwrap();
    assert!(
        cli_all.status.success(),
        "{}",
        String::from_utf8_lossy(&cli_all.stdout)
    );
    let cli_all_text = String::from_utf8(cli_all.stdout).unwrap();
    assert_eq!(cli_all_text.trim_end().lines().count(), 1);
    let cli_all_json: Value = serde_json::from_str(&cli_all_text).unwrap();
    assert_eq!(cli_all_json["ok"], true);
    assert_eq!(cli_all_json["result"]["mode"], "all_scenes");
    assert_eq!(cli_all_json["result"]["ok"], true);
    assert_eq!(cli_all_json["result"]["scenes_checked"], 2);
    assert_eq!(cli_all_json["result"]["total_scripts"], 1);

    let cli_conflict = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .args(["script-check", "--project"])
        .arg(dir.path())
        .args(["--all-scenes", "--source", "let x = 1;", "--compact"])
        .output()
        .unwrap();
    assert!(!cli_conflict.status.success());
    let cli_conflict_json: Value = serde_json::from_slice(&cli_conflict.stdout).unwrap();
    assert_eq!(cli_conflict_json["ok"], false);
    assert_eq!(cli_conflict_json["error"]["code"], "invalid_arguments");
}

#[test]
fn mcp_engine_perf_audit_lists_and_audits_optimal_and_suboptimal_projects() {
    let dir = tempfile::tempdir().unwrap();
    write_scene(dir.path(), "scenes/main.scene.json", sample_entities());

    // Verify kiln_perf_audit appears in both full and compact MCP tool definitions.
    assert!(
        tool_definitions()
            .iter()
            .any(|t| t["name"] == "kiln_perf_audit")
    );
    assert!(
        compact_tool_definitions()
            .iter()
            .any(|t| t["name"] == "kiln_perf_audit")
    );

    // 1. Suboptimal project (no Cargo.toml / engine.toml) reports structured advisories.
    let mut adapter = McpAdapter::new_with_surface(dir.path(), dir.path(), true, true).unwrap();
    let init = init_mcp(&mut adapter);
    assert!(
        init["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("Compact tool schemas")
    );
    init_mcp(&mut adapter);
    let listed = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 40,
            "method": "tools/list",
            "params": {}
        }))
        .unwrap();
    assert!(
        listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "kiln_perf_audit")
    );

    let sub = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 41,
            "method": "tools/call",
            "params": {
                "name": "engine_perf_audit",
                "arguments": {}
            }
        }))
        .unwrap();
    assert_ne!(sub["result"]["isError"], true, "{sub}");
    let sub_res = &sub["result"]["structuredContent"]["result"];
    assert_eq!(sub_res["status"], "advisory");
    assert_eq!(sub_res["advisory_count"], 3);
    let check_ids: Vec<&str> = sub_res["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        check_ids,
        vec![
            "desktop_release_profile",
            "wasm_release_profile",
            "physics_solver_stripping"
        ]
    );

    // 2. Optimal manifests yield status "ok" and advisory_count 0 with compact schema adapter too.
    fs::write(
        dir.path().join("Cargo.toml"),
        "[workspace]\nmembers = []\n\n[profile.release]\nopt-level = 3\nlto = \"thin\"\ncodegen-units = 1\nstrip = \"debuginfo\"\n\n[profile.wasm-release]\ninherits = \"release\"\nopt-level = \"s\"\nlto = true\ncodegen-units = 1\nstrip = \"symbols\"\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("engine.toml"),
        "format_version = 1\nname = \"Audit\"\nentry_scene = \"scenes/main.scene.json\"\ngame_crate = \"game\"\nengine_path = \".\"\n\n[build]\nphysics2d = false\nphysics3d = true\n",
    )
    .unwrap();

    let mut compact_adapter =
        McpAdapter::new_with_surface(dir.path(), dir.path(), true, true).unwrap();
    init_mcp(&mut compact_adapter);
    let compact_list = compact_adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 42,
            "method": "tools/list",
            "params": {}
        }))
        .unwrap();
    assert!(
        compact_list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "kiln_perf_audit")
    );
    let opt = compact_adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 43,
            "method": "tools/call",
            "params": {
                "name": "engine_perf_audit",
                "arguments": {}
            }
        }))
        .unwrap();
    assert_ne!(opt["result"]["isError"], true, "{opt}");
    let opt_res = &opt["result"]["structuredContent"]["result"];
    assert_eq!(opt_res["status"], "ok");
    assert_eq!(opt_res["advisory_count"], 0);
}

#[test]
fn mcp_engine_project_context_lists_and_returns_bounded_onboarding_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("scenes")).unwrap();
    fs::write(
        dir.path().join("Cargo.toml"),
        "[workspace]\nmembers = []\n\n[profile.release]\nopt-level = 3\nlto = \"thin\"\ncodegen-units = 1\nstrip = \"debuginfo\"\n\n[profile.wasm-release]\ninherits = \"release\"\nopt-level = \"s\"\nlto = true\ncodegen-units = 1\nstrip = \"symbols\"\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("engine.toml"),
        "format_version = 1\nname = \"Context Demo\"\nentry_scene = \"scenes/main.scene.json\"\ngame_crate = \"game\"\nengine_path = \".\"\ntests = [\"tests/smoke.scenario.json\"]\n\n[build]\nphysics2d = false\nphysics3d = true\n",
    )
    .unwrap();
    let mut entities = sample_entities();
    entities["00000000-0000-4000-8000-000000000003"] = json!({
        "label": "sentinel",
        "components": {
            "engine.transform3d@1": {"translation": [0.0, 1.0, 0.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0]},
            "engine.script@1": {"source": "let t = tick();"}
        }
    });
    write_scene(dir.path(), "scenes/main.scene.json", entities);

    // Appears in both full and compact definitions.
    assert!(
        tool_definitions()
            .iter()
            .any(|t| t["name"] == "kiln_project_context")
    );
    assert!(
        compact_tool_definitions()
            .iter()
            .any(|t| t["name"] == "kiln_project_context")
    );

    // Live compact MCP adapter lists kiln_project_context and accepts engine_project_context alias.
    let mut adapter = McpAdapter::new_with_options(dir.path(), dir.path(), true).unwrap();
    init_mcp(&mut adapter);
    let listed = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 50,
            "method": "tools/list",
            "params": {}
        }))
        .unwrap();
    assert!(
        listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "kiln_project_context")
    );

    let called = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 51,
            "method": "tools/call",
            "params": {
                "name": "engine_project_context",
                "arguments": { "max_entities": 2 }
            }
        }))
        .unwrap();
    assert_ne!(called["result"]["isError"], true, "{called}");
    let res = &called["result"]["structuredContent"]["result"];
    assert_eq!(res["project"]["name"], "Context Demo");
    assert_eq!(res["project"]["build"]["physics2d"], false);
    assert_eq!(res["entry_scene"]["entity_count"], 3);
    assert_eq!(res["entry_scene"]["script_entity_count"], 1);
    assert_eq!(res["entry_scene"]["truncated"], true);
    assert_eq!(res["entry_scene"]["entities"].as_array().unwrap().len(), 2);
    assert_eq!(res["performance_readiness"]["status"], "ok");
    assert_eq!(res["performance_readiness"]["advisory_count"], 0);
    assert!(res["commands"]["doctor_perf"].is_string());

    // `kiln context --compact` CLI binary emits single-line compact JSON.
    let out = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .args(["context", "--project"])
        .arg(dir.path())
        .args(["--max-entities", "2", "--compact"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stdout_text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout_text.trim_end().lines().count(), 1);
    let parsed: Value = serde_json::from_str(&stdout_text).unwrap();
    assert_eq!(parsed["ok"], true);
    assert_eq!(parsed["result"]["project"]["name"], "Context Demo");
    assert_eq!(parsed["result"]["entry_scene"]["entity_count"], 3);
    assert_eq!(parsed["result"]["entry_scene"]["truncated"], true);

    // Multi-scene override via MCP `scene_path` and CLI `--scene`, plus confinement checks.
    let mut alt_entities = sample_entities();
    alt_entities["00000000-0000-4000-8000-000000000004"] = json!({
        "label": "boss",
        "components": {
            "engine.script@1": {"source": "let hp = 100;"}
        }
    });
    write_scene(dir.path(), "scenes/alt.scene.json", alt_entities);

    let mcp_override = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 52,
            "method": "tools/call",
            "params": {
                "name": "engine_project_context",
                "arguments": {
                    "scene_path": "scenes/alt.scene.json",
                    "max_entities": 1
                }
            }
        }))
        .unwrap();
    assert_ne!(mcp_override["result"]["isError"], true, "{mcp_override}");
    let ov = &mcp_override["result"]["structuredContent"]["result"];
    assert_eq!(ov["project"]["entry_scene"], "scenes/main.scene.json");
    assert_eq!(
        ov["project"]["scenes"],
        json!(["scenes/alt.scene.json", "scenes/main.scene.json"])
    );
    assert_eq!(ov["project"]["scenes_truncated"], false);
    assert_eq!(ov["entry_scene"]["path"], "scenes/alt.scene.json");
    assert_eq!(ov["entry_scene"]["entity_count"], 3);
    assert_eq!(ov["entry_scene"]["script_entity_count"], 1);
    assert_eq!(ov["entry_scene"]["truncated"], true);
    assert_eq!(ov["entry_scene"]["entities"].as_array().unwrap().len(), 1);

    let mcp_traversal = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 53,
            "method": "tools/call",
            "params": {
                "name": "engine_project_context",
                "arguments": { "scene_path": "../outside.scene.json" }
            }
        }))
        .unwrap();
    assert_eq!(mcp_traversal["result"]["isError"], true);
    assert_eq!(
        mcp_traversal["result"]["structuredContent"]["error"]["code"],
        "path_outside_project"
    );

    let mcp_missing = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 54,
            "method": "tools/call",
            "params": {
                "name": "engine_project_context",
                "arguments": { "scene_path": "scenes/missing.scene.json" }
            }
        }))
        .unwrap();
    assert_eq!(mcp_missing["result"]["isError"], true);
    assert_eq!(
        mcp_missing["result"]["structuredContent"]["error"]["code"],
        "context_scene_not_found"
    );

    let cli_override = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .args(["context", "--project"])
        .arg(dir.path())
        .args([
            "--scene",
            "scenes/alt.scene.json",
            "--max-entities",
            "1",
            "--compact",
        ])
        .output()
        .unwrap();
    assert!(
        cli_override.status.success(),
        "{}",
        String::from_utf8_lossy(&cli_override.stdout)
    );
    let cli_override_text = String::from_utf8(cli_override.stdout).unwrap();
    assert_eq!(cli_override_text.trim_end().lines().count(), 1);
    let cli_override_json: Value = serde_json::from_str(&cli_override_text).unwrap();
    assert_eq!(cli_override_json["ok"], true);
    assert_eq!(
        cli_override_json["result"]["project"]["scenes"],
        json!(["scenes/alt.scene.json", "scenes/main.scene.json"])
    );
    assert_eq!(
        cli_override_json["result"]["project"]["scenes_truncated"],
        false
    );
    assert_eq!(
        cli_override_json["result"]["entry_scene"]["path"],
        "scenes/alt.scene.json"
    );
    assert_eq!(
        cli_override_json["result"]["entry_scene"]["truncated"],
        true
    );

    let cli_traversal = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .args(["context", "--project"])
        .arg(dir.path())
        .args(["--scene", "../outside.scene.json", "--compact"])
        .output()
        .unwrap();
    assert!(!cli_traversal.status.success());
    let cli_traversal_json: Value = serde_json::from_slice(&cli_traversal.stdout).unwrap();
    assert_eq!(cli_traversal_json["ok"], false);
    assert_eq!(cli_traversal_json["error"]["code"], "path_outside_project");
}

#[test]
fn mcp_and_cli_engine_find_entities_searches_across_scenes_and_enforces_confinement() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("scenes")).unwrap();
    fs::write(
        dir.path().join("engine.toml"),
        "format_version = 1\nname = \"FindDemo\"\nentry_scene = \"scenes/main.scene.json\"\n",
    )
    .unwrap();
    let mut main_entities = sample_entities();
    main_entities["00000000-0000-4000-8000-000000000003"] = json!({
        "label": "Gate Sentinel",
        "components": {
            "engine.transform3d@1": {"translation": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0]},
            "engine.script@1": {"source": "tick();"}
        }
    });
    write_scene(dir.path(), "scenes/main.scene.json", main_entities);

    let mut alt_entities = sample_entities();
    alt_entities["00000000-0000-4000-8000-000000000004"] = json!({
        "label": "Boss Sentinel",
        "components": {
            "engine.script@1": {"source": "tick();"}
        }
    });
    write_scene(dir.path(), "scenes/alt.scene.json", alt_entities);

    // Appears in both full and compact definitions (and compact list remains < 30 KiB via existing budget test).
    assert!(
        tool_definitions()
            .iter()
            .any(|t| t["name"] == "kiln_find_entities")
    );
    assert!(
        compact_tool_definitions()
            .iter()
            .any(|t| t["name"] == "kiln_find_entities")
    );

    let mut adapter = McpAdapter::new_with_options(dir.path(), dir.path(), true).unwrap();
    init_mcp(&mut adapter);

    let found = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 60,
            "method": "tools/call",
            "params": {
                "name": "engine_find_entities",
                "arguments": {
                    "label": "sentinel",
                    "component": "engine.script@1",
                    "limit": 1
                }
            }
        }))
        .unwrap();
    assert_ne!(found["result"]["isError"], true, "{found}");
    let res = &found["result"]["structuredContent"]["result"];
    assert_eq!(res["scenes_scanned"], 2);
    assert_eq!(res["total_matches"], 2);
    assert_eq!(res["truncated"], true);
    assert_eq!(res["matches"].as_array().unwrap().len(), 1);
    assert_eq!(res["matches"][0]["scene"], "scenes/alt.scene.json");
    assert_eq!(res["matches"][0]["label"], "Boss Sentinel");

    let traversal = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 61,
            "method": "tools/call",
            "params": {
                "name": "engine_find_entities",
                "arguments": { "scene_path": "../outside.scene.json" }
            }
        }))
        .unwrap();
    assert_eq!(traversal["result"]["isError"], true);
    assert_eq!(
        traversal["result"]["structuredContent"]["error"]["code"],
        "path_outside_project"
    );

    let out = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .args(["--compact", "find", "--project"])
        .arg(dir.path())
        .args([
            "--label",
            "sentinel",
            "--component",
            "engine.script@1",
            "--scene",
            "scenes/main.scene.json",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stdout_text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout_text.trim_end().lines().count(), 1);
    let parsed: Value = serde_json::from_str(&stdout_text).unwrap();
    assert_eq!(parsed["ok"], true);
    assert_eq!(parsed["result"]["scenes_scanned"], 1);
    assert_eq!(parsed["result"]["total_matches"], 1);
    assert_eq!(parsed["result"]["matches"][0]["label"], "Gate Sentinel");
}

#[test]
fn mcp_and_cli_engine_asset_audit_reports_integrity_orphans_and_sizes() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("scenes")).unwrap();
    fs::create_dir_all(dir.path().join("assets")).unwrap();

    let id_used = "1212121212121212121212121212121212121212121212121212121212121212";
    let id_orphan = "3434343434343434343434343434343434343434343434343434343434343434";
    let id_missing = "5656565656565656565656565656565656565656565656565656565656565656";

    fs::write(
        dir.path().join(format!("assets/{id_used}.glb")),
        vec![0u8; 512],
    )
    .unwrap();
    fs::write(
        dir.path().join(format!("assets/{id_orphan}.png")),
        vec![1u8; 128],
    )
    .unwrap();

    let mut entities = sample_entities();
    entities["00000000-0000-4000-8000-000000000003"] = json!({
        "label": "Prop",
        "components": {
            "engine.mesh@1": { "asset": id_used },
            "engine.audio@1": { "asset": id_missing }
        }
    });
    write_scene(dir.path(), "scenes/main.scene.json", entities);

    assert!(
        tool_definitions()
            .iter()
            .any(|t| t["name"] == "kiln_asset_audit")
    );
    assert!(
        compact_tool_definitions()
            .iter()
            .any(|t| t["name"] == "kiln_asset_audit")
    );

    let mut adapter = McpAdapter::new_with_options(dir.path(), dir.path(), true).unwrap();
    init_mcp(&mut adapter);

    let audited = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 70,
            "method": "tools/call",
            "params": {
                "name": "engine_asset_audit",
                "arguments": { "top_largest": 1 }
            }
        }))
        .unwrap();
    assert_ne!(audited["result"]["isError"], true, "{audited}");
    let res = &audited["result"]["structuredContent"]["result"];
    assert_eq!(res["status"], "missing_assets");
    assert_eq!(res["assets_scanned"], 2);
    assert_eq!(res["total_asset_bytes"], 640);
    assert_eq!(res["missing_count"], 1);
    assert_eq!(res["missing_references"][0]["asset_id"], id_missing);
    assert_eq!(res["orphan_count"], 1);
    assert_eq!(res["orphan_bytes"], 128);
    assert_eq!(res["largest_assets"].as_array().unwrap().len(), 1);
    assert_eq!(res["largest_assets"][0]["bytes"], 512);

    let out = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .args(["--compact", "asset-audit", "--project"])
        .arg(dir.path())
        .args(["--top", "2"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stdout_text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout_text.trim_end().lines().count(), 1);
    let parsed: Value = serde_json::from_str(&stdout_text).unwrap();
    assert_eq!(parsed["ok"], true);
    assert_eq!(parsed["result"]["status"], "missing_assets");
    assert_eq!(parsed["result"]["total_asset_bytes"], 640);
    assert_eq!(
        parsed["result"]["largest_assets"].as_array().unwrap().len(),
        2
    );
}

#[test]
fn mcp_and_cli_engine_project_health_combines_all_zero_compile_checks() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("scenes")).unwrap();
    fs::write(
        dir.path().join("Cargo.toml"),
        "[workspace]\nmembers = []\n\n[profile.release]\nopt-level = 3\nlto = \"thin\"\ncodegen-units = 1\nstrip = \"debuginfo\"\n\n[profile.wasm-release]\ninherits = \"release\"\nopt-level = \"s\"\nlto = true\ncodegen-units = 1\nstrip = \"symbols\"\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("engine.toml"),
        "format_version = 1\nname = \"HealthDemo\"\nentry_scene = \"scenes/main.scene.json\"\ngame_crate = \"game\"\nengine_path = \".\"\n\n[build]\nphysics2d = false\nphysics3d = true\n",
    )
    .unwrap();
    let mut entities = sample_entities();
    entities["00000000-0000-4000-8000-000000000003"] = json!({
        "label": "Spinner",
        "components": {
            "engine.transform3d@1": {"translation": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0]},
            "engine.script@1": { "enabled": true, "source": "let t = tick();", "fuel_limit": 256 }
        }
    });
    write_scene(dir.path(), "scenes/main.scene.json", entities);

    assert!(
        tool_definitions()
            .iter()
            .any(|t| t["name"] == "kiln_project_health")
    );
    assert!(
        compact_tool_definitions()
            .iter()
            .any(|t| t["name"] == "kiln_project_health")
    );

    let mut adapter = McpAdapter::new_with_options(dir.path(), dir.path(), true).unwrap();
    init_mcp(&mut adapter);

    let health = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 80,
            "method": "tools/call",
            "params": {
                "name": "engine_project_health",
                "arguments": { "dry_run_ticks": 4 }
            }
        }))
        .unwrap();
    assert_ne!(health["result"]["isError"], true, "{health}");
    let res = &health["result"]["structuredContent"]["result"];
    assert_eq!(res["passed"], true);
    assert_eq!(res["status"], "ok");
    assert_eq!(res["issue_count"], 0);
    assert_eq!(res["advisory_count"], 0);
    assert_eq!(res["scripts"]["dry_run_ticks"], 4);
    assert_eq!(res["scripts"]["total_scripts"], 1);

    // Passing `kiln --compact health` exits 0 with single-line JSON.
    let out = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .args(["--compact", "health", "--project"])
        .arg(dir.path())
        .args(["--dry-run-ticks", "4"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stdout_text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout_text.trim_end().lines().count(), 1);
    let parsed: Value = serde_json::from_str(&stdout_text).unwrap();
    assert_eq!(parsed["ok"], true);
    assert_eq!(parsed["result"]["passed"], true);
    assert_eq!(parsed["result"]["status"], "ok");

    // Failing project exits non-zero with structured issues.
    fs::write(dir.path().join("scenes/bad.scene.json"), "{ broken").unwrap();
    let bad = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .args(["--compact", "health", "--project"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(!bad.status.success());
    let bad_json: Value = serde_json::from_slice(&bad.stdout).unwrap();
    assert_eq!(bad_json["ok"], true);
    assert_eq!(bad_json["result"]["passed"], false);
    assert_eq!(bad_json["result"]["status"], "failed");
    assert!(bad_json["result"]["issue_count"].as_u64().unwrap() >= 1);
}

#[test]
fn mcp_and_cli_engine_scene_tree_returns_hierarchy_and_enforces_confinement() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("scenes")).unwrap();
    fs::write(
        dir.path().join("engine.toml"),
        "format_version = 1\nname = \"TreeDemo\"\nentry_scene = \"scenes/main.scene.json\"\n",
    )
    .unwrap();
    let entities = json!({
        "00000000-0000-4000-8000-000000000001": {
            "label": "Rig",
            "parent": null,
            "components": {
                "engine.transform3d@1": {"translation": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0]},
                "engine.rig@1": {}
            }
        },
        "00000000-0000-4000-8000-000000000002": {
            "label": "Head",
            "parent": "00000000-0000-4000-8000-000000000001",
            "components": {
                "engine.transform3d@1": {"translation": [0.0, 1.0, 0.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0]},
                "engine.follow_camera@1": {}
            }
        }
    });
    write_scene(dir.path(), "scenes/main.scene.json", entities);

    assert!(
        tool_definitions()
            .iter()
            .any(|t| t["name"] == "kiln_scene_tree")
    );
    assert!(
        compact_tool_definitions()
            .iter()
            .any(|t| t["name"] == "kiln_scene_tree")
    );

    let mut adapter = McpAdapter::new_with_options(dir.path(), dir.path(), true).unwrap();
    init_mcp(&mut adapter);

    let tree = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 90,
            "method": "tools/call",
            "params": {
                "name": "engine_scene_tree",
                "arguments": { "max_depth": 4, "max_nodes": 32 }
            }
        }))
        .unwrap();
    assert_ne!(tree["result"]["isError"], true, "{tree}");
    let res = &tree["result"]["structuredContent"]["result"];
    assert_eq!(res["scene"], "scenes/main.scene.json");
    assert_eq!(res["entity_count"], 2);
    assert_eq!(res["root_count"], 1);
    assert_eq!(res["max_depth_seen"], 2);
    assert_eq!(res["summary"]["cameras"], 1);
    assert_eq!(res["roots"][0]["label"], "Rig");
    assert_eq!(res["roots"][0]["children"][0]["label"], "Head");

    let traversal = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 91,
            "method": "tools/call",
            "params": {
                "name": "engine_scene_tree",
                "arguments": { "scene_path": "../outside.scene.json" }
            }
        }))
        .unwrap();
    assert_eq!(traversal["result"]["isError"], true);
    assert_eq!(
        traversal["result"]["structuredContent"]["error"]["code"],
        "path_outside_project"
    );

    let out = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .args(["--compact", "scene-tree", "--project"])
        .arg(dir.path())
        .args(["--max-depth", "1"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stdout_text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout_text.trim_end().lines().count(), 1);
    let parsed: Value = serde_json::from_str(&stdout_text).unwrap();
    assert_eq!(parsed["ok"], true);
    assert_eq!(parsed["result"]["truncated"], true);
    assert_eq!(parsed["result"]["roots"][0]["children"], json!([]));
}

#[test]
fn mcp_and_cli_engine_scene_budget_audits_ceilings_and_enforces_confinement() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("scenes")).unwrap();
    fs::write(
        dir.path().join("engine.toml"),
        "format_version = 1\nname = \"BudgetDemo\"\nentry_scene = \"scenes/clean.scene.json\"\n",
    )
    .unwrap();
    write_scene(dir.path(), "scenes/clean.scene.json", sample_entities());

    let heavy = json!({
        "00000000-0000-4000-8000-000000000011": {
            "label": "P1",
            "parent": null,
            "components": { "engine.light@1": { "kind": "point", "cast_shadows": true } }
        },
        "00000000-0000-4000-8000-000000000012": {
            "label": "P2",
            "parent": null,
            "components": { "engine.light@1": { "kind": "point", "cast_shadows": true } }
        },
        "00000000-0000-4000-8000-000000000013": {
            "label": "P3",
            "parent": null,
            "components": { "engine.light@1": { "kind": "point", "cast_shadows": true } }
        }
    });
    write_scene(dir.path(), "scenes/heavy.scene.json", heavy);

    assert!(
        tool_definitions()
            .iter()
            .any(|t| t["name"] == "kiln_scene_budget")
    );
    assert!(
        compact_tool_definitions()
            .iter()
            .any(|t| t["name"] == "kiln_scene_budget")
    );

    let mut adapter = McpAdapter::new_with_options(dir.path(), dir.path(), true).unwrap();
    init_mcp(&mut adapter);

    let clean_mcp = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 95,
            "method": "tools/call",
            "params": {
                "name": "engine_scene_budget",
                "arguments": { "scene_path": "scenes/clean.scene.json" }
            }
        }))
        .unwrap();
    assert_ne!(clean_mcp["result"]["isError"], true, "{clean_mcp}");
    let clean_res = &clean_mcp["result"]["structuredContent"]["result"];
    assert_eq!(clean_res["passed"], true);
    assert_eq!(clean_res["status"], "ok");

    let traversal = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 96,
            "method": "tools/call",
            "params": {
                "name": "engine_scene_budget",
                "arguments": { "scene_path": "../outside.scene.json" }
            }
        }))
        .unwrap();
    assert_eq!(traversal["result"]["isError"], true);
    assert_eq!(
        traversal["result"]["structuredContent"]["error"]["code"],
        "path_outside_project"
    );

    // Passing single-scene `kiln --compact budget` exits 0 with single-line JSON.
    let ok_out = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .args(["--compact", "budget", "--project"])
        .arg(dir.path())
        .args(["--scene", "scenes/clean.scene.json"])
        .output()
        .unwrap();
    assert!(
        ok_out.status.success(),
        "{}",
        String::from_utf8_lossy(&ok_out.stdout)
    );
    let ok_text = String::from_utf8(ok_out.stdout).unwrap();
    assert_eq!(ok_text.trim_end().lines().count(), 1);
    let ok_json: Value = serde_json::from_str(&ok_text).unwrap();
    assert_eq!(ok_json["ok"], true);
    assert_eq!(ok_json["result"]["passed"], true);

    // Exceeded whole-project `kiln --compact budget` exits non-zero.
    let bad_out = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .args(["--compact", "budget", "--project"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(!bad_out.status.success());
    let bad_json: Value = serde_json::from_slice(&bad_out.stdout).unwrap();
    assert_eq!(bad_json["ok"], true);
    assert_eq!(bad_json["result"]["passed"], false);
    assert_eq!(bad_json["result"]["status"], "exceeded");
    assert_eq!(bad_json["result"]["exceeded_count"], 1);
}

#[test]
fn mcp_and_cli_engine_perf_fix_and_five_pillar_health() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("scenes")).unwrap();
    let original_cargo =
        "# Keep comment\n[workspace]\nmembers = []\n\n[profile.release]\nopt-level = \"s\"\n";
    fs::write(root.join("Cargo.toml"), original_cargo).unwrap();
    fs::write(
        root.join("engine.toml"),
        "format_version = 1\nname = \"PerfFixDemo\"\nentry_scene = \"scenes/main.scene.json\"\ngame_crate = \"game\"\nengine_path = \".\"\n\n[build]\nphysics2d = false\nphysics3d = true\n",
    )
    .unwrap();
    write_scene(root, "scenes/main.scene.json", sample_entities());

    assert!(
        tool_definitions()
            .iter()
            .any(|t| t["name"] == "kiln_perf_fix")
    );
    assert!(
        compact_tool_definitions()
            .iter()
            .any(|t| t["name"] == "kiln_perf_fix")
    );

    let mut adapter = McpAdapter::new_with_options(root, root, true).unwrap();
    init_mcp(&mut adapter);

    // 1. CLI `kiln --compact perf-fix --dry-run` previews without mutating disk.
    let dry_cli = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .args(["--compact", "perf-fix", "--project"])
        .arg(root)
        .arg("--dry-run")
        .output()
        .unwrap();
    assert!(
        dry_cli.status.success(),
        "{}",
        String::from_utf8_lossy(&dry_cli.stdout)
    );
    let dry_text = String::from_utf8(dry_cli.stdout).unwrap();
    assert_eq!(dry_text.trim_end().lines().count(), 1);
    let dry_json: Value = serde_json::from_str(&dry_text).unwrap();
    assert_eq!(dry_json["ok"], true);
    assert_eq!(dry_json["result"]["dry_run"], true);
    assert_eq!(dry_json["result"]["changed"], true);
    assert_eq!(dry_json["result"]["after"]["advisory_count"], 0);
    assert_eq!(
        fs::read_to_string(root.join("Cargo.toml")).unwrap(),
        original_cargo
    );

    // 2. MCP `engine_perf_fix` with dry_run: true then dry_run: false.
    let mcp_dry = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 100,
            "method": "tools/call",
            "params": { "name": "engine_perf_fix", "arguments": { "dry_run": true } }
        }))
        .unwrap();
    assert_ne!(mcp_dry["result"]["isError"], true, "{mcp_dry}");
    assert_eq!(
        mcp_dry["result"]["structuredContent"]["result"]["changed"],
        true
    );
    assert_eq!(
        fs::read_to_string(root.join("Cargo.toml")).unwrap(),
        original_cargo
    );

    let mcp_apply = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 101,
            "method": "tools/call",
            "params": { "name": "engine_perf_fix", "arguments": { "dry_run": false } }
        }))
        .unwrap();
    assert_ne!(mcp_apply["result"]["isError"], true, "{mcp_apply}");
    let applied = &mcp_apply["result"]["structuredContent"]["result"];
    assert_eq!(applied["dry_run"], false);
    assert_eq!(applied["changed"], true);
    assert_eq!(applied["after"]["status"], "ok");
    assert_eq!(applied["after"]["advisory_count"], 0);

    // 3. 5-pillar `kiln --compact health` now reports status: "ok" with budget pillar present.
    let health_out = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .args(["--compact", "health", "--project"])
        .arg(root)
        .output()
        .unwrap();
    assert!(
        health_out.status.success(),
        "{}",
        String::from_utf8_lossy(&health_out.stdout)
    );
    let health_json: Value = serde_json::from_slice(&health_out.stdout).unwrap();
    assert_eq!(health_json["result"]["passed"], true);
    assert_eq!(health_json["result"]["status"], "ok");
    assert_eq!(health_json["result"]["budget"]["status"], "ok");
    assert_eq!(health_json["result"]["budget"]["passed"], true);
}

#[test]
fn mcp_and_cli_engine_component_schema_lookup_filter_and_typo_suggestions() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    assert!(
        tool_definitions()
            .iter()
            .any(|t| t["name"] == "kiln_component_schema"
                && t["annotations"]["readOnlyHint"] == true)
    );
    let compact = compact_tool_definitions();
    let compact_bytes = serde_json::to_vec(&compact).unwrap().len();
    assert!(
        compact_bytes < 30_000,
        "expected compact MCP tool list < 30 KiB, got {compact_bytes} B"
    );
    assert!(compact.iter().any(|t| t["name"] == "kiln_component_schema"));

    let mut adapter = McpAdapter::new_with_options(root, root, true).unwrap();
    init_mcp(&mut adapter);

    // 1. MCP engine_component_schema filtered listing.
    let list_resp = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 110,
            "method": "tools/call",
            "params": { "name": "engine_component_schema", "arguments": { "filter": "light" } }
        }))
        .unwrap();
    assert_ne!(list_resp["result"]["isError"], true, "{list_resp}");
    let listed = &list_resp["result"]["structuredContent"]["result"];
    assert_eq!(listed["mode"], "list");
    assert_eq!(listed["filter"], "light");
    assert!(
        listed["components"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["kind"] == "engine.light@1")
    );

    // 2. MCP engine_component_schema exact lookup.
    let mat_resp = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 111,
            "method": "tools/call",
            "params": { "name": "engine_component_schema", "arguments": { "component": "engine.material@1" } }
        }))
        .unwrap();
    assert_ne!(mat_resp["result"]["isError"], true, "{mat_resp}");
    let mat = &mat_resp["result"]["structuredContent"]["result"];
    assert_eq!(mat["mode"], "component");
    assert_eq!(mat["kind"], "engine.material@1");
    assert!(mat["schema"]["fields"]["clearcoat"].is_object());
    assert!(mat["schema"]["fields"]["sheen"].is_object());
    assert!(mat["schema"]["fields"]["rim"].is_object());

    // 3. MCP engine_component_schema typo returns unknown_component_schema with suggestions.
    let typo_resp = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 112,
            "method": "tools/call",
            "params": { "name": "engine_component_schema", "arguments": { "component": "engine.materail@1" } }
        }))
        .unwrap();
    assert_eq!(typo_resp["result"]["isError"], true);
    let err = &typo_resp["result"]["structuredContent"]["error"];
    assert_eq!(err["code"], "unknown_component_schema");
    assert_eq!(err["details"]["suggestions"][0], "engine.material@1");

    // 4. CLI `kiln --compact schema --component engine.material@1` (zero-compile, no --project).
    let cli_out = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .args(["--compact", "schema", "--component", "engine.material@1"])
        .output()
        .unwrap();
    assert!(
        cli_out.status.success(),
        "{}",
        String::from_utf8_lossy(&cli_out.stdout)
    );
    let cli_text = String::from_utf8(cli_out.stdout).unwrap();
    assert_eq!(cli_text.trim_end().lines().count(), 1);
    let cli_json: Value = serde_json::from_str(&cli_text).unwrap();
    assert_eq!(cli_json["ok"], true);
    assert_eq!(cli_json["result"]["mode"], "component");
    assert_eq!(cli_json["result"]["kind"], "engine.material@1");
    assert!(cli_json["result"]["schema"]["fields"]["clearcoat"].is_object());
    assert!(cli_json["result"]["schema"]["fields"]["sheen"].is_object());
    assert!(cli_json["result"]["schema"]["fields"]["rim"].is_object());

    // 5. CLI `kiln --compact schema --filter script` lists engine.script@1.
    let filter_out = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .args(["--compact", "schema", "--filter", "script"])
        .output()
        .unwrap();
    assert!(filter_out.status.success());
    let filter_json: Value = serde_json::from_slice(&filter_out.stdout).unwrap();
    assert_eq!(filter_json["result"]["mode"], "list");
    assert!(
        filter_json["result"]["components"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["kind"] == "engine.script@1")
    );
}

#[test]
fn mcp_and_cli_engine_validate_scenes_and_health_pillar_one() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("scenes")).unwrap();
    fs::write(
        root.join("engine.toml"),
        "format_version = 1\nname = \"ValidateCli\"\nentry_scene = \"scenes/valid.scene.json\"\n",
    )
    .unwrap();

    let mut valid_entities = sample_entities();
    valid_entities[E1]["components"]["mygame.tag@1"] = json!({"tier": 2});
    write_scene(root, "scenes/valid.scene.json", valid_entities);

    assert!(
        tool_definitions().iter().any(
            |t| t["name"] == "kiln_validate_scenes" && t["annotations"]["readOnlyHint"] == true
        )
    );
    let compact = compact_tool_definitions();
    let compact_bytes = serde_json::to_vec(&compact).unwrap().len();
    assert!(
        compact_bytes < 30_000,
        "expected compact MCP tool list < 30 KiB, got {compact_bytes} B"
    );
    assert!(compact.iter().any(|t| t["name"] == "kiln_validate_scenes"));

    let mut adapter = McpAdapter::new_with_options(root, root, true).unwrap();
    init_mcp(&mut adapter);

    // 1. MCP engine_validate_scenes passes on valid scene with custom component skipped.
    let ok_resp = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 120,
            "method": "tools/call",
            "params": { "name": "engine_validate_scenes", "arguments": {} }
        }))
        .unwrap();
    assert_ne!(ok_resp["result"]["isError"], true, "{ok_resp}");
    let ok_res = &ok_resp["result"]["structuredContent"]["result"];
    assert_eq!(ok_res["passed"], true);
    assert_eq!(ok_res["status"], "ok");
    assert_eq!(ok_res["custom_components_skipped"], 1);
    assert!(ok_res["builtin_components_checked"].as_u64().unwrap() >= 2);

    // 2. Add a scene with an invalid built-in material -> MCP & CLI validate-scenes fail.
    let mut bad_entities = sample_entities();
    bad_entities[E1]["components"]["engine.material@1"] = json!({
        "color": [0.5, 0.5, 0.5],
        "roughness": 0.5,
        "metallic": 0.0,
        "clearcoat": 7.5
    });
    write_scene(root, "scenes/bad.scene.json", bad_entities);

    let bad_resp = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 121,
            "method": "tools/call",
            "params": { "name": "engine_validate_scenes", "arguments": { "scene_path": "scenes/bad.scene.json" } }
        }))
        .unwrap();
    assert_ne!(bad_resp["result"]["isError"], true, "{bad_resp}");
    let bad_res = &bad_resp["result"]["structuredContent"]["result"];
    assert_eq!(bad_res["passed"], false);
    assert_eq!(bad_res["status"], "failed");
    assert!(bad_res["total_errors"].as_u64().unwrap() >= 1);

    // 3. CLI `kiln --compact validate-scenes --project <dir> --scene scenes/valid.scene.json` exits 0,
    //    while invalid scene exits non-zero with single-line JSON.
    let cli_ok = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .args(["--compact", "validate-scenes", "--project"])
        .arg(root)
        .args(["--scene", "scenes/valid.scene.json"])
        .output()
        .unwrap();
    assert!(
        cli_ok.status.success(),
        "{}",
        String::from_utf8_lossy(&cli_ok.stdout)
    );
    let cli_ok_text = String::from_utf8(cli_ok.stdout).unwrap();
    assert_eq!(cli_ok_text.trim_end().lines().count(), 1);
    let cli_ok_json: Value = serde_json::from_str(&cli_ok_text).unwrap();
    assert_eq!(cli_ok_json["ok"], true);
    assert_eq!(cli_ok_json["result"]["passed"], true);

    let cli_bad = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .args(["--compact", "validate-scenes", "--project"])
        .arg(root)
        .args(["--scene", "scenes/bad.scene.json"])
        .output()
        .unwrap();
    assert!(!cli_bad.status.success());
    let cli_bad_json: Value = serde_json::from_slice(&cli_bad.stdout).unwrap();
    assert_eq!(cli_bad_json["ok"], true);
    assert_eq!(cli_bad_json["result"]["passed"], false);
    assert_eq!(cli_bad_json["result"]["status"], "failed");
}

#[test]
fn mcp_defaults_to_compact_schemas_with_kiln_names_and_engine_aliases() {
    let dir = tempfile::tempdir().unwrap();
    write_scene(dir.path(), "scenes/main.scene.json", sample_entities());

    // Default McpAdapter::new serves the tight Core 19-tool surface (<12 KiB) with canonical kiln_* names.
    let mut default_adapter = McpAdapter::new(dir.path(), dir.path()).unwrap();
    let init = init_mcp(&mut default_adapter);
    assert!(
        init["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("Core MCP surface is active (default")
    );
    let default_list = default_adapter
        .handle(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}))
        .unwrap();
    let default_tools = default_list["result"]["tools"].as_array().unwrap();
    assert_eq!(default_tools.len(), core_tool_definitions().len());
    assert_eq!(default_tools.len(), 19);
    assert!(
        default_tools
            .iter()
            .all(|t| t["name"].as_str().unwrap().starts_with("kiln_")),
        "expected every canonical tools/list entry to start with kiln_"
    );
    for core_name in [
        "kiln_set",
        "kiln_see",
        "kiln_playtest",
        "kiln_why",
        "kiln_discover",
    ] {
        assert!(
            default_tools.iter().any(|t| t["name"] == core_name),
            "expected default Core MCP surface to include {core_name}"
        );
    }
    let default_bytes = serde_json::to_vec(default_tools).unwrap().len();
    assert!(
        default_bytes < 12_288,
        "default Core MCP tools/list must stay <12 KiB, got {default_bytes} B"
    );

    // Explicit --all-tools (compact) returns all 67+ tools under 30 KiB.
    let mut all_compact_adapter =
        McpAdapter::new_with_surface(dir.path(), dir.path(), true, true).unwrap();
    init_mcp(&mut all_compact_adapter);
    let all_compact_list = all_compact_adapter
        .handle(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}))
        .unwrap();
    let all_compact_tools = all_compact_list["result"]["tools"].as_array().unwrap();
    assert!(all_compact_tools.len() > default_tools.len());
    let all_compact_bytes = serde_json::to_vec(all_compact_tools).unwrap().len();
    assert!(
        all_compact_bytes < 30_000,
        "--all-tools compact MCP tools/list must stay <30 KiB, got {all_compact_bytes} B"
    );

    // Explicit full-schema mode returns uncompacted schemas for all tools (>4x larger than compact all-tools).
    let mut full_adapter = McpAdapter::new_with_options(dir.path(), dir.path(), false).unwrap();
    init_mcp(&mut full_adapter);
    let full_list = full_adapter
        .handle(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}))
        .unwrap();
    let full_tools = full_list["result"]["tools"].as_array().unwrap();
    assert_eq!(full_tools.len(), all_compact_tools.len());
    let full_bytes = serde_json::to_vec(full_tools).unwrap().len();
    assert!(
        all_compact_bytes * 4 < full_bytes,
        "expected compact all-tools ({all_compact_bytes} B) < 25% of full ({full_bytes} B)"
    );

    // Both canonical kiln_* and backwards-compatible engine_* names dispatch identically,
    // including non-core tools (kiln_project, kiln_prefab_list) on the default Core adapter.
    for (kiln_name, engine_name, arguments) in [
        ("kiln_project", "engine_project", json!({"summary": true})),
        (
            "kiln_inspect",
            "engine_inspect",
            json!({"path": "scenes/main.scene.json", "source_only": true, "summary": true}),
        ),
        (
            "kiln_find_entities",
            "engine_find_entities",
            json!({"label": "player"}),
        ),
        ("kiln_prefab_list", "engine_prefab_list", json!({})),
    ] {
        let kiln_reply = default_adapter
            .handle(json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "tools/call",
                "params": {"name": kiln_name, "arguments": arguments.clone()}
            }))
            .unwrap();
        let engine_reply = default_adapter
            .handle(json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "tools/call",
                "params": {"name": engine_name, "arguments": arguments}
            }))
            .unwrap();
        assert_eq!(kiln_reply["result"]["isError"], false, "{kiln_reply}");
        assert_eq!(
            kiln_reply["result"]["structuredContent"], engine_reply["result"]["structuredContent"],
            "expected {kiln_name} and {engine_name} to return identical results"
        );
    }

    // Stdio CLI `kiln mcp` defaults to Core surface (<10 KiB), `--all-tools` lists all tools (<32 KiB),
    // and `--full-schemas` opts into uncompacted schemas for all tools.
    let run_mcp_list = |extra_args: &[&str]| -> (usize, usize) {
        let mut child = Command::new(env!("CARGO_BIN_EXE_kiln"))
            .args(["mcp", "--project"])
            .arg(dir.path())
            .arg("--web")
            .arg(dir.path())
            .args(extra_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        {
            let mut stdin = child.stdin.take().unwrap();
            writeln!(
                stdin,
                r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-11-25"}}}}"#
            )
            .unwrap();
            writeln!(
                stdin,
                r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
            )
            .unwrap();
            writeln!(stdin, r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list"}}"#).unwrap();
        }
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let lines: Vec<&str> = std::str::from_utf8(&out.stdout).unwrap().lines().collect();
        assert_eq!(lines.len(), 2);
        let parsed: Value = serde_json::from_str(lines[1]).unwrap();
        let count = parsed["result"]["tools"].as_array().unwrap().len();
        (lines[1].len(), count)
    };
    let (stdio_default_bytes, stdio_default_count) = run_mcp_list(&[]);
    let (stdio_all_bytes, stdio_all_count) = run_mcp_list(&["--all-tools"]);
    let (stdio_full_bytes, stdio_full_count) = run_mcp_list(&["--full-schemas"]);
    assert_eq!(stdio_default_count, 19);
    assert!(stdio_default_bytes < 12_288, "got {stdio_default_bytes} B");
    assert_eq!(stdio_all_count, all_compact_tools.len());
    assert!(stdio_all_bytes < 32_000, "got {stdio_all_bytes} B");
    assert_eq!(stdio_full_count, full_tools.len());
    assert!(stdio_all_bytes * 4 < stdio_full_bytes);
}

#[test]
fn kiln_set_cli_and_mcp_edit_fields_components_dry_run_and_suggest_on_errors() {
    let dir = tempfile::tempdir().unwrap();
    write_scene(dir.path(), "scenes/main.scene.json", sample_entities());

    // 1. CLI `kiln set --dry-run --compact` validates without mutating the scene.
    let before_bytes = fs::read(dir.path().join("scenes/main.scene.json")).unwrap();
    let dry = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .args(["set", "--project"])
        .arg(dir.path())
        .args([
            "--scene",
            "scenes/main.scene.json",
            "--entity",
            "player",
            "--component",
            "engine.transform3d@1",
            "--pointer",
            "/translation/0",
            "--value",
            "9.5",
            "--dry-run",
            "--compact",
        ])
        .output()
        .unwrap();
    assert!(
        dry.status.success(),
        "{}",
        String::from_utf8_lossy(&dry.stdout)
    );
    let dry_text = String::from_utf8(dry.stdout).unwrap();
    assert_eq!(dry_text.trim_end().lines().count(), 1);
    let dry_json: Value = serde_json::from_str(&dry_text).unwrap();
    assert_eq!(dry_json["ok"], true);
    assert_eq!(dry_json["result"]["entity_id"], E1);
    assert_eq!(dry_json["result"]["operation"], "component.set");
    assert_eq!(dry_json["result"]["before"], 1.0);
    assert_eq!(dry_json["result"]["after"], 9.5);
    assert_eq!(dry_json["result"]["dry_run"], true);
    assert_eq!(
        fs::read(dir.path().join("scenes/main.scene.json")).unwrap(),
        before_bytes
    );

    // 2. CLI `kiln set` commits atomically (also accepting pointer without leading '/').
    let committed = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .args(["set", "--project"])
        .arg(dir.path())
        .args([
            "--scene",
            "scenes/main.scene.json",
            "--entity",
            E1,
            "--component",
            "engine.transform3d@1",
            "--pointer",
            "translation/0",
            "--value",
            "9.5",
            "--compact",
        ])
        .output()
        .unwrap();
    assert!(
        committed.status.success(),
        "{}",
        String::from_utf8_lossy(&committed.stdout)
    );
    let committed_json: Value = serde_json::from_slice(&committed.stdout).unwrap();
    assert_eq!(committed_json["result"]["dry_run"], false);
    assert!(committed_json["result"]["transaction_id"].is_string());
    assert_ne!(
        committed_json["result"]["before_revision"],
        committed_json["result"]["after_revision"]
    );

    // 3. MCP `kiln_set` and legacy `engine_set` add and then update a component field.
    let mut adapter = McpAdapter::new(dir.path(), dir.path()).unwrap();
    init_mcp(&mut adapter);

    let add_mat = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 20,
            "method": "tools/call",
            "params": {
                "name": "kiln_set",
                "arguments": {
                    "scene": "scenes/main.scene.json",
                    "entity": "player",
                    "component": "engine.material@1",
                    "value": {"color": [0.2, 0.4, 0.8], "metallic": 0.1, "roughness": 0.6}
                }
            }
        }))
        .unwrap();
    assert_eq!(add_mat["result"]["isError"], false, "{add_mat}");
    assert_eq!(
        add_mat["result"]["structuredContent"]["result"]["operation"],
        "component.add"
    );

    let update_via_alias = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 21,
            "method": "tools/call",
            "params": {
                "name": "engine_set",
                "arguments": {
                    "scene": "scenes/main.scene.json",
                    "entity": "player",
                    "component": "engine.material@1",
                    "pointer": "/roughness",
                    "value": 0.25
                }
            }
        }))
        .unwrap();
    assert_eq!(
        update_via_alias["result"]["isError"], false,
        "{update_via_alias}"
    );
    let res = &update_via_alias["result"]["structuredContent"]["result"];
    assert_eq!(res["before"], 0.6);
    assert_eq!(res["after"], 0.25);

    // 4. Unknown entity returns structured entity_not_found with fuzzy suggestions.
    let bad_entity = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 22,
            "method": "tools/call",
            "params": {
                "name": "kiln_set",
                "arguments": {
                    "scene": "scenes/main.scene.json",
                    "entity": "playr",
                    "component": "engine.transform3d@1",
                    "pointer": "/translation/0",
                    "value": 0.0
                }
            }
        }))
        .unwrap();
    assert_eq!(bad_entity["result"]["isError"], true);
    let err = &bad_entity["result"]["structuredContent"]["error"];
    assert_eq!(err["code"], "entity_not_found");
    assert!(
        err["details"]["suggestions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "player")
    );
}

#[test]
fn kiln_scene_diff_accepts_trailing_compact_flag() {
    let dir = tempfile::tempdir().unwrap();
    write_scene(dir.path(), "scenes/a.scene.json", sample_entities());
    let mut b_entities = sample_entities();
    b_entities[E1]["components"]["engine.transform3d@1"]["translation"][0] = json!(42.0);
    write_scene(dir.path(), "scenes/b.scene.json", b_entities);

    let out = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .args(["scene-diff", "--from"])
        .arg(dir.path().join("scenes/a.scene.json"))
        .arg("--to")
        .arg(dir.path().join("scenes/b.scene.json"))
        .arg("--compact")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text.trim_end().lines().count(), 1);
    let parsed: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(parsed["ok"], true);
    assert_eq!(parsed["result"]["summary"]["modified_entities"], 1);
}

#[test]
fn self_teaching_multi_field_mcp_and_cli_errors_include_working_examples() {
    let dir = tempfile::tempdir().unwrap();
    write_scene(dir.path(), "scenes/main.scene.json", sample_entities());

    // 1. MCP single-pass validation reports missing fields + unknown typo + invalid type + working_example together.
    let mut adapter = McpAdapter::new(dir.path(), dir.path()).unwrap();
    init_mcp(&mut adapter);

    let multi = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 100,
            "method": "tools/call",
            "params": {
                "name": "kiln_set",
                "arguments": {
                    "scne": "scenes/main.scene.json",
                    "dry_run": "yes"
                }
            }
        }))
        .unwrap();
    assert_eq!(multi["result"]["isError"], true);
    let err = &multi["result"]["structuredContent"]["error"];
    assert_eq!(err["code"], "invalid_arguments");
    assert_eq!(err["details"]["unknown_fields"], json!(["scne"]));
    assert!(
        err["details"]["did_you_mean"]["scne"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "scene")
    );
    assert_eq!(
        err["details"]["missing_fields"],
        json!(["component", "entity", "value"])
    );
    let invalid = err["details"]["invalid_fields"].as_array().unwrap();
    assert_eq!(invalid.len(), 1);
    assert_eq!(invalid[0]["field"], "dry_run");
    assert_eq!(invalid[0]["expected"], "boolean");
    assert!(err["details"]["working_example"].is_object());
    assert!(
        err["details"]["cli_example"]
            .as_str()
            .unwrap()
            .contains("kiln set")
    );

    // 2. Non-core tool (`kiln_simulate`) also collects missing + invalid type together on the default Core adapter.
    let sim_bad = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 101,
            "method": "tools/call",
            "params": {
                "name": "kiln_simulate",
                "arguments": {
                    "ticks": "sixty"
                }
            }
        }))
        .unwrap();
    assert_eq!(sim_bad["result"]["isError"], true);
    let sim_err = &sim_bad["result"]["structuredContent"]["error"];
    assert_eq!(sim_err["code"], "invalid_arguments");
    assert_eq!(sim_err["details"]["missing_fields"], json!(["path"]));
    assert_eq!(sim_err["details"]["invalid_fields"][0]["field"], "ticks");
    assert_eq!(
        sim_err["details"]["invalid_fields"][0]["expected"],
        "integer"
    );
    assert!(sim_err["details"]["working_example"].is_object());

    // 3. Nested deserialization errors also attach a working_example.
    let nested_bad = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 102,
            "method": "tools/call",
            "params": {
                "name": "kiln_tiles",
                "arguments": {"request": {"action": "not_real"}}
            }
        }))
        .unwrap();
    let nested_err = &nested_bad["result"]["structuredContent"]["error"];
    assert_eq!(nested_err["code"], "serialization_error");
    assert!(nested_err["details"]["working_example"].is_object());

    // 4. CLI parse errors emit structured JSON with command, missing_args, and working_example.
    let cli_bad = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .args(["set", "--project"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(!cli_bad.status.success());
    let cli_err: Value = serde_json::from_slice(&cli_bad.stdout).unwrap();
    assert_eq!(cli_err["ok"], false);
    assert_eq!(cli_err["error"]["code"], "invalid_arguments");
    assert_eq!(cli_err["error"]["details"]["command"], "set");
    assert!(
        !cli_err["error"]["details"]["missing_args"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        cli_err["error"]["details"]["working_example"]
            .as_str()
            .unwrap()
            .contains("kiln set")
    );

    // 5. `kiln_why` single-pass validation collects missing `pointer` + invalid `tick` type + `working_example`.
    let why_bad = adapter
        .handle(json!({
            "jsonrpc": "2.0",
            "id": 103,
            "method": "tools/call",
            "params": {
                "name": "kiln_why",
                "arguments": {
                    "tick": "thirty"
                }
            }
        }))
        .unwrap();
    assert_eq!(why_bad["result"]["isError"], true);
    let why_err = &why_bad["result"]["structuredContent"]["error"];
    assert_eq!(why_err["code"], "invalid_arguments");
    assert_eq!(why_err["details"]["missing_fields"], json!(["pointer"]));
    assert_eq!(why_err["details"]["invalid_fields"][0]["field"], "tick");
    assert!(why_err["details"]["working_example"].is_object());
    assert!(
        why_err["details"]["cli_example"]
            .as_str()
            .unwrap()
            .contains("kiln why")
    );

    // 6. `kiln --help` lists Core commands (including see, playtest, why) before Advanced commands.
    let help_out = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(help_out.status.success());
    let help = String::from_utf8(help_out.stdout).unwrap();
    assert!(help.contains("Core workflow commands"));
    let pos_new = help.find("\n  new").unwrap();
    let pos_see = help.find("\n  see").unwrap();
    let pos_set = help.find("\n  set").unwrap();
    let pos_playtest = help.find("\n  playtest").unwrap();
    let pos_why = help.find("\n  why").unwrap();
    let pos_mcp = help.find("\n  mcp").unwrap();
    let pos_transact = help.find("\n  transact").unwrap();
    assert!(
        pos_new < pos_see
            && pos_see < pos_set
            && pos_set < pos_playtest
            && pos_playtest < pos_why
            && pos_why < pos_mcp
            && pos_mcp < pos_transact
    );
}
