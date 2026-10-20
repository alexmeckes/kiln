use engine_core::{Component, SystemWatchConfig, SystemWatchObservation, SystemWatchSelector};
use engine_core::{EngineBuilder, InputState, SystemDescriptor};
use engine_model::Scene;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const ENTITY: &str = "10000000-0000-4000-8000-000000000002";
#[derive(Component, Clone, Serialize, Deserialize)]
struct Watched(Value);
#[derive(Clone, Serialize, Deserialize)]
struct State(Value);
fn config(selectors: Vec<SystemWatchSelector>) -> SystemWatchConfig {
    SystemWatchConfig {
        selectors,
        max_value_bytes: 4096,
        max_trace_bytes: 65536,
    }
}
fn resource(pointer: &str) -> SystemWatchSelector {
    SystemWatchSelector::Resource {
        resource: "test.state@1".into(),
        pointer: pointer.into(),
    }
}
fn component(pointer: &str) -> SystemWatchSelector {
    SystemWatchSelector::Component {
        entity: ENTITY.into(),
        component: "test.watched@1".into(),
        pointer: pointer.into(),
    }
}
fn watched_builder() -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder
        .register_component::<Watched>("test.watched@1", json!({}), |_| Ok(()))
        .unwrap();
    builder
        .register_resource(
            "test.state@1",
            State(json!({"value":0,"nullable":null})),
            |_| Ok(()),
        )
        .unwrap();
    builder
}
fn definition() -> engine_model::EntityDef {
    engine_model::EntityDef {
        label: "Watched".into(),
        parent: None,
        components: BTreeMap::from([
            (
                "engine.transform3d@1".into(),
                json!(engine_core::Transform::default()),
            ),
            ("test.watched@1".into(), json!({"value":0})),
        ]),
    }
}
fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "10000000-0000-4000-8000-000000000001".into(),
        label: "Trace".into(),
        entities: BTreeMap::new(),
    }
}
#[test]
fn tracing_preserves_state_and_attributes_only_emitted_events() {
    let make = || {
        let mut b = EngineBuilder::new();
        b.add_system(SystemDescriptor::new("fixture.emit"), |w, _| {
            for _ in 0..300 {
                w.emit("signal", "", None, "observed");
            }
            Ok(())
        })
        .unwrap();
        b.build(scene(), 1).unwrap()
    };
    let mut plain = make();
    let mut observed = make();
    plain.step(InputState::default()).unwrap();
    let (result, trace) = observed.step_traced(InputState::default());
    result.unwrap();
    assert_eq!(plain.snapshot().unwrap(), observed.snapshot().unwrap());
    assert_eq!(trace[0].system, "fixture.emit");
    assert_eq!(trace[0].events.len(), 256);
    assert_eq!(trace[0].events_dropped, 44);
    let cp = observed.checkpoint().unwrap();
    observed.restore(cp).unwrap();
    assert_eq!(plain.snapshot().unwrap(), observed.snapshot().unwrap());
}
#[test]
fn failing_system_is_recorded_and_trace_is_not_checkpoint_state() {
    let mut b = EngineBuilder::new();
    b.add_system(SystemDescriptor::new("fixture.fail"), |w, _| {
        w.emit("before_failure", "", None, "observed");
        Err("intentional".into())
    })
    .unwrap();
    let mut e = b.build(scene(), 1).unwrap();
    let (result, trace) = e.step_traced(InputState::default());
    assert!(result.unwrap_err().contains("fixture.fail"));
    assert_eq!(trace.len(), 1);
    assert_eq!(trace[0].events.len(), 1);
    assert_eq!(trace[0].fault.as_deref(), Some("intentional"));
    assert!(e.checkpoint().is_err());
}

