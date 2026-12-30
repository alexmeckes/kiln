use super::*;
use crate::wire_value;
use engine_core::{InputState, ValidationPolicy};
use engine_runtime::Simulation;
use serde::{Deserialize, Serialize};

#[test]
fn empty_assertions_suggest_a_valid_probe_without_relaxing_admission() {
    let mut request: ScenarioRequest = serde_json::from_value(json!({
        "path":"scene.json", "ticks":1, "assertions":[]
    }))
    .unwrap();
    let error = validate_request(&request).unwrap_err();
    assert_eq!(error.code, "assertion_limit");
    assert!(error.details["hint"].as_str().unwrap().contains("kiln why"));
    request.assertions =
        serde_json::from_value(error.details["example_assertions"].clone()).unwrap();
    validate_request(&request).unwrap();
}

#[test]
fn compact_holds_expand_actions_but_not_ordered_messages() {
    let authored = json!({
        "path":"scene.json", "ticks":4, "assertions":[],
        "actions":[
            {"actions":{"move":1.}, "hold":3, "messages":[{
                "channel":"test.edit@1",
                "entity":"70000000-0000-4000-8000-000000000001",
                "payload":{"value":1}
            }]},
            {"actions":{}}
        ]
    });
    let request: ScenarioRequest = serde_json::from_value(authored.clone()).unwrap();
    assert_eq!(request.actions.len(), 4);
    assert_eq!(request.actions[0].messages.len(), 1);
    for index in [1, 2] {
        assert!(request.actions[index].messages.is_empty());
        assert_eq!(request.actions[index].action("move"), 1.);
    }
    assert_eq!(request.actions[3].action("move"), 0.);
    let dispatched: ScenarioRequest =
        serde_json::from_value(serde_json::to_value(&request).unwrap()).unwrap();
    assert_eq!(dispatched.actions, request.actions);
    for hold in [0, 100001] {
        let mut invalid = authored.clone();
        invalid["actions"][0]["hold"] = json!(hold);
        assert!(serde_json::from_value::<ScenarioRequest>(invalid).is_err());
    }
}

#[test]
fn factory_dispatch_preserves_missing_operands_and_explicit_null() {
    for authored in [
        json!({"path":"/tick","op":"exists"}),
        json!({"path":"/missing","op":"exists","value":false}),
        json!({"path":"/fault","op":"eq","value":null}),
    ] {
        let assertion: Assertion = serde_json::from_value(authored.clone()).unwrap();
        let wire = serde_json::to_value(assertion).unwrap();
        assert_eq!(wire, authored);
        let dispatched: Assertion = serde_json::from_value(wire).unwrap();
        assert!(validate_assertions(&[dispatched]).is_ok());
    }
}

#[test]
fn equality_matches_numeric_semantics_recursively_without_tolerance() {
    assert!(semantic_equal(&json!(-2.0), &json!(-2)));
    assert!(semantic_equal(
        &json!({"values":[1.0,-0.0]}),
        &json!({"values":[1,0]})
    ));
    assert!(!semantic_equal(&json!(1.0000001), &json!(1)));
    assert!(!semantic_equal(
        &json!(9_007_199_254_740_993u64),
        &json!(9_007_199_254_740_992u64)
    ));
}

#[derive(engine_core::Component, Clone, Serialize, Deserialize)]
struct TailLink {
    target: String,
}
const TAIL_LINK: &str = "test.en32_tail_link@1";
const TAIL_A: &str = "a3200000-0000-4000-8000-000000000001";
const TAIL_B: &str = "a3200000-0000-4000-8000-000000000002";
const TAIL_BAD: &str = "a3200000-0000-4000-8000-0000000000ff";
static TAIL_WRITE_AT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(u64::MAX);

