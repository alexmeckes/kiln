use engine_cli::{CliError, project::Project};
use serde_json::{Value, json};
use std::fs;

const SCORE: &str = "/resources/engine.script_state@1/globals/score";

fn fixture() -> (tempfile::TempDir, Project) {
    let dir = tempfile::tempdir().unwrap();
    let scene = json!({"schema_version":1,"id":"baa00000-0000-4000-8000-000000000000",
    "label":"Charge","entities":{"baa00000-0000-4000-8000-000000000001":{
        "label":"Player","parent":null,"components":{
            "engine.transform3d@1":engine_core::Transform::default(),
            "engine.input_map@1":{"bindings":[
                {"action":"move_up","kind":"keyboard","code":"KeyW","value":1.0},
                {"action":"move_down","kind":"keyboard","code":"KeyS","value":1.0}]},
            "engine.script@1":{"enabled":true,"fuel_limit":2000,"params":{},
              "source":r#"// @kiln-effects {"reads":["tick","input"],"writes":["globals"]}
if tick() == 0 { game_set("score", 0); }
if input_down("move_up") { game_add("score", 1); }"#}
        }
    }}});
    fs::write(
        dir.path().join("scene.json"),
        serde_json::to_vec(&scene).unwrap(),
    )
    .unwrap();
    fs::write(dir.path().join("engine.toml"),"format_version = 1\nname = \"Charge\"\nruntime = \"scripted\"\nentry_scene = \"scene.json\"\n").unwrap();
    let p = Project::open(dir.path()).unwrap();
    (dir, p)
}

fn scenario(project: &Project, value: Value) -> Result<Value, CliError> {
    project.scenario(serde_json::from_value(value).unwrap())
}
fn explore(project: &Project, value: Value) -> Result<Value, CliError> {
    project.explore(serde_json::from_value(value).unwrap())
}

fn case() -> Value {
    json!({"path":"scene.json","seed":7,"ticks":4,
        "invariants":[{"name":"below_two","from":1,"check":{"path":SCORE,"op":"lt","value":2}}],
        "assertions":[{"path":"/fault","op":"eq","value":null}]})
}
fn choices() -> Value {
    json!([{"actions":{}},{"actions":{"move_up":1.0}}])
}

#[test]
fn transient_failure_at_a_boundary_survives_compaction_and_save_restore() {
    let (_dir, project) = fixture();
    let mut req = case();
    req["checkpoint_at"] = json!(1);
    req["invariants"] = json!([
        {"name":"never_two","when":{"path":"/tick","op":"gte","value":1},
         "check":{"path":"/tick","op":"ne","value":2}},
        {"name":"optional","when":{"path":"/missing","op":"exists"},
         "check":{"path":"/missing","op":"eq","value":42}}
    ]);
    let full = scenario(&project, req.clone()).unwrap();
    assert_eq!(full["passed"], false);
    assert_eq!(full["continuation"]["passed"], true);
    assert_eq!(full["continuation"]["invariant_states_match"], true);
    assert_eq!(full["invariants"]["boundaries"], 5);
    assert_eq!(full["invariants"]["checks"], 4);
    assert_eq!(full["invariants"]["failures"], 1);
    assert_eq!(full["invariants"]["first_failure"]["input_boundary"], 2);
    assert_eq!(full["invariants"]["first_failure"]["tick"], 2);
    assert_eq!(
        full["invariants"]["state_trace_sha256"]
            .as_str()
            .unwrap()
            .len(),
        64
    );
    req["response"] = json!({"mode":"compact"});
    let compact = scenario(&project, req.clone()).unwrap();
    assert_eq!(compact["passed"], false);
    assert_eq!(compact["invariants"], full["invariants"]);
    assert_eq!(compact["continuation"]["invariant_states_match"], true);
    req["invariants"] = json!([]);
    let baseline = scenario(&project, req).unwrap();
    assert_eq!(baseline["passed"], true);
    assert_eq!(baseline["state_hash"], full["state_hash"]);
    assert!(baseline.get("invariants").is_none());
}

#[test]
fn guards_and_admission_fail_closed_even_at_boundary_zero() {
    let (_dir, project) = fixture();
    let mut req = case();
    req["ticks"] = json!(0);
    req["invariants"] = json!([{"name":"guard","when":{"path":"/missing","op":"eq","value":true},
        "check":{"path":"/tick","op":"eq","value":0}}]);
    let report = scenario(&project, req.clone()).unwrap();
    assert_eq!(report["passed"], false);
    assert_eq!(report["invariants"]["first_failure"]["phase"], "when");
    let found = explore(&project, json!({"scenario":req})).unwrap();
    assert_eq!(found["counterexample"]["input_boundary"], 0);
    assert_eq!(found["counterexample"]["replay"]["ticks"], 0);
    for rules in [
        json!([req["invariants"][0], req["invariants"][0]]),
        json!([{"name":"bad name","check":{"path":"/tick","op":"exists"}}]),
        case()["invariants"].clone(),
    ] {
        req["invariants"] = rules;
        assert_eq!(
            scenario(&project, req.clone()).unwrap_err().code,
            "invalid_invariant"
        );
    }
}

#[test]
fn breadth_first_finds_shortest_witness_and_round_trips_both_artifacts() {
    let (_dir, project) = fixture();
    let input = json!({"scenario":case(),"search":{"kind":"exhaustive","choices":choices()}});
    let result = explore(&project, input.clone()).unwrap();
    assert_eq!(result["verdict"], "counterexample", "{result}");
    let proof = &result["counterexample"];
    assert_eq!(proof["kind"], "invariant");
    assert_eq!(proof["input_boundary"], 2, "{proof}");
    assert_eq!(proof["detail"]["name"], "below_two");
    assert_eq!(proof["why"]["target_pointer"], SCORE);
    assert_eq!(proof["why"]["changed_at_tick"], 2);
    let success = scenario(&project, proof["replay"].clone()).unwrap();
    assert_eq!(success["passed"], true);
    assert_eq!(success["continuation"]["passed"], true);
    let failure = scenario(&project, proof["regression"].clone()).unwrap();
    assert_eq!(failure["passed"], false);
    assert_eq!(failure["invariants"]["first_failure"], proof["detail"]);
    assert!(proof["regression"].get("playtest").is_none());
    assert_eq!(result, explore(&project, input).unwrap());
}

#[test]
fn safe_bound_requires_complete_traversal_and_admits_all_actions_before_search() {
    let (_dir, project) = fixture();
    let mut req = json!({"scenario":case(),"search":{"kind":"exhaustive","choices":choices()}});
    req["scenario"]["invariants"][0]["check"]["value"] = json!(5);
    let safe = explore(&project, req.clone()).unwrap();
    assert_eq!(safe["verdict"], "bounded_safe", "{safe}");
    assert_eq!(safe["passed"], true);
    assert_eq!(safe["stats"]["deepest_boundary"], 4);
    assert!(safe["stats"]["merged"].as_u64().unwrap() > 0);
    for limit in ["max_states", "max_steps"] {
        req["limits"] = json!({(limit):1});
        let partial = explore(&project, req.clone()).unwrap();
        assert_eq!(partial["verdict"], "inconclusive");
        assert_eq!(partial["passed"], false);
        assert_eq!(partial["stats"]["exhausted"], limit);
    }
    for actions in [json!({"not_declared":0.1}), json!({"move_up":999})] {
        req["search"]["choices"][1]["actions"] = actions;
        assert_eq!(
            explore(&project, req.clone()).unwrap_err().code,
            "invalid_actions"
        );
    }
    req["search"]["choices"][1]["actions"] = json!({});
    assert_eq!(
        explore(&project, req).unwrap_err().code,
        "invalid_exploration"
    );
}

#[test]
fn replay_shrinks_holds_and_actions_without_switching_to_another_failure() {
    let (_dir, project) = fixture();
    let mut req = case();
    req["ticks"] = json!(22);
    req["actions"] = json!([{"actions":{},"hold":9},{"actions":{"move_up":1.0,"move_down":1.0}},
        {"actions":{},"hold":6},{"actions":{"move_up":1.0}}]);
    req["invariants"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"later","from":20,"check":{"path":"/tick","op":"lt","value":20}}));
    let result = explore(&project, json!({"scenario":req})).unwrap();
    assert_eq!(result["reduction"]["first_failure_frames"], 17, "{result}");
    assert_eq!(result["reduction"]["reduced_frames"], 2);
    assert_eq!(result["counterexample"]["detail"]["name"], "below_two");
    let regression = &result["counterexample"]["regression"];
    assert_eq!(regression["actions"], json!([choices()[1], choices()[1]]));
    assert_eq!(regression["invariants"].as_array().unwrap().len(), 1);
    let mut corrupt = result["counterexample"]["replay"].clone();
    corrupt["playtest"]["hashes"][2] = json!("0".repeat(64));
    corrupt["invariants"] = json!([{"name":"early","check":{"path":"/tick","op":"gt","value":0}}]);
    assert_eq!(
        explore(&project, json!({"scenario":corrupt}))
            .unwrap_err()
            .code,
        "exploration_divergence"
    );
}

