use engine_core::InputState;
use engine_features::AudioMixerState;
use std::collections::BTreeSet;

#[test]
fn overlapping_ui_and_combat_preserve_campaign_rules_and_play_each_attack_once() {
    let builder = game::build().unwrap();
    let scene = game::scene(&builder).unwrap();
    let mut silent_scene = scene.clone();
    silent_scene.entities.remove(game::audio::MIXER);
    let mut audible = builder.build(scene, 17).unwrap();
    let mut silent = game::build().unwrap().build(silent_scene, 17).unwrap();
    let tape: serde_json::Value =
        serde_json::from_str(include_str!("../../tests/campaign.scenario.json")).unwrap();
    let mut attacks = BTreeSet::new();
    let mut overlaps = false;
    for frame in tape["actions"].as_array().unwrap() {
        let input: InputState = serde_json::from_value(frame.clone()).unwrap();
        audible.step(input.clone()).unwrap();
        silent.step(input).unwrap();
        let state = audible
            .world()
            .get::<AudioMixerState>(game::audio::MIXER)
            .unwrap();
        for receipt in &state.decisions {
            if receipt.cue == "impact" {
                attacks.insert(receipt.request);
            }
        }
        overlaps |= state.voices.iter().any(|voice| voice.cue == "impact")
            && state.voices.iter().any(|voice| voice.cue == "ui");
    }
    assert!(overlaps);
    let result = audible.world().resource::<game::TacticsState>().unwrap();
    assert_eq!(attacks.len(), result.attacks as usize);
    assert_eq!(
        result,
        silent.world().resource::<game::TacticsState>().unwrap()
    );
    assert_eq!(result.phase, game::Phase::Complete);
}
