//! One real mechanic across suggestion, watch, exploration, repair and retry.
use engine_cli::{
    CliError, mcp::McpAdapter, project::Project, service::ProjectService, set::SetRequest,
    verification::gameplay::Request,
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    process::Command,
    time::{Duration, Instant},
};

const PLAYER: &str = "baa00000-0000-4000-8000-000000000001";
const MAIN: &str = "main.scene.json";
const OTHER: &str = "other.scene.json";
const SCRIPT: &str = "engine.script@1";
const HP: &str = "/resources/engine.script_state@1/globals/hp";
const MAX_HP: &str = "/resources/engine.script_state@1/globals/max_hp";
const BROKEN: &str = r#"if tick() == 0 {
  game_set("max_hp", 3);
  game_set("hp", 3);
}
if input_down("move_up") {
  game_add("hp", -2);
}
"#;

fn fixture() -> (tempfile::TempDir, Project) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let scene = json!({"schema_version":1,"id":"baa00000-0000-4000-8000-000000000000",
        "label":"Damage","entities":{PLAYER:{"label":"Player","parent":null,"components":{
        "engine.transform3d@1":engine_core::Transform::default(),
        "engine.input_map@1":{"bindings":[{"action":"move_up","kind":"keyboard","code":"KeyW","value":1.0}]},
        "engine.camera2d@1":{"height":12},
        SCRIPT:{"source":BROKEN,"enabled":true,"params":{},"fuel_limit":2000}
    }}}});
    fs::write(root.join(MAIN), scene.to_string()).unwrap();
    fs::write(
        root.join(OTHER),
        json!({"schema_version":1,"id":"baa00000-0000-4000-8000-000000000002",
        "label":"Other","entities":{}})
        .to_string(),
    )
    .unwrap();
    fs::write(
        root.join("engine.toml"),
        r#"format_version = 1
name = "Damage"
runtime = "scripted"
entry_scene = "main.scene.json"
tests = ["one.json","other.json"]
"#,
    )
    .unwrap();
    fs::write(root.join("one.json"), one_hit().to_string()).unwrap();
    fs::write(
        root.join("other.json"),
        json!({"path":OTHER,"ticks":2,
        "assertions":[{"path":"/tick","op":"eq","value":2}]})
        .to_string(),
    )
    .unwrap();
    fs::create_dir(root.join("web")).unwrap();
    let project = Project::open(root).unwrap();
    (dir, project)
}

fn one_hit() -> Value {
    json!({"path":MAIN,"ticks":3,"seed":7,"checkpoint_at":1,
        "actions":[{"actions":{}},{"actions":{"move_up":1.0}}],
        "assertions":[{"path":HP,"op":"eq","value":1},{"path":HP,"op":"gte","value":0},
            {"path":HP,"op":"lte","other":MAX_HP}]})
}

fn check() -> Value {
    json!({"scenario":{"path":MAIN,"ticks":4,"seed":7,
        "invariants":[{"name":"alive_or_zero","from":1,"check":{"path":HP,"op":"gte","value":0}}],
        "assertions":[{"path":"/fault","op":"eq","value":null}]},
        "search":{"kind":"exhaustive","choices":[{"actions":{}},{"actions":{"move_up":1.0}}]}})
}

fn repair() -> Value {
    json!({"operation":"repair","check":check(),"target":{"entity":PLAYER,"component":SCRIPT,"pointer":"/source"}})
}

fn run(project: &Project, value: Value) -> Result<Value, CliError> {
    project.gameplay_loop(serde_json::from_value(value).unwrap())
}

fn publish(request: &Value, preview: &Value) -> Value {
    let mut request = request.clone();
    request["publish"] = json!({"preview_id":preview["preview_id"],"request_id":"fix-1"});
    request
}

fn edit(project: &Project, value: &str) {
    project
        .set_field(SetRequest {
            scene: Some(MAIN.to_string()),
            entity: PLAYER.into(),
            component: SCRIPT.into(),
            pointer: Some("/source".into()),
            value: json!(value),
            dry_run: false,
        })
        .unwrap();
}