fn tail_driver(
    world: &mut engine_core::EngineWorld,
    ctx: &engine_core::TickContext,
) -> Result<(), String> {
    if TAIL_WRITE_AT.load(std::sync::atomic::Ordering::SeqCst) == ctx.tick {
        world.get_mut::<TailLink>(TAIL_A).unwrap().target = TAIL_BAD.into();
    }
    Ok(())
}
fn tail_links(scene: &engine_model::Scene) -> Vec<engine_model::Diagnostic> {
    scene
        .entities
        .iter()
        .filter_map(|(id, entity)| {
            let target = entity.components.get(TAIL_LINK)?["target"].as_str()?;
            (!scene.entities.contains_key(target))
                .then(|| engine_model::Diagnostic::new("test_link", id.as_str(), "Missing"))
        })
        .collect()
}
/// A scene run whose only cross-entity rule (a link target must exist) is checked by
/// the scene validator, which periodic validation runs only at forced points.
fn tail_run(policy: ValidationPolicy, write_at: u64) -> (ScenarioRun, tempfile::TempDir) {
    TAIL_WRITE_AT.store(write_at, std::sync::atomic::Ordering::SeqCst);
    let mut builder = engine_core::EngineBuilder::new();
    builder
        .register_component::<TailLink>(TAIL_LINK, json!({}), |_| Ok(()))
        .unwrap();
    builder
        .model_registry_mut()
        .register_scene_validator("test.en32_tail_links", tail_links)
        .unwrap();
    builder
        .add_system(
            engine_core::SystemDescriptor::new("test.en32_tail"),
            tail_driver,
        )
        .unwrap();
    let entity = |components: Value| {
        let mut components = components.as_object().unwrap().clone();
        components.insert(
            "engine.transform3d@1".into(),
            json!(engine_core::Transform::default()),
        );
        serde_json::from_value::<engine_model::EntityDef>(
            json!({"label":"Tail","parent":null,"components":components}),
        )
        .unwrap()
    };
    let scene = engine_model::Scene {
        schema_version: 1,
        id: "a3200000-0000-4000-8000-000000000000".into(),
        label: "Tail".into(),
        entities: [
            (TAIL_A.into(), entity(json!({TAIL_LINK:{"target":TAIL_B}}))),
            (TAIL_B.into(), entity(json!({}))),
        ]
        .into(),
    };
    let mut simulation = Simulation::from_builder(builder, scene, 7).unwrap();
    simulation
        .engine_mut()
        .set_validation_policy(policy)
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let project = Project::open(directory.path()).unwrap();
    let run = ScenarioRun {
        assets: std::sync::Arc::new(move |id| project.asset_bytes(id)),
        runtime: ScenarioRuntime::Scene(Box::new(simulation)),
        metadata: json!({}),
        fault: None,
        ui_observations: vec![],
        ui_start_boundary: 0,
        pages_admitted: false,
    };
    (run, directory)
}
fn tail_fault(run: &ScenarioRun) -> Option<String> {
    let ScenarioRuntime::Scene(simulation) = &run.runtime else {
        unreachable!()
    };
    simulation.engine().snapshot().unwrap().fault
}

#[test]
fn periodic_tail_violation_fails_the_run() {
    let periodic = ValidationPolicy::Periodic { every: 7 };
    // 10 steps (ticks 0..=9): not a multiple of 7, the write lands after the forced step.
    let (mut run, _directory) = tail_run(periodic, 8);
    for _ in 0..10 {
        assert!(run.step(InputState::default()));
    }
    assert!(run.fault.is_none(), "the periodic tail is unvalidated");
    run.close_validation();
    assert!(run.fault.is_some());
    assert!(tail_fault(&run).is_some());
    // Full faults at the write tick.
    let (mut run, _directory) = tail_run(ValidationPolicy::Full, 8);
    let completed = (0..10)
        .take_while(|_| run.step(InputState::default()))
        .count();
    assert_eq!(completed, 8);
    assert!(run.fault.is_some());
    // A clean periodic run passes the closing check and leaves the schedule synced.
    let (mut run, _directory) = tail_run(periodic, u64::MAX);
    for _ in 0..10 {
        assert!(run.step(InputState::default()));
    }
    run.close_validation();
    assert!(run.fault.is_none());
    let ScenarioRuntime::Scene(simulation) = &run.runtime else {
        unreachable!()
    };
    // `validate_full` leaves the step-call counter alone (the schedule never depends on
    // save timing); it records the check at the current tick.
    let receipt = simulation.engine().validation_receipt();
    assert_eq!(receipt.last_full_tick, simulation.engine().tick());
    assert_eq!(receipt.last_reason, engine_core::ForcedValidation::Explicit);
}