#[test]
fn observes_overwrites_at_each_callback_and_preserves_complete_saves() {
    let make = || {
        let mut b = watched_builder();
        b.add_system(SystemDescriptor::new("first"), |world, _| {
            world.resource_mut::<State>().unwrap().0["value"] = json!(7);
            Ok(())
        })
        .unwrap();
        b.add_system(
            SystemDescriptor::new("second").after("first"),
            |world, _| {
                world.resource_mut::<State>().unwrap().0["value"] = json!(0);
                Ok(())
            },
        )
        .unwrap();
        b.build(scene(), 1).unwrap()
    };
    let mut plain = make();
    let mut observed = make();
    let config = config(vec![resource("/value")]);
    for _ in 0..2 {
        plain.step(InputState::default()).unwrap();
        let (result, trace) = observed.step_watched(InputState::default(), &config);
        result.unwrap();
        assert_eq!(
            trace.iter().map(|s| s.system.as_str()).collect::<Vec<_>>(),
            vec!["first", "second"]
        );
        let changes = trace
            .iter()
            .map(|s| &s.watched.as_ref().unwrap().changes[0])
            .collect::<Vec<_>>();
        assert_eq!(
            changes[0].before,
            SystemWatchObservation::Present { value: json!(0) }
        );
        assert_eq!(
            changes[0].after,
            SystemWatchObservation::Present { value: json!(7) }
        );
        assert_eq!(changes[1].after, changes[0].before);
        assert_eq!(plain.snapshot().unwrap(), observed.snapshot().unwrap());
        assert_eq!(plain.checkpoint().unwrap(), observed.checkpoint().unwrap());
    }
    let checkpoint = observed.checkpoint().unwrap();
    observed.restore(checkpoint).unwrap();
    assert_eq!(plain.checkpoint().unwrap(), observed.checkpoint().unwrap());
}

#[test]
fn presence_null_fields_and_incarnations_remain_distinct() {
    let mut b = watched_builder();
    b.add_system(SystemDescriptor::new("a.spawn"), |world, _| {
        world.spawn(ENTITY, definition())
    })
    .unwrap();
    b.add_system(
        SystemDescriptor::new("b.edit").after("a.spawn"),
        |world, _| {
            world.get_mut::<Watched>(ENTITY).unwrap().0["value"] = Value::Null;
            Ok(())
        },
    )
    .unwrap();
    b.add_system(
        SystemDescriptor::new("c.remove").after("b.edit"),
        |world, _| world.remove_component::<Watched>(ENTITY).map(|_| ()),
    )
    .unwrap();
    b.add_system(
        SystemDescriptor::new("d.despawn").after("c.remove"),
        |world, _| world.despawn(ENTITY).map(|_| ()),
    )
    .unwrap();
    b.add_system(
        SystemDescriptor::new("e.respawn").after("d.despawn"),
        |world, _| world.spawn(ENTITY, definition()),
    )
    .unwrap();
    b.add_system(
        SystemDescriptor::new("f.replace").after("e.respawn"),
        |world, _| {
            world.despawn(ENTITY)?;
            world.spawn(ENTITY, definition())
        },
    )
    .unwrap();
    let mut engine = b.build(scene(), 1).unwrap();
    let (result, trace) = engine.step_watched(
        InputState::default(),
        &config(vec![component("/value"), component("/absent")]),
    );
    result.unwrap();
    let change = |system: usize| &trace[system].watched.as_ref().unwrap().changes[0];
    assert_eq!(
        change(0).before,
        SystemWatchObservation::Missing {
            reason: "entity".into()
        }
    );
    assert_eq!(
        change(1).after,
        SystemWatchObservation::Present { value: Value::Null }
    );
    assert_eq!(
        change(2).after,
        SystemWatchObservation::Missing {
            reason: "component".into()
        }
    );
    assert_eq!(
        change(3).after,
        SystemWatchObservation::Missing {
            reason: "entity".into()
        }
    );
    assert_ne!(change(4).after_generation, change(0).after_generation);
    assert_eq!(change(5).before, change(5).after);
    assert_ne!(change(5).before_generation, change(5).after_generation);
    assert_eq!(
        trace[0].watched.as_ref().unwrap().changes[1].after,
        SystemWatchObservation::Missing {
            reason: "field".into()
        }
    );
}