#[test]
fn discovery_cross_checks_history_schema_and_tests_and_emits_usable_rules() {
    let (dir, p) = fixture();
    let before = fs::read(dir.path().join(MAIN)).unwrap();
    let request = json!({"operation":"suggest","scene":MAIN,"limit":32});
    let report = run(&p, request.clone()).unwrap();
    assert_eq!(report, run(&p, request).unwrap());
    assert_eq!(report["advisory"], true);
    assert_eq!(report["passed"], true);
    let suggestions = report["scenes"][0]["suggestions"].as_array().unwrap();
    let matches = |path: &str, op: &str| {
        suggestions.iter().find(|item| {
            let check = &item["invariant"]["check"];
            check["path"] == path && check["op"] == op
        })
    };
    let floor = matches(HP, "gte").unwrap();
    assert_eq!(floor["sources"], json!(["test"]));
    assert_eq!(floor["invariant"]["from"], 1);
    assert_eq!(floor["support"]["boundaries"], 3);
    assert!(
        matches(HP, "eq").is_none(),
        "a final goal is not a whole-tape invariant"
    );
    assert!(
        suggestions
            .iter()
            .any(|s| s["invariant"]["check"]["other"] == MAX_HP
                && s["sources"] == json!(["relationship", "test"]))
    );
    assert!(
        suggestions
            .iter()
            .any(|s| s["sources"] == json!(["history"]))
    );
    let camera = format!("/scene/entities/{PLAYER}/components/engine.camera2d@1/height");
    assert_eq!(
        matches(&camera, "lte").unwrap()["sources"],
        json!(["schema"])
    );
    let mut case = one_hit();
    case["invariants"] = Value::Array(suggestions.iter().map(|s| s["invariant"].clone()).collect());
    assert_eq!(
        p.scenario(serde_json::from_value(case).unwrap()).unwrap()["passed"],
        true
    );
    let mut search = check();
    search["scenario"]["invariants"] = json!([floor["invariant"]]);
    let result = run(
        &p,
        json!({"operation":"check","declared":false,"checks":[search]}),
    )
    .unwrap();
    assert_eq!(result["passed"], false);
    assert_eq!(
        result["cases"][0]["result"]["counterexample"]["input_boundary"],
        2
    );
    assert_eq!(fs::read(dir.path().join(MAIN)).unwrap(), before);
}

#[test]
fn discovery_respects_focus_and_makes_room_for_schema_and_history_in_short_lists() {
    let (_dir, p) = fixture();
    let camera = format!("/scene/entities/{PLAYER}/components/engine.camera2d@1/height");
    let focused = run(
        &p,
        json!({"operation":"suggest","scene":MAIN,"limit":1,"paths":[camera]}),
    )
    .unwrap();
    let scene = &focused["scenes"][0];
    assert_eq!(scene["analysis_limited"], true);
    assert_eq!(
        scene["suggestions"][0]["invariant"]["check"]["path"],
        camera
    );

    let short = run(&p, json!({"operation":"suggest","scene":MAIN,"limit":4})).unwrap();
    let rules = short["scenes"][0]["suggestions"].as_array().unwrap();
    assert_eq!(rules.len(), 4);
    for source in ["schema", "test", "history", "relationship"] {
        assert!(
            rules
                .iter()
                .any(|r| r["sources"].as_array().unwrap().contains(&json!(source))),
            "{source}: {rules:?}"
        );
    }

    let mut later = one_hit();
    later["invariants"] =
        json!([{"name":"already_enforced","from":1,"check":{"path":HP,"op":"gte","value":0}}]);
    let combined = run(
        &p,
        json!({"operation":"suggest","scene":MAIN,"scenarios":[later],"limit":32}),
    )
    .unwrap();
    assert!(
        !combined["scenes"][0]["suggestions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| { r["invariant"]["check"] == later["invariants"][0]["check"] })
    );
}

#[test]
fn discovery_vetoes_counterevidence_failing_histories_and_already_declared_rules() {
    let (dir, p) = fixture();
    let mut case = one_hit();
    case["invariants"] =
        json!([{"name":"known","from":1,"check":{"path":HP,"op":"lte","other":MAX_HP}}]);
    fs::write(dir.path().join("one.json"), case.to_string()).unwrap();
    let mut failed = one_hit();
    failed["actions"] = json!([{"actions":{"move_up":1.0},"hold":2}]);
    let report = run(
        &p,
        json!({"operation":"suggest","scene":MAIN,"scenarios":[failed]}),
    )
    .unwrap();
    assert_eq!(report["passed"], false);
    let scene = &report["scenes"][0];
    assert_eq!(scene["observed_boundaries"], 8);
    assert!(
        !scene["suggestions"].as_array().unwrap().iter().any(|s| {
            s["invariant"]["check"]["path"] == HP || s["sources"] == json!(["history"])
        })
    );
}

#[test]
fn autonomous_repair_is_scoped_retested_published_once_and_replayable() {
    let (dir, p) = fixture();
    let scene = dir.path().join(MAIN);
    let before = fs::read(&scene).unwrap();
    let test = fs::read(dir.path().join("one.json")).unwrap();
    let request = repair();
    let preview = run(&p, request.clone()).unwrap();
    assert_eq!(
        preview["status"], "verified_preview",
        "{}",
        preview["attempts"]
    );
    assert_eq!(preview["published"], false);
    assert_eq!(fs::read(&scene).unwrap(), before);
    assert_eq!(
        preview["original"]["counterexample"]["verified"]["replay_passed"],
        true
    );
    assert_eq!(preview["verification"]["regression_passed"], true);
    assert_eq!(preview["verification"]["verdict"], "bounded_safe");
    assert_eq!(
        preview["verification"]["declared"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(preview["verification"]["declared"][0]["continuation"], true);
    assert!(preview["after"].as_str().unwrap().contains("max("));
    let apply = publish(&request, &preview);
    let receipt = run(&p, apply.clone()).unwrap();
    assert_eq!(receipt["published"], true);
    let mut expected: Value = serde_json::from_slice(&before).unwrap();
    expected["entities"][PLAYER]["components"][SCRIPT]["source"] = preview["after"].clone();
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&scene).unwrap()).unwrap(),
        expected
    );
    assert_eq!(test, fs::read(dir.path().join("one.json")).unwrap());
    let retry = run(&p, apply.clone()).unwrap();
    assert_eq!(retry["receipt"], receipt["receipt"]);
    assert_eq!(retry["replayed"], true);
    let mut conflict = apply;
    conflict["max_attempts"] = json!(10);
    assert_eq!(run(&p, conflict).unwrap_err().code, "request_id_conflict");
    assert_eq!(
        run(&p, json!({"operation":"check","checks":[check()]})).unwrap()["passed"],
        true
    );
    assert_eq!(run(&p, request).unwrap()["status"], "no_failure");
    let regression = preview["original"]["counterexample"]["regression"].clone();
    assert_eq!(
        p.scenario(serde_json::from_value(regression).unwrap())
            .unwrap()["passed"],
        true
    );
}

