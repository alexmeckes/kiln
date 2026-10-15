use bevy_ecs::prelude::Component;
use engine_core::{ClockFields, EngineBuilder, InputState};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
const ID: &str = "dc000000-0000-4000-8000-000000000001";
#[derive(Component, Clone, Serialize, Deserialize)]
struct Timer {
    deadline: u64,
    elapsed: u64,
    optional: Option<u64>,
    frames: Vec<Frame>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Frame {
    tick: u64,
}
fn builder() -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder
        .register_component::<Timer>("test.timer@1", json!({}), |_| Ok(()))
        .unwrap();
    builder
        .register_component_clock_fields::<Timer>(
            "test.timer@1",
            ClockFields::new(&["/deadline", "/optional", "/frames/*/tick"]),
        )
        .unwrap();
    builder
}
fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "dc000000-0000-4000-8000-000000000002".into(),
        label: "Dormancy".into(),
        entities: BTreeMap::from([(
            ID.into(),
            EntityDef {
                label: "Timer".into(),
                parent: None,
                components: BTreeMap::from([(
                    "test.timer@1".into(),
                    json!({"deadline":5,"elapsed":2,"optional":null,"frames":[{"tick":0}]}),
                )]),
            },
        )]),
    }
}
#[test]
fn resume_shifts_declared_clocks_and_freezes_local_values_without_mutating_source() {
    let mut engine = builder().build(scene(), 7).unwrap();
    engine.step(InputState::default()).unwrap();
    let original = engine.checkpoint().unwrap();
    let resumed = engine.dormant_candidate(101).unwrap();
    let timer = resumed.world().get::<Timer>(ID).unwrap();
    assert_eq!(
        (timer.deadline, timer.elapsed, timer.frames[0].tick),
        (105, 2, 100)
    );
    assert_eq!(timer.optional, None);
    assert_eq!(engine.checkpoint().unwrap().checksum, original.checksum);
    assert_eq!(resumed.tick(), 101);
    assert!(engine.dormant_candidate(0).is_err());
    assert!(engine.dormant_candidate(engine_core::MAX_TICK).is_err());
    assert_eq!(engine.checkpoint().unwrap().checksum, original.checksum);
}
#[test]
fn clock_contracts_require_matching_types_nonoverlapping_paths_and_pin_catalog() {
    let mut builder = builder();
    assert!(
        builder
            .register_component_clock_fields::<Timer>("absent", ClockFields::new(&["/tick"]))
            .is_err()
    );
    assert!(
        builder
            .register_component_clock_fields::<Timer>(
                "test.timer@1",
                ClockFields::new(&["/deadline"])
            )
            .is_err()
    );
    let pinned = builder.build(scene(), 7).unwrap();
    let mut other = EngineBuilder::new();
    other
        .register_component::<Timer>("test.timer@1", json!({}), |_| Ok(()))
        .unwrap();
    assert!(
        other
            .register_component_clock_fields::<Timer>(
                "test.timer@1",
                ClockFields::new(&["/frames/*/tick", "/frames/*"])
            )
            .is_err()
    );
    let mut different = other.build(scene(), 7).unwrap();
    assert!(different.restore(pinned.checkpoint().unwrap()).is_err());
}
