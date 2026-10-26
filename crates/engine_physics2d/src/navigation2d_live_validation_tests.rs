use super::*;
use engine_core::InputState;
use serde_json::{Value, json};

#[path = "../examples/support/navigation2d.rs"]
#[allow(dead_code)]
mod fixture;

#[path = "../examples/support/composition_scaling.rs"]
#[allow(dead_code)]
mod composition;

fn running_state() -> NavigationAgentState2d {
    let mut run = fixture::builder()
        .unwrap()
        .build(fixture::scene([6.5, 4.5]), 19)
        .unwrap();
    run.advance(16, InputState::default()).unwrap();
    run.world()
        .get::<NavigationAgentState2d>(fixture::ACTOR)
        .unwrap()
        .clone()
}

fn complete_state() -> NavigationAgentState2d {
    let mut state = running_state();
    let sample = state.sample.as_mut().unwrap();
    sample.crowd = Some(NavigationCrowdSample2d {
        owner: fixture::ACTOR.into(),
        policy: NavigationCrowd2d {
            neighbor_distance: 10.,
            horizon_ticks: 30,
            priority: 0,
        },
        neighbors: vec![NavigationNeighbor2d {
            entity: fixture::WALL.into(),
            position: sample.start,
            velocity: [0.; 2],
            radius: 0.2,
            priority: -1,
        }],
        clear: [true; 9],
    });
    state
}

fn wire_safe(value: &Value) -> bool {
    match value {
        Value::Number(value) => {
            !value.as_u64().is_some_and(|n| n > SAFE_INTEGER)
                && !value.as_i64().is_some_and(|n| n < -(SAFE_INTEGER as i64))
                && !value
                    .as_f64()
                    .is_some_and(|n| n.abs() > SAFE_INTEGER as f64)
        }
        Value::Array(values) => values.iter().all(wire_safe),
        Value::Object(values) => values.values().all(wire_safe),
        _ => true,
    }
}

fn assert_equivalent(value: &NavigationAgentState2d) {
    assert!(eligible(value));
    let encoded = serde_json::to_value(value).unwrap();
    assert!(wire_safe(&encoded));
    let decoded = NavigationAgentState2d::deserialize(&encoded).unwrap();
    // Comparing serialized bytes also distinguishes signed-zero bits and number
    // representations that Value::PartialEq would merge.
    assert_eq!(
        serde_json::to_vec(value).unwrap(),
        serde_json::to_vec(&decoded).unwrap()
    );
    assert_eq!(validation::state(value), validation::state(&decoded));
}

fn numeric_paths(value: &Value, path: &str, output: &mut Vec<(String, bool)>) {
    match value {
        Value::Number(number) => output.push((path.into(), number.is_f64())),
        Value::Array(values) => {
            for (index, value) in values.iter().enumerate() {
                numeric_paths(value, &format!("{path}/{index}"), output);
            }
        }
        Value::Object(values) => {
            for (name, value) in values {
                let escaped = name.replace('~', "~0").replace('/', "~1");
                numeric_paths(value, &format!("{path}/{escaped}"), output);
            }
        }
        _ => (),
    }
}

#[test]
fn live_navigation_guard_matches_roundtrip_for_valid_and_finite_invalid_states() {
    assert_equivalent(&NavigationAgentState2d::default());
    let healthy = running_state();
    assert!(validation::state(&healthy).is_ok());
    assert_equivalent(&healthy);
    let complete = complete_state();
    assert_equivalent(&complete);
    let source = serde_json::to_value(&complete).unwrap();
    for (path, replacement) in [
        ("/admitted_tick", json!(SAFE_INTEGER)),
        ("/request/revision", json!(0)),
        ("/waypoint", json!(1000)),
        ("/sample/settings/speed", json!(-1.)),
        ("/sample/crowd/neighbors/0/radius", json!(-1.)),
        ("/route/source_hash", json!("invalid")),
        ("/last_motion/tick", json!(SAFE_INTEGER)),
    ] {
        let mut encoded = source.clone();
        *encoded.pointer_mut(path).unwrap() = replacement;
        let state = NavigationAgentState2d::deserialize(&encoded).unwrap();
        assert_equivalent(&state);
        assert!(validation::state(&state).is_err(), "{path}");
    }
}

#[test]
fn live_navigation_guard_visits_every_nested_float_and_wide_integer() {
    let source = serde_json::to_value(complete_state()).unwrap();
    let mut paths = Vec::new();
    numeric_paths(&source, "", &mut paths);
    let mut floats = 0;
    let mut wide_integers = 0;
    for (path, float) in paths {
        let mut encoded = source.clone();
        *encoded.pointer_mut(&path).unwrap() = if float {
            floats += 1;
            json!(18_014_398_509_481_984_f32)
        } else {
            json!(SAFE_INTEGER + 1)
        };
        let Ok(state) = NavigationAgentState2d::deserialize(&encoded) else {
            // u8/u16/u32/i16 cannot represent an unsafe wire integer.
            assert!(!float, "{path}");
            continue;
        };
        if !float {
            wide_integers += 1;
        }
        assert!(!eligible(&state), "Missed numeric field {path}");
    }
    assert!(floats > 30);
    assert!(wide_integers >= 8);
}

