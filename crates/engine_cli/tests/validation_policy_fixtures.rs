//! The release validation policy changes which checks run, never any state. Every
//! bundled scene under `examples/` reaches the same per-60-tick and final hashes under
//! Full and Periodic validation, and `engine profile` accepts the `validation` field.
use engine_cli::{profile::ProfileRequest, project::Project};
use engine_core::{InputState, ValidationPolicy};
use engine_runtime::Simulation;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

const TICKS: u64 = 600;

/// Seeded inputs over the scene's registered actions: each action is pressed at its
/// maximum on about one tick in six, otherwise left at its default.
fn inputs(catalog: &Value, seed: u64) -> Vec<InputState> {
    let actions: Vec<(String, f32)> = catalog["actions"]
        .as_object()
        .map(|actions| {
            actions
                .iter()
                .map(|(name, d)| (name.clone(), d["maximum"].as_f64().unwrap_or(1.) as f32))
                .collect()
        })
        .unwrap_or_default();
    let mut state = seed;
    (0..TICKS)
        .map(|_| {
            let mut pressed = BTreeMap::new();
            for (name, maximum) in &actions {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                if (state >> 33).is_multiple_of(6) {
                    pressed.insert(name.clone(), *maximum);
                }
            }
            InputState {
                actions: pressed,
                messages: Vec::new(),
            }
        })
        .collect()
}

/// State hashes at every 60th tick and at the end, plus the first fault (input index).
fn run(text: &str, policy: ValidationPolicy) -> (Vec<String>, Option<u64>) {
    let mut simulation = Simulation::from_json(text, 17, false).unwrap();
    let engine = simulation.engine_mut();
    engine.set_validation_policy(policy).unwrap();
    let mut hashes = Vec::new();
    let mut fault = None;
    for (index, input) in inputs(&engine.catalog(), 17).into_iter().enumerate() {
        if engine.step(input).is_err() {
            fault = Some(index as u64);
            break;
        }
        if (index as u64 + 1).is_multiple_of(60) {
            hashes.push(engine.snapshot().unwrap().state_hash);
        }
    }
    hashes.push(engine.snapshot().unwrap().state_hash);
    (hashes, fault)
}

#[test]
fn bundled_scenes_same_hashes_full_and_periodic() {
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let mut scenes: Vec<_> = std::fs::read_dir(&examples)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().ends_with(".scene.json"))
        .collect();
    scenes.sort();
    assert!(scenes.len() >= 10, "{scenes:?}");
    for path in scenes {
        let text = std::fs::read_to_string(&path).unwrap();
        let full = run(&text, ValidationPolicy::Full);
        assert_eq!(full.1, None, "{} faults under Full", path.display());
        assert_eq!(full.0.len(), 11);
        for every in [7, 300] {
            assert_eq!(
                run(&text, ValidationPolicy::Periodic { every }),
                full,
                "{} under periodic:{every}",
                path.display()
            );
        }
    }
}

fn request(validation: Option<Value>) -> Value {
    let mut request = json!({"scenario":{"path":"test.scene.json","ticks":60,"seed":17,"assertions":[{"path":"/tick","op":"eq","value":60}]},"runs":2,"warmup_runs":1,"max_samples":0});
    if let Some(validation) = validation {
        request["validation"] = validation;
    }
    request
}

#[test]
fn profile_request_validation_field() {
    let directory = tempfile::tempdir().unwrap();
    let project = Project::open(directory.path()).unwrap();
    project.create_scene("test.scene.json", "empty").unwrap();
    let parse = |value: Value| serde_json::from_value::<ProfileRequest>(value);

    let default = parse(request(None)).unwrap();
    assert_eq!(default.validation, ValidationPolicy::Full);
    let explicit = parse(request(Some(json!("full")))).unwrap();
    // An explicit "full" serializes exactly like today's request (same request digest).
    assert_eq!(
        serde_json::to_value(&explicit).unwrap(),
        serde_json::to_value(&default).unwrap()
    );
    for refused in [
        json!({"periodic": 0}),
        json!({"periodic": 601}),
        json!("sometimes"),
    ] {
        assert!(parse(request(Some(refused.clone()))).is_err(), "{refused}");
    }

    let full = project.profile(default).unwrap();
    assert_eq!(full["passed"], true, "{full}");
    assert_eq!(full["validation_policy"]["policy"], "full");
    assert_eq!(full["validation_policy"]["full_steps"], 120);
    assert_eq!(full["validation_policy"]["reasons"], json!({"policy": 120}));
    assert_eq!(full["validation_policy"]["full_step_share"], 1.0);

    let periodic = project
        .profile(parse(request(Some(json!({"periodic": 7})))).unwrap())
        .unwrap();
    assert_eq!(periodic["passed"], true, "{periodic}");
    // Measured Periodic runs end at exactly the Full reference's snapshot.
    assert_eq!(periodic["validation"]["exact_snapshot_replay"], true);
    assert_eq!(periodic["reference"], full["reference"]);
    let policy = &periodic["validation_policy"];
    assert_eq!(policy["policy"], json!({"periodic": 7}));
    // Ticks 6, 13, ..., 55 of each 60-tick run: 8 Full steps per run.
    assert_eq!(policy["full_steps"], 16);
    assert_eq!(policy["partial_steps"], 104);
    assert_eq!(policy["reasons"], json!({"schedule": 16}));
    assert_eq!(policy["reference"], "full");
    assert_eq!(policy["warmups"], json!({"periodic": 7}));
    for run in periodic["runs"].as_array().unwrap() {
        assert!(run["wall_ms"].as_f64().is_some_and(|v| v >= 0.0));
        assert!(run["cpu_user_ms"].as_f64().is_some_and(|v| v >= 0.0));
        assert!(run["cpu_sys_ms"].as_f64().is_some_and(|v| v >= 0.0));
        assert!(run["cpu_ms"].as_f64().is_some_and(|v| v >= 0.0));
        assert!(run["cpu_share"].as_f64().is_some_and(|v| v >= 0.0));
    }
    assert!(
        policy["notes"]
            .as_str()
            .unwrap()
            .contains("snapshot() does not validate")
    );
    let timings = &periodic["timings"];
    assert_eq!(timings["phase.component_validation"]["count"], 120);
    assert_eq!(timings["phase.world_validation"]["count"], 120);
    assert_eq!(timings["phase.restore_validation"]["count"], 120);
    assert!(full["timings"].get("phase.component_validation").is_none());
}

