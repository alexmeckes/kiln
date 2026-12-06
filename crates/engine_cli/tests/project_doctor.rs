//! Small fault-injection fixture: no game, compiler, startup or device required.
use engine_cli::{
    doctor::DoctorRequest, mcp::McpAdapter, project::Project, service::ProjectService,
};
use engine_core::{Component, EngineBuilder, SystemDescriptor};
use engine_model::{AssetKind, AssetPathSegment, AssetReferenceDeclaration};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    process::{Command, Stdio},
    time::Duration,
};

const ENTITY: &str = "10000000-0000-4000-8000-000000000001";
const DATA: &str = "fixture.doctor@1";
#[derive(Component, Clone, Debug, Serialize, Deserialize)]
struct Data {
    count: i32,
    audio: Option<String>,
}
fn application() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.register_component::<Data>(
        DATA,
        json!({"fields":{"count":{"type":"integer"}}}),
        |data| {
            if data.count < 0 {
                Err("count must be nonnegative".into())
            } else {
                Ok(())
            }
        },
    )?;
    builder.register_component_asset_references(
        DATA,
        vec![AssetReferenceDeclaration::new(
            AssetKind::Audio,
            [AssetPathSegment::optional_field("audio")],
        )],
    )?;
    builder.add_startup_system(SystemDescriptor::new("fixture.must_not_start"), |_, _| {
        panic!("Doctor must not execute game startup");
    })?;
    Ok(builder)
}
fn scene(components: Value) -> Value {
    json!({"schema_version":1,"id":"20000000-0000-4000-8000-000000000001","label":"Doctor fixture",
        "entities":{ENTITY:{"label":"Probe","parent":null,"components":components}}})
}
fn write(root: &std::path::Path, name: &str, value: &Value) {
    fs::write(root.join(name), serde_json::to_vec_pretty(value).unwrap()).unwrap();
}
fn check(project: &Project) -> Value {
    project.doctor(DoctorRequest::default()).unwrap()
}
fn findings(report: &Value) -> &Vec<Value> {
    report["findings"].as_array().unwrap()
}
/// Findings without live measurements: `build_storage_low` reports the free bytes of the disk
/// the test runs on, which moves between two doctor calls. The finding, its code, message and
/// expected minimum stay compared; only the live `actual` (the finding's own field and its copy
/// in `details`) is dropped on both sides.
fn stable_findings(report: &Value) -> Value {
    let mut findings = report["findings"].clone();
    for finding in findings.as_array_mut().unwrap() {
        if finding["code"] == "build_storage_low" {
            finding["actual"] = Value::Null;
            finding["details"]["actual"] = Value::Null;
        }
    }
    findings
}
fn content_findings(report: &Value) -> Vec<&Value> {
    findings(report)
        .iter()
        .filter(|f| f["stage"] != "prerequisites")
        .collect()
}

#[test]
fn selected_validators_aggregate_sources_and_assets_without_startup_or_repairs() {
    std::thread::spawn(|| {
        engine_runtime::install_application(application).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            root,
            "invalid.scene.json",
            &scene(json!({DATA:{"count":-1,"audio":null}})),
        );
        write(
            root,
            "asset.scene.json",
            &scene(json!({DATA:{"count":1,"audio":"a".repeat(64)}})),
        );
        write(root, "reference.scene.json", &{
            let mut s = scene(json!({DATA:{"count":1,"audio":null}}));
            s["entities"][ENTITY]["parent"] = json!("30000000-0000-4000-8000-000000000001");
            s
        });
        let before = fs::read(root.join("invalid.scene.json")).unwrap();
        let project = Project::open(root).unwrap();
        let report = check(&project);
        assert_eq!(report["passed"], false);
        for name in [
            "invalid.scene.json",
            "asset.scene.json",
            "reference.scene.json",
        ] {
            assert!(
                content_findings(&report).iter().any(|f| f["scene"] == name),
                "{report}"
            );
        }
        let invalid = content_findings(&report)
            .into_iter()
            .find(|f| f["scene"] == "invalid.scene.json")
            .unwrap();
        assert_eq!(invalid["entity"], ENTITY);
        assert_eq!(invalid["component"], DATA);
        let expected_root = engine_cli::toolchain::display_path(project.root());
        assert!(
            invalid["remediation"]["command"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == expected_root.to_str().unwrap())
        );
        assert_eq!(fs::read(root.join("invalid.scene.json")).unwrap(), before);
        assert!(!root.join("target").exists());
        for name in [
            "invalid.scene.json",
            "asset.scene.json",
            "reference.scene.json",
        ] {
            write(root, name, &scene(json!({DATA:{"count":1,"audio":null}})));
        }
        assert!(content_findings(&check(&project)).is_empty());
    })
    .join()
    .unwrap();
}

