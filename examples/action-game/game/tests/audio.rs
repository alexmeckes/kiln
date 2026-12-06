#[path = "../test_support/scene.rs"]
mod scene;

use engine_core::InputState;
use engine_features::AudioMixerState;
use std::collections::BTreeSet;

#[test]
fn mission_audio_is_optional_and_relay_history_never_replays() {
    let builder = game::build().unwrap();
    let scene = scene::load(&builder, "main");
    let mut silent_scene = scene.clone();
    silent_scene.entities.remove(game::audio::MIXER);
    let mut audible = builder.build(scene, 17).unwrap();
    let mut silent = game::build().unwrap().build(silent_scene, 17).unwrap();
    let tape: serde_json::Value =
        serde_json::from_str(include_str!("../../tests/mission.scenario.json")).unwrap();
    let mut pickups = BTreeSet::new();
    for frame in tape["actions"].as_array().unwrap() {
        let input: InputState = serde_json::from_value(frame.clone()).unwrap();
        audible.step(input.clone()).unwrap();
        silent.step(input).unwrap();
        for receipt in &audible
            .world()
            .get::<AudioMixerState>(game::audio::MIXER)
            .unwrap()
            .decisions
        {
            if receipt.cue == "pickup" {
                pickups.insert(receipt.request);
            }
        }
    }
    assert_eq!(
        pickups.len(),
        3,
        "Each relay decision plays exactly once despite retained game events"
    );
    assert_eq!(
        serde_json::to_value(audible.world().resource::<game::SignalState>()).unwrap(),
        serde_json::to_value(silent.world().resource::<game::SignalState>()).unwrap()
    );
    assert_eq!(
        game::rules::position(audible.world(), game::PLAYER).unwrap(),
        game::rules::position(silent.world(), game::PLAYER).unwrap()
    );
}