#[test]
fn checkpointed_failure_is_not_a_restore_error_and_respects_both_limits() {
    let (_dir, project) = fixture();
    let mut input = json!({"scenario":case(),"search":{"kind":"replay"}});
    input["scenario"]["checkpoint_at"] = json!(0);
    input["scenario"]["assertions"][0] = json!({"path":"/tick","op":"eq","value":99});
    let failure = explore(&project, input.clone()).unwrap();
    assert_eq!(failure["counterexample"]["kind"], "assertion");
    assert_eq!(failure["stats"]["steps"], 8);
    assert_eq!(failure["stats"]["states"], 5);
    input["scenario"] = failure["counterexample"]["replay"].clone();
    input["scenario"]["assertions"][0] = json!({"path":"/tick","op":"eq","value":99});
    let pinned = explore(&project, input.clone()).unwrap();
    assert_eq!(pinned["counterexample"]["kind"], "assertion");
    assert_eq!(pinned["stats"]["steps"], 6);
    for limit in ["max_states", "max_steps"] {
        input["limits"] = json!({(limit):1});
        let short = explore(&project, input.clone()).unwrap();
        assert_eq!(short["verdict"], "inconclusive");
        assert_eq!(short["stats"]["exhausted"], limit);
        assert_eq!(short["stats"]["steps"], 0);
    }
    input["search"]["choices"] = choices();
    assert!(
        serde_json::from_value::<engine_cli::scenario::explore::ExploreRequest>(input).is_err()
    );
}

