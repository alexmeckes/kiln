#[allow(dead_code)]
#[path = "../examples/support/audio_reverb.rs"]
mod fixture;
use engine_features::*;
#[test]
fn reverb_intent_and_saved_pause_resume() {
    fixture::run().unwrap();
}
#[test]
fn reverb_parameters_and_complete_capacity_are_bounded() {
    let source = fixture::source();
    for (field, bad) in [
        ("wet", -0.1),
        ("decay_seconds", 2.01),
        ("pre_delay_seconds", 0.11),
        ("damping", 1.01),
    ] {
        let mut json = serde_json::to_value(&source).unwrap();
        json["cues"]["varied"]["dsp"]["reverb"][field] = serde_json::json!(bad);
        let bad: AudioMixer = serde_json::from_value(json).unwrap();
        assert!(validate_audio_mixer(&bad).is_err());
    }
    let mut bad = source.clone();
    bad.cues.get_mut("fast").unwrap().dsp.reverb = Some(AudioReverb::default());
    assert!(validate_audio_mixer(&bad).is_err());
    let mut zero = source;
    zero.cues
        .get_mut("varied")
        .unwrap()
        .dsp
        .reverb
        .as_mut()
        .unwrap()
        .wet = 0.;
    validate_audio_mixer(&zero).unwrap();
}
