//! Exercise the public executable so flag position, stdout and exit status are covered together.
use engine_cli::scripted_runtime::scaffold_scripted;
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

const FILE: &str = "tests/smoke.scenario.json";
const STATUS: &str = "/resources/engine.script_state@1/globals/status";

fn run(root: &Path, args: &[&str], success: bool) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    let mut response: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(response["ok"], true, "{}", response["error"]);
    assert_eq!(out.status.code(), Some(if success { 0 } else { 1 }));
    assert_eq!(out.stdout.iter().filter(|b| **b == b'\n').count(), 1);
    if args.contains(&"--compact") {
        assert!(out.stdout.len() < 16 * 1024, "{}", out.stdout.len());
    }
    response["result"].take()
}

#[test]
fn inferred_project_respects_inspection_filters_and_limits() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("game");
    scaffold_scripted(&root, false).unwrap();
    let scene = "scenes/main.scene.json";
    let summary = run(&root, &["inspect", scene, "--summary", "--compact"], true);
    let id = summary["entities"][0]["id"].as_str().unwrap();
    assert!(summary["omitted_runtime"].is_array());
    for opts in [
        vec!["--summary"],
        vec!["--source-only", "--summary"],
        vec!["--source-only"],
    ] {
        let mut args = vec!["inspect", scene, "--entity-id", id, "--compact"];
        args.extend(opts);
        let inferred = run(&root, &args, true);
        args.extend(["--project", "."]);
        assert_eq!(inferred, run(&root, &args, true));
        assert_eq!(inferred["matched_entity_count"], 1);
        assert_eq!(inferred["document_revision"], summary["document_revision"]);
    }
    let out = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .current_dir(&root)
        .args(["inspect", scene, "--entity-id", &vec![id; 257].join(",")])
        .output()
        .unwrap();
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(!out.status.success());
    assert_eq!(value["error"]["code"], "invalid_arguments");
}

#[test]
fn compact_preserves_failure_evidence_and_offers_a_replayable_trace() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("game");
    scaffold_scripted(&root, false).unwrap();
    let request = json!({"path":"scenes/main.scene.json","ticks":20,"checkpoint_at":9,
        "assertions":[{"op":"eq","path":"/tick","value":20},
                      {"op":"eq","path":STATUS,"value":"impossible"}]});
    fs::write(root.join(FILE), request.to_string()).unwrap();
    let full = run(
        &root,
        &["scenario", "--compact-json", "--request", FILE],
        false,
    );
    assert!(full["snapshot"].is_object());
    for (args, pointer) in [
        (vec!["scenario", "--request", FILE, "--compact"], ""),
        (
            vec!["--compact", "feedback", "--request", FILE],
            "/scenario",
        ),
        (vec!["test", "--compact"], "/cases/0/result"),
        (vec!["--compact", "test"], "/cases/0/result"),
    ] {
        let result = run(&root, &args, false);
        assert_eq!(result["passed"], false);
        let evidence = result.pointer(pointer).unwrap();
        assert_eq!(evidence["response"]["truncated"], false);
        assert_eq!(evidence["assertion_summary"]["failed"], 1);
        assert_eq!(evidence["continuation"]["passed"], false);
        assert_eq!(evidence["continuation"]["restored_passed"], false);
        assert_eq!(evidence["continuation"]["state_matches"], true);
        assert_eq!(full["continuation"]["state_matches"], true);
        if !pointer.is_empty() {
            assert_eq!(result["failure_summary"].as_array().unwrap().len(), 1);
            assert_eq!(result["failure_summary"][0]["kind"], "assertion");
        }
        assert_eq!(evidence["state_hash"], full["state_hash"]);
        assert_eq!(evidence["assertions"][0]["index"], 1);
        for key in ["path", "actual", "expected", "passed"] {
            assert_eq!(evidence["assertions"][0][key], full["assertions"][1][key]);
        }
        assert!(evidence.get("snapshot").is_none());
        let trace = result["next"]["why"].as_array().unwrap();
        let argv: Vec<_> = trace.iter().map(|s| s.as_str().unwrap()).collect();
        assert_eq!(&argv[..2], &["kiln", "why"]);
        assert!(argv.contains(&STATUS));
        run(&root, &argv[1..], true);
    }
}

