use engine_cli::{project::Project, scenario::ScenarioRequest};
use engine_core::{EngineBuilder, InputState};
use engine_runtime::Simulation;
use serde_json::{Value, json};

fn application() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.enable_player_controls("pause")?;
    Ok(builder)
}

#[test]
fn recorded_controls_restore_divergence_and_fresh_regressions() {
    std::thread::spawn(|| {
        engine_runtime::install_application(application).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open(dir.path()).unwrap();
        project.create_scene("scene.json", "empty").unwrap();
        let source = std::fs::read_to_string(dir.path().join("scene.json")).unwrap();
        let scene = engine_runtime::parse_scene(&source).unwrap();
        let mut sim = Simulation::new(scene, 17).unwrap();
        let checkpoint = sim.try_checkpoint().unwrap();
        let mut hashes = vec![sim.try_snapshot().unwrap().state_hash];
        let pauses = json!([{"at":1,"paused":true},{"at":2,"paused":false},{"at":3,"paused":true},{"at":3,"paused":false}]);
        for boundary in 0..=4 {
            for p in pauses.as_array().unwrap().iter().filter(|p| p["at"] == boundary) {
                sim.engine_mut().set_player_paused(p["paused"].as_bool().unwrap()).unwrap();
            }
            hashes[boundary as usize] = sim.try_snapshot().unwrap().state_hash;
            if boundary < 4 {
                sim.engine_mut().step(InputState::default()).unwrap();
                hashes.push(sim.try_snapshot().unwrap().state_hash);
            }
        }
        let mut request = json!({"path":"scene.json","ticks":4,"seed":17,
            "actions":[{"actions":{}},{"actions":{}},{"actions":{}},{"actions":{}}],
            "assertions":[{"path":"/tick","op":"eq","value":3}],"checkpoint_at":2,
            "playtest":{"checkpoint":checkpoint,"hashes":hashes,"pauses":pauses}});
        let run = |value: Value| project.scenario(serde_json::from_value::<ScenarioRequest>(value).unwrap());
        let result = run(request.clone()).unwrap();
        assert_eq!(result["passed"], true, "{result}");
        assert_eq!(result["continuation"]["passed"], true);
        let mut compact_request = request.clone();
        compact_request["response"] = json!({"mode":"compact","paths":["/tick","/fault"]});
        let compact = run(compact_request).unwrap();
        assert_eq!(compact["state_hash"], result["state_hash"]);
        assert_eq!(compact["passed"], result["passed"]);
        assert_eq!(compact["continuation"]["passed"], true);
        assert!(compact.get("snapshot").is_none());
        assert!(compact["continuation"].get("save").is_none());
        assert_eq!(compact["fields"][0]["value"], result["snapshot"]["tick"]);
        let mut altered = request.clone();
        altered["playtest"]["hashes"][2] = json!("0".repeat(64));
        let failure = run(altered.clone()).unwrap();
        altered["response"] = json!({"mode":"compact"});
        let compact_failure = run(altered).unwrap();
        assert_eq!(compact_failure["fault"], failure["fault"]);
        assert_eq!(compact_failure["passed"], false);
        assert_eq!(failure["passed"], false);
        assert_eq!(failure["fault"]["code"], "playtest_divergence");
        assert_eq!(failure["fault"]["input_boundary"], 2);
        let mut wrong_seed = request.clone();
        wrong_seed["seed"] = json!(18);
        assert!(run(wrong_seed).is_err());
        let mut corrupt = request.clone();
        corrupt["playtest"]["checkpoint"]["checksum"] = json!("0".repeat(64));
        assert!(run(corrupt).is_err());
        let mut invalid = request.clone();
        invalid["playtest"]["pauses"][0]["at"] = json!(9);
        assert!(run(invalid).is_err());
        request["playtest"].as_object_mut().unwrap().remove("checkpoint");
        request["playtest"].as_object_mut().unwrap().remove("hashes");
        assert_eq!(run(request.clone()).unwrap()["passed"], true);
        request["assertions"][0]["value"] = json!(99);
        assert_eq!(run(request).unwrap()["passed"], false);
    }).join().unwrap();
}
