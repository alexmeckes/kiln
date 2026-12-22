//! Public regressions from the Loot Goblins authoring report.
use engine_cli::project::Project;
use serde_json::{Value, json};
use std::{
    fs,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn engine() -> Command {
    Command::new(env!("CARGO_BIN_EXE_engine"))
}

#[test]
fn missing_bindgen_fails_before_cargo_and_doctor_names_the_same_tool() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("game");
    assert!(
        engine()
            .args(["new"])
            .arg(&root)
            .args(["--template", "game"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let missing = temp.path().join("missing-wasm-bindgen");
    let output = engine()
        .args(["build", "--project"])
        .arg(&root)
        .args(["--profile", "dev"])
        .env("WASM_BINDGEN", &missing)
        .env("PATH", "")
        .output()
        .unwrap();
    let response: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(!output.status.success(), "{response}");
    assert_eq!(response["error"]["code"], "bindgen_missing");
    assert_eq!(response["error"]["details"]["executable"], json!(missing));
    assert!(response["error"]["details"]["command"].is_array());
    assert!(!root.join(".engine/target").exists());
    let lock = fs::read(root.join("Cargo.lock")).unwrap();
    assert_eq!(
        lock,
        fs::read(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("templates/game.Cargo.lock"))
            .unwrap()
    );
    let output = engine()
        .args(["doctor", "--project"])
        .arg(&root)
        .env("WASM_BINDGEN", &missing)
        .output()
        .unwrap();
    let response: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        response["result"]["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["code"] == "bindgen_missing")
    );
}

#[test]
fn assertion_failure_has_nonzero_exit_but_preserves_successful_transport() {
    let temp = tempfile::tempdir().unwrap();
    Project::open(temp.path())
        .unwrap()
        .create_scene("main.scene.json", "empty")
        .unwrap();
    let request = temp.path().join("scenario.json");
    for (tick, success) in [(2, false), (1, true)] {
        fs::write(
            &request,
            serde_json::to_vec(&json!({
                "path":"main.scene.json","ticks":1,"seed":17,
                "assertions":[{"path":"/tick","op":"eq","value":tick}]
            }))
            .unwrap(),
        )
        .unwrap();
        let output = engine()
            .args(["scenario", "--project"])
            .arg(temp.path())
            .arg("--request")
            .arg(&request)
            .output()
            .unwrap();
        let response: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(response["ok"], true, "{response}");
        assert_eq!(response["result"]["passed"], success);
        assert_eq!(output.status.success(), success);
    }
}

#[test]
fn supervised_service_releases_port_when_parent_pipe_closes() {
    let temp = tempfile::tempdir().unwrap();
    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = probe.local_addr().unwrap();
    drop(probe);
    let mut child = engine()
        .args(["serve", "--parent-watch", "--project"])
        .arg(temp.path())
        .args(["--port", &address.port().to_string(), "--web"])
        .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../web"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while std::net::TcpStream::connect(address).is_err() {
        if Instant::now() > deadline || child.try_wait().unwrap().is_some() {
            let _ = child.kill();
            let _ = child.wait();
            panic!("supervised service never became ready");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(child.stdin.take());
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("service survived parent lifetime channel closure");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(std::net::TcpListener::bind(address).is_ok());
}

use std::path::PathBuf;

#[path = "../templates/game.rs"]
mod generated_game;

#[test]
fn generated_factory_builds_without_wrapper_environment_and_registers_activation() {
    let builder = generated_game::application().unwrap();
    let catalog = builder.catalog().to_string();
    assert!(catalog.contains("engine.activation@1"));
    assert!(catalog.contains("my_game.counter@1"));
}