#[test]
fn periodic_policy_reaches_start_and_continuation() {
    let directory = tempfile::tempdir().unwrap();
    let scene =
        json!({"schema_version":1,"id":uuid::Uuid::new_v4(),"label":"Policy","entities":{}});
    std::fs::write(
        directory.path().join("main.scene.json"),
        serde_json::to_vec(&scene).unwrap(),
    )
    .unwrap();
    let project = Project::open(directory.path()).unwrap();
    let checkpoint = Simulation::new(serde_json::from_value(scene).unwrap(), 9)
        .unwrap()
        .try_checkpoint()
        .unwrap();
    let policy = ValidationPolicy::Periodic { every: 7 };
    for playtest in [None, Some(json!({"checkpoint":checkpoint}))] {
        let mut request = json!({"path":"main.scene.json","ticks":2,"seed":9,
            "actions":[{"actions":{}},{"actions":{}}],
            "assertions":[{"path":"/tick","op":"eq","value":2}]});
        if let Some(playtest) = playtest {
            request["playtest"] = playtest;
        }
        let mut prepared =
            PreparedScenario::observe(&project, serde_json::from_value(request).unwrap()).unwrap();
        let policy_of = |run: &ScenarioRun| {
            let ScenarioRuntime::Scene(simulation) = &run.runtime else {
                unreachable!()
            };
            simulation.engine().validation_policy()
        };
        assert_eq!(
            policy_of(&prepared.start().unwrap()),
            ValidationPolicy::Full
        );
        prepared.set_validation(policy);
        let run = prepared.start().unwrap();
        assert_eq!(policy_of(&run), policy);
        let (_, continued) = run.runtime.saved_continuation(true).unwrap();
        let ScenarioRuntime::Scene(simulation) = &continued else {
            unreachable!()
        };
        assert_eq!(simulation.engine().validation_policy(), policy);
    }
}

#[test]
fn assertions_support_ne_contains_and_pointer_to_pointer_other() {
    let snapshot = json!({
        "tick": 10,
        "seed": 42,
        "prev_seed": 7,
        "count": 12,
        "cap": 20,
        "offer": ["sword", "shield", "potion"],
        "numbers": [1, 2.0, 3],
        "title": "Kinetic Workshop",
        "big_a": "1.5e100",
        "big_b": "2.0e100",
    });
    let assertions: Vec<Assertion> = serde_json::from_value(json!([
        {"path": "/seed", "op": "ne", "value": 7},
        {"path": "/seed", "op": "ne", "other": "/prev_seed"},
        {"path": "/seed", "op": "ne", "value": 42},
        {"path": "/count", "op": "lte", "other": "/cap"},
        {"path": "/cap", "op": "lt", "other": "/count"},
        {"path": "/offer", "op": "contains", "value": "shield"},
        {"path": "/offer", "op": "contains", "value": "banished"},
        {"path": "/numbers", "op": "contains", "value": 2},
        {"path": "/title", "op": "contains", "value": "Workshop"},
        {"path": "/big_a", "op": "lt", "other": "/big_b", "numeric": "big"},
        {"path": "/big_a", "op": "ne", "other": "/big_b", "numeric": "big"},
        {"path": "/count", "op": "eq", "other": "/missing_field"},
    ]))
    .unwrap();
    validate_assertions(&assertions).unwrap();
    let rows = evaluate_assertions(&snapshot, &assertions, false);
    let passed: Vec<bool> = rows
        .iter()
        .map(|r| r["passed"].as_bool().unwrap())
        .collect();
    assert_eq!(
        passed,
        vec![
            true, true, false, true, false, true, false, true, true, true, true, false
        ]
    );
    assert_eq!(rows[3]["other"], "/cap");
    assert_eq!(rows[3]["other_exists"], true);
    assert_eq!(rows[3]["expected"], 20);
    assert_eq!(rows[11]["other_exists"], false);

    // Reject invalid combinations: both value & other, exists with other, bad pointer.
    for bad in [
        json!([{"path": "/a", "op": "eq", "value": 1, "other": "/b"}]),
        json!([{"path": "/a", "op": "exists", "other": "/b"}]),
        json!([{"path": "/a", "op": "lte", "other": "no_leading_slash"}]),
        json!([{"path": "/a", "op": "contains", "value": "x", "numeric": "big"}]),
    ] {
        let parsed: Vec<Assertion> = serde_json::from_value(bad).unwrap();
        assert_eq!(
            validate_assertions(&parsed).unwrap_err().code,
            "invalid_assertion"
        );
    }
}

#[test]
fn scenario_admission_allows_custom_finite_action_ranges_beyond_unit_interval() {
    let request: ScenarioRequest = serde_json::from_value(json!({
        "path": "main.scene.json",
        "ticks": 2,
        "actions": [
            {"actions": {"spawn_count": 500.0}, "hold": 2}
        ],
        "assertions": [{"path": "/tick", "op": "eq", "value": 2}]
    }))
    .unwrap();
    validate_request(&request).unwrap();
    assert_eq!(request.actions.len(), 2);
    assert_eq!(request.actions[0].action("spawn_count"), 500.0);
}