#[test]
fn identical_hold_deletions_share_a_rejection() {
    let (_dir, project) = fixture();
    let req = json!({"scenario":{"path":"scene.json","ticks":32,
        "invariants":[{"name":"horizon","check":{"path":"/tick","op":"lt","value":32}}],
        "assertions":[{"path":"/fault","op":"eq","value":null}]}});
    let result = explore(&project, req).unwrap();
    assert_eq!(result["reduction"]["reduced_frames"], 32);
    assert_eq!(result["reduction"]["attempts"], 5);
    assert_eq!(result["reduction"]["budget_reached"], false);
}

#[test]
fn sampling_is_reproducible_and_final_assertions_keep_the_requested_horizon() {
    let (_dir, project) = fixture();
    let mut input =
        json!({"scenario":case(),"search":{"kind":"random","choices":choices(),"seed":7,"runs":8}});
    input["scenario"]["invariants"] = json!([]);
    let safe = explore(&project, input.clone()).unwrap();
    assert_eq!(safe["verdict"], "sampled");
    assert_eq!(safe["stats"]["completed_tapes"], 8);
    input["scenario"]["assertions"] = json!([{"path":SCORE,"op":"lt","value":2}]);
    let found = explore(&project, input.clone()).unwrap();
    assert_eq!(found["verdict"], "counterexample");
    assert_eq!(found["counterexample"]["kind"], "assertion");
    assert_eq!(found["counterexample"]["regression"]["ticks"], 4);
    assert_eq!(found, explore(&project, input).unwrap());
}

