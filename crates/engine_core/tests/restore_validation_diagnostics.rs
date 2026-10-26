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
