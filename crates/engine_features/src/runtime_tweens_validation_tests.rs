use super::*;
use engine_core::{Component, Engine, InputState};
use serde::ser::Error as _;
use std::cell::RefCell;

const FIRST: &str = "a5150000-0000-4000-8000-000000000001";
const LATER: &str = "a5150000-0000-4000-8000-000000000002";
const PROBE: &str = "test.projection_probe@1";

#[derive(Clone, Copy)]
enum Failure {
    Codec,
    IntegerWire,
    FloatWire,
}

#[derive(Default)]
struct ProbeCalls {
    calls: Vec<&'static str>,
    first_encodings: usize,
    failure: Option<Failure>,
}

thread_local! {
    static CALLS: RefCell<ProbeCalls> = RefCell::default();
}

fn arm(failure: Option<Failure>, first_encodings: usize) {
    CALLS.with(|calls| {
        *calls.borrow_mut() = ProbeCalls {
            failure,
            first_encodings,
            ..Default::default()
        };
    });
}

fn take_calls() -> Vec<&'static str> {
    CALLS.with(|calls| std::mem::take(&mut *calls.borrow_mut()).calls)
}

#[derive(Component, Clone, Deserialize)]
struct Probe {
    order: u8,
    number: f64,
}

impl Serialize for Probe {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let failure = CALLS.with(|calls| {
            let mut calls = calls.borrow_mut();
            calls.calls.push(if self.order == 1 {
                "encode_first"
            } else {
                "encode_later"
            });
            if self.order == 1 {
                calls.first_encodings += 1;
                if calls.first_encodings == 2 {
                    return calls.failure;
                }
            }
            None
        });
        let number = match failure {
            Some(Failure::Codec) => {
                return Err(S::Error::custom(
                    "First codec failed on its second projection",
                ));
            }
            Some(Failure::IntegerWire) => json!(9_007_199_254_740_992_u64),
            Some(Failure::FloatWire) => json!(1e30),
            None => json!(self.number),
        };
        json!({"order":self.order,"number":number}).serialize(serializer)
    }
}

fn validate_probe(probe: &Probe) -> Result<(), String> {
    CALLS.with(|calls| {
        calls.borrow_mut().calls.push(if probe.order == 1 {
            "validate_first"
        } else {
            "validate_later"
        });
    });
    Ok(())
}

fn source() -> engine_model::Scene {
    serde_json::from_value(json!({
        "schema_version":1,
        "id":"a5150000-0000-4000-8000-000000000000",
        "label":"Empty tween projection contract",
        "entities":{
            FIRST:{"label":"First codec","components":{PROBE:{"order":1,"number":-0.0}}},
            LATER:{"label":"Later codec","components":{PROBE:{"order":2,"number":0.5}}}
        }
    }))
    .unwrap()
}

fn engine() -> Engine {
    arm(None, 0);
    let mut builder = EngineBuilder::new();
    builder
        .register_component::<Probe>(PROBE, json!({}), validate_probe)
        .unwrap();
    builder.add_plugin(crate::FeaturesPlugin).unwrap();
    let engine = builder.build(source(), 7).unwrap();
    take_calls();
    engine
}

#[test]
fn empty_tween_projection_keeps_custom_second_pass_errors_and_quarantine() {
    for failure in [Failure::Codec, Failure::IntegerWire, Failure::FloatWire] {
        // The original complete projection supplies an independent error oracle.
        let reference = engine();
        arm(Some(failure), 1);
        let expected = reference.world().scene().unwrap_err();
        assert_eq!(take_calls(), ["encode_first"]);

        let mut run = engine();
        arm(Some(failure), 0);
        assert_eq!(run.step(InputState::default()).unwrap_err(), expected);
        assert_eq!(
            take_calls(),
            [
                "encode_first",
                "encode_later",
                "validate_first",
                "validate_later",
                "encode_first",
            ]
        );
        assert_eq!(run.tick(), 1);
        assert_eq!(
            run.checkpoint().unwrap_err(),
            "Cannot checkpoint a faulted world"
        );
        assert!(
            run.step(InputState::default())
                .unwrap_err()
                .contains(&expected)
        );
        assert!(take_calls().is_empty());
    }
}

#[test]
fn empty_tweens_keep_ordinary_codecs_and_signed_zero_save_continuation() {
    let mut run = engine();
    arm(None, 0);
    run.step(InputState::default()).unwrap();
    assert_eq!(
        take_calls(),
        [
            "encode_first",
            "encode_later",
            "validate_first",
            "validate_later",
            "encode_first",
            "encode_later",
        ]
    );
    assert_eq!(
        run.world().get::<Probe>(FIRST).unwrap().number.to_bits(),
        (-0.0_f64).to_bits()
    );
    let saved = run.checkpoint().unwrap();
    assert_eq!(
        saved.scene.entities[FIRST].components[PROBE]["number"]
            .as_f64()
            .unwrap()
            .to_bits(),
        (-0.0_f64).to_bits()
    );
    let mut restored = run.restored_candidate(saved.clone()).unwrap();
    assert_eq!(saved, restored.checkpoint().unwrap());
    run.step(InputState::default()).unwrap();
    restored.step(InputState::default()).unwrap();
    assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
    take_calls();
}

#[test]
fn empty_tween_state_and_registry_checks_keep_their_original_precedence() {
    let mut empty = source();
    empty.entities.clear();
    let no_resource = EngineBuilder::new().build(empty.clone(), 7).unwrap();
    assert_eq!(
        validate_world(no_resource.world()).unwrap_err(),
        "Missing runtime tweens"
    );

    fn check_mutations(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
        world.resource_mut::<Tweens>().unwrap().serial = MAX_SERIAL + 1;
        assert_eq!(
            validate_world(world).unwrap_err(),
            "Tween capacity or serial exceeded"
        );
        world.resource_mut::<Tweens>().unwrap().serial = 0;
        assert_eq!(
            validate_world(world).unwrap_err(),
            "Missing tween target registry"
        );
        Ok(())
    }
    let mut builder = EngineBuilder::new();
    // Exercise this private validator after an unchecked typed mutation,
    // independently of the earlier resource callback and its wire checks.
    builder
        .register_resource(RUNTIME_TWEENS, Tweens::default(), |_| Ok(()))
        .unwrap();
    builder
        .add_system(
            SystemDescriptor::new("test.private_tween_validation"),
            check_mutations,
        )
        .unwrap();
    let mut run = builder.build(empty, 7).unwrap();
    run.step(InputState::default()).unwrap();
}