#[test]
fn failed_rule_traces_its_boundary_and_does_not_block_alternative_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("game");
    scaffold_scripted(&root, false).unwrap();
    let mut request: Value = serde_json::from_slice(&fs::read(root.join(FILE)).unwrap()).unwrap();
    request["checkpoint_at"] = json!(1);
    // This route wins at 18. Its final assertions pass even though the
    // requirement to have won by input two was violated.
    request["invariants"] = json!([{"name":"early_win","from":2,
        "check":{"op":"eq","path":STATUS,"value":"won"}}]);
    let source = request.to_string();
    fs::write(root.join(FILE), &source).unwrap();
    for (args, pointer) in [
        (vec!["scenario", "--request", FILE, "--compact"], ""),
        (
            vec!["feedback", "--request", FILE, "--compact"],
            "/scenario",
        ),
        (vec!["test", "--compact"], "/cases/0/result"),
    ] {
        let result = run(&root, &args, false);
        let case = result.pointer(pointer).unwrap();
        assert_eq!(case["invariants"]["first_failure"]["input_boundary"], 2);
        assert_eq!(case["assertion_summary"]["failed"], 0);
        for key in [
            "passed",
            "state_matches",
            "restored_passed",
            "invariant_states_match",
        ] {
            assert_eq!(case["continuation"][key], true, "{key}");
        }
        if !pointer.is_empty() {
            assert_eq!(result["failure_summary"].as_array().unwrap().len(), 1);
            assert_eq!(result["failure_summary"][0]["kind"], "invariant");
        }
        let argv: Vec<_> = result["next"]["why"]
            .as_array()
            .unwrap()
            .iter()
            .skip(1)
            .map(|s| s.as_str().unwrap())
            .collect();
        let trace = run(&root, &argv, true);
        assert_eq!(trace["requested_boundary"], 2);
        assert_eq!(trace["target_pointer"], STATUS);
    }

    // Check a replay ending before the rule starts and a fork after it failed.
    for at in ["0", "17"] {
        let result = run(
            &root,
            &[
                "branch",
                "--scenario",
                FILE,
                "--at",
                at,
                "--try",
                "move_right",
                "--replay",
                "move_right",
                "--compact",
            ],
            true,
        );
        assert_eq!(result["ignored_invariants"], 1);
        assert_eq!(result["replay"]["verified"], true);
        assert!(result["replay"]["scenario"].get("invariants").is_none());
    }
    assert_eq!(fs::read_to_string(root.join(FILE)).unwrap(), source);
}

#[test]
fn local_drafts_can_be_traced_branched_and_checked_without_exposing_hidden_files() {
    use engine_cli::project::Project;
    use engine_cli_core::fs::{InputScope, confined_path};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("game");
    scaffold_scripted(&root, false).unwrap();
    let project = Project::open(&root).unwrap();
    let root = project.root();
    fs::create_dir_all(root.join(".engine/scratch")).unwrap();
    let draft = ".engine/scratch/try this.json";
    let tape = json!({"path":"scenes/main.scene.json","ticks":20,"checkpoint_at":9,
        "assertions":[{"op":"eq","path":STATUS,"value":"impossible"}]});
    fs::write(root.join(draft), tape.to_string()).unwrap();
    let args = [
        "branch",
        "--scenario",
        draft,
        "--at",
        "9",
        "--try",
        "move_left",
        "--compact",
    ];
    let comparison = run(root, &args, true);
    assert_eq!(comparison["passed"], true);
    assert!(comparison["scenario_revision"].is_string());
    for command in ["scenario", "feedback"] {
        let failed = run(root, &[command, "--request", draft, "--compact"], false);
        let argv: Vec<_> = failed["next"]["why"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_str().unwrap())
            .collect();
        let trace = run(root, &argv[1..], true);
        assert_eq!(trace["source"]["scenario"], draft);
        assert_eq!(
            trace["source"]["scenario_revision"],
            comparison["scenario_revision"]
        );
    }
    let script = ".engine/scratch/draft.kiln";
    fs::write(root.join(script), "translate(1.0,0.0,0.0);").unwrap();
    let args = [
        "script-check",
        "--project",
        ".",
        "--file",
        script,
        "--compact",
    ];
    assert_eq!(run(root, &args, true)["passed"], true);

    // Neither the shared project service nor a path inside a request gets the CLI exception.
    let why = json!({"scenario":draft,"pointer":STATUS});
    let branch =
        json!({"scenario":draft,"at":9,"candidates":[{"id":"left","actions":{"move_left":1}}]});
    let denied = |result: Result<Value, engine_cli::CliError>| {
        assert_eq!(result.unwrap_err().code, "reserved_path");
    };
    denied(project.why(serde_json::from_value(why).unwrap()));
    denied(project.branch(serde_json::from_value(branch.clone()).unwrap()));
    denied(engine_cli::script_check::check_project_script(
        &project,
        Some(script),
        None,
        None,
        1,
        None,
        Default::default(),
    ));
    let out = Command::new(env!("CARGO_BIN_EXE_kiln"))
        .current_dir(root)
        .args(["branch", "--request-json", &branch.to_string(), "--compact"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["error"]["code"],
        "reserved_path"
    );
    for allow_missing in [false, true] {
        assert_eq!(
            confined_path(root, draft, allow_missing).unwrap_err().code,
            "reserved_path"
        );
    }
    let other = ".engine/other.json";
    fs::write(root.join(other), tape.to_string()).unwrap();
    assert!(
        run(root, &["scenario", "--request", other, "--compact"], false)["next"]["why"].is_null()
    );
    let rejected = |name| {
        InputScope::LocalArgument
            .resolve(root, name)
            .unwrap_err()
            .code
    };
    for hidden in [other, ".engine/scratch-old/file", ".engine/scratch/.hidden"] {
        assert_eq!(rejected(hidden), "reserved_path");
    }
    assert_eq!(
        rejected(".engine/scratch/../other.json"),
        "path_outside_project"
    );
}

#[cfg(unix)]
#[test]
fn local_drafts_reject_symlinks_at_every_level() {
    use engine_cli_core::fs::InputScope;
    for link in [".engine", ".engine/scratch", ".engine/scratch/file"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = root.join(link);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&root, path).unwrap();
        let error = InputScope::LocalArgument
            .resolve(&root, ".engine/scratch/file")
            .unwrap_err();
        assert_eq!(error.code, "path_outside_project", "{link}");
    }
}

