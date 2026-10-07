use serde_json::{Value, json};
use std::{fs, process::Command};
use tempfile::TempDir;
fn call(root: &std::path::Path, request: Value) -> Value {
    let path = root.join("request.json");
    fs::write(&path, request.to_string()).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_engine"))
        .args(["debug", "--project"])
        .arg(root)
        .arg("--request")
        .arg(path)
        .output()
        .unwrap();
    serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)))
}
fn fixture() -> TempDir {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("main.scene.json"),json!({"schema_version":1,"id":"10000000-0000-4000-8000-000000000001","label":"Debug fixture","entities":{}}).to_string()).unwrap();
    root
}
fn uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}
fn start(root: &std::path::Path) -> Value {
    let reply = call(
        root,
        json!({"operation":"start","request_id":uuid(),"path":"main.scene.json"}),
    );
    assert_eq!(reply["ok"], true, "{reply}");
    reply["result"].clone()
}
fn control(start: &Value, tick: u64, generation: u64) -> Value {
    json!({"session_id":start["identity"]["session_id"],"token":start["control_token"],"expected_tick":tick,"generation":generation,"request_id":uuid()})
}
#[test]
fn durable_steps_retry_once_restore_invalidates_guards_and_replay_matches() {
    let root = fixture();
    let initial = start(root.path());
    let id = initial["identity"]["session_id"].clone();
    let step = json!({"operation":"step","control":control(&initial,0,0),"ticks":3});
    let result = call(root.path(), step.clone());
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["result"]["identity"]["tick"], 3);
    assert_eq!(call(root.path(), step.clone()), result);
    let mut changed = step;
    changed["ticks"] = json!(4);
    assert_eq!(
        call(root.path(), changed)["error"]["code"],
        "request_id_conflict"
    );
    let replay = call(root.path(), json!({"operation":"replay","session_id":id}));
    assert_eq!(replay["result"]["passed"], true, "{replay}");
    let restored = call(
        root.path(),
        json!({"operation":"restore","control":control(&initial,3,0),"name":"initial"}),
    );
    assert_eq!(restored["result"]["identity"]["generation"], 1);
    let stale = call(
        root.path(),
        json!({"operation":"step","control":control(&initial,0,0),"ticks":1}),
    );
    assert_eq!(stale["error"]["code"], "stale_control");
    let query = call(
        root.path(),
        json!({"operation":"query","session_id":id,"generation":0,"tick":0}),
    );
    assert_eq!(query["error"]["code"], "stale_observation");
    let query = call(
        root.path(),
        json!({"operation":"query","session_id":id,"generation":1,"tick":0,"paths":["/tick"]}),
    );
    assert_eq!(query["result"]["fields"][0]["value"], 0);
}
#[test]
fn assertions_stop_at_first_failure_and_bundle_keeps_original_scene() {
    let root = fixture();
    let initial = start(root.path());
    let id = initial["identity"]["session_id"].clone();
    let result = call(
        root.path(),
        json!({"operation":"step","control":control(&initial,0,0),"ticks":10,"assertions":[{"path":"/tick","op":"lte","value":2}],"watch":["/tick"]}),
    );
    assert_eq!(result["result"]["passed"], false, "{result}");
    assert_eq!(result["result"]["last_failure"]["first_failing_tick"], 3);
    assert_eq!(result["result"]["identity"]["tick"], 3);
    fs::write(
        root.path().join("main.scene.json"),
        "broken source after session began",
    )
    .unwrap();
    let trace = call(
        root.path(),
        json!({"operation":"trace","session_id":id,"generation":0,"limit":3}),
    );
    assert_eq!(trace["result"]["records"].as_array().unwrap().len(), 3);
    let bundle = call(root.path(), json!({"operation":"bundle","session_id":id}));
    let file = bundle["result"]["artifact"].as_str().unwrap();
    let bytes = fs::read(file).unwrap();
    let bundle: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(bundle["scene"]["label"], "Debug fixture");
    assert_eq!(bundle["checkpoint"]["tick"], 3);
    assert_eq!(bundle["capture_status"], "not_captured");
}
#[test]
fn controller_and_session_isolation_are_enforced() {
    let root = fixture();
    let a = start(root.path());
    let b = start(root.path());
    let mut wrong = control(&a, 0, 0);
    wrong["session_id"] = b["identity"]["session_id"].clone();
    assert_eq!(
        call(
            root.path(),
            json!({"operation":"step","control":wrong,"ticks":1})
        )["error"]["code"],
        "debug_controller"
    );
    assert_eq!(
        call(
            root.path(),
            json!({"operation":"step","control":control(&a,0,0),"ticks":2})
        )["result"]["identity"]["tick"],
        2
    );
    assert_eq!(
        call(
            root.path(),
            json!({"operation":"status","session_id":b["identity"]["session_id"]})
        )["result"]["identity"]["tick"],
        0
    );
}

