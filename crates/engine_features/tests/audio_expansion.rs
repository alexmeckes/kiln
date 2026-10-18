#[path = "../examples/support/audio_expansion.rs"]
mod fixture;
use engine_core::{InputState, Transform, canonical_hash};
use engine_features::*;
use serde_json::json;
#[test]
fn complete_pitch_occlusion_and_save_continuation() {
    fixture::run().unwrap();
}
#[test]
fn pitch_changes_source_phase_and_logical_completion() {
    let mut e = fixture::builder()
        .unwrap()
        .build(fixture::scene(), 11)
        .unwrap();
    e.step(InputState::default()).unwrap();
    let mix = extract_audio_mix(e.world()).unwrap().unwrap();
    let slow = mix.voices.iter().find(|v| v.cue == "slow").unwrap();
    assert_eq!(
        (slow.position_ticks, slow.position_fraction, slow.pitch_q8),
        (0, 128, 128)
    );
    let fast = mix.voices.iter().find(|v| v.cue == "fast").unwrap();
    assert_eq!((fast.position_ticks, fast.pitch_q8), (2, 512));
    e.step(Default::default()).unwrap();
    assert!(
        !extract_audio_mix(e.world())
            .unwrap()
            .unwrap()
            .voices
            .iter()
            .any(|v| v.cue == "fast")
    );
    e.advance(6, Default::default()).unwrap();
    assert!(
        !extract_audio_mix(e.world())
            .unwrap()
            .unwrap()
            .voices
            .iter()
            .any(|v| v.cue == "slow")
    );
}
#[test]
fn forged_pitch_and_fraction_fail_after_valid_checksum() {
    let mut e = fixture::builder()
        .unwrap()
        .build(fixture::scene(), 11)
        .unwrap();
    e.advance(3, Default::default()).unwrap();
    let saved = e.checkpoint().unwrap();
    let before = e.snapshot().unwrap();
    for (field, value) in [("pitch_q8", json!(128)), ("position_fraction", json!(0))] {
        let mut cp = saved.clone();
        cp.scene
            .entities
            .get_mut(fixture::MIXER)
            .unwrap()
            .components
            .get_mut(AUDIO_MIXER_STATE)
            .unwrap()["voices"][0][field] = value;
        cp.checksum = canonical_hash(&(
            cp.format,
            &cp.engine,
            &cp.catalog_hash,
            &cp.scene_revision,
            cp.tick,
            cp.seed,
            &cp.scene,
            &cp.resources,
            &cp.events,
        ))
        .unwrap();
        assert!(e.restore(cp).is_err(), "forged {field}");
        assert_eq!(e.snapshot().unwrap(), before);
    }
}
#[test]
fn acoustic_masks_stacking_movement_and_listener_are_explicit() {
    let e = fixture::builder()
        .unwrap()
        .build(fixture::scene(), 11)
        .unwrap();
    let stacked = e
        .edited_candidate(|w| {
            let mut box_entity = w.scene()?.entities[fixture::BOX].clone();
            box_entity.components.get_mut(AUDIO_OCCLUDER).unwrap()["low_pass_hz"] = json!(600);
            w.spawn("78000000-0000-4000-8000-000000000004", box_entity)
        })
        .unwrap();
    let mix = extract_audio_mix(stacked.world()).unwrap().unwrap();
    assert_eq!(mix.voices[0].occlusion_gain, 0.0625);
    assert_eq!(mix.voices[0].dsp.low_pass_hz, Some(600.));
    assert_eq!(mix.voices[0].occluders.len(), 2);
    let clear = e
        .edited_candidate(|w| {
            w.get_mut::<Transform>(fixture::BOX).unwrap().translation[1] = 10.;
            Ok(())
        })
        .unwrap();
    let mix = extract_audio_mix(clear.world()).unwrap().unwrap();
    assert_eq!(mix.voices[0].occlusion_gain, 1.);
    assert_eq!(mix.voices[0].dsp.low_pass_hz, Some(10000.));
    assert!(
        e.edited_candidate(|w| {
            w.remove_component::<AudioListener>(fixture::LISTENER)?;
            Ok(())
        })
        .is_err()
    );
    let mut source = fixture::scene();
    source.entities.remove(fixture::LISTENER);
    assert!(fixture::builder().unwrap().build(source, 11).is_err());
    let mut source = fixture::scene();
    let prototype = source.entities[fixture::BOX].clone();
    for i in 10..74 {
        source.entities.insert(
            format!("78000000-0000-4000-8000-{i:012}"),
            prototype.clone(),
        );
    }
    assert!(fixture::builder().unwrap().build(source, 11).is_err());
}
#[test]
fn invalid_effects_and_isolated_occlusion_preview() {
    for change in [
        json!({"low_pass_hz":0}),
        json!({"high_pass_hz":1000,"low_pass_hz":500}),
        json!({"compressor":{"ratio":30}}),
    ] {
        let mut source = fixture::source();
        source.cues.get_mut("varied").unwrap().dsp = serde_json::from_value(change).unwrap();
        assert!(validate_audio_mixer(&source).is_err());
    }
    let preview = preview_audio_mixer(
        &fixture::source(),
        &[AudioPreviewCommand::Play {
            at: 0,
            cue: "varied".into(),
            options: AudioPlayOptions {
                position: Some([4., 0., 0.]),
                ..Default::default()
            },
        }],
        3,
    )
    .unwrap();
    assert_eq!(preview.mix.listener.unwrap().eye, [0.; 3]);
    assert_eq!(preview.mix.voices[0].occlusion_gain, 1.);
}