#[test]
fn native_target_admits_shared_typed_widgets() {
    let dir = tempfile::tempdir().unwrap();
    let project = Project::open(dir.path()).unwrap();
    write(
        dir.path(),
        "ui.scene.json",
        &scene(json!({
            "engine.ui@1": {},
            "engine.ui_widget@1":{"control":{"kind":"toggle","initial":false}}
        })),
    );
    let web = check(&project);
    assert!(content_findings(&web).is_empty(), "{web}");
    let native = project
        .doctor(serde_json::from_value(json!({"target":"macos","backend":"native"})).unwrap())
        .unwrap();
    assert!(
        findings(&native)
            .iter()
            .all(|f| f["code"] != "native_capability"),
        "{native}"
    );
}

#[test]
fn controller_admission_uses_selected_target_and_keeps_mobile_source_addresses() {
    let dir = tempfile::tempdir().unwrap();
    let project = Project::open(dir.path()).unwrap();
    write(
        dir.path(),
        "input.scene.json",
        &scene(
            json!({"engine.input_map@1":{"bindings":[{"kind":"gamepad_button","gamepad":0,"button":0,"action":"fire"}]}}),
        ),
    );
    for target in ["macos", "windows"] {
        let native = project
            .doctor(serde_json::from_value(json!({"target":target,"backend":"native"})).unwrap())
            .unwrap();
        assert!(
            findings(&native)
                .iter()
                .all(|f| f["code"] != "native_capability"),
            "{native}"
        );
    }
    for target in ["android", "ios"] {
        let native = project
            .doctor(serde_json::from_value(json!({"target":target,"backend":"native"})).unwrap())
            .unwrap();
        let finding = findings(&native)
            .iter()
            .find(|f| f["code"] == "native_capability")
            .unwrap();
        assert_eq!(finding["component"], "engine.input_map@1");
        assert_eq!(finding["entity"], ENTITY);
        assert_eq!(native["passed"], false);
    }
}

#[test]
fn missing_and_stale_builds_never_fall_back_or_publish_build_state() {
    for stale in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("game")).unwrap();
        fs::create_dir_all(root.join("sdk/crates")).unwrap();
        fs::create_dir_all(root.join("sdk/web")).unwrap();
        write(
            root,
            "main.scene.json",
            &scene(json!({"custom.unknown@1":{}})),
        );
        fs::write(root.join("engine.toml"), "format_version = 1\nname = \"Doctor fixture\"\nentry_scene = \"main.scene.json\"\ngame_crate = \"game\"\nengine_path = \"sdk\"\n").unwrap();
        if stale {
            fs::create_dir(root.join(".engine")).unwrap();
            write(
                root,
                ".engine/build-status.json",
                &json!({"status":"ready","profile":"dev","source_hash":"old","build_id":"old","native":"must-not-launch","web":"must-not-build"}),
            );
        }
        let before = fs::read(root.join(".engine/build-status.json")).ok();
        let report = check(&Project::open(root).unwrap());
        assert_eq!(report["passed"], false);
        assert_eq!(report["coverage"]["scenes"], "not_checked");
        assert!(
            findings(&report)
                .iter()
                .any(|f| f["code"] == "build_not_fresh"),
            "{report}"
        );
        assert!(
            !findings(&report)
                .iter()
                .any(|f| f["stage"] == "scene_validation")
        );
        assert_eq!(
            fs::read(root.join(".engine/build-status.json")).ok(),
            before
        );
        assert!(!root.join(".engine/target").exists());
        assert!(!root.join(".engine/build-status-dev.json").exists());
    }
}

#[test]
fn cli_mcp_and_http_share_failed_report_semantics() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("web")).unwrap();
    fs::write(
        root.join("bad.scene.json"),
        "{\"entities\":{},\"entities\":{}}",
    )
    .unwrap();
    let direct = check(&Project::open(root).unwrap());
    let expected = stable_findings(&direct);
    let output = Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["doctor", "--project"])
        .arg(root)
        .output()
        .unwrap();
    let cli: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(!output.status.success());
    assert_eq!(cli["ok"], true);
    assert_eq!(cli["result"]["passed"], false);
    assert_eq!(stable_findings(&cli["result"]), expected);
    let mut bridge = Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["project-operation", "--project"])
        .arg(root)
        .args(["--operation", "doctor"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    bridge.stdin.take().unwrap().write_all(b"{}").unwrap();
    let bridge_output = bridge.wait_with_output().unwrap();
    assert!(bridge_output.status.success());
    let bridge_report: Value = serde_json::from_slice(&bridge_output.stdout).unwrap();
    assert_eq!(stable_findings(&bridge_report["result"]), expected);
    let mut adapter = McpAdapter::new(root, &root.join("web")).unwrap();
    adapter.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
    adapter.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let mcp = adapter.handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"engine_doctor","arguments":{"request":{}}}})).unwrap();
    assert_eq!(
        stable_findings(&mcp["result"]["structuredContent"]["result"]),
        expected
    );
    let service = ProjectService::bind(root, &root.join("web"), 0).unwrap();
    let address = service.address();
    let worker = std::thread::spawn(move || service.serve_one(Duration::from_secs(5)).unwrap());
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(stream, "POST /api/doctor HTTP/1.0\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{{}}").unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(worker.join().unwrap());
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(headers.contains("200 OK"));
    let http: Value = serde_json::from_str(body).unwrap();
    assert_eq!(stable_findings(&http["result"]), expected);
}