#[test]
fn invalid_selection_is_rejected_before_boundary_and_never_faults_engine() {
    let mut b = watched_builder();
    b.add_system(SystemDescriptor::new("work"), |world, _| {
        world.resource_mut::<State>().unwrap().0 = json!(1);
        Ok(())
    })
    .unwrap();
    let mut engine = b.build(scene(), 1).unwrap();
    let before = engine.checkpoint().unwrap();
    for bad in [
        config(vec![resource("bad")]),
        config(vec![resource("/~2")]),
        config(vec![resource("/value"), resource("/value")]),
        config(vec![SystemWatchSelector::Resource {
            resource: "unknown".into(),
            pointer: String::new(),
        }]),
        SystemWatchConfig {
            max_value_bytes: 16385,
            ..config(vec![resource("")])
        },
        SystemWatchConfig {
            max_trace_bytes: 262145,
            ..config(vec![resource("")])
        },
    ] {
        let (result, trace) = engine.step_watched(InputState::default(), &bad);
        assert!(result.is_err());
        assert!(trace.is_empty());
        assert_eq!(engine.checkpoint().unwrap(), before);
    }
    engine.step(InputState::default()).unwrap();
    assert_eq!(engine.tick(), 1);
}

#[test]
fn watch_registration_names_exclude_authoring_schemas_without_runtime_codecs() {
    let mut builder = watched_builder();
    builder
        .model_registry_mut()
        .register_raw("test.authoring_only@1", json!({}), |_, _| Vec::new())
        .unwrap();
    let mut engine = builder.build(scene(), 1).unwrap();
    assert!(
        engine.catalog()["components"]
            .get("test.authoring_only@1")
            .is_some()
    );
    let registrations = engine.system_watch_registrations();
    assert!(
        !registrations
            .components
            .iter()
            .any(|name| name == "test.authoring_only@1")
    );
    assert!(
        registrations
            .components
            .iter()
            .any(|name| name == "test.watched@1")
    );
    assert!(
        registrations
            .resources
            .iter()
            .any(|name| name == "test.state@1")
    );
    let before = engine.checkpoint().unwrap();
    let mut selector = component("");
    if let SystemWatchSelector::Component { component, .. } = &mut selector {
        *component = "test.authoring_only@1".into();
    }
    let (result, trace) = engine.step_watched(InputState::default(), &config(vec![selector]));
    assert!(result.unwrap_err().contains("Unknown watched component"));
    assert!(trace.is_empty());
    assert_eq!(engine.checkpoint().unwrap(), before);
}

#[test]
fn failed_callback_retains_observed_changes_without_hiding_original_fault() {
    let mut b = watched_builder();
    b.add_system(SystemDescriptor::new("fail"), |world, _| {
        world.resource_mut::<State>().unwrap().0["value"] = json!(9);
        Err("original failure".into())
    })
    .unwrap();
    let mut engine = b.build(scene(), 1).unwrap();
    let (result, trace) =
        engine.step_watched(InputState::default(), &config(vec![resource("/value")]));
    assert_eq!(result.unwrap_err(), "fail: original failure");
    assert_eq!(trace[0].fault.as_deref(), Some("original failure"));
    assert_eq!(
        trace[0].watched.as_ref().unwrap().changes[0].after,
        SystemWatchObservation::Present { value: json!(9) }
    );
    assert!(engine.checkpoint().is_err());
}

