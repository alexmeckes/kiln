//! Gameplay failure is a retained evaluation outcome, never permission to publish.
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

fn fixture() -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    fs::write(
        directory.path().join("main.scene.json"),
        serde_json::to_vec(&json!({
            "schema_version":1,"id":"10000000-0000-4000-8000-000000000001",
            "label":"Observed source","entities":{}
        }))
        .unwrap(),
    )
    .unwrap();
    directory
}

fn call(executable: &Path, root: &Path, operation: &str, request: &Value) -> Value {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("request.json");
    fs::write(&path, serde_json::to_vec(request).unwrap()).unwrap();
    let output = Command::new(executable)
        .arg(operation)
        .arg("--project")
        .arg(root)
        .arg("--request")
        .arg(path)
        .output()
        .unwrap();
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

fn success(executable: &Path, root: &Path, operation: &str, request: &Value) -> Value {
    let reply = call(executable, root, operation, request);
    assert_eq!(reply["ok"], true, "{reply}");
    reply["result"].clone()
}

fn prepare(executable: &Path, root: &Path, name: &str, mut case: Value) -> Value {
    // Both the baseline and the candidate launch real workers. Allow a cold
    // start for assertion tests, preserving explicit deadlines for fault tests.
    case.as_object_mut()
        .unwrap()
        .entry("timeout_ms")
        .or_insert(json!(30_000));
    let observed = success(executable, root, "query", &json!({"operation":"entities"}));
    let guards = success(
        executable,
        root,
        "query",
        &json!({"operation":"guards","observation":observed["observation"]}),
    );
    let mut candidate: Value =
        serde_json::from_slice(&fs::read(root.join("main.scene.json")).unwrap()).unwrap();
    candidate["label"] = json!("Unpublished candidate");
    success(
        executable,
        root,
        "change",
        &json!({
            "operation":"prepare","request_id":format!("prepare-{name}"),
            "observation":observed["observation"],"validation_catalog":guards["validation_catalog"],
            "read_set":guards["read_set"],"world_roots":guards["world_roots"],
            "writes":{"main.scene.json":candidate},"cases":[case]
        }),
    )
}

fn evaluate_failure(executable: &Path, root: &Path, name: &str, case: Value, kind: &str) -> Value {
    let source = fs::read(root.join("main.scene.json")).unwrap();
    let prepared = prepare(executable, root, name, case);
    let evaluate = json!({"operation":"evaluate","candidate_id":prepared["candidate_id"],"request_id":format!("evaluate-{name}")});
    let result = success(executable, root, "change", &evaluate);
    assert_eq!(result["passed"], false, "{result}");
    assert_eq!(
        result["cases"][0]["candidate"]["failure"]["kind"], kind,
        "{result}"
    );
    assert_eq!(
        success(executable, root, "change", &evaluate),
        result,
        "The exact retry returns the original evidence and timings"
    );
    let published = call(
        executable,
        root,
        "change",
        &json!({
            "operation":"publish","candidate_id":prepared["candidate_id"],
            "evaluation_id":result["evaluation_id"],"request_id":format!("publish-{name}")
        }),
    );
    assert_eq!(published["ok"], false, "{published}");
    assert_eq!(fs::read(root.join("main.scene.json")).unwrap(), source);
    result
}

#[test]
fn first_invariant_failure_and_endpoint_failure_cannot_publish() {
    let directory = fixture();
    let executable = Path::new(env!("CARGO_BIN_EXE_engine"));
    let result = evaluate_failure(
        executable,
        directory.path(),
        "invariant",
        json!({
            "name":"invariant","scenario":{"path":"main.scene.json","ticks":5,
                "assertions":[{"path":"/tick","op":"eq","value":5}]},
            "invariants":[{"path":"/tick","op":"lte","value":2}]
        }),
        "assertion_failed",
    );
    assert_eq!(
        result["cases"][0]["candidate"]["failure"]["first_failing_tick"],
        3
    );
    assert_eq!(result["cases"][0]["candidate"]["advanced"], 3);
    evaluate_failure(
        executable,
        directory.path(),
        "endpoint",
        json!({
            "name":"endpoint","scenario":{"path":"main.scene.json","ticks":1,
                "assertions":[{"path":"/tick","op":"eq","value":2}]}
        }),
        "endpoint_assertion_failed",
    );
}

#[test]
fn a_failed_baseline_does_not_veto_a_candidate_that_repairs_the_assertion() {
    let directory = fixture();
    let root = directory.path();
    let executable = Path::new(env!("CARGO_BIN_EXE_engine"));
    let prepared = prepare(
        executable,
        root,
        "repair",
        json!({
            "name":"repair","scenario":{"path":"main.scene.json","ticks":0,
                "assertions":[{"path":"/scene/label","op":"eq","value":"Unpublished candidate"}]}
        }),
    );
    let evaluation = success(
        executable,
        root,
        "change",
        &json!({
            "operation":"evaluate","candidate_id":prepared["candidate_id"],"request_id":"evaluate-repair"
        }),
    );
    assert_eq!(evaluation["passed"], true, "{evaluation}");
    assert_eq!(evaluation["cases"][0]["baseline"]["passed"], false);
    assert_eq!(evaluation["cases"][0]["candidate"]["passed"], true);
    assert_eq!(
        evaluation["cases"][0]["baseline"]["failure"]["kind"],
        "endpoint_assertion_failed"
    );
    let published = success(
        executable,
        root,
        "change",
        &json!({
            "operation":"publish","candidate_id":prepared["candidate_id"],
            "evaluation_id":evaluation["evaluation_id"],"request_id":"publish-repair"
        }),
    );
    assert_eq!(published["status"], "published");
    let source: Value =
        serde_json::from_slice(&fs::read(root.join("main.scene.json")).unwrap()).unwrap();
    assert_eq!(source["label"], "Unpublished candidate");
}

#[test]
#[ignore = "Build the debug_faults example, then run this test with --ignored"]
fn returned_error_panic_timeout_and_large_faults_stay_unpublished() {
    let executable =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/examples/debug_faults");
    assert!(
        executable.is_file(),
        "cargo build -p engine_cli --example debug_faults --locked"
    );
    let directory = fixture();
    // First prove that both sides can start from the pinned executable.
    // Cold OS validation of a new binary can outlast a fault deadline.
    let control = prepare(
        &executable,
        directory.path(),
        "control",
        json!({"name":"control","scenario":{"path":"main.scene.json","ticks":1,
            "assertions":[{"path":"/tick","op":"eq","value":1}]}}),
    );
    let evaluated = success(
        &executable,
        directory.path(),
        "change",
        &json!({"operation":"evaluate","candidate_id":control["candidate_id"],
            "request_id":"evaluate-control"}),
    );
    for side in ["baseline", "candidate"] {
        assert_eq!(evaluated["cases"][0][side]["passed"], true, "{evaluated}");
    }
    for (action, kind) in [
        ("fail", "runtime_fault"),
        ("panic", "debug_worker_fault"),
        ("hang", "debug_timeout"),
        ("large_failure", "runtime_fault"),
    ] {
        let started = Instant::now();
        let result = evaluate_failure(
            &executable,
            directory.path(),
            action,
            json!({
                "name":action,"timeout_ms":if action == "hang" {250} else {5000},
                "scenario":{"path":"main.scene.json","ticks":1,
                    "actions":[{"actions":{action:1}}],
                    "assertions":[{"path":"/tick","op":"eq","value":1}]}
            }),
            kind,
        );
        assert_eq!(result["cases"][0]["baseline"]["passed"], false);
        assert_eq!(
            result["cases"][0]["baseline"]["failure"]["kind"], kind,
            "{result}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "Worker fault was not bounded"
        );
    }
}