#[test]
fn legacy_scene_request_digest_and_records_remain_readable() {
    use engine_cli::debug::types::DebugRequest;
    let request = json!({"operation":"start","request_id":uuid(),"path":"main.scene.json","seed":1,"timeout_ms":5000});
    let typed: DebugRequest = serde_json::from_value(request.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(&typed).unwrap(),
        request,
        "Default scene mode must not change old request digests"
    );
    let root = fixture();
    let initial = start(root.path());
    let id = initial["identity"]["session_id"].as_str().unwrap();
    let path = root
        .path()
        .join(format!(".engine/debug/sessions/{id}.json"));
    let mut stored: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for key in [
        "mode",
        "world",
        "session_save",
        "scene_revisions",
        "application_identity",
    ] {
        stored.as_object_mut().unwrap().remove(key);
    }
    for point in stored["points"].as_object_mut().unwrap().values_mut() {
        point.as_object_mut().unwrap().remove("session_save");
    }
    fs::write(path, serde_json::to_vec(&stored).unwrap()).unwrap();
    let status = call(root.path(), json!({"operation":"status","session_id":id}));
    assert_eq!(status["result"]["identity"]["mode"], "scene");
    let result = call(
        root.path(),
        json!({"operation":"step","control":control(&initial,0,0),"ticks":1}),
    );
    assert_eq!(result["result"]["identity"]["tick"], 1, "{result}");
}

#[test]
fn generic_campaign_start_pins_all_sources_and_queries_complete_session() {
    let root = fixture();
    let hub = "10000000-0000-4000-8000-000000000001";
    let level = "10000000-0000-4000-8000-000000000002";
    let meta = "10000000-0000-4000-8000-000000000003";
    fs::write(root.path().join("main.scene.json"), json!({
        "schema_version":1,"id":hub,"label":"World","entities":{
            meta:{"label":"Graph","parent":null,"components":{"engine.world@1":{
                "entry_scene":hub,"scenes":{hub:{"path":"main.scene.json"},level:{"path":"level.scene.json"}},
                "transitions":{"10000000-0000-4000-8000-000000000004":{"label":"Enter","from":hub,"to":level}}
            }}}
        }
    }).to_string()).unwrap();
    fs::write(
        root.path().join("level.scene.json"),
        json!({"schema_version":1,"id":level,"label":"Level","entities":{}}).to_string(),
    )
    .unwrap();
    let reply = call(
        root.path(),
        json!({"operation":"start","mode":"session","request_id":uuid(),"path":"main.scene.json"}),
    );
    assert_eq!(reply["ok"], true, "{reply}");
    let initial = &reply["result"];
    assert_eq!(initial["identity"]["scene_revision_count"], 2);
    let result = call(
        root.path(),
        json!({"operation":"step","control":control(initial,0,0),"ticks":2}),
    );
    assert_eq!(result["result"]["passed"], true, "{result}");
    let id = &initial["identity"]["session_id"];
    let query = call(
        root.path(),
        json!({"operation":"query","session_id":id,"generation":0,"tick":2,"paths":["/session_tick","/active/tick"]}),
    );
    assert_eq!(query["result"]["total_entities"], 1);
    assert_eq!(query["result"]["fields"][0]["value"], 2);
    assert_eq!(query["result"]["fields"][1]["value"], 2);
    assert_eq!(
        call(root.path(), json!({"operation":"replay","session_id":id}))["result"]["passed"],
        true
    );
}

#[test]
fn stale_application_admission_never_builds_or_refreshes_publication_metadata() {
    let directory = fixture();
    let root = directory.path();
    for path in ["game", "sdk/crates", "sdk/web", ".engine"] {
        fs::create_dir_all(root.join(path)).unwrap();
    }
    fs::write(root.join("engine.toml"), "format_version = 1\nname = \"stale\"\nentry_scene = \"main.scene.json\"\ngame_crate = \"game\"\nengine_path = \"sdk\"\n").unwrap();
    fs::write(
        root.join("game/changed.rs"),
        "// changed after publication\n",
    )
    .unwrap();
    let status = root.join(".engine/build-status.json");
    let bytes = serde_json::to_vec(&json!({
        "status":"ready","profile":"dev","source_hash":"old-source","build_id":"old-build",
        "native":"must-never-launch","web":"must-never-build"
    }))
    .unwrap();
    fs::write(&status, &bytes).unwrap();
    let response = call(
        root,
        json!({"operation":"start","mode":"session","request_id":uuid(),"path":"main.scene.json"}),
    );
    assert_eq!(
        response["error"]["code"], "debug_build_required",
        "{response}"
    );
    assert_eq!(fs::read(status).unwrap(), bytes);
    assert!(!root.join(".engine/target").exists());
    assert!(!root.join(".engine/build-status-dev.json").exists());
}