#[test]
fn proposals_must_pass_more_than_the_reduced_input_and_cannot_disable_the_mechanic() {
    let (dir, p) = fixture();
    let before = fs::read(dir.path().join(MAIN)).unwrap();
    let mut req = repair();
    let overfit = BROKEN.replace("hp\", 3);", "hp\", 5);");
    let disabled = BROKEN.replace("game_add(\"hp\", -2);", "");
    req["proposals"] = json!(["if {", overfit, disabled]);
    req["max_attempts"] = json!(3);
    let result = run(&p, req.clone()).unwrap();
    assert_eq!(result["status"], "unresolved");
    let attempts = &result["attempts"];
    assert_eq!(attempts[0]["stage"], "validation", "{attempts}");
    assert_eq!(attempts[1]["stage"], "search", "{attempts}");
    assert_eq!(attempts[1]["evidence"]["verdict"], "counterexample");
    assert_eq!(attempts[2]["stage"], "suite", "{attempts}");
    assert_eq!(attempts[2]["evidence"]["case"], "one.json");
    assert_eq!(fs::read(dir.path().join(MAIN)).unwrap(), before);
    req["max_attempts"] = json!(8);
    let next = run(&p, req).unwrap();
    assert_eq!(next["status"], "verified_preview", "{}", next["attempts"]);
    assert_eq!(next["published"], false);
}

