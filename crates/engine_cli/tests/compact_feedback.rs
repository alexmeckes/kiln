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
