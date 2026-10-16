#[path = "../examples/support/behavior.rs"]
mod fixture;
use engine_core::{Component, Engine, EngineBuilder, InputState, SystemDescriptor};
use engine_features::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

fn run() -> Engine {
    fixture::builder()
        .unwrap()
        .build(fixture::scene(false), 19)
        .unwrap()
}
fn state<'a>(run: &'a Engine, id: &str) -> &'a BehaviorState {
    run.world().get::<BehaviorState>(id).unwrap()
}
fn source(scene: &mut engine_model::Scene) -> &mut Value {
    scene
        .entities
        .get_mut(fixture::SWITCH)
        .unwrap()
        .components
        .get_mut(BEHAVIOR)
        .unwrap()
}

#[test]
fn input_sequence_markers_timers_and_broadcasts_compose_in_both_dimensions() {
    for two_dimensional in [false, true] {
        let mut engine = fixture::builder()
            .unwrap()
            .build(fixture::scene(two_dimensional), 19)
            .unwrap();
        engine.step(fixture::input(true)).unwrap();
        assert_eq!(state(&engine, fixture::SWITCH).state, "opening");
        assert_eq!(
            state(&engine, fixture::OBSERVER).state,
            "idle",
            "signal commands always deliver next tick"
        );
        engine.step(fixture::input(true)).unwrap();
        assert_eq!(state(&engine, fixture::OBSERVER).state, "received");
        engine.advance(3, fixture::input(false)).unwrap();
        assert_eq!(state(&engine, fixture::SWITCH).state, "waiting");
        engine.advance(4, fixture::input(false)).unwrap();
        assert_eq!(state(&engine, fixture::SWITCH).state, "idle");
        assert_eq!(state(&engine, fixture::SWITCH).transitions, 3);
    }
}
#[test]
fn checkpoint_preserves_queued_signal_timers_parameters_and_edges() {
    let mut engine = run();
    engine.step(fixture::input(true)).unwrap();
    let checkpoint = engine.checkpoint().unwrap();
    assert_eq!(
        engine
            .world()
            .resource::<BehaviorSignals>()
            .unwrap()
            .pending
            .len(),
        1
    );
    engine.advance(10, fixture::input(true)).unwrap();
    let expected = engine.snapshot().unwrap();
    engine.restore(checkpoint).unwrap();
    engine.advance(10, fixture::input(true)).unwrap();
    assert_eq!(engine.snapshot().unwrap(), expected);
    assert_eq!(
        state(&engine, fixture::SWITCH).state,
        "idle",
        "a held button must not become another pressed edge after restore"
    );
}
#[test]
fn priority_source_order_and_self_cycles_are_bounded() {
    let mut scene = fixture::scene(false);
    source(&mut scene)["states"][0]["transitions"] = json!([
        {"to":"idle","priority":20,"trigger":{"kind":"always"}},
        {"to":"opening","priority":20,"trigger":{"kind":"always"}},
        {"to":"waiting","priority":10,"trigger":{"kind":"always"}}
    ]);
    let mut engine = fixture::builder().unwrap().build(scene, 19).unwrap();
    engine.advance(20, InputState::default()).unwrap();
    assert_eq!(state(&engine, fixture::SWITCH).transitions, 20);
    assert_eq!(state(&engine, fixture::SWITCH).last_transition, Some(0));
    assert_eq!(state(&engine, fixture::SWITCH).state, "idle");
}
#[test]
fn rejected_condition_has_explanation_and_parameter_updates_validate_before_writes() {
    let mut engine = run()
        .edited_candidate(|world| {
            set_behavior_parameter(
                world,
                fixture::SWITCH,
                "allowed",
                BehaviorValue::Bool(false),
            )
        })
        .unwrap();
    engine.step(fixture::input(true)).unwrap();
    assert_eq!(state(&engine, fixture::SWITCH).state, "idle");
    assert!(
        state(&engine, fixture::SWITCH).decisions[0]
            .reason
            .contains("bool.true")
    );
    let before = engine.snapshot().unwrap();
    assert!(
        engine
            .edited_candidate(|world| set_behavior_parameter(
                world,
                fixture::SWITCH,
                "delay",
                BehaviorValue::Integer(0)
            ))
            .is_err()
    );
    assert!(
        engine
            .edited_candidate(|world| set_behavior_parameter(
                world,
                fixture::SWITCH,
                "allowed",
                BehaviorValue::Integer(1)
            ))
            .is_err()
    );
    assert_eq!(engine.snapshot().unwrap(), before);
}
#[test]
fn pause_freezes_timers_and_consumes_input_edges_without_replaying_events() {
    let mut engine = run()
        .edited_candidate(|world| pause_behavior(world, fixture::SWITCH, true))
        .unwrap();
    engine.advance(8, fixture::input(true)).unwrap();
    assert_eq!(state(&engine, fixture::SWITCH).elapsed_ticks, 0);
    engine = engine
        .edited_candidate(|world| pause_behavior(world, fixture::SWITCH, false))
        .unwrap();
    engine.step(fixture::input(true)).unwrap();
    assert_eq!(state(&engine, fixture::SWITCH).state, "idle");
    engine.step(fixture::input(false)).unwrap();
    engine.step(fixture::input(true)).unwrap();
    assert_eq!(state(&engine, fixture::SWITCH).state, "opening");
}
#[test]
fn invalid_graph_calls_bindings_parameters_and_actions_are_rejected() {
    for change in 0..6 {
        let mut scene = fixture::scene(false);
        let source = source(&mut scene);
        match change {
            0 => source["initial"] = json!("unknown"),
            1 => source["states"][0]["transitions"][0]["to"] = json!("unknown"),
            2 => source["states"][1]["enter"][0]["capability"] = json!("missing.command"),
            3 => source["bindings"][0]["entity_id"] = json!("b7000000-0000-4000-8000-000000000099"),
            4 => source["parameters"]["delay"]["value"] = json!(0),
            _ => {
                source["states"][0]["transitions"][0]["trigger"]["action"] = json!("missing.action")
            }
        }
        assert!(
            fixture::builder().unwrap().build(scene, 19).is_err(),
            "invalid case {change} admitted"
        );
    }
}
#[test]
fn prefab_references_remap_only_binding_slots_and_keep_named_parameters() {
    let mut scene = fixture::scene(false);
    let map = scene
        .entities
        .keys()
        .enumerate()
        .map(|(index, id)| (id.clone(), format!("b8000000-0000-4000-8000-{:012}", index)))
        .collect();
    let entity = scene.entities.get_mut(fixture::SWITCH).unwrap();
    remap_entity_references(entity, &map, fixture::builder().unwrap().model_registry()).unwrap();
    let behavior: Behavior = serde_json::from_value(entity.components[BEHAVIOR].clone()).unwrap();
    assert_ne!(behavior.bindings[0].entity_id, fixture::SEQUENCE_OWNER);
    assert_eq!(behavior.bindings[0].name, "door_motion");
    assert_eq!(
        behavior.states[1].enter[0].target.as_deref(),
        Some("door_motion")
    );
}
#[test]
fn broadcast_does_not_depend_on_receiver_uuid_order_and_queue_never_silently_drops() {
    let mut scene = fixture::scene(false);
    let mut observer = scene.entities[fixture::OBSERVER].clone();
    observer.label = "Earlier observer".into();
    let earlier = "b6000000-0000-4000-8000-000000000001";
    scene.entities.insert(earlier.into(), observer);
    let mut engine = fixture::builder().unwrap().build(scene, 19).unwrap();
    engine.step(fixture::input(true)).unwrap();
    engine.step(fixture::input(false)).unwrap();
    assert_eq!(
        state(&engine, earlier).state,
        state(&engine, fixture::OBSERVER).state
    );
    let result = engine.edited_candidate(|world| {
        for _ in 0..MAX_BEHAVIOR_SIGNALS {
            emit_behavior_signal(world, fixture::SWITCH, None, "bounded")?;
        }
        emit_behavior_signal(world, fixture::SWITCH, None, "overflow").map(|_| ())
    });
    assert!(result.is_err());
}
#[derive(Component, Clone, Serialize, Deserialize)]
struct Counter {
    value: i64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Add {
    amount: i64,
}
fn custom_builder(version: u32, fails: bool) -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder
        .register_component::<Counter>("fixture.counter@1", json!({}), |_| Ok(()))
        .unwrap();
    let mut registry = BehaviorRegistry::builtin();
    registry
        .register_command(
            BehaviorCapabilityDescriptor {
                name: "fixture.add".into(),
                version,
                description: "Typed counter request".into(),
                arguments: [("amount".into(), BehaviorValueType::Integer)].into(),
                required_component: Some("fixture.counter@1".into()),
                reads: vec!["fixture.counter@1".into()],
                writes: vec!["fixture.counter@1".into()],
            },
            |args: &Add| {
                if args.amount.abs() <= 100 {
                    Ok(())
                } else {
                    Err("amount too large".into())
                }
            },
            |_, _, _| Ok(()),
            move |world, id, args, _| {
                let counter = world.get::<Counter>(id).unwrap();
                let value = counter.value + args.amount;
                world.insert(id, Counter { value })?;
                if fails {
                    Err("injected command failure".into())
                } else {
                    Ok(())
                }
            },
        )
        .unwrap();
    registry.install(&mut builder).unwrap();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder
        .register_action("activate", "Activate", 0., 1.)
        .unwrap();
    builder
}
#[test]
fn custom_typed_commands_are_versioned_and_failures_quarantine_runtime() {
    assert_ne!(
        custom_builder(1, false).catalog(),
        custom_builder(2, false).catalog()
    );
    let mut scene = fixture::scene(false);
    scene
        .entities
        .get_mut(fixture::SWITCH)
        .unwrap()
        .components
        .insert("fixture.counter@1".into(), json!({"value":0}));
    source(&mut scene)["states"][0]["enter"] = json!([{ "capability":"fixture.add","arguments":{"amount":fixture::literal("integer",json!(3))}}]);
    let mut engine = custom_builder(1, false).build(scene.clone(), 19).unwrap();
    engine.step(InputState::default()).unwrap();
    assert_eq!(
        engine
            .world()
            .get::<Counter>(fixture::SWITCH)
            .unwrap()
            .value,
        3
    );
    let mut broken = custom_builder(1, true).build(scene, 19).unwrap();
    assert!(
        broken
            .step(InputState::default())
            .unwrap_err()
            .contains("injected command failure")
    );
    assert!(
        broken
            .step(InputState::default())
            .unwrap_err()
            .contains("faulted")
    );
}
fn checksum(checkpoint: &mut engine_core::Checkpoint) {
    checkpoint.checksum = engine_core::canonical_hash(&(
        checkpoint.format,
        &checkpoint.engine,
        &checkpoint.catalog_hash,
        &checkpoint.scene_revision,
        checkpoint.tick,
        checkpoint.seed,
        &checkpoint.scene,
        &checkpoint.resources,
        &checkpoint.events,
    ))
    .unwrap();
}
#[test]
fn forged_checkpoint_source_clock_decisions_and_signal_order_are_rejected_atomically() {
    let mut engine = run();
    engine.step(fixture::input(true)).unwrap();
    let baseline = engine.checkpoint().unwrap();
    let before = engine.snapshot().unwrap();
    for case in 0..8 {
        let mut checkpoint = baseline.clone();
        let state = &mut checkpoint
            .scene
            .entities
            .get_mut(fixture::SWITCH)
            .unwrap()
            .components
            .get_mut(BEHAVIOR_STATE)
            .unwrap();
        match case {
            0 => state["source_hash"] = json!("0".repeat(64)),
            1 => state["entered_tick"] = json!(999),
            2 => state["decisions"][0]["transition"] = json!(127),
            3 => state["entry_pending"] = json!(true),
            5 => state["transitions"] = json!(0),
            6 => state["previous"] = Value::Null,
            7 => state["state"] = json!("waiting"),
            4 => {
                checkpoint.resources.get_mut(BEHAVIOR_SIGNALS).unwrap()["pending"][0]["delivery_tick"] =
                    json!(999)
            }
            _ => unreachable!(),
        }
        checksum(&mut checkpoint);
        assert!(
            engine.restore(checkpoint).is_err(),
            "forged checkpoint case {case}"
        );
        assert_eq!(engine.snapshot().unwrap(), before);
    }
}
#[test]
fn live_source_mutation_is_rejected_instead_of_silently_resetting_execution() {
    let mut builder = fixture::builder().unwrap();
    builder
        .add_system(
            SystemDescriptor::new("fixture.mutate").before("features.behavior"),
            |world, _| {
                let mut source = world.get::<Behavior>(fixture::SWITCH).unwrap().clone();
                source
                    .parameters
                    .insert("allowed".into(), BehaviorValue::Bool(false));
                world.insert(fixture::SWITCH, source)
            },
        )
        .unwrap();
    let mut engine = builder.build(fixture::scene(false), 19).unwrap();
    assert!(
        engine
            .step(InputState::default())
            .unwrap_err()
            .contains("does not match")
    );
}

