#[allow(dead_code)]
#[path = "../examples/support/game_flow_recipe.rs"]
mod fixture;
use engine_runtime::recipes::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
fn flow(s: &mut engine_model::Scene) -> &mut Value {
    s.entities
        .get_mut(fixture::character::ACTOR)
        .unwrap()
        .components
        .get_mut(GAME_FLOW)
        .unwrap()
}
#[test]
fn objective_failure_restart_and_exact_saved_continuation() {
    fixture::run().unwrap();
}
#[test]
fn rejects_invalid_graph_bindings_ui_input_and_authority() {
    for fault in [
        "missing_target",
        "shared_target",
        "missing_prerequisite",
        "cycle",
        "count",
        "victory",
        "reset",
        "failure",
        "binding",
        "hud",
        "alias",
        "input",
        "input_collision",
        "authority",
        "duplicate_owner",
    ] {
        let mut s = fixture::scene();
        match fault {
            "missing_target" => {
                flow(&mut s)["objectives"]["switches"]["targets"] = json!([fixture::DOOR])
            }
            "shared_target" => {
                flow(&mut s)["objectives"]["switches"]["targets"] = json!([fixture::A, fixture::A])
            }
            "missing_prerequisite" => {
                flow(&mut s)["objectives"]["switches"]["prerequisites"] = json!(["missing"])
            }
            "cycle" => {
                flow(&mut s)["objectives"]["switches"]["prerequisites"] = json!(["switches"])
            }
            "count" => flow(&mut s)["objectives"]["switches"]["required_count"] = json!(3),
            "victory" => flow(&mut s)["win_objectives"] = json!(["missing"]),
            "reset" => flow(&mut s)["reset"]["call"]["capability"] = json!("missing"),
            "failure" => flow(&mut s)["failure"]["call"]["capability"] = json!("missing"),
            "binding" => flow(&mut s)["reset"]["call"]["target"] = json!(fixture::DOOR),
            "hud" => {
                s.entities
                    .get_mut(fixture::HUD)
                    .unwrap()
                    .components
                    .get_mut("engine.ui@1")
                    .unwrap()["binding"]["pointer"] = json!("/missing")
            }
            "alias" => flow(&mut s)["hud"] = json!(fixture::interaction::HUD),
            "input" => {
                s.entities
                    .get_mut(fixture::character::ACTOR)
                    .unwrap()
                    .components
                    .get_mut("engine.input_map@1")
                    .unwrap()["bindings"]
                    .as_array_mut()
                    .unwrap()
                    .pop();
            }
            "input_collision" => {
                let bindings = s
                    .entities
                    .get_mut(fixture::character::ACTOR)
                    .unwrap()
                    .components
                    .get_mut("engine.input_map@1")
                    .unwrap()["bindings"]
                    .as_array_mut()
                    .unwrap();
                bindings.last_mut().unwrap()["code"] = json!("KeyE");
            }
            "authority" => flow(&mut s)["reset"] = json!({"call":{"capability":"fixture.move"}}),
            "duplicate_owner" => {
                let c = flow(&mut s).clone();
                s.entities
                    .get_mut(fixture::DOOR)
                    .unwrap()
                    .components
                    .insert(GAME_FLOW.into(), c);
            }
            _ => unreachable!(),
        }
        let b = fixture::builder().unwrap();
        let d = s.validate_with_registry(b.model_registry());
        assert!(
            d.iter().any(|d| d.code.starts_with("game_flow_")),
            "{fault}: {d:?}"
        );
        assert!(b.build(s, 71).is_err(), "{fault}");
    }
}
#[test]
fn prerequisite_gates_interaction_and_unlocks_in_declared_graph_order() {
    let mut s = fixture::scene();
    flow(&mut s)["objectives"] = json!({"z_first":{"label":"First","targets":[fixture::A],"required_count":1},"a_second":{"label":"Second","targets":[fixture::B],"required_count":1,"prerequisites":["z_first"]}});
    flow(&mut s)["win_objectives"] = json!(["a_second"]);
    s.entities
        .get_mut(fixture::B)
        .unwrap()
        .components
        .get_mut(INTERACTION_TARGET)
        .unwrap()["eligibility"] = Value::Null;
    let mut e = fixture::builder().unwrap().build(s, 71).unwrap();
    fixture::step(&mut e, &["KeyD"], 20).unwrap();
    fixture::step(&mut e, &["KeyE"], 8).unwrap();
    assert_eq!(fixture::view(&e)["door"]["completions"], 0);
    assert_eq!(
        fixture::view(&e)["flow"]["objectives"]["a_second"]["unlocked"],
        false
    );
    fixture::step(&mut e, &["KeyR"], 1).unwrap();
    fixture::step(&mut e, &[], 1).unwrap();
    fixture::step(&mut e, &["KeyE"], 6).unwrap();
    assert_eq!(
        fixture::view(&e)["flow"]["objectives"]["a_second"]["unlocked"],
        true
    );
    fixture::step(&mut e, &["KeyD"], 15).unwrap();
    fixture::step(&mut e, &["KeyE"], 6).unwrap();
    assert_eq!(fixture::view(&e)["flow"]["phase"], "won");
    let pose = fixture::view(&e)["actor"].clone();
    fixture::step(&mut e, &["KeyD", "KeyR", "KeyE"], 12).unwrap();
    assert_eq!(fixture::view(&e)["actor"], pose);
    assert_eq!(fixture::view(&e)["door"]["completions"], 2);
}
#[test]
fn restore_rejects_inconsistent_counts_phase_hud_source_and_effects() {
    let source = fixture::scene();
    let mut e = fixture::builder()
        .unwrap()
        .build(source.clone(), 71)
        .unwrap();
    fixture::step(&mut e, &["KeyE"], 6).unwrap();
    let checkpoint = e.checkpoint().unwrap();
    for field in ["count", "phase", "hud", "source", "reset", "failure"] {
        let mut v = json!(e.world().resource::<GameFlowState>().unwrap());
        match field {
            "count" => v["objectives"]["switches"]["count"] = json!(2),
            "phase" => v["phase"] = json!("won"),
            "hud" => v["hud"] = json!("Wrong"),
            "source" => v["source_hash"] = json!("0".repeat(64)),
            "reset" => v["restarts"] = json!(1),
            "failure" => v["failure_observed"] = json!(true),
            _ => unreachable!(),
        }
        assert!(
            e.replace_resources(BTreeMap::from([(GAME_FLOW_STATE.into(), v)]))
                .is_err(),
            "{field}"
        );
        assert_eq!(e.checkpoint().unwrap(), checkpoint);
    }
    let mut changed = source;
    flow(&mut changed)["won_text"] = json!("Changed");
    assert!(
        fixture::builder()
            .unwrap()
            .restore_checkpoint(changed, checkpoint)
            .is_err()
    );
}
#[test]
fn reset_callback_failure_quarantines_and_cannot_be_saved_or_retried() {
    let mut s = fixture::scene();
    flow(&mut s)["reset"]["call"]["capability"] = json!("fixture.fail");
    let mut e = fixture::builder().unwrap().build(s, 71).unwrap();
    assert!(
        fixture::step(&mut e, &["KeyN"], 1)
            .unwrap_err()
            .contains("fixture completion failure")
    );
    assert!(e.checkpoint().is_err());
    assert!(fixture::step(&mut e, &["KeyN"], 1).is_err());
}
#[test]
fn pause_freezes_restart_and_failure_takes_precedence_over_win() {
    let mut e = fixture::builder()
        .unwrap()
        .build(fixture::scene(), 71)
        .unwrap();
    fixture::step(&mut e, &["Escape"], 1).unwrap();
    let tick = e.tick();
    fixture::step(&mut e, &["KeyN"], 4).unwrap();
    assert_eq!(e.tick(), tick);
    assert_eq!(fixture::view(&e)["flow"]["restarts"], 0);
    fixture::step(&mut e, &["Escape"], 1).unwrap();
    fixture::step(&mut e, &["KeyN"], 1).unwrap();
    assert_eq!(fixture::view(&e)["flow"]["restarts"], 1);
    let mut s = fixture::scene();
    flow(&mut s)["objectives"]["switches"]["required_count"] = json!(1);
    flow(&mut s)["failure"] = json!({"bindings":[{"name":"door","entity_id":fixture::DOOR}],"call":{"capability":"fixture.opened","target":"door"}});
    let mut e = fixture::builder().unwrap().build(s, 71).unwrap();
    fixture::step(&mut e, &["KeyE"], 6).unwrap();
    assert_eq!(fixture::view(&e)["flow"]["phase"], "failed");
}