#[test]
fn pending_recovery_and_inventory_bounds_fail_without_mutation() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "valid.scene.json", &scene(json!({})));
    fs::create_dir_all(root.join(".engine/transactions")).unwrap();
    let pending = root.join(".engine/transactions/pending.json");
    fs::write(&pending, b"unrecovered decision").unwrap();
    let project = Project::open(root).unwrap();
    let result = check(&project);
    assert_eq!(result["passed"], false);
    assert!(
        findings(&result)
            .iter()
            .any(|f| f["code"] == "pending_recovery")
    );
    assert_eq!(fs::read(&pending).unwrap(), b"unrecovered decision");
    fs::remove_file(pending).unwrap();
    for i in 0..64 {
        write(root, &format!("extra-{i}.scene.json"), &scene(json!({})));
    }
    let result = check(&project);
    assert_eq!(result["passed"], false);
    assert!(
        findings(&result)
            .iter()
            .any(|f| f["code"] == "doctor_scene_limit")
    );
}

#[test]
fn clean_content_cli_exit_matches_report_and_doctor_is_discoverable() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "valid.scene.json", &scene(json!({})));
    let output = Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["doctor", "--project"])
        .arg(dir.path())
        .output()
        .unwrap();
    let response: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(response["ok"], true);
    assert!(content_findings(&response["result"]).is_empty());
    assert_eq!(
        output.status.success(),
        response["result"]["passed"] == true
    );
    let project = Project::open(dir.path()).unwrap();
    let discovery = project
        .discover(
            serde_json::from_value(json!({"operation":"get","kind":"operation","name":"doctor"}))
                .unwrap(),
        )
        .unwrap();
    assert!(discovery.to_string().contains("ios_platform"));
}

#[test]
fn native_audio_duration_is_reported_without_startup_or_devices() {
    fn audio_application() -> Result<EngineBuilder, String> {
        let mut builder = application()?;
        builder.add_plugin(engine_features::FeaturesPlugin)?;
        Ok(builder)
    }
    std::thread::spawn(|| {
        engine_runtime::install_application(audio_application).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open(dir.path()).unwrap();
        let mut bytes = b"RIFF".to_vec();
        bytes.extend(16036_u32.to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend(16_u32.to_le_bytes());
        bytes.extend(1_u16.to_le_bytes());
        bytes.extend(1_u16.to_le_bytes());
        bytes.extend(8000_u32.to_le_bytes());
        bytes.extend(16000_u32.to_le_bytes());
        bytes.extend(2_u16.to_le_bytes());
        bytes.extend(16_u16.to_le_bytes());
        bytes.extend(b"data");
        bytes.extend(16000_u32.to_le_bytes());
        bytes.extend(vec![0; 16000]);
        let asset = project.import_asset(&bytes).unwrap()["asset_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let mut source =
            scene(json!({"engine.audio_source@1":{"asset":asset,"duration_ticks":61}}));
        write(dir.path(), "sound.scene.json", &source);
        let request =
            || serde_json::from_value(json!({"target":"macos","backend":"native"})).unwrap();
        let report = project.doctor(request()).unwrap();
        let finding = findings(&report)
            .iter()
            .find(|finding| finding["code"] == "native_audio_duration")
            .expect("duration finding");
        assert_eq!(finding["entity"], ENTITY);
        assert_eq!(finding["component"], "engine.audio_source@1");
        assert_eq!(finding["details"]["actual"], 61);
        source["entities"][ENTITY]["components"]["engine.audio_source@1"]["duration_ticks"] =
            json!(60);
        write(dir.path(), "sound.scene.json", &source);
        assert!(content_findings(&project.doctor(request()).unwrap()).is_empty());
        assert!(!dir.path().join("target").exists());
    })
    .join()
    .unwrap();
}