#[test]
fn entry_parameter_commands_update_the_running_owner_before_conditions() {
    let mut scene = fixture::scene(false);
    source(&mut scene)["states"][0]["enter"] = json!([{"capability":"behavior.set_bool","arguments":{"name":fixture::literal("text",json!("allowed")),"value":fixture::literal("bool",json!(false))}}]);
    let mut engine = fixture::builder().unwrap().build(scene, 19).unwrap();
    engine.step(fixture::input(true)).unwrap();
    assert_eq!(
        state(&engine, fixture::SWITCH).parameters["allowed"],
        BehaviorValue::Bool(false)
    );
    assert_eq!(state(&engine, fixture::SWITCH).state, "idle");
    assert!(!state(&engine, fixture::SWITCH).decisions[0].eligible);
    engine.restore(engine.checkpoint().unwrap()).unwrap();
}

#[test]
fn typed_widget_edits_drive_behavior_and_locale_on_the_same_tick() {
    let widget = "b7000000-0000-4000-8000-000000000005";
    let locale = "b7000000-0000-4000-8000-000000000006";
    let mut scene = fixture::scene(false);
    scene.entities.insert(widget.into(),serde_json::from_value(json!({"label":"Toggle","components":{UI:{"kind":"panel"},UI_WIDGET:{"control":{"kind":"toggle","initial":false}}}})).unwrap());
    scene.entities.insert(locale.into(),serde_json::from_value(json!({"label":"Locale","components":{UI_LOCALE:{"initial":"en","dictionaries":{"en":{},"fr":{}}}}})).unwrap());
    source(&mut scene)["bindings"]
        .as_array_mut()
        .unwrap()
        .extend([
            json!({"name":"widget","entity_id":widget}),
            json!({"name":"locale","entity_id":locale}),
        ]);
    source(&mut scene)["states"][0]["transitions"] = json!([{"to":"waiting","trigger":{"kind":"always"},"conditions":[{"capability":"ui.toggle_equals","target":"widget","arguments":{"value":fixture::literal("bool",json!(true))}}]}]);
    source(&mut scene)["states"][2]["enter"] = json!([{"capability":"ui.set_locale","target":"locale","arguments":{"name":fixture::literal("text",json!("fr"))}}]);
    let mut engine = fixture::builder().unwrap().build(scene, 19).unwrap();
    let input = InputState {
        messages: vec![
            ui_edit_message(
                widget,
                UiEdit {
                    expected_revision: 0,
                    value: UiValue::Toggle(true),
                },
            )
            .unwrap(),
        ],
        ..Default::default()
    };
    engine.step(input).unwrap();
    assert_eq!(state(&engine, fixture::SWITCH).state, "waiting");
    assert_eq!(
        engine
            .world()
            .get::<UiLocaleState>(locale)
            .unwrap()
            .selected,
        "fr"
    );
    engine.restore(engine.checkpoint().unwrap()).unwrap();
}

