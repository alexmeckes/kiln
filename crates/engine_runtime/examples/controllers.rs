use engine_features::input::*;
use serde_json::json;
/// Portable device contract proof; physical identities remain host state.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn controller_contract_probe() -> String {
    let mut slots = ControllerSlots::default();
    let connection = slots.connect(5).unwrap();
    slots.claim(connection, 2).unwrap();
    slots.sample(connection, GamepadSample::default()).unwrap();
    slots
        .sample(
            connection,
            GamepadSample {
                buttons: vec![0.75],
                axes: vec![-0.5],
            },
        )
        .unwrap();
    let map = InputMap {
        pointer_lock: false,
        bindings: vec![
            InputBinding::GamepadPlayerButton {
                player: 2,
                button: 0,
                action: "confirm".into(),
            },
            InputBinding::GamepadPlayerAxis {
                player: 2,
                axis: 0,
                action: "move".into(),
                deadzone: 0.2,
                scale: 1.,
            },
            InputBinding::GamepadButton {
                gamepad: 5,
                button: 0,
                action: "legacy".into(),
            },
        ],
    };
    let sample = InputSample {
        gamepads: slots.samples(),
        player_gamepads: slots.player_samples(),
        ..Default::default()
    };
    let preferences = InputPreferences {
        version: 1,
        overrides: vec![BindingOverride {
            map: 0,
            binding: 0,
            expected: map.bindings[0].clone(),
            replacement: InputBinding::GamepadPlayerButton {
                player: 2,
                button: 1,
                action: "confirm".into(),
            },
        }],
    };
    let preferences: InputPreferences =
        serde_json::from_str(&serde_json::to_string(&preferences).unwrap()).unwrap();
    let (rebound, conflicts) =
        apply_input_preferences(std::slice::from_ref(&map), &preferences).unwrap();
    let rebound_actions = map_inputs(&rebound, &sample).unwrap();
    let actions = map_input(&map, &sample).unwrap();
    slots.disconnect(connection).unwrap();
    let replacement = slots.connect(5).unwrap();
    slots
        .sample(
            replacement,
            GamepadSample {
                buttons: vec![1.],
                axes: vec![],
            },
        )
        .unwrap();
    let mut builder = engine_core::EngineBuilder::new();
    builder.add_plugin(ControllerFeedbackPlugin).unwrap();
    let owner = "ad000000-0000-4000-8000-000000000001";
    let scene = serde_json::from_value(json!({"schema_version":1,
        "id":"ad000000-0000-4000-8000-000000000000","label":"Controllers",
        "entities":{owner:{"label":"Owner","components":{}}}}))
    .unwrap();
    let engine = builder.build(scene, 11).unwrap();
    let mut engine = engine
        .edited_candidate(|world| {
            let owner = world.entity_lifetime(owner).unwrap();
            request_rumble(world, &owner, 2, 0.5, 1., 100)?;
            Ok(())
        })
        .unwrap();
    let checkpoint = engine.checkpoint().unwrap();
    let saved = serde_json::from_str(&serde_json::to_string(&checkpoint).unwrap()).unwrap();
    let mut restored = engine.restored_candidate(saved).unwrap();
    let baseline = restored
        .world()
        .resource::<RumbleIntents>()
        .unwrap()
        .cursor();
    let replay_count = restored
        .world()
        .resource::<RumbleIntents>()
        .unwrap()
        .since(restored.world(), baseline)
        .count();
    engine.step(engine_core::InputState::default()).unwrap();
    restored.step(engine_core::InputState::default()).unwrap();
    assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
    let mut forged = checkpoint.clone();
    forged
        .resources
        .get_mut("engine.controller_feedback@1")
        .unwrap()["serial"] = json!(2);
    forged.checksum = engine_core::canonical_hash(&(
        forged.format,
        &forged.engine,
        &forged.catalog_hash,
        &forged.scene_revision,
        forged.tick,
        forged.seed,
        &forged.scene,
        &forged.resources,
        &forged.events,
    ))
    .unwrap();
    let malformed_rejected = engine.restored_candidate(forged).is_err();
    json!({"checkpoint":checkpoint,"continued":restored.checkpoint().unwrap(),"replay_count":replay_count,"malformed_rejected":malformed_rejected,"actions":actions,"rebound_actions":rebound_actions,"conflicts":conflicts,"replacement_neutral":slots.samples()[5].buttons.is_empty(),
        "claim_released":slots.connection_for_player(2).is_none(),
        "stale_rejected":slots.sample(connection, GamepadSample::default()).is_err()})
    .to_string()
}
fn main() {
    println!("{}", controller_contract_probe());
}
