//! End-to-end checkpoint branching and the first-run CLI shortcuts.
use engine_cli::{CliError, project::Project, scripted_runtime::scaffold_scripted};
use serde_json::{Value, json};
use std::{fs, process::Command};

const SMOKE: &str = "tests/smoke.scenario.json";
const STATUS: &str = "/resources/engine.script_state@1/globals/status";

fn fixture(is_3d: bool) -> (tempfile::TempDir, Project) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("sample");
    scaffold_scripted(&root, is_3d).unwrap();
    fs::create_dir(root.join("web")).unwrap();
    (dir, Project::open(&root).unwrap())
}

fn moves() -> Value {
    json!({"scenario":SMOKE,"at":17,
        "candidates":[{"id":"move_right","actions":{"move_right":1}},{"id":"move_left","actions":{"move_left":1}}],
        "observe":[STATUS], "replay":"move_right"})
}

fn compare(project: &Project, request: &Value) -> Result<Value, CliError> {
    project.branch(serde_json::from_value(request.clone()).unwrap())
}

fn cli(project: &Project, args: &[&str]) -> Value {
    let run = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .current_dir(project.root())
        .args(args)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{} {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    serde_json::from_slice::<Value>(&run.stdout).unwrap()["result"].take()
}

#[test]
fn starters_compare_and_replay_the_same_inputs_on_all_transports() {
    for is_3d in [false, true] {
        let (_dir, project) = fixture(is_3d);
        let original = fs::read(project.root().join(SMOKE)).unwrap();
        let request = moves();
        let result = compare(&project, &request).unwrap();
        assert_eq!(result["passed"], true);
        assert_eq!(result["checkpoint"]["fields"][0]["value"], "playing");
        assert_eq!(result["candidates"][0]["fields"][0]["value"], "won");
        assert_eq!(result["candidates"][1]["fields"][0]["value"], "playing");
        assert_eq!(result["replay"]["verified"], true);
        let tape = &result["replay"]["scenario"];
        assert_eq!(tape["actions"].as_array().unwrap().len(), 2);
        assert_eq!(tape["actions"][0]["hold"], 2);
        assert_eq!(tape["actions"][1]["hold"], 16);
        assert_eq!(
            tape["assertions"][0],
            json!({"path":STATUS,"op":"eq","value":"won"})
        );
        assert_eq!(tape["assertions"][1]["path"], "/state_hash");
        let why = cli(&project, &["why", "--scenario", SMOKE, "--pointer", STATUS]);
        assert_eq!(why["before_input"], json!({"boundary":17,"tick":17}));
        assert_eq!(why["changed_at_boundary"], 18);

        let check = project
            .scenario(serde_json::from_value(result["replay"]["scenario"].clone()).unwrap())
            .unwrap();
        assert_eq!(check["passed"], true);
        assert_eq!(check["continuation"]["passed"], true);
        assert_eq!(check["state_hash"], result["candidates"][0]["state_hash"]);
        assert_eq!(
            cli(
                &project,
                &[
                    "branch",
                    "--scenario",
                    SMOKE,
                    "--at",
                    "17",
                    "--try",
                    "move_right",
                    "--try",
                    "move_left",
                    "--observe",
                    STATUS,
                    "--replay",
                    "move_right",
                    "--compact"
                ]
            ),
            result
        );
        if !is_3d {
            assert_eq!(
                cli(&project, &["discover", "--kind", "action"])["matched_count"],
                5
            );
            assert_eq!(
                cli(&project, &["discover", "--search", "fork"])["rows"][0]["name"],
                "branch"
            );
            assert_eq!(
                cli(&project, &["discover", "--name", "branch"])["value"],
                engine_cli::branch::request_schema()
            );
            let mut mcp = super::discovery::adapter(&project);
            for name in ["kiln_branch", "engine_branch"] {
                let reply = mcp.handle(json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":name,"arguments":{"request":request}}})).unwrap();
                assert_eq!(
                    reply["result"]["structuredContent"]["result"], result,
                    "{reply}"
                );
            }
            let (code, reply) = super::discovery::post(
                project.root(),
                "branch",
                &serde_json::to_vec(&request).unwrap(),
            );
            assert_eq!(code, 200, "{reply}");
            assert_eq!(reply["result"], result);
        }
        assert_eq!(fs::read(project.root().join(SMOKE)).unwrap(), original);
    }
}

#[test]
fn scripted_suite_and_declared_wire_name_are_discoverable_without_a_build() {
    let (_dir, project) = fixture(false);
    let suite = cli(&project, &["test-suite", "--compact"]);
    assert_eq!(suite["case_count"], 1);
    assert_eq!(suite["cases"][0]["path"], SMOKE);
    // Read-only discovery must not admit a scripted project to native change plans.
    assert!(engine_cli::regression_suite::observe_sources(project.root()).is_err());
    let apply = cli(&project, &["discover", "--name", "apply"]);
    assert_eq!(
        cli(&project, &["discover", "--name", "project.apply"]),
        apply
    );
    let discover = |request| project.discover(serde_json::from_value(request).unwrap());
    let item =
        json!({"kind":"operation","name":"project.apply","pointer":"/properties/method/const"});
    let batch = discover(json!({"operation":"get_many","items":[item],
        "catalog_revision":apply["catalog_revision"]}))
    .unwrap();
    assert_eq!(batch["items"][0]["name"], "apply");
    assert_eq!(batch["items"][0]["value"], "project.apply");
    for (kind, name) in [("operation", "project.why"), ("component", "project.apply")] {
        assert!(discover(json!({"operation":"get","kind":kind,"name":name})).is_err());
    }
}

#[test]
fn candidate_order_faults_and_old_hashes_cannot_contaminate_other_trials() {
    let (_dir, project) = fixture(false);
    let mut request = moves();
    let expected = compare(&project, &request).unwrap();
    request["expected_state_hash"] = expected["checkpoint"]["state_hash"].clone();
    request["candidates"].as_array_mut().unwrap().reverse();
    request["candidates"]
        .as_array_mut()
        .unwrap()
        .insert(1, json!({"id":"bad","actions":{"never_registered":1}}));
    let result = compare(&project, &request).unwrap();
    assert_eq!(result["passed"], false);
    assert_eq!(result["candidates"][1]["passed"], false);
    assert!(!result["candidates"][1]["fault"].is_null());
    assert_eq!(result["candidates"][2], expected["candidates"][0]);
    assert_eq!(result["candidates"][0], expected["candidates"][1]);
    // Single candidates stay on the calling thread. Verify the ordered pool
    // results and the selected replay even when a sibling faults.
    for (index, candidate) in request["candidates"].as_array().unwrap().iter().enumerate() {
        let mut single = request.clone();
        single["candidates"] = json!([candidate]);
        single["replay"] = candidate["id"].clone();
        let one = compare(&project, &single).unwrap();
        assert_eq!(one["candidates"][0], result["candidates"][index]);
        if single["replay"] == request["replay"] {
            assert_eq!(one["replay"], result["replay"]);
        }
    }
    request["expected_state_hash"] = json!("0".repeat(64));
    assert_eq!(
        compare(&project, &request).unwrap_err().code,
        "branch_state_conflict"
    );
}

#[test]
fn branch_handles_holds_implicit_idle_and_different_horizons() {
    let (_dir, project) = fixture(false);
    let mut request = moves();
    request["at"] = json!(0);
    request["candidates"] = json!([
        {"id":"move_right","actions":{"dash":1,"move_right":1},"ticks":2,"then":[{"actions":{"move_right":1},"ticks":38}]},
        {"id":"wait","actions":{},"ticks":5}
    ]);
    let result = compare(&project, &request).unwrap();
    let path = project.root().join(SMOKE);
    let mut source: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let full = project
        .scenario(serde_json::from_value(source.clone()).unwrap())
        .unwrap();
    assert_eq!(result["candidates"][0]["state_hash"], full["state_hash"]);
    assert_eq!(result["candidates"][1]["tick"], 5);
    source["actions"] = json!([]);
    fs::write(&path, source.to_string()).unwrap();
    request["at"] = json!(40);
    let idle = compare(&project, &request).unwrap();
    assert_eq!(idle["replay"]["verified"], true);
    assert_eq!(idle["candidates"][0]["tick"], 80);
}

#[test]
fn invalid_requests_and_corrupt_recording_prefixes_are_rejected() {
    let (_dir, project) = fixture(false);
    let duplicate = r#"{"scenario":"tests/smoke.scenario.json","at":0,"candidates":[{"id":"go","actions":{"move_right":1,"move_right":0}}]}"#;
    let run = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .current_dir(project.root())
        .args(["branch", "--request-json", duplicate])
        .output()
        .unwrap();
    assert!(!run.status.success());
    let error: Value = serde_json::from_slice(&run.stdout).unwrap();
    assert_eq!(error["error"]["code"], "invalid_branch");
    assert!(error["error"]["details"]["working_example"].is_object());
    for patch in [
        json!({"at":41}),
        json!({"at":100001}),
        json!({"candidates":[]}),
        json!({"candidates":[{"id":"x","actions":{}},{"id":"x","actions":{}}]}),
        json!({"candidates":[{"id":"move_right","actions":{},"ticks":3600,"then":[{"actions":{}}]}]}),
        json!({"candidates":[{"id":"move_right","actions":{},"ticks":0}]}),
        json!({"replay":"not-a-candidate"}),
        json!({"observe":["not-a-pointer"]}),
        json!({"scenario":"../sample/tests/smoke.scenario.json"}),
    ] {
        let mut request = moves();
        request
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert!(compare(&project, &request).is_err(), "{request}");
    }
    let path = project.root().join(SMOKE);
    let mut recording: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    recording["playtest"] = json!({"hashes":vec!["0".repeat(64);41]});
    fs::write(path, recording.to_string()).unwrap();
    assert_eq!(
        compare(&project, &moves()).unwrap_err().code,
        "branch_prefix_failed"
    );
}
