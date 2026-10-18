#[allow(dead_code)]
#[path = "../examples/support/audio_expansion.rs"]
mod base;
use engine_core::Transform;
use engine_features::*;
use engine_model::EntityDef;
use serde_json::json;
use std::collections::BTreeMap;
const ROOM: &str = "78000000-0000-4000-8000-000000000004";
fn scene() -> engine_model::Scene {
    let mut scene = base::scene();
    scene
        .entities
        .get_mut(base::MIXER)
        .unwrap()
        .components
        .get_mut(AUDIO_MIXER)
        .unwrap()["cues"]["varied"]["spatial"]["room_mask"] = json!(1);
    scene.entities.insert(
        ROOM.into(),
        EntityDef {
            label: "Room".into(),
            parent: None,
            components: BTreeMap::from([
                (AUDIO_ROOM.into(), json!(AudioRoom::default())),
                (engine_model::TRANSFORM.into(), json!(Transform::default())),
            ]),
        },
    );
    scene
}
#[test]
fn room_projection_is_read_only_and_reconstructs_on_restore() {
    let mut engine = base::builder().unwrap().build(scene(), 11).unwrap();
    engine.advance(3, Default::default()).unwrap();
    let checkpoint = engine.checkpoint().unwrap();
    let frame = extract_audio_mix(engine.world()).unwrap().unwrap();
    let voice = frame.voices.iter().find(|v| v.cue == "varied").unwrap();
    assert_eq!(voice.room.as_ref().unwrap().entity, ROOM);
    let reflections = &voice.room.as_ref().unwrap().reflections;
    assert_eq!(reflections.len(), 6);
    assert!((reflections[0].delay_seconds - 2. / 343.).abs() < 1e-7);
    assert_eq!(reflections[0], reflections[1]);
    assert!(
        reflections
            .iter()
            .all(|r| (0. ..=1.).contains(&r.delay_seconds) && (0. ..=1. / 6.).contains(&r.gain))
    );
    assert_eq!(engine.checkpoint().unwrap(), checkpoint);
    let mut restored = engine.restored_candidate(checkpoint).unwrap();
    for action in ["pause", "", "resume", "move", ""] {
        engine.step(base::input(action)).unwrap();
        restored.step(base::input(action)).unwrap();
        assert_eq!(
            extract_audio_mix(engine.world()).unwrap(),
            extract_audio_mix(restored.world()).unwrap()
        );
        assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
}
#[test]
fn rooms_require_listener_uniform_frame_and_exclusive_bounded_convolution() {
    let mut invalid = scene();
    invalid.entities.remove(base::LISTENER);
    assert!(base::builder().unwrap().build(invalid, 11).is_err());
    let mut invalid = scene();
    invalid
        .entities
        .get_mut(ROOM)
        .unwrap()
        .components
        .get_mut(engine_model::TRANSFORM)
        .unwrap()["scale"] = json!([1, 2, 1]);
    assert!(base::builder().unwrap().build(invalid, 11).is_err());
    let mut invalid = scene();
    invalid
        .entities
        .get_mut(base::MIXER)
        .unwrap()
        .components
        .get_mut(AUDIO_MIXER)
        .unwrap()["cues"]["varied"]["dsp"]["reverb"] = json!({});
    assert!(base::builder().unwrap().build(invalid, 11).is_err());
    let mut outside = scene();
    outside
        .entities
        .get_mut(ROOM)
        .unwrap()
        .components
        .get_mut(engine_model::TRANSFORM)
        .unwrap()["translation"] = json!([100, 0, 0]);
    let engine = base::builder().unwrap().build(outside, 11).unwrap();
    let frame = extract_audio_mix(engine.world()).unwrap().unwrap();
    let v = frame.voices.iter().find(|v| v.cue == "varied").unwrap();
    assert!(v.room.is_none());
    assert_eq!(v.dsp.reverb.as_ref().unwrap().wet, 0.);
}