#[test]
fn self_pause_from_callback_takes_effect_on_next_owner_visit() {
    let mut builder = EngineBuilder::new();
    let mut registry = BehaviorRegistry::builtin();
    registry
        .register_command(
            BehaviorCapabilityDescriptor {
                name: "fixture.pause".into(),
                version: 1,
                description: "Pause this owner".into(),
                arguments: Default::default(),
                required_component: Some(BEHAVIOR.into()),
                reads: vec![],
                writes: vec![BEHAVIOR_STATE.into()],
            },
            |_: &std::collections::BTreeMap<String, Value>| Ok(()),
            |_, _, _| Ok(()),
            |world, id, _, _| pause_behavior(world, id, true),
        )
        .unwrap();
    registry.install(&mut builder).unwrap();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder
        .register_action("activate", "Activate", 0., 1.)
        .unwrap();
    let mut scene = fixture::scene(false);
    source(&mut scene)["states"][0]["enter"] = json!([{"capability":"fixture.pause"}]);
    let mut engine = builder.build(scene, 19).unwrap();
    engine.step(fixture::input(true)).unwrap();
    assert!(state(&engine, fixture::SWITCH).paused);
    assert_eq!(state(&engine, fixture::SWITCH).state, "opening");
    let before = state(&engine, fixture::SWITCH).elapsed_ticks;
    engine.advance(5, fixture::input(true)).unwrap();
    assert_eq!(state(&engine, fixture::SWITCH).elapsed_ticks, before);
    assert_eq!(state(&engine, fixture::SWITCH).state, "opening");
}