#[test]
fn repair_rejects_a_late_script_failure_even_if_the_authored_final_assertions_pass() {
    let (dir, p) = fixture();
    let mut longer = one_hit();
    longer["ticks"] = json!(6);
    fs::write(dir.path().join("one.json"), longer.to_string()).unwrap();
    let mut request = repair();
    request["max_attempts"] = json!(1);
    let first = run(&p, request.clone()).unwrap();
    assert_eq!(first["status"], "verified_preview", "{first}");
    assert_eq!(first["attempts"][0]["origin"], "bounded_update");
    // The search ends after four inputs. This VM error occurs at input five,
    // and its receipt has already been cleared by the final assertion at six.
    let mut buggy = first["after"].as_str().unwrap().to_owned();
    buggy.push_str("if tick() == 4 { let i = 0; while true { i += 1; } }\n");
    request["proposals"] = json!([buggy]);
    let rejected = run(&p, request).unwrap();
    assert_eq!(rejected["status"], "unresolved", "{rejected}");
    let evidence = &rejected["attempts"][0]["evidence"];
    assert_eq!(evidence["stage"], "suite");
    assert_eq!(evidence["case"], "one.json");
    let error = &evidence["failure"]["fault"]["script_error"];
    assert_eq!(error["input_boundary"], 5);
    assert_eq!(error["code"], "script_fuel_exhausted");
    edit(&p, &buggy);
    assert_eq!(
        run(&p, json!({"operation":"check","probes":0})).unwrap()["passed"],
        true
    );
    let discovery = run(&p, json!({"operation":"suggest","scene":MAIN})).unwrap();
    assert_eq!(discovery["passed"], false);
    let scene = &discovery["scenes"][0];
    assert_eq!(scene["histories"][0]["boundaries"], 7);
    assert_eq!(scene["histories"][0]["script_error"], *error);
    assert_eq!(scene["suggestions"], json!([]));
}

#[test]
fn numeric_field_repairs_come_from_the_failed_assertion_and_respect_schema() {
    let (_dir, p) = fixture();
    let height = format!("/scene/entities/{PLAYER}/components/engine.camera2d@1/height");
    let request = json!({"operation":"repair","target":{"entity":PLAYER,"component":"engine.camera2d@1","pointer":"/height"},
        "check":{"scenario":{"path":MAIN,"ticks":2,"assertions":[{"path":height,"op":"eq","value":18}]}},
        "proposals":[-80]});
    let preview = run(&p, request).unwrap();
    assert_eq!(preview["status"], "verified_preview", "{preview}");
    assert_eq!(preview["attempts"][0]["stage"], "validation");
    assert_eq!(preview["attempts"][1]["origin"], "numeric");
    assert_eq!(preview["after"], 18);
}

#[test]
fn direct_numeric_repair_writes_the_literal_despite_snapshot_rounding() {
    let (dir, p) = fixture();
    let path = dir.path().join(MAIN);
    let mut scene: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let kind = "engine.transform3d@1";
    scene["entities"][PLAYER]["components"][kind]["translation"][0] = json!(4.2);
    fs::write(&path, scene.to_string()).unwrap();
    let pointer = format!("/scene/entities/{PLAYER}/components/{kind}/translation/0");
    let request = json!({"operation":"repair","max_attempts":1,
        "target":{"entity":PLAYER,"component":kind,"pointer":"/translation/0"},
        "check":{"scenario":{"path":MAIN,"ticks":1,"assertions":[{"path":pointer,"op":"eq","value":5}]}}});
    let preview = run(&p, request.clone()).unwrap();
    assert_eq!(preview["status"], "verified_preview", "{preview}");
    assert_eq!(preview["before"], json!(4.2));
    assert_eq!(
        preview["original"]["counterexample"]["detail"]["assertion"]["actual"],
        json!(4.2_f32 as f64)
    );
    assert_eq!(preview["after"], json!(5));
    assert_eq!(
        run(&p, publish(&request, &preview)).unwrap()["published"],
        true
    );
    scene["entities"][PLAYER]["components"][kind]["translation"][0] = json!(5);
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap(),
        scene
    );
}

#[test]
fn stale_preview_pending_recovery_and_inconclusive_budget_never_write() {
    let (dir, p) = fixture();
    let root = dir.path();
    let original = fs::read(root.join(MAIN)).unwrap();
    let request = repair();
    let preview = run(&p, request.clone()).unwrap();
    let apply = publish(&request, &preview);
    let mut different = apply.clone();
    different["max_attempts"] = json!(15);
    assert_eq!(run(&p, different).unwrap_err().code, "stale_repair");
    let path = root.join("other.json");
    let test = fs::read_to_string(&path).unwrap();
    fs::write(&path, format!("{test}\n")).unwrap();
    assert_eq!(run(&p, apply.clone()).unwrap_err().code, "stale_repair");
    fs::write(&path, test).unwrap();
    let scene = root.join(OTHER);
    let old = fs::read_to_string(&scene).unwrap();
    fs::write(&scene, format!(" {old}")).unwrap();
    assert_eq!(run(&p, apply.clone()).unwrap_err().code, "stale_repair");
    let mut limited = repair();
    limited["check"]["limits"] = json!({"max_states":1});
    let result = run(&p, limited).unwrap();
    assert_eq!(result["status"], "inconclusive");
    assert_eq!(result["passed"], false);
    assert!(result["preview_id"].is_null());
    let pending = root.join(".engine/transactions/pending.json");
    fs::create_dir_all(pending.parent().unwrap()).unwrap();
    fs::write(&pending, b"uncertain").unwrap();
    for req in [
        request,
        json!({"operation":"check"}),
        json!({"operation":"suggest"}),
    ] {
        assert_eq!(run(&p, req).unwrap_err().code, "pending_recovery");
    }
    assert_eq!(run(&p, apply).unwrap_err().code, "transaction_corrupt");
    assert_eq!(fs::read(&pending).unwrap(), b"uncertain");
    assert_eq!(fs::read(root.join(MAIN)).unwrap(), original);
}

