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
fn uncached_fixture() -> TempDir {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("main.scene.json"),json!({"schema_version":1,"id":"10000000-0000-4000-8000-000000000001","label":"Debug fixture","entities":{}}).to_string()).unwrap();
    root
}

fn fixture() -> TempDir {
    let root = uncached_fixture();
    // Simultaneous first launches of large, newly copied binaries can stall
    // before main on macOS. Exercise the verified cache-hit path in these
    // tests. The durable session test below still creates a real cold pin.
    #[cfg(target_os = "macos")]
    {
        static HASH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        let original = std::path::Path::new(env!("CARGO_BIN_EXE_engine"));
        let hash = HASH.get_or_init(|| engine_cli::store::file_digest(original).unwrap());
        let directory = root.path().join(".engine/debug/bin");
        fs::create_dir_all(&directory).unwrap();
        // Read-only fixture. Never overwrite a link to Cargo's executable.
        if let Err(error) = fs::hard_link(original, directory.join(hash)) {
            // A separate TMPDIR volume must use the regular copy path.
            assert_eq!(error.kind(), std::io::ErrorKind::CrossesDevices);
        }
    }
    root
}
fn uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}
fn start(root: &std::path::Path) -> Value {
    let reply = call(
        root,
        json!({"operation":"start","timeout_ms":10000,"request_id":uuid(),"path":"main.scene.json"}),
    );
    assert_eq!(reply["ok"], true, "{reply}");
    reply["result"].clone()
}
fn control(start: &Value, tick: u64, generation: u64) -> Value {
    json!({"session_id":start["identity"]["session_id"],"token":start["control_token"],"expected_tick":tick,"generation":generation,"request_id":uuid()})
}