#[test]
fn truncation_bounds_complete_trace_and_keeps_runtime_fault() {
    let mut b = watched_builder();
    b.add_system(SystemDescriptor::new("a.large"), |world, _| {
        world.resource_mut::<State>().unwrap().0["value"] = json!("x".repeat(20_000));
        world.emit("large", "", None, &"x".repeat(30_000));
        Ok(())
    })
    .unwrap();
    for n in 0..100 {
        b.add_system(
            SystemDescriptor::new(format!("b.{n:03}")).after("a.large"),
            |_, _| Ok(()),
        )
        .unwrap();
    }
    b.add_system(SystemDescriptor::new("z.fail").after("b.099"), |_, _| {
        Err("after budget".into())
    })
    .unwrap();
    let mut engine = b.build(scene(), 1).unwrap();
    let config = SystemWatchConfig {
        max_value_bytes: 8,
        max_trace_bytes: 1024,
        ..config(vec![resource("/value")])
    };
    let (result, trace) = engine.step_watched(InputState::default(), &config);
    assert_eq!(result.unwrap_err(), "z.fail: after budget");
    assert!(serde_json::to_vec(&trace).unwrap().len() <= config.max_trace_bytes);
    assert!(trace[0].watched.as_ref().unwrap().truncated);
    assert_eq!(trace[0].events_dropped, 1);
    assert_eq!(trace[0].watched.as_ref().unwrap().systems_dropped, 101);
}

#[test]
fn oversized_values_are_explicit_and_same_callback_reverts_are_invisible() {
    let mut b = watched_builder();
    b.add_system(SystemDescriptor::new("a.large"), |world, _| {
        world.resource_mut::<State>().unwrap().0["value"] = json!("x".repeat(100));
        Ok(())
    })
    .unwrap();
    b.add_system(
        SystemDescriptor::new("b.revert").after("a.large"),
        |world, _| {
            let state = world.resource_mut::<State>().unwrap();
            state.0["value"] = json!(123);
            state.0["value"] = json!("x".repeat(100));
            Ok(())
        },
    )
    .unwrap();
    let mut engine = b.build(scene(), 1).unwrap();
    let config = SystemWatchConfig {
        max_value_bytes: 8,
        ..config(vec![resource("/value"), resource("/nullable")])
    };
    let (result, trace) = engine.step_watched(InputState::default(), &config);
    result.unwrap();
    assert!(matches!(
        trace[0].watched.as_ref().unwrap().changes[0].after,
        SystemWatchObservation::Truncated { .. }
    ));
    assert_eq!(
        trace[1].watched.as_ref().unwrap().changes.len(),
        1,
        "both truncated samples remain explicit; unchanged null omitted"
    );
}

#[test]
fn exact_same_callback_revert_has_no_net_observation() {
    let mut b = watched_builder();
    b.add_system(SystemDescriptor::new("revert"), |world, _| {
        let state = world.resource_mut::<State>().unwrap();
        state.0["value"] = json!(7);
        state.0["value"] = json!(0);
        Ok(())
    })
    .unwrap();
    b.add_system(SystemDescriptor::new("skipped").owned_by(ENTITY), |_, _| {
        panic!("missing owner callback must be skipped")
    })
    .unwrap();
    let mut engine = b.build(scene(), 1).unwrap();
    let (result, trace) =
        engine.step_watched(InputState::default(), &config(vec![resource("/value")]));
    result.unwrap();
    assert_eq!(trace.len(), 1);
    assert!(trace[0].watched.as_ref().unwrap().changes.is_empty());
}

