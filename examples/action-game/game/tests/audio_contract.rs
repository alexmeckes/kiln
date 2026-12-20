use engine_core::InputState;
use engine_features::{AUDIO_MIXER, AUDIO_MIXER_STATE, AudioMixer, audio_mixer_source_hash};
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;

fn fixture() -> Scene {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let source = std::fs::read_to_string(manifest_dir.join("../scenes/main.scene.json")).unwrap();
    let mut scene: Scene = serde_json::from_str(&source).unwrap();
    engine_features::rig::hydrate_scene_rig_clips(&mut scene, |id| {
        std::fs::read(manifest_dir.join(format!("../assets/{id}.rig")))
    })
    .unwrap();
    let mut cues = serde_json::Map::new();
    for name in ["step", "jump", "impact", "hurt", "pickup", "victory", "ui"] {
        cues.insert(
            name.into(),
            json!({"bus":"master","variants":[{"asset":"a".repeat(64),"duration_ticks":12}]}),
        );
    }
    cues.insert(
        "bed".into(),
        json!({
            "bus": "master",
            "looped": true,
            "variants": [{ "asset": "b".repeat(64), "duration_ticks": 12 }]
        }),
    );
    let mixer = json!({
        "buses": { "master": {} },
        "cues": cues,
        "music": {
            "layers": { "bed": { "cue": "bed" } },
            "states": {
                "exploration": { "bed": 1 },
                "combat": { "bed": 1 },
                "victory": { "bed": 1 },
                "quiet": { "bed": 0 }
            },
            "initial_state": "exploration"
        }
    });
    scene.entities.insert(
        game::audio::MIXER.into(),
        EntityDef {
            label: "Test audio contract".into(),
            parent: None,
            components: BTreeMap::from([(AUDIO_MIXER.into(), mixer)]),
        },
    );
    scene
}
#[test]
fn required_cues_and_music_are_rejected_during_scene_admission() {
    let builder = game::build().unwrap();
    for name in ["step", "jump", "impact", "hurt", "pickup", "victory", "ui"] {
        let mut scene = fixture();
        let mixer = scene
            .entities
            .get_mut(game::audio::MIXER)
            .unwrap()
            .components
            .get_mut(AUDIO_MIXER)
            .unwrap();
        mixer["cues"].as_object_mut().unwrap().remove(name);
        let typed: AudioMixer = serde_json::from_value(mixer.clone()).unwrap();
        engine_features::validate_audio_mixer(&typed).unwrap();
        assert!(
            scene
                .validate_with_registry(builder.model_registry())
                .iter()
                .any(|d| d.code == "signal_audio_contract"),
            "missing {name} was admitted"
        );
        assert!(game::build().unwrap().build(scene, 17).is_err());
    }
    for state in ["exploration", "combat", "victory", "quiet"] {
        let mut scene = fixture();
        let mixer = scene
            .entities
            .get_mut(game::audio::MIXER)
            .unwrap()
            .components
            .get_mut(AUDIO_MIXER)
            .unwrap();
        mixer["music"]["states"]
            .as_object_mut()
            .unwrap()
            .remove(state);
        if state == "exploration" {
            mixer["music"]["initial_state"] = json!("victory");
        }
        let typed: AudioMixer = serde_json::from_value(mixer.clone()).unwrap();
        engine_features::validate_audio_mixer(&typed).unwrap();
        assert!(
            scene
                .validate_with_registry(builder.model_registry())
                .iter()
                .any(|d| d.code == "signal_audio_contract"),
            "missing {state} was admitted"
        );
    }
    let mut scene = fixture();
    scene
        .entities
        .get_mut(game::audio::MIXER)
        .unwrap()
        .components
        .get_mut(AUDIO_MIXER)
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("music");
    assert!(
        scene
            .validate_with_registry(builder.model_registry())
            .iter()
            .any(|d| d.code == "signal_audio_contract")
    );
}
#[test]
fn coherent_generic_audio_checkpoint_cannot_remove_a_game_dependency() {
    let mut run = game::build().unwrap().build(fixture(), 17).unwrap();
    let before = run.snapshot().unwrap();
    let mut checkpoint = run.checkpoint().unwrap();
    let components = &mut checkpoint
        .scene
        .entities
        .get_mut(game::audio::MIXER)
        .unwrap()
        .components;
    let source = components.get_mut(AUDIO_MIXER).unwrap();
    source["cues"].as_object_mut().unwrap().remove("victory");
    let typed: AudioMixer = serde_json::from_value(source.clone()).unwrap();
    components.get_mut(AUDIO_MIXER_STATE).unwrap()["source_hash"] =
        json!(audio_mixer_source_hash(&typed).unwrap());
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
    assert!(run.restore(checkpoint).is_err());
    assert_eq!(run.snapshot().unwrap(), before);
}
#[test]
fn absent_mixer_remains_supported_and_spatial_policy_matches_game_controls() {
    let mut scene = fixture();
    scene.entities.remove(game::audio::MIXER);
    let mut run = game::build().unwrap().build(scene, 17).unwrap();
    run.step(InputState::default()).unwrap();
    let mut scene = fixture();
    scene
        .entities
        .get_mut(game::audio::MIXER)
        .unwrap()
        .components
        .get_mut(AUDIO_MIXER)
        .unwrap()["cues"]["step"]["spatial"] = json!({"min_distance":1,"max_distance":10});
    let result = game::build().unwrap().build(scene, 17);
    assert!(result.is_ok());
}