fn declared() -> (tempfile::TempDir, Project) {
    let (dir, p) = fixture();
    let manifest = dir.path().join("engine.toml");
    let mut text = fs::read_to_string(&manifest).unwrap();
    text.push_str("tests = [\"a.json\",\"b.json\",\"c.json\"]\n");
    fs::write(manifest, text).unwrap();
    fs::copy(
        dir.path().join("scene.json"),
        dir.path().join("other.scene.json"),
    )
    .unwrap();
    for name in ["a.json", "b.json", "c.json"] {
        let mut request = case();
        if name == "c.json" {
            request["path"] = json!("other.scene.json");
        }
        fs::write(dir.path().join(name), request.to_string()).unwrap();
    }
    (dir, p)
}

#[test]
fn changed_suite_tracks_each_dependency_and_never_skips_a_failure() {
    let (dir, project) = declared();
    let first = project.test_changed().unwrap();
    assert_eq!(first["executed"], 3, "{first}");
    assert_eq!(first["passed"], true);
    assert_eq!(first["baseline"], "absent");
    assert_eq!(first["full_acceptance"], false);
    assert_eq!(
        first["cases"][0]["script_effects"]["writes"],
        json!(["globals"])
    );
    let same = project.test_changed().unwrap();
    assert_eq!(same["skipped"], 3, "{same}");
    assert!(same["cases"][0].get("result").is_none());
    let path = dir.path().join("a.json");
    fs::write(&path, format!("{}\n", case())).unwrap();
    let single = project.test_changed().unwrap();
    assert_eq!(single["executed"], 1);
    assert_eq!(single["cases"][0]["reasons"], json!(["scenario"]));
    project
        .set_field(engine_cli::set::SetRequest {
            scene: Some("scene.json".into()),
            entity: "baa00000-0000-4000-8000-000000000001".into(),
            component: "engine.transform3d@1".into(),
            pointer: Some("/translation/0".into()),
            value: json!(3.0),
            dry_run: false,
        })
        .unwrap();
    let shared = project.test_changed().unwrap();
    assert_eq!(shared["executed"], 2);
    assert_eq!(shared["cases"][0]["reasons"], json!(["source"]));
    assert_eq!(shared["cases"][2]["status"], "unchanged");
    let manifest = dir.path().join("engine.toml");
    let bytes = fs::read_to_string(&manifest).unwrap();
    fs::write(manifest, format!("{bytes}\n")).unwrap();
    let full = project.test_changed().unwrap();
    assert_eq!(full["executed"], 3);
    assert_eq!(full["cases"][1]["reasons"], json!(["manifest"]));
    let mut broken = case();
    broken["invariants"][0]["check"]["value"] = json!(0);
    fs::write(path, broken.to_string()).unwrap();
    for _ in 0..2 {
        let failed = project.test_changed().unwrap();
        assert_eq!(failed["passed"], false);
        assert_eq!(failed["executed"], 1);
        assert_eq!(
            failed["cases"][0]["result"]["invariants"]["first_failure"]["name"],
            "below_two"
        );
    }
    let all = engine_cli::scripted_runtime::run_test_suite(
        dir.path(),
        engine_cli::toolchain::TestOptions { compact: true },
    )
    .unwrap();
    assert_eq!(all["passed"], false);
    assert_eq!(all["cases"].as_array().unwrap().len(), 3);
    assert_eq!(all["failure_summary"][0]["kind"], "invariant");
}