#[test]
fn start_rejects_a_damaged_cached_worker_before_launch() {
    let root = uncached_fixture();
    let directory = root.path().join(".engine/debug/bin");
    fs::create_dir_all(&directory).unwrap();
    let original = std::path::Path::new(env!("CARGO_BIN_EXE_engine"));
    let pinned = directory.join(engine_cli::store::file_digest(original).unwrap());
    engine_cli::store::atomic_write_new(&pinned, b"partial copy").unwrap();
    let reply = call(
        root.path(),
        json!({"operation":"start","timeout_ms":10000,"request_id":uuid(),"path":"main.scene.json"}),
    );
    assert_eq!(reply["error"]["code"], "debug_build_changed", "{reply}");
    assert_eq!(fs::read(pinned).unwrap(), b"partial copy");
    assert_eq!(
        fs::read_dir(root.path().join(".engine/debug/sessions"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn durable_steps_retry_once_restore_invalidates_guards_and_replay_matches() {
    let root = uncached_fixture();
    let initial = start(root.path());
    let id = initial["identity"]["session_id"].clone();
    let step =
        json!({"operation":"step","timeout_ms":10000,"control":control(&initial,0,0),"ticks":3});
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
    let replay = call(
        root.path(),
        json!({"operation":"replay","timeout_ms":10000,"session_id":id}),
    );
    assert_eq!(replay["result"]["passed"], true, "{replay}");
    let restored = call(
        root.path(),
        json!({"operation":"restore","control":control(&initial,3,0),"name":"initial"}),
    );
    assert_eq!(restored["result"]["identity"]["generation"], 1);
    let stale = call(
        root.path(),
        json!({"operation":"step","timeout_ms":10000,"control":control(&initial,0,0),"ticks":1}),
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
        json!({"operation":"step","timeout_ms":10000,"control":control(&initial,0,0),"ticks":10,"assertions":[{"path":"/tick","op":"lte","value":2}],"watch":["/tick"]}),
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
            json!({"operation":"step","timeout_ms":10000,"control":wrong,"ticks":1})
        )["error"]["code"],
        "debug_controller"
    );
    assert_eq!(
        call(
            root.path(),
            json!({"operation":"step","timeout_ms":10000,"control":control(&a,0,0),"ticks":2})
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
        "system_watch_catalog",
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
        json!({"operation":"step","timeout_ms":10000,"control":control(&initial,0,0),"ticks":1}),
    );
    assert_eq!(result["result"]["identity"]["tick"], 1, "{result}");
    let historical_watch = call(
        root.path(),
        json!({
            "operation":"step","timeout_ms":10000,"control":control(&initial,1,0),"ticks":1,
            "system_watch":{"selectors":[{"kind":"component","entity":"10000000-0000-4000-8000-000000000002","component":"engine.transform3d@1"}]}
        }),
    );
    assert_eq!(
        historical_watch["error"]["code"],
        "system_watch_unavailable"
    );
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
        json!({"operation":"start","timeout_ms":10000,"mode":"session","request_id":uuid(),"path":"main.scene.json"}),
    );
    assert_eq!(reply["ok"], true, "{reply}");
    let initial = &reply["result"];
    assert_eq!(initial["identity"]["scene_revision_count"], 2);
    let result = call(
        root.path(),
        json!({"operation":"step","timeout_ms":10000,"control":control(initial,0,0),"ticks":2}),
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
        call(
            root.path(),
            json!({"operation":"replay","timeout_ms":10000,"session_id":id})
        )["result"]["passed"],
        true
    );
}

#[test]
fn stale_application_admission_never_builds_or_refreshes_publication_metadata() {
    let directory = uncached_fixture();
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
        json!({"operation":"start","timeout_ms":10000,"mode":"session","request_id":uuid(),"path":"main.scene.json"}),
    );
    assert_eq!(
        response["error"]["code"], "debug_build_required",
        "{response}"
    );
    assert_eq!(fs::read(status).unwrap(), bytes);
    assert!(!root.join(".engine/target").exists());
    assert!(!root.join(".engine/build-status-dev.json").exists());
}

#[test]
fn system_watch_is_opt_in_guarded_and_preserves_complete_checkpoint_and_replay() {
    let root = fixture();
    let plain = start(root.path());
    let watched = start(root.path());
    let config = json!({"selectors":[{"kind":"component","entity":"10000000-0000-4000-8000-000000000002","component":"engine.transform3d@1","pointer":"/translation/0"}]});
    let mut request = json!({"operation":"step","timeout_ms":10000,"control":control(&watched,0,0),"ticks":3,"system_watch":config});
    let observed = call(root.path(), request.clone());
    assert_eq!(observed["result"]["passed"], true, "{observed}");
    assert_eq!(call(root.path(), request.clone()), observed);
    request["system_watch"]["max_value_bytes"] = json!(1);
    assert_eq!(
        call(root.path(), request)["error"]["code"],
        "request_id_conflict"
    );
    let ordinary = call(
        root.path(),
        json!({"operation":"step","timeout_ms":10000,"control":control(&plain,0,0),"ticks":3}),
    );
    assert_eq!(ordinary["result"]["passed"], true, "{ordinary}");
    let mut bundles = Vec::new();
    for initial in [&plain, &watched] {
        let id = &initial["identity"]["session_id"];
        let artifact = call(root.path(), json!({"operation":"bundle","session_id":id}));
        let bundle: Value = serde_json::from_slice(
            &fs::read(artifact["result"]["artifact"].as_str().unwrap()).unwrap(),
        )
        .unwrap();
        bundles.push(bundle);
        assert_eq!(
            call(
                root.path(),
                json!({"operation":"replay","timeout_ms":10000,"session_id":id})
            )["result"]["passed"],
            true
        );
    }
    for field in ["checkpoint", "snapshot", "tick_hashes", "actions"] {
        assert_eq!(
            bundles[0][field], bundles[1][field],
            "complete {field} differs with tracing enabled"
        );
    }
    assert!(bundles[0]["trace"][0].get("system_watch").is_none());
    assert_eq!(
        bundles[1]["trace"][0]["system_watch"]["config"]["selectors"],
        config["selectors"]
    );
    let restored = call(
        root.path(),
        json!({"operation":"restore","control":control(&watched,3,0),"name":"initial"}),
    );
    assert_eq!(restored["result"]["identity"]["generation"], 1);
    let stale = call(
        root.path(),
        json!({"operation":"trace","session_id":watched["identity"]["session_id"],"generation":0}),
    );
    assert_eq!(stale["error"]["code"], "stale_observation");
    let trace = call(
        root.path(),
        json!({"operation":"trace","session_id":watched["identity"]["session_id"],"generation":1}),
    );
    assert!(trace["result"]["records"].as_array().unwrap().is_empty());
}

#[test]
fn invalid_system_watch_does_not_admit_or_execute_a_step() {
    let root = fixture();
    let initial = start(root.path());
    let mut request = json!({"operation":"step","timeout_ms":10000,"control":control(&initial,0,0),"ticks":1,"system_watch":{"selectors":[]}});
    let rejected = call(root.path(), request.clone());
    assert_eq!(
        rejected["error"]["code"], "invalid_system_watch",
        "{rejected}"
    );
    // A pre-admission rejection leaves the request ID available for reconsideration.
    request.as_object_mut().unwrap().remove("system_watch");
    let result = call(root.path(), request);
    assert_eq!(result["result"]["passed"], true, "{result}");
    let id = &initial["identity"]["session_id"];
    let invalid_registration = json!({"operation":"step","timeout_ms":10000,"control":control(&initial,1,0),"ticks":1,"system_watch":{"selectors":[{"kind":"resource","resource":"unregistered.value@1"}]}});
    let rejected = call(root.path(), invalid_registration);
    assert_eq!(
        rejected["error"]["code"], "invalid_system_watch",
        "{rejected}"
    );
    let status = call(root.path(), json!({"operation":"status","session_id":id}));
    assert_eq!(status["result"]["status"], "paused");
    assert_eq!(status["result"]["identity"], result["result"]["identity"]);
    let continued = call(
        root.path(),
        json!({"operation":"step","timeout_ms":10000,"control":control(&initial,1,0),"ticks":1}),
    );
    assert_eq!(continued["result"]["passed"], true, "{continued}");
}

#[test]
fn legacy_step_serialization_omits_absent_system_watch() {
    use engine_cli::debug::types::DebugRequest;
    let request = json!({"operation":"step","control":{"session_id":uuid(),"token":uuid(),"generation":0,"expected_tick":0,"request_id":uuid()},"ticks":1,"actions":[],"assertions":[],"watch":[],"timeout_ms":5000});
    let typed: DebugRequest = serde_json::from_value(request.clone()).unwrap();
    assert_eq!(serde_json::to_value(typed).unwrap(), request);
}

#[test]
fn trace_byte_pagination_drains_requested_nine_rows_without_skipping_and_keeps_generation_guard() {
    let root = fixture();
    let initial = start(root.path());
    let id = initial["identity"]["session_id"].as_str().unwrap();
    let path = root
        .path()
        .join(format!(".engine/debug/sessions/{id}.json"));
    let mut stored: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    // Retained diagnostic rows need not execute a game to exercise the public
    // reply budget. Their authoritative checkpoint remains the original tick 0.
    stored["trace"] = json!((1..=9).map(|tick| json!({"tick":tick,"systems":[{"system":"fixture.observation","events":["x".repeat(12_000)]}]})).collect::<Vec<_>>());
    fs::write(path, serde_json::to_vec(&stored).unwrap()).unwrap();
    let mut after_tick = Value::Null;
    let mut returned = Vec::new();
    let mut limited = false;
    loop {
        let page = call(
            root.path(),
            json!({"operation":"trace","session_id":id,"generation":0,"after_tick":after_tick,"limit":9}),
        );
        assert_eq!(page["ok"], true, "{page}");
        let result = &page["result"];
        limited |= result["page_limited"] == true;
        returned.extend(
            result["records"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["tick"].as_u64().unwrap()),
        );
        after_tick = result["next_after_tick"].clone();
        if result["has_more"] == false {
            break;
        }
        assert_eq!(after_tick.as_u64(), returned.last().copied());
    }
    assert!(limited);
    assert_eq!(returned, (1..=9).collect::<Vec<_>>());
    let restore = call(
        root.path(),
        json!({"operation":"restore","control":control(&initial,0,0),"name":"initial"}),
    );
    assert_eq!(restore["result"]["identity"]["generation"], 1);
    let stale = call(
        root.path(),
        json!({"operation":"trace","session_id":id,"generation":0,"after_tick":after_tick,"limit":9}),
    );
    assert_eq!(stale["error"]["code"], "stale_observation");
}