fn wait_until(p: &Project, condition: impl Fn(&Value) -> bool) -> Value {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        let state = run(p, json!({"operation":"status"})).unwrap();
        if state["checking"] == false && condition(&state) {
            return state;
        }
        assert!(
            state["running"] == true && Instant::now() < end,
            "watch status {state}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn watch_picks_up_real_agent_edits_skips_unrelated_work_and_preserves_unresolved_failures() {
    let (dir, p) = fixture();
    let watch = json!({"operation":"watch","interval_ms":100,"plan":{"probes":0}});
    assert_eq!(run(&p, watch.clone()).unwrap()["running"], true);
    assert_eq!(run(&p.clone(), watch).unwrap_err().code, "watch_active");
    let other = Project::open(dir.path()).unwrap();
    assert_eq!(
        run(&other, json!({"operation":"status"})).unwrap()["running"],
        false
    );
    let initial = wait_until(&p, |s| s["polls"].as_u64().unwrap_or_default() >= 2);
    assert_eq!(initial["passed"], true, "{initial}");
    assert_eq!(initial["runs"], 1);
    assert_eq!(initial["latest"]["executed"], 2);
    edit(&other, &BROKEN.replace("-2", "-3"));
    let broken = wait_until(&p, |s| s["runs"] == 2);
    assert_eq!(broken["passed"], false);
    assert_eq!(broken["latest"]["executed"], 1);
    assert_eq!(
        broken["latest"]["cases"][0]["result"]["counterexample"]["verified"]["regression_failed"],
        true
    );
    let path = dir.path().join(OTHER);
    let source = fs::read_to_string(&path).unwrap();
    // Publish whole bytes: a poll that saw a half-written scene would rightly
    // discard its baseline and run both cases.
    engine_cli_core::atomic_write(&path, source.replace("Other", "Other2").as_bytes()).unwrap();
    let unrelated = wait_until(&p, |s| s["runs"] == 3);
    assert_eq!(unrelated["latest"]["executed"], 1);
    assert_eq!(unrelated["latest"]["cases"][0]["status"], "unchanged");
    assert_eq!(
        unrelated["latest"]["cases"][0]["result"],
        broken["latest"]["cases"][0]["result"]
    );
    assert_eq!(unrelated["passed"], false);
    edit(&other, BROKEN);
    let fixed = wait_until(&p, |s| s["runs"] == 4);
    assert_eq!(fixed["passed"], true);
    fs::write(&path, "{").unwrap();
    let error = wait_until(&p, |s| s["latest"]["error"].is_object());
    assert_eq!(error["passed"], false);
    fs::write(&path, source).unwrap();
    let restored = wait_until(&p, |s| s["runs"] == 5);
    assert_eq!(restored["latest"]["executed"], 2);
    assert_eq!(restored["passed"], true);
    assert_eq!(
        run(&p, json!({"operation":"stop"})).unwrap()["stopped"],
        true
    );
    assert_eq!(
        run(&p, json!({"operation":"stop"})).unwrap()["stopped"],
        false
    );
}

#[test]
fn generated_probes_keep_only_time_local_expectations_and_are_reproducible() {
    let (dir, p) = fixture();
    let mut case = one_hit();
    case["ticks"] = json!(12);
    case["invariants"] = check()["scenario"]["invariants"].clone();
    fs::write(dir.path().join("one.json"), case.to_string()).unwrap();
    let report = run(&p, json!({"operation":"check"})).unwrap();
    assert_eq!(report["executed"], 3);
    assert_eq!(report["status"], "findings");
    assert_eq!(report["summary"]["declared_failed"], 0);
    assert_eq!(
        report["summary"]["probe_findings"],
        json!(["probe/one.json"])
    );
    assert_eq!(report["cases"][0]["result"]["passed"], true);
    let probe = &report["cases"][1];
    assert_eq!(probe["id"], "probe/one.json");
    assert_eq!(probe["result"]["verdict"], "counterexample", "{probe}");
    assert_eq!(
        probe["result"]["check"]["scenario"]["assertions"][0]["path"],
        "/fault"
    );
    assert_eq!(report, run(&p, json!({"operation":"check"})).unwrap());
    let plain = run(&p, json!({"operation":"check","probes":0})).unwrap();
    assert_eq!(plain["executed"], 2);
    assert_eq!(plain["passed"], true);
}

fn mcp_call(adapter: &mut McpAdapter, name: &str, request: Value) -> Value {
    let reply = adapter
        .handle(json!({"jsonrpc":"2.0","id":3,"method":"tools/call",
        "params":{"name":name,"arguments":{"request":request}}}))
        .unwrap();
    assert!(reply["result"]["structuredContent"].is_object(), "{reply}");
    reply["result"]["structuredContent"].clone()
}

fn http(service: &ProjectService, req: &Value) -> (u16, Value) {
    let address = service.address();
    let body = serde_json::to_vec(req).unwrap();
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    write!(stream,"POST /api/loop HTTP/1.0\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",body.len()).unwrap();
    stream.write_all(&body).unwrap();
    let receiver = std::thread::spawn(move || {
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    });
    assert!(service.serve_one(Duration::from_secs(5)).unwrap());
    let response = receiver.join().unwrap();
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    (
        headers.split_whitespace().nth(1).unwrap().parse().unwrap(),
        serde_json::from_str(body).unwrap(),
    )
}

#[test]
fn mcp_http_and_project_share_evidence_and_keep_watcher_lifetimes_separate() {
    let (dir, p) = fixture();
    let root = dir.path();
    let web = root.join("web");
    let service = ProjectService::bind(root, &web, 0).unwrap();
    let mut adapter = McpAdapter::new(root, &web).unwrap();
    adapter.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize",
        "params":{"protocolVersion":"2025-11-25"}}));
    adapter.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let request = json!({"operation":"suggest","scene":MAIN});
    let expected = json!({"ok":true,"result":run(&p,request.clone()).unwrap()});
    assert_eq!(http(&service, &request), (200, expected.clone()));
    assert_eq!(mcp_call(&mut adapter, "engine_loop", request), expected);
    let req = json!({"operation":"watch","interval_ms":60000});
    assert_eq!(
        mcp_call(&mut adapter, "kiln_loop", req.clone())["result"]["running"],
        true
    );
    assert_eq!(
        http(&service, &json!({"operation":"status"})).1["result"]["running"],
        false
    );
    assert_eq!(http(&service, &req).0, 200);
    assert_eq!(http(&service, &req).0, 409);
    let stop = json!({"operation":"stop"});
    assert_eq!(
        mcp_call(&mut adapter, "engine_loop", stop.clone())["result"]["stopped"],
        true
    );
    assert_eq!(http(&service, &stop).1["result"]["stopped"], true);
    let preview = mcp_call(&mut adapter, "kiln_loop", repair())["result"].clone();
    assert_eq!(preview["status"], "verified_preview");
    let apply = publish(&repair(), &preview);
    let (code, response) = http(&service, &apply);
    assert_eq!(code, 200, "{response}");
    assert_eq!(response["result"]["published"], true);
    assert_eq!(
        mcp_call(&mut adapter, "engine_loop", apply)["result"]["receipt"],
        response["result"]["receipt"]
    );
}

