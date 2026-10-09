//! Background evaluations expose durable progress and controls across transports.
use clap::{CommandFactory, Parser};
use engine_cli::{
    Cli, changes::ChangeRequest, mcp::McpAdapter, project::Project, service::ProjectService,
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

fn fixture() -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    fs::create_dir(directory.path().join("web")).unwrap();
    fs::write(
        directory.path().join("main.scene.json"),
        serde_json::to_vec(&json!({
            "schema_version":1,"id":"10000000-0000-4000-8000-000000000001",
            "label":"Original scene","entities":{}
        }))
        .unwrap(),
    )
    .unwrap();
    directory
}

fn cli(executable: &Path, root: &Path, operation: &str, request: &Value) -> Value {
    cli_with_marker(executable, root, operation, request, None)
}

fn cli_with_marker(
    executable: &Path,
    root: &Path,
    operation: &str,
    request: &Value,
    marker: Option<&Path>,
) -> Value {
    // Requests and callback witnesses must not change the authored inventory.
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("request.json");
    fs::write(&path, serde_json::to_vec(request).unwrap()).unwrap();
    let mut command = Command::new(executable);
    command
        .arg(operation)
        .arg("--project")
        .arg(root)
        .arg("--request")
        .arg(path);
    if let Some(marker) = marker {
        command.env("ENGINE_DEBUG_FIXTURE_COUNTER", marker);
    }
    let output = command.output().unwrap();
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "{error}; stdout {}; stderr {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    assert_eq!(output.status.success(), reply["ok"] == true, "{reply}");
    reply
}

fn result(reply: Value) -> Value {
    assert_eq!(reply["ok"], true, "{reply}");
    reply["result"].clone()
}

fn prepare(executable: &Path, root: &Path, cases: Value) -> Value {
    let observation = result(cli(
        executable,
        root,
        "query",
        &json!({"operation":"entities"}),
    ));
    let guards = result(cli(
        executable,
        root,
        "query",
        &json!({
            "operation":"guards","observation":observation["observation"]
        }),
    ));
    let mut scene: Value =
        serde_json::from_slice(&fs::read(root.join("main.scene.json")).unwrap()).unwrap();
    scene["label"] = json!("Proposed scene");
    result(cli(
        executable,
        root,
        "change",
        &json!({
            "operation":"prepare","request_id":"prepare-job-candidate",
            "observation":observation["observation"],"validation_catalog":guards["validation_catalog"],
            "read_set":guards["read_set"],"world_roots":guards["world_roots"],
            "writes":{"main.scene.json":scene},"cases":cases
        }),
    ))
}

fn case(name: &str, ticks: u64) -> Value {
    json!({"name":name,"scenario":{"path":"main.scene.json","ticks":ticks,
        "assertions":[{"path":"/tick","op":"eq","value":ticks}]}})
}

fn slow_case(name: &str, ticks: u64) -> Value {
    let mut request = case(name, ticks);
    request["timeout_ms"] = json!(10000);
    request["scenario"]["actions"] = json!(vec![json!({"actions":{"slow":1}}); ticks as usize]);
    request
}

fn http(root: &Path, request: &Value) -> (u16, Value) {
    let service = ProjectService::bind(root, &root.join("web"), 0).unwrap();
    let address = service.address();
    let server = std::thread::spawn(move || service.serve_one(Duration::from_secs(10)).unwrap());
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let body = serde_json::to_vec(request).unwrap();
    write!(stream, "POST /api/change HTTP/1.0\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n", body.len()).unwrap();
    stream.write_all(&body).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(server.join().unwrap());
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    (
        headers.split_whitespace().nth(1).unwrap().parse().unwrap(),
        serde_json::from_str(body).unwrap(),
    )
}

fn mcp(root: &Path, request: &Value) -> Value {
    let mut adapter = McpAdapter::new(root, &root.join("web")).unwrap();
    adapter.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize",
        "params":{"protocolVersion":"2025-11-25"}}));
    adapter.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    adapter
        .handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
        "params":{"name":"engine_change","arguments":{"request":request}}}))
        .unwrap()["result"]["structuredContent"]
        .clone()
}

fn status(executable: &Path, root: &Path, job_id: &Value) -> Value {
    result(cli(
        executable,
        root,
        "change",
        &json!({"operation":"job_status","job_id":job_id}),
    ))
}