#[test]
fn live_navigation_guard_preserves_nested_signed_zero_and_finite_float_bits() {
    let source = serde_json::to_value(complete_state()).unwrap();
    let mut paths = Vec::new();
    numeric_paths(&source, "", &mut paths);
    for (path, float) in paths {
        if !float {
            continue;
        }
        for value in [-0., f32::from_bits(1), -f32::from_bits(1), 1.5] {
            let mut encoded = source.clone();
            *encoded.pointer_mut(&path).unwrap() = json!(value);
            let state = NavigationAgentState2d::deserialize(&encoded).unwrap();
            assert_equivalent(&state);
        }
    }
}

#[test]
fn live_navigation_guard_falls_back_for_optional_and_deep_nonfinite_values() {
    for nonfinite in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let source = complete_state();
        let mut variants = Vec::new();
        let mut state = source.clone();
        state.sample.as_mut().unwrap().settings.destination = Some([nonfinite, 0.]);
        variants.push(state);
        let mut state = source.clone();
        state.sample.as_mut().unwrap().target = Some([0., nonfinite]);
        variants.push(state);
        let mut state = source.clone();
        state
            .route
            .as_mut()
            .unwrap()
            .route
            .as_mut()
            .unwrap()
            .waypoints[0][0] = nonfinite;
        variants.push(state);
        let mut state = source.clone();
        state
            .sample
            .as_mut()
            .unwrap()
            .crowd
            .as_mut()
            .unwrap()
            .neighbors[0]
            .velocity[1] = nonfinite;
        variants.push(state);
        let mut state = source;
        state.last_motion.as_mut().unwrap().applied_translation[0] = nonfinite;
        variants.push(state);
        for state in variants {
            assert!(!eligible(&state));
            let encoded = serde_json::to_value(&state).unwrap();
            assert!(NavigationAgentState2d::deserialize(&encoded).is_err());
        }
    }
}

#[test]
fn live_navigation_guard_observes_mutations_and_exact_saved_continuation() {
    let source = fixture::scene([6.5, 4.5]);
    let mut run = fixture::builder()
        .unwrap()
        .build(source.clone(), 19)
        .unwrap();
    run.advance(16, InputState::default()).unwrap();
    let state = run
        .world()
        .get::<NavigationAgentState2d>(fixture::ACTOR)
        .unwrap();
    assert_equivalent(state);
    let encoded = serde_json::to_vec(&run.checkpoint().unwrap()).unwrap();
    let checkpoint = serde_json::from_slice(&encoded).unwrap();
    let mut restored = fixture::builder()
        .unwrap()
        .restore_checkpoint(source, checkpoint)
        .unwrap();
    for _ in 0..5 {
        run.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(run.snapshot().unwrap(), restored.snapshot().unwrap());
        assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
        assert_equivalent(
            run.world()
                .get::<NavigationAgentState2d>(fixture::ACTOR)
                .unwrap(),
        );
    }
    let mut mutated = running_state();
    mutated.sample.as_mut().unwrap().settings.speed = -1.;
    let result = run.edited_candidate(|world| {
        *world
            .get_mut::<NavigationAgentState2d>(fixture::ACTOR)
            .unwrap() = mutated;
        let scene = world.scene()?;
        let expected = scene.validate_with_registry(world.model_registry());
        assert!(!expected.is_empty());
        assert_eq!(
            world.validate(),
            Err(serde_json::to_string(&expected).unwrap())
        );
        Ok(())
    });
    assert!(result.is_err());
    assert!(run.world().validate().is_ok());
}

#[test]
fn live_navigation_guard_composition_registry_omits_payloads_with_exact_diagnostics() {
    let mut run = composition::engine(8).unwrap();
    run.advance(16, InputState::default()).unwrap();
    let complete = run.world().scene().unwrap();
    let registry = run.model_registry();
    let present = complete
        .entities
        .values()
        .flat_map(|entity| entity.components.keys().map(String::as_str))
        .collect();
    assert!(
        registry
            .runtime_validation_components(&present)
            .contains(NAVIGATION_AGENT_STATE2D),
        "The existing composition registry must permit actual payload omission"
    );
    assert!(run.world().validate().is_ok());
    let id = complete
        .entities
        .iter()
        .find(|(_, entity)| entity.components.contains_key(NAVIGATION_AGENT_STATE2D))
        .unwrap()
        .0;
    let original = run.world().get::<NavigationAgentState2d>(id).unwrap();
    let mut malformed = original.clone();
    malformed.sample.as_mut().unwrap().settings.speed = -1.;
    for state in [original, &malformed] {
        assert!(eligible(state));
        let mut full = complete.clone();
        full.entities
            .get_mut(id)
            .unwrap()
            .components
            .insert(NAVIGATION_AGENT_STATE2D.into(), json!(state));
        let expected = full.validate_with_registry(registry);
        let mut withheld = full;
        withheld
            .entities
            .get_mut(id)
            .unwrap()
            .components
            .insert(NAVIGATION_AGENT_STATE2D.into(), Value::Null);
        let mut live = engine_model::RuntimeValidationValues::default();
        live.insert(id, NAVIGATION_AGENT_STATE2D, state);
        assert_eq!(
            withheld.validate_runtime_projection(registry, &live),
            expected
        );
    }
}
