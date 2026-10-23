use engine_features::input::*;
fn pressed() -> GamepadSample {
    GamepadSample {
        buttons: vec![1.],
        axes: vec![0.],
    }
}
#[test]
fn connection_replacement_claim_and_restore_barriers() {
    let mut slots = ControllerSlots::default();
    let a = slots.connect(3).unwrap();
    slots.claim(a, 1).unwrap();
    slots.sample(a, pressed()).unwrap();
    assert!(slots.player_samples()[1].buttons.is_empty());
    slots.sample(a, GamepadSample::default()).unwrap();
    slots.sample(a, pressed()).unwrap();
    assert_eq!(slots.player_samples()[1], pressed());
    slots.reset();
    slots.sample(a, pressed()).unwrap();
    assert!(slots.samples()[3].buttons.is_empty());
    slots.disconnect(a).unwrap();
    let b = slots.connect(3).unwrap();
    assert_ne!(a, b);
    assert!(slots.sample(a, pressed()).is_err());
    assert!(slots.connection_for_player(1).is_none());
    slots.claim(b, 1).unwrap();
    let other = slots.connect(4).unwrap();
    assert!(slots.claim(other, 1).is_err());
}
fn key(code: &str, action: &str) -> InputBinding {
    InputBinding::Keyboard {
        code: code.into(),
        action: action.into(),
        value: 1.,
    }
}
#[test]
fn preferences_pin_sources_and_report_conflicts_atomically() {
    let maps = vec![InputMap {
        pointer_lock: false,
        bindings: vec![key("KeyA", "move"), key("Enter", "confirm")],
    }];
    let mut prefs = InputPreferences {
        version: 1,
        overrides: vec![BindingOverride {
            map: 0,
            binding: 0,
            expected: key("KeyA", "move"),
            replacement: key("Enter", "move"),
        }],
    };
    let encoded = serde_json::to_string(&prefs).unwrap();
    assert_eq!(
        serde_json::from_str::<InputPreferences>(&encoded).unwrap(),
        prefs
    );
    let (candidate, conflicts) = apply_input_preferences(&maps, &prefs).unwrap();
    assert_eq!(conflicts.len(), 1);
    assert_ne!(candidate, maps);
    prefs.overrides[0].expected = key("KeyB", "move");
    assert!(apply_input_preferences(&maps, &prefs).is_err());
    prefs.overrides[0].expected = key("KeyA", "move");
    prefs.overrides[0].replacement = key("KeyB", "other");
    assert!(apply_input_preferences(&maps, &prefs).is_err());
}
#[test]
fn player_routing_is_separate_from_legacy_slots_and_haptics_are_bounded() {
    let mut slots = ControllerSlots::default();
    let connection = slots.connect(5).unwrap();
    slots.claim(connection, 2).unwrap();
    slots.sample(connection, GamepadSample::default()).unwrap();
    slots.sample(connection, pressed()).unwrap();
    let map = InputMap {
        pointer_lock: false,
        bindings: vec![InputBinding::GamepadPlayerButton {
            player: 2,
            button: 0,
            action: "confirm".into(),
        }],
    };
    let sample = InputSample {
        gamepads: slots.samples(),
        player_gamepads: slots.player_samples(),
        ..Default::default()
    };
    assert_eq!(map_input(&map, &sample).unwrap().actions["confirm"], 1.);
    let mut rumble = RumbleRequest {
        connection,
        strong: 1.,
        weak: 0.,
        duration_ms: 5000,
    };
    slots.validate_rumble(&rumble).unwrap();
    rumble.strong = f32::NAN;
    assert!(slots.validate_rumble(&rumble).is_err());
    rumble.strong = 1.;
    slots.disconnect(connection).unwrap();
    assert!(slots.validate_rumble(&rumble).is_err());
}

#[test]
fn empty_preferences_preserve_legacy_maps_beyond_conflict_report_capacity() {
    let map = InputMap {
        pointer_lock: false,
        bindings: vec![key("KeyA", "move"), key("KeyA", "confirm")],
    };
    let maps = vec![map; 256];
    let (unchanged, conflicts) =
        apply_input_preferences(&maps, &InputPreferences::default()).unwrap();
    assert_eq!(unchanged, maps);
    assert!(conflicts.is_empty());
}

#[test]
fn feedback_ledger_is_bounded_detects_loss_and_pins_owner() {
    use engine_core::{EngineBuilder, EngineWorld};
    let mut builder = EngineBuilder::new();
    builder.add_plugin(ControllerFeedbackPlugin).unwrap();
    let owner = "ad000000-0000-4000-8000-000000000001";
    let scene = serde_json::from_value(serde_json::json!({
        "schema_version":1,"id":"ad000000-0000-4000-8000-000000000000","label":"Feedback",
        "entities":{owner:{"label":"Owner","components":{}}}
    }))
    .unwrap();
    let engine = builder.build(scene, 1).unwrap();
    let engine = engine
        .edited_candidate(|world: &mut EngineWorld| {
            let lifetime = world.entity_lifetime(owner).unwrap();
            for _ in 0..33 {
                request_rumble(world, &lifetime, 0, 0.5, 1., 100)?;
            }
            assert!(request_rumble(world, &lifetime, 8, 0.5, 1., 100).is_err());
            Ok(())
        })
        .unwrap();
    let ledger = engine.world().resource::<RumbleIntents>().unwrap();
    assert_eq!(ledger.cursor(), 33);
    assert!(ledger.cursor_lost(0));
    assert!(!ledger.cursor_lost(1));
    assert!(ledger.cursor_lost(34));
    assert_eq!(ledger.since(engine.world(), 0).count(), 32);
    assert!(ledger.is_owner_live(engine.world(), 33));
    assert!(!ledger.is_owner_live(engine.world(), 1));
    let engine = engine
        .edited_candidate(|world| {
            world.despawn(owner)?;
            Ok(())
        })
        .unwrap();
    let ledger = engine.world().resource::<RumbleIntents>().unwrap();
    assert!(!ledger.is_owner_live(engine.world(), 33));
    assert_eq!(ledger.since(engine.world(), 0).count(), 0);
}

#[test]
fn release_gate_uses_documented_inclusive_drift_thresholds() {
    let mut slots = ControllerSlots::default();
    let connection = slots.connect(0).unwrap();
    slots
        .sample(
            connection,
            GamepadSample {
                buttons: vec![0.011],
                axes: vec![0.],
            },
        )
        .unwrap();
    slots.sample(connection, pressed()).unwrap();
    assert!(slots.samples()[0].buttons.is_empty());
    slots
        .sample(
            connection,
            GamepadSample {
                buttons: vec![0.01],
                axes: vec![0.101],
            },
        )
        .unwrap();
    slots.sample(connection, pressed()).unwrap();
    assert!(slots.samples()[0].buttons.is_empty());
    slots
        .sample(
            connection,
            GamepadSample {
                buttons: vec![0.01],
                axes: vec![-0.1],
            },
        )
        .unwrap();
    assert!(slots.samples()[0].buttons.is_empty());
    slots.sample(connection, pressed()).unwrap();
    assert_eq!(slots.samples()[0], pressed());
}