#[test]
fn a_fault_invalidates_matching_values_without_suggesting_an_assertion_trace() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("game");
    scaffold_scripted(&root, false).unwrap();
    let request = json!({"path":"scenes/main.scene.json","ticks":3,
        "actions":[{"actions":{"unbound_test_action":1}}],
        "assertions":[{"op":"eq","path":"/tick","value":0}]});
    fs::write(root.join(FILE), request.to_string()).unwrap();
    let result = run(&root, &["feedback", "--request", FILE, "--compact"], false);
    let scenario = &result["scenario"];
    assert_eq!(scenario["passed"], false);
    assert_eq!(scenario["assertion_summary"]["blocked_by_fault"], true);
    assert_eq!(scenario["assertions"][0]["passed"], false);
    assert_eq!(scenario["assertions"][0]["actual"], 0);
    assert!(
        scenario["fault"]
            .to_string()
            .contains("unbound_test_action")
    );
    assert_eq!(result["failure_summary"].as_array().unwrap().len(), 1);
    assert_eq!(result["failure_summary"][0]["kind"], "fault");
    assert!(result.get("next").is_none());
}

#[test]
fn compact_defaults_respect_explicit_selection_and_batch_ids() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("game");
    scaffold_scripted(&root, false).unwrap();
    let mut scenario = json!({"path":"scenes/main.scene.json","ticks":2,
        "assertions":[{"op":"eq","path":"/tick","value":2}]});
    let mut selected = scenario.clone();
    selected["response"] = json!({"mode":"compact","paths":["/tick"]});
    let batch =
        json!({"cases":[{"id":"one","scenario":scenario},{"id":"two","scenario":selected}]});
    let result = run(
        &root,
        &[
            "feedback",
            "--batch",
            "--request-json",
            &batch.to_string(),
            "--compact",
        ],
        true,
    );
    let cases = &result["cases"];
    assert_eq!(cases[0]["id"], "one");
    assert_eq!(cases[0]["result"]["response"]["mode"], "compact");
    assert_eq!(cases[1]["result"]["fields"][0]["value"], 2);
    assert!(result.get("next").is_none());
    let large = json!({"path":"scenes/main.scene.json","ticks":2,
        "assertions":[{"op":"eq","path":"/scene","value":null}]});
    let failure = run(
        &root,
        &[
            "feedback",
            "--request-json",
            &large.to_string(),
            "--compact",
        ],
        false,
    );
    let row = &failure["failure_summary"][0];
    assert_eq!(row.get("expected"), Some(&Value::Null));
    assert!(row.get("actual").is_none());
    assert!(row["omitted"]["actual"]["encoded_bytes"].as_u64().unwrap() > 2048);
    assert_eq!(failure["scenario"]["response"]["truncated"], true);
    assert!(
        failure.get("next").is_none(),
        "inline inputs have no replay file"
    );

    scenario["response"] = json!({"mode":"full"});
    let out = Command::new(env!("CARGO_BIN_EXE_engine"))
        .current_dir(root)
        .args([
            "--compact",
            "scenario",
            "--request-json",
            &scenario.to_string(),
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["result"]["snapshot"].is_object()
    );
}