#[test]
fn observation_errors_are_bounded_and_ordinary_steps_never_encode_watched_resources() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static ENCODED: AtomicUsize = AtomicUsize::new(0);
    #[derive(Clone, Deserialize)]
    struct Codec {
        unavailable: bool,
    }
    impl Serialize for Codec {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            ENCODED.fetch_add(1, Ordering::SeqCst);
            if self.unavailable {
                return Err(serde::ser::Error::custom("codec error".repeat(1000)));
            }
            json!({"unavailable":false}).serialize(serializer)
        }
    }
    let make = || {
        let mut b = EngineBuilder::new();
        b.register_resource("test.codec@1", Codec { unavailable: false }, |_| Ok(()))
            .unwrap();
        b.add_system(SystemDescriptor::new("a.unavailable"), |world, _| {
            world.resource_mut::<Codec>().unwrap().unavailable = true;
            Ok(())
        })
        .unwrap();
        b.add_system(
            SystemDescriptor::new("b.recover").after("a.unavailable"),
            |world, _| {
                world.resource_mut::<Codec>().unwrap().unavailable = false;
                Ok(())
            },
        )
        .unwrap();
        b.build(scene(), 1).unwrap()
    };
    let mut plain = make();
    let mut observed = make();
    ENCODED.store(0, Ordering::SeqCst);
    plain.step(InputState::default()).unwrap();
    assert_eq!(
        ENCODED.load(Ordering::SeqCst),
        0,
        "ordinary stepping never encodes resources for observation"
    );
    let config = config(vec![SystemWatchSelector::Resource {
        resource: "test.codec@1".into(),
        pointer: String::new(),
    }]);
    let (result, trace) = observed.step_watched(InputState::default(), &config);
    result.unwrap();
    assert_eq!(ENCODED.load(Ordering::SeqCst), 4);
    let SystemWatchObservation::Error { message } =
        &trace[0].watched.as_ref().unwrap().changes[0].after
    else {
        panic!("missing explicit observation error")
    };
    assert!(message.len() <= 512);
    assert!(matches!(
        trace[1].watched.as_ref().unwrap().changes[0].before,
        SystemWatchObservation::Error { .. }
    ));
    assert_eq!(plain.checkpoint().unwrap(), observed.checkpoint().unwrap());
}

#[test]
fn numeric_spelling_is_semantic_but_large_integer_neighbors_are_distinct() {
    let mut b = watched_builder();
    b.add_system(SystemDescriptor::new("a.integer"), |world, _| {
        world.resource_mut::<State>().unwrap().0["value"] = json!(1);
        Ok(())
    })
    .unwrap();
    b.add_system(
        SystemDescriptor::new("b.float").after("a.integer"),
        |world, _| {
            world.resource_mut::<State>().unwrap().0["value"] = json!(1.0);
            Ok(())
        },
    )
    .unwrap();
    b.add_system(
        SystemDescriptor::new("c.large").after("b.float"),
        |world, _| {
            world.resource_mut::<State>().unwrap().0["value"] = json!(9_007_199_254_740_992_u64);
            Ok(())
        },
    )
    .unwrap();
    b.add_system(
        SystemDescriptor::new("d.neighbor").after("c.large"),
        |world, _| {
            world.resource_mut::<State>().unwrap().0["value"] = json!(9_007_199_254_740_993_u64);
            Ok(())
        },
    )
    .unwrap();
    b.add_system(
        SystemDescriptor::new("e.recover").after("d.neighbor"),
        |world, _| {
            world.resource_mut::<State>().unwrap().0["value"] = json!(0);
            Ok(())
        },
    )
    .unwrap();
    let mut engine = b.build(scene(), 1).unwrap();
    let (result, trace) =
        engine.step_watched(InputState::default(), &config(vec![resource("/value")]));
    result.unwrap();
    assert!(trace[1].watched.as_ref().unwrap().changes.is_empty());
    assert_eq!(trace[3].watched.as_ref().unwrap().changes.len(), 1);
}

#[test]
fn minimum_budget_covers_escaped_metadata_and_faults() {
    let mut b = watched_builder();
    let name = format!("fail{}", "\u{1}".repeat(500));
    b.add_system(SystemDescriptor::new(&name), |_, _| {
        Err("\u{2}".repeat(10000))
    })
    .unwrap();
    let mut engine = b.build(scene(), 1).unwrap();
    let (result, trace) = engine.step_watched(
        InputState::default(),
        &SystemWatchConfig {
            max_trace_bytes: 1024,
            ..config(vec![resource("")])
        },
    );
    assert!(result.unwrap_err().len() > 10000);
    assert!(serde_json::to_vec(&trace).unwrap().len() <= 1024);
    assert!(trace[0].watched.as_ref().unwrap().truncated);
}