#[test]
fn session_profile_counts_source_admission_and_keeps_full_reference() {
    const OUT: &str = "be000000-0000-4000-8000-000000000005";
    static REFUSE_SOURCE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    engine_runtime::install_application(|| {
        let mut builder = engine_core::EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin)?;
        builder.register_action("go", "Go", 0., 1.)?;
        builder.add_restore_validator(|world| {
            if REFUSE_SOURCE.load(std::sync::atomic::Ordering::SeqCst) && world.tick() == 2 {
                return Err("source deliberately refused".into());
            }
            Ok(())
        });
        builder.add_system(
            engine_core::SystemDescriptor::new("test.travel"),
            |world, tick| {
                if tick.input.action("go") > 0. {
                    engine_features::request_scene_transition(world, OUT)?;
                }
                Ok(())
            },
        )?;
        Ok(builder)
    })
    .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let mut bundle: engine_runtime::session::WorldBundle = serde_json::from_str(include_str!(
        "../../../scripts/fixtures/resource-loading.json"
    ))
    .unwrap();
    for (name, scene) in ["a", "b", "c"].into_iter().zip(bundle.scenes.values_mut()) {
        scene
            .entities
            .retain(|_, entity| entity.components.contains_key(engine_features::WORLD));
        std::fs::write(
            directory.path().join(format!("{name}.scene.json")),
            serde_json::to_vec(scene).unwrap(),
        )
        .unwrap();
    }
    let project = Project::open(directory.path()).unwrap();
    let scenario = json!({"mode":"session","path":"a.scene.json","ticks":5,
        "actions":[{"actions":{}},{"actions":{"go":1}}],
        "assertions":[{"path":"/session_tick","op":"eq","value":5},{"path":"/transition_sequence","op":"eq","value":1}]});
    let mut body =
        json!({"scenario":scenario,"validation":{"periodic":3},"runs":1,"warmup_runs":1});
    let report = project
        .profile(serde_json::from_value(body.clone()).unwrap())
        .unwrap();
    assert_eq!(report["passed"], true, "{report}");
    assert_eq!(report["validation"]["exact_snapshot_replay"], true);
    assert_eq!(report["warmups"][0]["matches_reference"], true);
    let stats = &report["validation_policy"];
    assert_eq!(stats["reference"], "full");
    assert_eq!(stats["warmups"], json!({"periodic":3}));
    assert_eq!(stats["full_steps"], 2);
    assert_eq!(stats["partial_steps"], 3);
    assert_eq!(stats["reasons"], json!({"admission":1,"schedule":1}));
    // A refused source admission is still one measured attempt that failed.
    let mut refused = body.clone();
    refused["scenario"]["assertions"] = json!([{"path":"/state_hash","op":"exists"}]);
    refused["scenario"]["actions"] = json!([{"actions":{}},{"actions":{"go":1}}]);
    refused["warmup_runs"] = json!(0);
    REFUSE_SOURCE.store(true, std::sync::atomic::Ordering::SeqCst);
    let rejected = project.profile(serde_json::from_value(refused).unwrap());
    REFUSE_SOURCE.store(false, std::sync::atomic::Ordering::SeqCst);
    let rejected = rejected.unwrap();
    let stats = &rejected["validation_policy"];
    assert_eq!(stats["reasons"], json!({"admission":1}), "{rejected}");
    let events = &rejected["transition_events"];
    assert_eq!(events["prepare"]["attempted"], 1, "{rejected}");
    assert_eq!(events["prepare"]["succeeded"], 0);
    assert_eq!(events["prepare"]["failed"], 1);
    assert_eq!(events["activation"]["attempted"], 0);
    assert_eq!(
        rejected["timings"]["session.transition_prepare_event"]["count"],
        1
    );
    body["validation"] = json!("full");
    let full = project
        .profile(serde_json::from_value(body.clone()).unwrap())
        .unwrap();
    assert_eq!(full["reference"], report["reference"]);
    assert_eq!(full["validation_policy"]["full_steps"], 5);
    body["presentation"] = json!("per_tick");
    assert_eq!(
        project
            .profile(serde_json::from_value(body).unwrap())
            .unwrap_err()
            .code,
        "profile_presentation"
    );
    let feedback =
        serde_json::from_value(json!({"scenario":scenario,"validation":{"periodic":3}})).unwrap();
    assert_eq!(
        project.feedback(feedback).unwrap_err().code,
        "feedback_validation"
    );
}