fn wait_for(
    executable: &Path,
    root: &Path,
    job_id: &Value,
    predicate: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let state = status(executable, root, job_id);
        if predicate(&state) {
            return state;
        }
        assert!(
            Instant::now() < deadline,
            "Job did not reach expected state: {state}"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn job_request_schemas_are_strict_and_hidden_workers_do_not_expand_public_commands() {
    let hash = "a".repeat(64);
    let schema = engine_cli::changes::request_schema();
    let capabilities =
        engine_cli::execute(Cli::try_parse_from(["engine", "capabilities"]).unwrap()).unwrap();
    for operation in ["job_start", "job_status", "job_cancel", "job_resume"] {
        let variant = schema["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .find(|variant| variant["properties"]["operation"]["const"] == operation)
            .unwrap();
        assert_eq!(variant["additionalProperties"], false);
        assert!(
            capabilities["operations"]
                .as_array()
                .unwrap()
                .contains(&json!(format!("change.{operation}")))
        );
        let request = match operation {
            "job_start" => json!({"operation":operation,"candidate_id":hash,"request_id":"start"}),
            "job_status" => json!({"operation":operation,"job_id":hash}),
            _ => json!({"operation":operation,"job_id":hash,"generation":1,"request_id":"control"}),
        };
        assert!(ChangeRequest::from_json(&serde_json::to_vec(&request).unwrap()).is_ok());
        let mut unexpected = request.clone();
        unexpected["ignored"] = json!(true);
        assert!(ChangeRequest::from_json(&serde_json::to_vec(&unexpected).unwrap()).is_err());
        if operation == "job_cancel" || operation == "job_resume" {
            assert_eq!(variant["properties"]["generation"]["minimum"], 1);
            assert_eq!(variant["properties"]["generation"]["maximum"], 32);
            for generation in [json!(0), json!(33), json!(-1), json!(1.5)] {
                let mut invalid = request.clone();
                invalid["generation"] = generation;
                assert!(ChangeRequest::from_json(&serde_json::to_vec(&invalid).unwrap()).is_err());
            }
            let mut missing = request;
            missing.as_object_mut().unwrap().remove("generation");
            assert!(ChangeRequest::from_json(&serde_json::to_vec(&missing).unwrap()).is_err());
        }
    }
    assert!(
        ChangeRequest::from_json(br#"{"operation":"job_status","job_id":"a","job_id":"b"}"#)
            .is_err()
    );
    let help = Cli::command().render_help().to_string();
    assert!(!help.contains("change-job-worker"));
    assert!(!help.contains("debug-worker"));
    assert!(
        Cli::try_parse_from([
            "engine",
            "change-job-worker",
            "--project",
            ".",
            "--job-id",
            &hash,
            "--generation",
            "1"
        ])
        .is_ok()
    );
    assert!(Cli::try_parse_from(["engine", "debug-worker", "--parent-watch"]).is_ok());
}

#[test]
fn detached_job_completion_retry_and_publication_share_transports() {
    let directory = fixture();
    let root = directory.path();
    let executable = Path::new(env!("CARGO_BIN_EXE_engine"));
    let source = fs::read(root.join("main.scene.json")).unwrap();
    let candidate = prepare(
        executable,
        root,
        json!([case("startup", 0), case("two ticks", 2)]),
    );
    assert_eq!(candidate["candidate_version"], 3);
    assert_eq!(candidate["background_jobs"], true);
    let start = json!({"operation":"job_start","candidate_id":candidate["candidate_id"],"request_id":"background-evaluate"});
    // This adapter lives in a test executable. Detachment must use the retained
    // CLI worker rather than trying to run this test harness as a coordinator.
    let started = result(mcp(root, &start));
    assert_eq!(started["generation"], 1);
    let completed = wait_for(executable, root, &started["job_id"], |state| {
        state["status"] == "completed" && state["runner_active"] == false
    });
    assert_eq!(
        completed["generation"], 1,
        "Progress must not invalidate control guards"
    );
    assert_eq!(completed["progress"]["total_runs"], 4);
    assert_eq!(completed["progress"]["completed_runs"], 4);
    assert_eq!(completed["progress"]["completed_ticks"], 4);
    assert_eq!(completed["result"]["passed"], true);
    assert!(completed["evaluation_id"].is_string());
    assert_eq!(fs::read(root.join("main.scene.json")).unwrap(), source);
    assert_eq!(result(cli(executable, root, "change", &start)), started);
    assert_eq!(
        http(root, &start),
        (200, json!({"ok":true,"result":started}))
    );
    let status_request = json!({"operation":"job_status","job_id":completed["job_id"]});
    assert_eq!(result(mcp(root, &status_request)), completed);
    assert_eq!(
        http(root, &status_request),
        (200, json!({"ok":true,"result":completed}))
    );
    let direct = Project::open(root)
        .unwrap()
        .change(ChangeRequest::from_json(&serde_json::to_vec(&status_request).unwrap()).unwrap())
        .unwrap();
    assert_eq!(direct, completed);

    let terminal_control = json!({"operation":"job_resume","job_id":completed["job_id"],"generation":1,"request_id":"resume-completed"});
    let (code, rejected) = http(root, &terminal_control);
    assert_eq!(code, 409);
    assert_eq!(rejected["error"]["code"], "change_job_conflict");
    let (code, rejected) = http(
        root,
        &json!({"operation":"job_status","job_id":"f".repeat(64)}),
    );
    assert_eq!(code, 404);
    assert_eq!(rejected["error"]["code"], "change_job_not_found");

    let published = result(cli(
        executable,
        root,
        "change",
        &json!({
            "operation":"publish","candidate_id":candidate["candidate_id"],
            "evaluation_id":completed["evaluation_id"],"request_id":"publish-job"
        }),
    ));
    assert_eq!(published["status"], "published");
    let scene: Value =
        serde_json::from_slice(&fs::read(root.join("main.scene.json")).unwrap()).unwrap();
    assert_eq!(scene["label"], "Proposed scene");
}

#[test]
#[ignore = "Build the debug_faults example, then run this test with --ignored"]
fn cancellation_and_resume_never_repeat_completed_or_uncertain_callbacks() {
    let executable =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/examples/debug_faults");
    assert!(
        executable.is_file(),
        "cargo build -p engine_cli --example debug_faults --locked"
    );
    let directory = fixture();
    let root = directory.path();
    let scratch = tempfile::tempdir().unwrap();
    let marker = scratch.path().join("callbacks.txt");
    let source = fs::read(root.join("main.scene.json")).unwrap();
    let candidate = prepare(
        &executable,
        root,
        json!([
            slow_case("already completed", 1),
            slow_case("cancel candidate", 3),
            slow_case("untouched", 1)
        ]),
    );
    let start = json!({"operation":"job_start","candidate_id":candidate["candidate_id"],"request_id":"cancelable-job"});
    let started = result(cli_with_marker(
        &executable,
        root,
        "change",
        &start,
        Some(&marker),
    ));
    let active = wait_for(&executable, root, &started["job_id"], |state| {
        state["progress"]["active"]["case_name"] == "cancel candidate"
            && state["progress"]["active"]["side"] == "candidate"
            && fs::read_to_string(&marker)
                .unwrap_or_default()
                .lines()
                .count()
                >= 6
    });
    assert_eq!(active["generation"], 1);
    assert_eq!(active["progress"]["completed_runs"], 3);
    let cancel = json!({"operation":"job_cancel","job_id":started["job_id"],"generation":1,"request_id":"cancel-active"});
    let cancelled_receipt = result(cli(&executable, root, "change", &cancel));
    assert_eq!(cancelled_receipt["generation"], 2);
    let cancelled = wait_for(&executable, root, &started["job_id"], |state| {
        state["status"] == "cancelled" && state["runner_active"] == false
    });
    let callback_count = fs::read_to_string(&marker).unwrap().lines().count();
    assert_eq!(
        result(cli(&executable, root, "change", &cancel)),
        cancelled_receipt
    );
    let stale = cli(
        &executable,
        root,
        "change",
        &json!({"operation":"job_resume","job_id":started["job_id"],"generation":1,"request_id":"stale-resume"}),
    );
    assert_eq!(stale["error"]["code"], "change_job_conflict");
    let resume = json!({"operation":"job_resume","job_id":started["job_id"],"generation":cancelled["generation"],"request_id":"resume-untouched"});
    let resumed = result(cli_with_marker(
        &executable,
        root,
        "change",
        &resume,
        Some(&marker),
    ));
    assert_eq!(resumed["generation"], 3);
    let completed = wait_for(&executable, root, &started["job_id"], |state| {
        state["status"] == "completed" && state["runner_active"] == false
    });
    assert_eq!(completed["progress"]["completed_runs"], 6);
    assert_eq!(completed["result"]["passed"], false);
    assert_eq!(
        fs::read_to_string(&marker).unwrap().lines().count(),
        callback_count + 2,
        "Only the two untouched sides may invoke callbacks after resumption"
    );
    assert_eq!(result(cli(&executable, root, "change", &resume)), resumed);
    let rejected = cli(
        &executable,
        root,
        "change",
        &json!({
            "operation":"publish","candidate_id":candidate["candidate_id"],
            "evaluation_id":completed["evaluation_id"],"request_id":"publish-cancelled-evidence"
        }),
    );
    assert_eq!(rejected["error"]["code"], "change_tests_failed");
    assert_eq!(fs::read(root.join("main.scene.json")).unwrap(), source);
}

#[test]
#[cfg(unix)]
#[ignore = "Build the debug_faults example, then run this test with --ignored"]
fn coordinator_death_stops_its_worker_and_resume_preserves_uncertain_admission() {
    let executable =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/examples/debug_faults");
    assert!(
        executable.is_file(),
        "cargo build -p engine_cli --example debug_faults --locked"
    );
    let directory = fixture();
    let root = directory.path();
    let scratch = tempfile::tempdir().unwrap();
    let marker = scratch.path().join("callbacks.txt");
    let source = fs::read(root.join("main.scene.json")).unwrap();
    let candidate = prepare(
        &executable,
        root,
        json!([
            slow_case("lose candidate coordinator", 3),
            slow_case("untouched", 1)
        ]),
    );
    let start = json!({"operation":"job_start","candidate_id":candidate["candidate_id"],"request_id":"lost-coordinator-job"});
    let started = result(cli_with_marker(
        &executable,
        root,
        "change",
        &start,
        Some(&marker),
    ));
    let active = wait_for(&executable, root, &started["job_id"], |state| {
        state["progress"]["active"]["case_index"] == 0
            && state["progress"]["active"]["side"] == "candidate"
            && state["progress"]["active"]["worker_process_id"].is_u64()
            && fs::read_to_string(&marker)
                .unwrap_or_default()
                .lines()
                .count()
                >= 4
    });
    assert_eq!(active["progress"]["completed_runs"], 1);
    let worker_id = active["progress"]["active"]["worker_process_id"]
        .as_u64()
        .unwrap()
        .to_string();
    let parent = Command::new("ps")
        .args(["-o", "ppid=", "-p", &worker_id])
        .output()
        .unwrap();
    assert!(parent.status.success());
    let coordinator_id = String::from_utf8(parent.stdout).unwrap().trim().to_owned();
    assert!(coordinator_id.parse::<u32>().unwrap() > 1);
    let command = Command::new("ps")
        .args(["-o", "command=", "-p", &coordinator_id])
        .output()
        .unwrap();
    let command = String::from_utf8(command.stdout).unwrap();
    // Signal only this test's independently observed coordinator. Production
    // cancellation uses its lease/control journal, never a persisted PID.
    assert!(command.contains("change-job-worker"), "{command}");
    assert!(
        command.contains(started["job_id"].as_str().unwrap()),
        "{command}"
    );
    assert!(
        Command::new("kill")
            .args(["-KILL", &coordinator_id])
            .status()
            .unwrap()
            .success()
    );
    let interrupted = wait_for(&executable, root, &started["job_id"], |state| {
        state["status"] == "interrupted" && state["runner_active"] == false
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let process = Command::new("ps")
            .args(["-o", "stat=", "-p", &worker_id])
            .output()
            .unwrap();
        let state = String::from_utf8(process.stdout).unwrap();
        if state.trim().is_empty() || state.trim().starts_with('Z') {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Parent-watched worker outlived its coordinator: {state}"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    let callback_count = fs::read_to_string(&marker).unwrap().lines().count();
    let resume = json!({"operation":"job_resume","job_id":started["job_id"],"generation":interrupted["generation"],"request_id":"resume-after-process-death"});
    let resumed = result(cli_with_marker(
        &executable,
        root,
        "change",
        &resume,
        Some(&marker),
    ));
    assert_eq!(resumed["generation"], 2);
    let completed = wait_for(&executable, root, &started["job_id"], |state| {
        state["status"] == "completed" && state["runner_active"] == false
    });
    assert_eq!(completed["progress"]["completed_runs"], 4);
    assert_eq!(completed["progress"]["interrupted_runs"], 1);
    assert_eq!(completed["result"]["interrupted"], true);
    assert_eq!(completed["result"]["passed"], false);
    assert_eq!(
        fs::read_to_string(&marker).unwrap().lines().count(),
        callback_count + 2,
        "Only the untouched case may execute after a coordinator dies"
    );
    assert_eq!(result(cli(&executable, root, "change", &start)), started);
    assert_eq!(result(cli(&executable, root, "change", &resume)), resumed);
    let rejected = cli(
        &executable,
        root,
        "change",
        &json!({
            "operation":"publish","candidate_id":candidate["candidate_id"],
            "evaluation_id":completed["evaluation_id"],"request_id":"publish-interrupted-job"
        }),
    );
    assert_eq!(rejected["error"]["code"], "change_tests_failed");
    assert_eq!(fs::read(root.join("main.scene.json")).unwrap(), source);
}
