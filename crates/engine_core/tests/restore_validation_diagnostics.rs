use engine_core::{EngineBuilder, EngineWorld};
use engine_model::{EntityDef, Scene};
use std::cell::RefCell;
use std::collections::BTreeMap;

thread_local! {
    static OBSERVED: RefCell<(bool, Vec<u8>)> = const { RefCell::new((false, Vec::new())) };
}

fn first(_: &EngineWorld) -> Result<(), String> {
    OBSERVED.with(|observed| {
        let mut observed = observed.borrow_mut();
        observed.1.push(1);
        if observed.0 {
            Err("first restore validator failed".into())
        } else {
            Ok(())
        }
    })
}

fn second(_: &EngineWorld) -> Result<(), String> {
    OBSERVED.with(|observed| observed.borrow_mut().1.push(2));
    Ok(())
}

fn take_calls() -> Vec<u8> {
    OBSERVED.with(|observed| std::mem::take(&mut observed.borrow_mut().1))
}

fn source() -> Scene {
    Scene {
        schema_version: 1,
        id: "bc300000-0000-4000-8000-000000000000".into(),
        label: "Restore diagnostic".into(),
        entities: BTreeMap::from([(
            "bc300000-0000-4000-8000-000000000001".into(),
            EntityDef {
                label: "Probe".into(),
                parent: None,
                components: BTreeMap::new(),
            },
        )]),
    }
}

#[test]
fn indexed_restore_diagnostics_preserve_callback_order_results_and_complete_state() {
    let builtin_count = EngineBuilder::new()
        .build(source(), 0)
        .unwrap()
        .restore_validator_count();
    let mut builder = EngineBuilder::new();
    builder
        .add_restore_validator(first)
        .add_restore_validator(second);
    let engine = builder.build(source(), 0).unwrap();
    assert_eq!(engine.restore_validator_count(), builtin_count + 2);
    let snapshot = engine.snapshot().unwrap();
    let checkpoint = engine.checkpoint().unwrap();
    take_calls();

    // Each index executes that callback alone, regardless of earlier indices.
    engine
        .validate_restore_validator(builtin_count + 1)
        .unwrap();
    assert_eq!(take_calls(), [2]);
    engine.validate_restore_validator(builtin_count).unwrap();
    assert_eq!(take_calls(), [1]);
    for index in 0..engine.restore_validator_count() {
        engine.validate_restore_validator(index).unwrap();
    }
    assert_eq!(take_calls(), [1, 2]);
    assert_eq!(engine.snapshot().unwrap(), snapshot);
    assert_eq!(engine.checkpoint().unwrap(), checkpoint);
    take_calls();

    // Diagnostics return the original error without quarantining or advancing
    // the engine, and never execute another callback after the indexed failure.
    OBSERVED.with(|observed| observed.borrow_mut().0 = true);
    assert_eq!(
        engine.validate_restore_validator(builtin_count),
        Err("first restore validator failed".into())
    );
    assert_eq!(take_calls(), [1]);
    engine
        .validate_restore_validator(builtin_count + 1)
        .unwrap();
    assert_eq!(take_calls(), [2]);
    for index in [engine.restore_validator_count(), usize::MAX] {
        assert!(
            engine
                .validate_restore_validator(index)
                .unwrap_err()
                .contains("out of range")
        );
        assert!(take_calls().is_empty());
    }
    OBSERVED.with(|observed| observed.borrow_mut().0 = false);
    assert_eq!(engine.snapshot().unwrap(), snapshot);
    assert_eq!(engine.checkpoint().unwrap(), checkpoint);
}

#[test]
fn detailed_profiles_observe_callbacks_once_in_order_and_stop_at_the_first_fault() {
    use engine_core::{InputState, ProfileOptions, ValidationPolicy};
    let options = ProfileOptions {
        restore_validators: true,
        ..Default::default()
    };
    let mut builder = EngineBuilder::new();
    for invalid in ["", "#0", "with/slash"] {
        assert!(builder.add_named_restore_validator(invalid, first).is_err());
    }
    builder
        .add_named_restore_validator("fixture.first", first)
        .unwrap();
    assert!(
        builder
            .add_named_restore_validator("fixture.first", second)
            .is_err()
    );
    builder.add_restore_validator(second);

    let mut engine = builder.clone().build(source(), 0).unwrap();
    let mut ordinary = builder.build(source(), 0).unwrap();
    let last = engine.restore_validator_count() - 1;
    take_calls();
    let mut now = 0.;
    let mut clock = || {
        now += 1.;
        now
    };
    let (result, tick) =
        engine.step_profiled_with_options(InputState::default(), &mut clock, options);
    result.unwrap();
    assert_eq!(take_calls(), [1, 2]);
    assert_eq!(tick.restore_validators.len(), last + 1);
    assert_eq!(tick.restore_validators[last - 1].name, "fixture.first");
    assert_eq!(tick.restore_validators[last].name, format!("#{last}"));
    assert!(
        tick.restore_validators
            .iter()
            .all(|sample| sample.duration_ms == 1.)
    );
    let parent = tick
        .phases
        .iter()
        .find(|sample| sample.name == "restore_validation")
        .unwrap();
    assert_eq!(
        parent.duration_ms,
        (2 * tick.restore_validators.len() + 1) as f64
    );
    let (result, default_tick) = ordinary.step_profiled(InputState::default(), &mut clock);
    result.unwrap();
    assert!(default_tick.restore_validators.is_empty());
    assert!(
        serde_json::to_value(default_tick)
            .unwrap()
            .get("restore_validators")
            .is_none()
    );
    assert_eq!(take_calls(), [1, 2]);
    assert_eq!(engine.snapshot().unwrap(), ordinary.snapshot().unwrap());
    let save = ordinary.checkpoint().unwrap();
    assert_eq!(engine.checkpoint().unwrap(), save);
    engine.restore(save).unwrap();

    engine
        .set_validation_policy(ValidationPolicy::Periodic { every: 5 })
        .unwrap();
    // A skipped step reports the existing zero parent and no child attempts.
    let mut skipped = false;
    for _ in 0..5 {
        take_calls();
        let (result, tick) =
            engine.step_profiled_with_options(InputState::default(), &mut || 0., options);
        result.unwrap();
        if tick.restore_validators.is_empty() {
            assert!(take_calls().is_empty());
            assert_eq!(
                tick.phases
                    .iter()
                    .find(|p| p.name == "restore_validation")
                    .unwrap()
                    .duration_ms,
                0.
            );
            skipped = true;
            break;
        }
    }
    assert!(skipped);
    engine
        .set_validation_policy(ValidationPolicy::Full)
        .unwrap();
    take_calls();
    OBSERVED.with(|observed| observed.borrow_mut().0 = true);
    let (result, tick) =
        engine.step_profiled_with_options(InputState::default(), &mut || 0., options);
    OBSERVED.with(|observed| observed.borrow_mut().0 = false);
    assert_eq!(result.unwrap_err(), "first restore validator failed");
    assert_eq!(take_calls(), [1]);
    assert_eq!(tick.failed_phase.as_deref(), Some("restore_validation"));
    assert_eq!(
        tick.restore_validators.last().unwrap().name,
        "fixture.first"
    );
    assert_eq!(tick.restore_validators.len(), last);
    assert!(tick.restore_validators.iter().all(|p| p.duration_ms == 0.));
}