#[test]
fn ownerless_behavior_world_still_validates_pending_signal_delivery_on_restore() {
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin).unwrap();
    let mut s = fixture::scene(false);
    // A plain emitter may broadcast even if there are no behavior consumers.
    s.entities.retain(|id, _| id == fixture::SWITCH);
    s.entities
        .get_mut(fixture::SWITCH)
        .unwrap()
        .components
        .retain(|name, _| name == "engine.transform3d@1");
    let original = b.build(s, 19).unwrap();
    let mut e = original
        .edited_candidate(|w| {
            emit_behavior_signal(w, fixture::SWITCH, None, "ownerless")?;
            Ok(())
        })
        .unwrap();
    assert!(e.world().query::<Behavior>().is_empty());
    assert!(e.world().query::<BehaviorTree>().is_empty());
    let cp = e.checkpoint().unwrap();
    let mut restored = e.restored_candidate(cp.clone()).unwrap();
    let mut forged = cp.resources[BEHAVIOR_SIGNALS].clone();
    forged["pending"][0]["delivery_tick"] = json!(999);
    assert!(
        e.replace_resources(std::collections::BTreeMap::from([(
            BEHAVIOR_SIGNALS.into(),
            forged
        )]))
        .is_err()
    );
    assert_eq!(e.checkpoint().unwrap(), cp);
    for _ in 0..3 {
        e.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
}
