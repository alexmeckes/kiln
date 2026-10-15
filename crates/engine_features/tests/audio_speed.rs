#[allow(dead_code)]
#[path = "../examples/support/audio_expansion.rs"]
mod base;
use engine_features::*;
use serde_json::json;
#[test]
fn independent_speed_controls_completion_and_exact_save_phase() {
    let mut scene = base::scene();
    let mixer = scene
        .entities
        .get_mut(base::MIXER)
        .unwrap()
        .components
        .get_mut(AUDIO_MIXER)
        .unwrap();
    mixer["cues"]["fast"]["speed"] = json!(0.5);
    mixer["cues"]["slow"]["speed"] = json!(2.);
    let mut engine = base::builder().unwrap().build(scene, 11).unwrap();
    engine.advance(3, Default::default()).unwrap();
    let frame = extract_audio_mix(engine.world()).unwrap().unwrap();
    assert!(!frame.voices.iter().any(|v| v.cue == "slow"));
    let fast = frame.voices.iter().find(|v| v.cue == "fast").unwrap();
    assert_eq!(
        (
            fast.pitch_q8,
            fast.speed_q8,
            fast.position_ticks,
            fast.position_fraction
        ),
        (512, Some(128), 1, 128)
    );
    let save = engine.checkpoint().unwrap();
    let mut restored = engine.restored_candidate(save).unwrap();
    for action in ["pause", "", "resume", "", "", "", "", ""] {
        engine.step(base::input(action)).unwrap();
        restored.step(base::input(action)).unwrap();
        assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
        assert_eq!(
            extract_audio_mix(engine.world()).unwrap(),
            extract_audio_mix(restored.world()).unwrap()
        );
    }
    assert!(
        !extract_audio_mix(engine.world())
            .unwrap()
            .unwrap()
            .voices
            .iter()
            .any(|v| v.cue == "fast")
    );
}
#[test]
fn bounded_speed_and_clip_duration_are_authored_contracts() {
    for speed in [0.49, 2.01] {
        let mut s = base::source();
        s.cues.get_mut("fast").unwrap().speed = Some(speed);
        assert!(validate_audio_mixer(&s).is_err());
    }
    let mut s = base::source();
    let cue = s.cues.get_mut("fast").unwrap();
    cue.speed = Some(1.);
    cue.variants[0].duration_ticks = 301;
    assert!(validate_audio_mixer(&s).is_err());
}