#[test]
fn cli_watch_streams_only_changes_and_failing_checks_exit_nonzero() {
    let (dir, _p) = fixture();
    let invoke = |req: &str, extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_kiln"))
            .args(["loop", "--project"])
            .arg(dir.path())
            .args(["--compact", "--request-json", req])
            .args(extra)
            .output()
            .unwrap()
    };
    let check = json!({"operation":"check","checks":[check()]});
    let output = invoke(&check.to_string(), &[]);
    assert_eq!(output.status.code(), Some(1));
    let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["ok"], true, "{envelope}");
    assert_eq!(envelope["result"]["status"], "failed");
    let watch = json!({"operation":"watch","interval_ms":100});
    let output = invoke(&watch.to_string(), &["--polls", "2"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let lines = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["result"]["event"], "verification");
    assert_eq!(lines[1]["result"]["runs"], 1);
    assert_eq!(lines[1]["result"]["polls"], 2);
    let duplicate = invoke(r#"{"operation":"check","operation":"suggest"}"#, &[]);
    assert!(!duplicate.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&duplicate.stdout).unwrap()["ok"],
        false
    );
}

#[test]
fn invalid_options_are_rejected_without_modifying_the_project() {
    let (dir, p) = fixture();
    let before = fs::read(dir.path().join(MAIN)).unwrap();
    for bad in [
        json!({"operation":"watch","interval_ms":1}),
        json!({"operation":"check","declared":false}),
        json!({"operation":"check","probes":9}),
        json!({"operation":"suggest","limit":0}),
        json!({"operation":"suggest","paths":["/a~2b"]}),
    ] {
        assert!(run(&p, bad).is_err());
    }
    for bad in [
        json!({"operation":"status","publish":true}),
        json!({"operation":"watch","plan":{"auto_apply":true}}),
        json!({"operation":"repair","check":check(),"target":{"entity":PLAYER,"component":SCRIPT,"pointer":"/source"},"write":true}),
    ] {
        assert!(serde_json::from_value::<Request>(bad).is_err());
    }
    let mut request = repair();
    request["target"]["entity"] = json!("Player");
    assert_eq!(run(&p, request).unwrap_err().code, "invalid_gameplay_loop");
    assert_eq!(before, fs::read(dir.path().join(MAIN)).unwrap());
}