#[test]
fn changed_suite_rechecks_asset_bytes_before_skipping_an_unchanged_id() {
    let (dir, project) = declared();
    assert_eq!(project.test_changed().unwrap()["executed"], 3);
    let texture = include_bytes!("../../../test-assets/particles/atlas.png");
    let asset = project.import_asset(texture).unwrap();
    project
        .set_field(engine_cli::set::SetRequest {
            scene: Some("scene.json".into()),
            entity: "baa00000-0000-4000-8000-000000000001".into(),
            component: "engine.sprite@1".into(),
            pointer: None,
            value: json!({"texture":asset["asset_id"],"orientation":"xy"}),
            dry_run: false,
        })
        .unwrap();
    let updated = project.test_changed().unwrap();
    assert_eq!(updated["executed"], 2);
    assert_eq!(updated["cases"][0]["asset_count"], 1);
    assert_eq!(updated["cases"][0]["reasons"], json!(["source", "assets"]));
    let baseline = dir
        .path()
        .join(".engine/evidence/changed-scenarios-v1.json");
    let before = fs::read(&baseline).unwrap();
    let path = dir.path().join(asset["path"].as_str().unwrap());
    let mut damaged = texture.to_vec();
    damaged[0] ^= 1;
    fs::write(&path, damaged).unwrap();
    assert_eq!(project.test_changed().unwrap_err().code, "asset_corrupt");
    assert_eq!(fs::read(baseline).unwrap(), before);
    fs::write(path, texture).unwrap();
    assert_eq!(project.test_changed().unwrap()["skipped"], 3);
}

#[test]
fn cache_corruption_rechecks_cases_and_invalid_sources_leave_the_baseline_alone() {
    let (dir, project) = declared();
    let path = dir
        .path()
        .join(".engine/evidence/changed-scenarios-v1.json");
    assert_eq!(project.test_changed().unwrap()["executed"], 3);
    for raw in [
        "{",
        "{}",
        "{\"version\":1,\"entries\":{},\"checksum\":\"invalid\"}",
    ] {
        fs::write(&path, raw).unwrap();
        let next = project.test_changed().unwrap();
        assert_eq!(next["executed"], 3);
        assert_eq!(next["baseline"], "invalid");
    }
    fs::write(&path, vec![b'0'; 512 * 1024 + 1]).unwrap();
    assert_eq!(project.test_changed().unwrap()["executed"], 3);
    let bytes = fs::read(&path).unwrap();
    fs::write(dir.path().join("c.json"), "null").unwrap();
    assert!(project.test_changed().is_err());
    assert_eq!(bytes, fs::read(&path).unwrap());
}

#[cfg(unix)]
#[test]
fn changed_hints_never_follow_a_cache_symlink() {
    let (dir, project) = declared();
    let outside = tempfile::tempdir().unwrap();
    let path = dir.path().join(".engine");
    fs::create_dir_all(&path).unwrap();
    std::os::unix::fs::symlink(outside.path(), path.join("evidence")).unwrap();
    assert_eq!(
        project.test_changed().unwrap_err().code,
        "invalid_history_path"
    );
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
}

#[test]
fn exact_runtime_fault_preserves_attempted_input_and_a_verified_prefix() {
    std::thread::spawn(|| {
        fn builder() -> Result<engine_core::EngineBuilder, String> {
            let mut game = engine_core::EngineBuilder::new();
            game.register_action("oops", "Trigger fixture fault", 0., 1.)?;
            game.add_checked_system(
                engine_core::SystemDescriptor::new("fixture.fail"),
                |_, tick| {
                    if tick.input.actions.contains_key("oops") {
                        Err("fixture fault".into())
                    } else {
                        Ok(())
                    }
                },
            )?;
            Ok(game)
        }
        engine_runtime::install_application(builder).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let p = Project::open(dir.path()).unwrap();
        p.create_scene("scene.json", "empty").unwrap();
        let req = json!({"scenario":{"path":"scene.json","ticks":4,"actions":[
            {"actions":{},"hold":2},{"actions":{"oops":1.0}}],
            "assertions":[{"path":"/fault","op":"eq","value":null}]}});
        let result = explore(&p, req).unwrap();
        let witness = &result["counterexample"];
        assert_eq!(witness["kind"], "fault", "{result}");
        assert_eq!(witness["faulting_input"]["actions"]["oops"], 1.0);
        assert_eq!(witness["regression"]["ticks"], 1);
        assert_eq!(witness["replay"]["ticks"], 0);
        assert_eq!(
            scenario(&p, witness["replay"].clone()).unwrap()["passed"],
            true
        );
        assert_eq!(
            scenario(&p, witness["regression"].clone()).unwrap()["passed"],
            false
        );
    })
    .join()
    .unwrap();
}