#[test]
fn restore_and_zero_time_edits_do_not_execute_callbacks_or_repin_sources() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static OBSERVATIONS: AtomicUsize = AtomicUsize::new(0);
    fn builder() -> engine_core::EngineBuilder {
        let mut b = fixture::interaction::builder_with_registry(|_, r| {
            r.register_condition(
                engine_features::BehaviorCapabilityDescriptor {
                    name: "fixture.counted_failure".into(),
                    version: 1,
                    description: "Count condition observations without changing their result"
                        .into(),
                    arguments: BTreeMap::new(),
                    required_component: None,
                    reads: vec![],
                    writes: vec![],
                },
                |_: &BTreeMap<String, Value>| Ok(()),
                |_, _, _: &BTreeMap<String, Value>| Ok(()),
                |_, _, _: &BTreeMap<String, Value>, _| {
                    OBSERVATIONS.fetch_add(1, Ordering::SeqCst);
                    Ok(false)
                },
            )?;
            Ok(())
        })
        .unwrap();
        b.add_plugin(ObjectiveGameFlowPlugin).unwrap();
        b
    }
    let mut s = fixture::scene();
    flow(&mut s)["reset"]["call"]["capability"] = json!("fixture.fail");
    flow(&mut s)["failure"] = json!({"call":{"capability":"fixture.counted_failure"}});
    OBSERVATIONS.store(0, Ordering::SeqCst);
    let mut e = builder().build(s.clone(), 71).unwrap();
    assert_eq!(OBSERVATIONS.load(Ordering::SeqCst), 0);
    fixture::step(&mut e, &[], 1).unwrap();
    assert_eq!(OBSERVATIONS.load(Ordering::SeqCst), 1);
    let checkpoint = e.checkpoint().unwrap();
    let restored = builder().restore_checkpoint(s, checkpoint.clone()).unwrap();
    let edited = restored.edited_candidate(|_| Ok(())).unwrap();
    assert_eq!(OBSERVATIONS.load(Ordering::SeqCst), 1);
    assert_eq!(edited.checkpoint().unwrap(), checkpoint);
    assert!(
        e.edited_candidate(|w| {
            w.get_mut::<ObjectiveGameFlow2d>(fixture::character::ACTOR)
                .unwrap()
                .won_text = "Changed".into();
            Ok(())
        })
        .is_err()
    );
    assert_eq!(e.checkpoint().unwrap(), checkpoint);
    // Installed but unused plugins cannot carry hidden run state without an owner.
    let mut no_flow = builder().build(fixture::interaction::scene(), 71).unwrap();
    let state = GameFlowState {
        restarts: 1,
        ..Default::default()
    };
    assert!(
        no_flow
            .replace_resources(BTreeMap::from([(GAME_FLOW_STATE.into(), json!(state))]))
            .is_err()
    );
}
