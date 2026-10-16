#[allow(dead_code)]
#[path = "../examples/support/interaction_recipe.rs"]
mod fixture;
use engine_runtime::recipes::*;
use serde_json::json;
#[test]
fn complete_interaction_loop_and_exact_saved_continuation() {
    fixture::run().unwrap();
}
#[test]
fn wiring_rejects_unknown_capabilities_bindings_and_conflicting_owners() {
    for fault in [
        "command",
        "condition",
        "binding",
        "argument",
        "hud",
        "input",
        "target",
        "capacity",
        "authority",
    ] {
        let mut s = fixture::scene();
        match fault {
            "command" => {
                s.entities
                    .get_mut(fixture::A)
                    .unwrap()
                    .components
                    .get_mut(INTERACTION_TARGET)
                    .unwrap()["completion"]["call"]["capability"] = json!("missing")
            }
            "condition" => {
                s.entities
                    .get_mut(fixture::B)
                    .unwrap()
                    .components
                    .get_mut(INTERACTION_TARGET)
                    .unwrap()["eligibility"]["call"]["capability"] = json!("missing")
            }
            "binding" => {
                s.entities
                    .get_mut(fixture::A)
                    .unwrap()
                    .components
                    .get_mut(INTERACTION_TARGET)
                    .unwrap()["completion"]["call"]["target"] = json!(fixture::DOOR)
            }
            "argument" => {
                s.entities
                    .get_mut(fixture::A)
                    .unwrap()
                    .components
                    .get_mut(INTERACTION_TARGET)
                    .unwrap()["completion"]["call"]["arguments"]["amount"] =
                    json!({"kind":"literal","value":{"type":"text","value":"1"}})
            }
            "hud" => {
                s.entities
                    .get_mut(fixture::HUD)
                    .unwrap()
                    .components
                    .get_mut("engine.ui@1")
                    .unwrap()["binding"]["pointer"] = json!("/missing")
            }
            "input" => {
                let bindings = s
                    .entities
                    .get_mut(fixture::character::ACTOR)
                    .unwrap()
                    .components
                    .get_mut("engine.input_map@1")
                    .unwrap()["bindings"]
                    .as_array_mut()
                    .unwrap();
                bindings.pop();
            }
            "target" => {
                s.entities.remove(fixture::A);
            }
            "authority" => {
                s.entities
                    .get_mut(fixture::A)
                    .unwrap()
                    .components
                    .get_mut(INTERACTION_TARGET)
                    .unwrap()["completion"] = json!({"bindings":[{"name":"actor","entity_id":fixture::character::ACTOR}],"call":{"capability":"fixture.move","target":"actor"}});
            }
            "capacity" => {
                let duplicate =
                    s.entities[fixture::character::ACTOR].components[INTERACTOR].clone();
                s.entities
                    .get_mut(fixture::B)
                    .unwrap()
                    .components
                    .insert(INTERACTOR.into(), duplicate);
            }
            _ => unreachable!(),
        }
        let b = fixture::builder().unwrap();
        let errors = s.validate_with_registry(b.model_registry());
        assert!(
            errors.iter().any(|e| e.code.starts_with("interaction_")),
            "{fault}: {errors:?}"
        );
        assert!(b.build(s, 71).is_err(), "{fault}");
    }
}
#[test]
fn saved_progress_rejects_source_changes_and_corrupt_selection() {
    let source = fixture::scene();
    let mut e = fixture::builder()
        .unwrap()
        .build(source.clone(), 71)
        .unwrap();
    fixture::step(&mut e, &["KeyE"], 2).unwrap();
    let saved = e.checkpoint().unwrap();
    let mut bad = serde_json::to_value(&saved).unwrap();
    // Mutating a resource through the public boundary must also enforce cross-field checks.
    let state = InteractionState {
        selected: Some(fixture::A.into()),
        progress_percent: 99,
        ..Default::default()
    };
    assert!(
        e.replace_resources(std::collections::BTreeMap::from([(
            INTERACTION_STATE.into(),
            json!(state)
        )]))
        .is_err()
    );
    assert_eq!(e.checkpoint().unwrap(), saved);
    // Locate live authored/runtime entity data without assuming a flat checkpoint schema.
    fn corrupt(v: &mut serde_json::Value) -> bool {
        match v {
            serde_json::Value::Object(o) => {
                if o.contains_key(INTERACTION_PROGRESS) {
                    o.get_mut(INTERACTION_PROGRESS).unwrap()["source_hash"] = json!("0".repeat(64));
                    return true;
                }
                o.values_mut().any(corrupt)
            }
            serde_json::Value::Array(a) => a.iter_mut().any(corrupt),
            _ => false,
        }
    }
    assert!(corrupt(&mut bad));
    assert!(
        fixture::builder()
            .unwrap()
            .restore_checkpoint(source, serde_json::from_value(bad).unwrap())
            .is_err()
    );
}

#[test]
fn callback_failure_quarantines_without_checkpoint_or_retry() {
    let mut source = fixture::scene();
    source
        .entities
        .get_mut(fixture::A)
        .unwrap()
        .components
        .get_mut(INTERACTION_TARGET)
        .unwrap()["completion"]["call"] = json!({"capability":"fixture.fail","target":"door"});
    let mut e = fixture::builder().unwrap().build(source, 71).unwrap();
    let error = fixture::step(&mut e, &["KeyE"], 6).unwrap_err();
    assert!(error.contains("fixture completion failure"), "{error}");
    assert_eq!(
        e.world()
            .get::<fixture::Door>(fixture::DOOR)
            .unwrap()
            .completions,
        1
    );
    assert!(e.checkpoint().is_err());
    assert!(fixture::step(&mut e, &[], 1).is_err());
}
#[test]
fn selection_ties_use_uuid_and_switching_while_held_requires_release() {
    let mut source = fixture::scene();
    source
        .entities
        .get_mut(fixture::A)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["translation"] = json!([-0.5, 0., 0.]);
    source
        .entities
        .get_mut(fixture::B)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["translation"] = json!([0.5, 0., 0.]);
    source
        .entities
        .get_mut(fixture::B)
        .unwrap()
        .components
        .get_mut(INTERACTION_TARGET)
        .unwrap()["eligibility"] = json!(null);
    let mut e = fixture::builder().unwrap().build(source, 71).unwrap();
    fixture::step(&mut e, &["KeyE"], 1).unwrap();
    assert_eq!(fixture::view(&e)["interaction"]["selected"], fixture::A);
    fixture::step(&mut e, &["KeyE", "KeyD"], 2).unwrap();
    assert_eq!(fixture::view(&e)["interaction"]["selected"], fixture::B);
    assert_eq!(fixture::view(&e)["interaction"]["status"], "release");
    assert_eq!(fixture::view(&e)["b"]["hold"]["progress_ticks"], 0);
    fixture::step(&mut e, &[], 1).unwrap();
    fixture::step(&mut e, &["KeyE"], 1).unwrap();
    assert_eq!(fixture::view(&e)["b"]["hold"]["progress_ticks"], 1);
}