#[test]
fn targeted_pointer_reads_match_full_snapshot_and_fallback_on_broad_pointers() {
    let parent_id = uuid::Uuid::new_v4().to_string();
    let child_id = uuid::Uuid::new_v4().to_string();
    let missing_id = uuid::Uuid::new_v4().to_string();
    let scene_json = json!({
        "schema_version": 1,
        "id": uuid::Uuid::new_v4().to_string(),
        "label": "Targeted Read Fixture",
        "entities": {
            &parent_id: {
                "label": "Parent",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {
                        "translation": [1.5, 2.25, -3.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    }
                }
            },
            &child_id: {
                "label": "Child",
                "parent": &parent_id,
                "components": {}
            }
        }
    });
    let scene = engine_model::Scene::from_json(&scene_json.to_string()).unwrap();
    let mut sim = Simulation::new(scene, 7).unwrap();
    sim.engine_mut().step(InputState::default()).unwrap();
    let full_snap = wire_value(&sim.engine().snapshot().unwrap()).unwrap();
    let mut cached_hash = None;

    let targeted_paths = [
        "/tick".to_string(),
        "/seed".to_string(),
        "/scene_revision".to_string(),
        "/state_hash".to_string(),
        "/fault".to_string(),
        "/scene/schema_version".to_string(),
        "/scene/id".to_string(),
        "/events".to_string(),
        format!("/scene/entities/{parent_id}/label"),
        format!("/scene/entities/{parent_id}/parent"),
        format!("/scene/entities/{child_id}/label"),
        format!("/scene/entities/{child_id}/parent"),
        format!("/scene/entities/{parent_id}/components/engine.transform3d@1"),
        format!("/scene/entities/{parent_id}/components/engine.transform3d@1/translation/1"),
        format!("/scene/entities/{child_id}/components/engine.transform3d@1"),
        format!("/scene/entities/{parent_id}/components/unknown.comp@1"),
        format!("/scene/entities/{missing_id}"),
        format!("/scene/entities/{missing_id}/label"),
        format!("/scene/entities/{parent_id}/unknown_field"),
        "/resources/unknown.resource@1".to_string(),
    ];
    for path in &targeted_paths {
        let actual = read_engine_pointer(sim.engine(), &mut cached_hash, path)
            .unwrap()
            .unwrap_or_else(|| panic!("expected targeted read for {path}"));
        let expected = full_snap.pointer(path).cloned();
        assert_eq!(actual, expected, "mismatch on pointer {path}");
    }
    assert_eq!(
        cached_hash.as_deref(),
        full_snap["state_hash"].as_str(),
        "streaming state_hash must match snapshot state_hash"
    );

    let broad_paths = [
        "".to_string(),
        "/scene".to_string(),
        "/scene/entities".to_string(),
        format!("/scene/entities/{parent_id}"),
        format!("/scene/entities/{parent_id}/components"),
        "/resources".to_string(),
        "/entities".to_string(),
    ];
    for path in &broad_paths {
        assert_eq!(
            read_engine_pointer(sim.engine(), &mut cached_hash, path).unwrap(),
            None,
            "broad pointer {path} must trigger full-snapshot fallback"
        );
    }
}

#[test]
fn compact_scenario_fast_path_matches_full_projection_with_continuation() {
    let dir = tempfile::tempdir().unwrap();
    let entity_id = uuid::Uuid::new_v4().to_string();
    let scene_path = dir.path().join("main.scene.json");
    let scene = json!({
        "schema_version": 1,
        "id": uuid::Uuid::new_v4().to_string(),
        "label": "Compact Fast Path",
        "entities": {
            &entity_id: {
                "label": "Anchor",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {
                        "translation": [3.0, 4.0, 5.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    }
                }
            }
        }
    });
    std::fs::write(&scene_path, serde_json::to_vec(&scene).unwrap()).unwrap();
    let project = Project::open(dir.path()).unwrap();
    let paths = vec![
        "/tick".to_string(),
        format!("/scene/entities/{entity_id}/components/engine.transform3d@1/translation/0"),
        "/resources/missing@1".to_string(),
    ];
    let request: ScenarioRequest = serde_json::from_value(json!({
        "path": "main.scene.json",
        "ticks": 4,
        "seed": 11,
        "checkpoint_at": 2,
        "assertions": [
            {"path": "/tick", "op": "eq", "value": 4},
            {"path": format!("/scene/entities/{entity_id}/components/engine.transform3d@1/translation/2"), "op": "eq", "value": 5.0}
        ],
        "response": {"mode": "compact", "paths": paths}
    }))
    .unwrap();
    let prepared = PreparedScenario::load(&project, request).unwrap();
    let full = prepared.execute().unwrap();
    let expected_compact = response::compact_result(&full, &paths).unwrap();
    let actual_compact = prepared.execute_selected().unwrap();
    assert_eq!(actual_compact, expected_compact);
    assert_eq!(actual_compact["passed"], true);
    assert_eq!(actual_compact["continuation"]["passed"], true);
}