#[test]
fn discovered_rule_can_drive_background_repair_after_an_edit_without_automatic_writes() {
    let (dir, p) = fixture();
    let fixed = BROKEN.replace(
        "game_add(\"hp\", -2);",
        "game_set(\"hp\", max(0, game_get(\"hp\", 0) - 2));",
    );
    edit(&p, &fixed);
    let suggestions = run(&p, json!({"operation":"suggest","scene":MAIN})).unwrap();
    let rule = suggestions["scenes"][0]["suggestions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["invariant"]["check"] == json!({"path":HP,"op":"gte","value":0}))
        .unwrap()["invariant"]
        .clone();
    let mut search = check();
    search["scenario"]["invariants"] = json!([rule]);
    let target = repair()["target"].clone();
    run(
        &p,
        json!({"operation":"watch","interval_ms":100,
        "plan":{"checks":[search],"preview_repair":target}}),
    )
    .unwrap();
    let initial = wait_until(&p, |s| s["runs"] == 1);
    assert_eq!(initial["passed"], true);
    edit(&p, BROKEN);
    let broken = fs::read(dir.path().join(MAIN)).unwrap();
    let changed = wait_until(&p, |s| s["runs"].as_u64().unwrap_or_default() >= 2);
    assert_eq!(changed["passed"], false);
    let failing = &changed["latest"]["cases"][2]["result"];
    let preview = &failing["repair"];
    assert_eq!(preview["status"], "verified_preview", "{preview}");
    assert_eq!(preview["verification"]["verdict"], "bounded_safe");
    assert_eq!(fs::read(dir.path().join(MAIN)).unwrap(), broken);
    let apply = publish(
        &json!({"operation":"repair","check":failing["check"],"target":preview["target"]}),
        preview,
    );
    assert_eq!(run(&p, apply).unwrap()["published"], true);
    let passed = wait_until(&p, |s| s["passed"] == true);
    assert!(passed["latest"]["cases"][2]["result"]["repair"].is_null());
    assert_eq!(
        run(&p, json!({"operation":"stop"})).unwrap()["stopped"],
        true
    );
}

#[test]
fn repair_rechecks_world_members_from_the_candidate_not_the_live_scene() {
    let (dir, p) = fixture();
    let path = dir.path().join(MAIN);
    let mut scene: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let hub = scene["id"].as_str().unwrap().to_string();
    let other = "baa00000-0000-4000-8000-000000000002";
    scene["entities"]["baa00000-0000-4000-8000-000000000003"] = json!({
        "label":"World","parent":null,"components":{"engine.world@1":{
            "entry_scene":hub,"scenes":{hub.clone():{"path":MAIN},other:{"path":OTHER}},
            "transitions":{"baa00000-0000-4000-8000-000000000004":{"label":"Travel","from":hub,"to":other}}
        }}
    });
    fs::write(&path, scene.to_string()).unwrap();
    let height = format!("/scene/entities/{PLAYER}/components/engine.camera2d@1/height");
    let mut session = json!({"mode":"session","path":MAIN,"ticks":2,"checkpoint_at":1,
        "assertions":[{"path":format!("/active{height}"),"op":"eq","value":12}]});
    let test_file = dir.path().join("other.json");
    fs::write(&test_file, session.to_string()).unwrap();
    let checked = run(&p, json!({"operation":"check"})).unwrap();
    assert_eq!(checked["passed"], true, "{checked}");
    let request = json!({"operation":"repair","max_attempts":1,
        "target":{"entity":PLAYER,"component":"engine.camera2d@1","pointer":"/height"},
        "check":{"scenario":{"path":MAIN,"ticks":1,"assertions":[{"path":height,"op":"eq","value":18}]}}});
    let rejected = run(&p, request.clone()).unwrap();
    assert_eq!(rejected["attempts"][0]["stage"], "suite", "{rejected}");
    assert_eq!(rejected["attempts"][0]["evidence"]["case"], "other.json");
    session["assertions"][0]["value"] = json!(18);
    fs::write(&test_file, session.to_string()).unwrap();
    let preview = run(&p, request).unwrap();
    assert_eq!(preview["status"], "verified_preview", "{preview}");
    assert_eq!(preview["verification"]["declared"][1]["continuation"], true);
    assert_eq!(fs::read_to_string(&path).unwrap(), scene.to_string());
}

#[test]
fn watch_revalidates_content_even_when_the_scene_and_asset_ids_are_unchanged() {
    let (dir, p) = fixture();
    let texture = include_bytes!("../../../test-assets/particles/atlas.png");
    let asset = p.import_asset(texture).unwrap();
    p.set_field(SetRequest {
        scene: Some(MAIN.into()),
        entity: PLAYER.into(),
        component: "engine.sprite@1".into(),
        pointer: None,
        value: json!({"texture":asset["asset_id"],"orientation":"xy"}),
        dry_run: false,
    })
    .unwrap();
    let file = dir.path().join(asset["path"].as_str().unwrap());
    run(&p, json!({"operation":"watch","interval_ms":100})).unwrap();
    wait_until(&p, |s| s["passed"] == true);
    let mut damaged = texture.to_vec();
    damaged[0] ^= 1;
    fs::write(&file, damaged).unwrap();
    let status = wait_until(&p, |s| s["latest"]["error"]["code"] == "asset_corrupt");
    assert_eq!(status["passed"], false);
    fs::write(&file, texture).unwrap();
    let current = wait_until(&p, |s| s["passed"] == true);
    assert_eq!(current["latest"]["executed"], 2);
    assert_eq!(
        run(&p, json!({"operation":"stop"})).unwrap()["stopped"],
        true
    );
}

#[test]
fn only_a_write_retry_recovers_before_or_after_publication_and_never_clobbers_a_third_value() {
    for stage in ["before", "after", "other"] {
        let (dir, p) = fixture();
        let file = dir.path().join(MAIN);
        let before = fs::read(&file).unwrap();
        let request = repair();
        let preview = run(&p, request.clone()).unwrap();
        let apply = publish(&request, &preview);
        let published = run(&p, apply.clone()).unwrap();
        let after = fs::read(&file).unwrap();
        let id = published["receipt"]["transaction_id"].as_str().unwrap();
        let journal = dir.path().join(".engine/transactions");
        let index = journal
            .join("requests")
            .join(format!("{}.json", engine_cli::store::digest(b"fix-1")));
        let pending = journal.join("pending.json");
        fs::rename(&index, &pending).unwrap();
        if stage != "after" {
            fs::remove_file(journal.join(id).join("committed.json")).unwrap();
            fs::write(&file, &before).unwrap();
        }
        if stage == "other" {
            fs::write(&file, b"external change").unwrap();
        }
        assert_eq!(run(&p, request).unwrap_err().code, "pending_recovery");
        assert!(pending.exists());
        if stage == "other" {
            assert_eq!(
                run(&p, apply.clone()).unwrap_err().code,
                "reconciliation_required"
            );
            assert_eq!(fs::read(&file).unwrap(), b"external change");
            assert!(pending.exists());
            fs::write(&file, &before).unwrap();
        }
        let recovered = run(&p, apply).unwrap();
        assert_eq!(recovered["replayed"], true);
        assert_eq!(recovered["receipt"], published["receipt"]);
        assert_eq!(fs::read(&file).unwrap(), after);
        assert!(!pending.exists());
    }
}
