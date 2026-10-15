#[path = "../examples/support/perception.rs"]
#[allow(dead_code)]
mod fixture;
use engine_core::{Transform, canonical_hash};
use engine_features::*;
use fixture::*;
use serde_json::json;
#[test]
fn cone_hearing_memory_pending_sound_save_and_prior_tick() {
    run(builder().unwrap(), scene()).unwrap();
}
#[test]
fn sound_masks_positions_and_strongest_selection() {
    let mut source = scene();
    source
        .entities
        .get_mut(SENSOR)
        .unwrap()
        .components
        .get_mut(PERCEPTION)
        .unwrap()["target_mask"] = json!(0);
    let mut e = builder().unwrap().build(source, 23).unwrap();
    e = e
        .edited_candidate(|w| {
            emit_perception_sound(w, TARGET, [4., 0., 0.], 10., 0.8, 1)?;
            emit_perception_sound(w, OTHER, [-4., 0., 0.], 10., 1., 0)?;
            Ok(())
        })
        .unwrap();
    e.advance(2, Default::default()).unwrap();
    let state = inspect_perception(e.world(), SENSOR).unwrap();
    assert_eq!(state.selected.as_deref(), Some(TARGET));
    assert_eq!(state.memories.len(), 1);
    assert!(state.memories[0].heard);
    assert!(!state.memories[0].visible);
    assert!(
        e.edited_candidate(
            |w| emit_perception_sound(w, OTHER, [f32::NAN, 0., 0.], 1., 1., 1).map(|_| ())
        )
        .is_err()
    );
}
#[test]
fn rehashed_selected_or_awareness_tampering_is_rejected_atomically() {
    let mut e = builder().unwrap().build(scene(), 23).unwrap();
    e.step(Default::default()).unwrap();
    let saved = e.checkpoint().unwrap();
    let before = e.snapshot().unwrap();
    for (pointer, value) in [
        ("/selected", json!(OTHER)),
        ("/memories/0/awareness", json!(0.2)),
    ] {
        let mut cp = saved.clone();
        *cp.scene
            .entities
            .get_mut(SENSOR)
            .unwrap()
            .components
            .get_mut(PERCEPTION_STATE)
            .unwrap()
            .pointer_mut(pointer)
            .unwrap() = value;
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
        assert!(e.restore(cp).is_err());
        assert_eq!(e.snapshot().unwrap(), before);
    }
}
#[test]
fn complete_capacity_and_missing_backend_are_rejected() {
    let mut s = scene();
    s.entities
        .get_mut(SENSOR)
        .unwrap()
        .components
        .get_mut(PERCEPTION)
        .unwrap()["occlusion"] = json!(true);
    assert!(builder().unwrap().build(s, 23).is_err());
    let mut e = builder().unwrap().build(scene(), 23).unwrap();
    e = e
        .edited_candidate(|w| {
            for _ in 0..64 {
                emit_perception_sound(w, TARGET, [4., 0., 0.], 10., 1., 1)?;
            }
            Ok(())
        })
        .unwrap();
    let before = e.snapshot().unwrap();
    assert!(
        e.edited_candidate(
            |w| emit_perception_sound(w, TARGET, [4., 0., 0.], 10., 1., 1).map(|_| ())
        )
        .is_err()
    );
    assert_eq!(e.snapshot().unwrap(), before);
    e.advance(2, Default::default()).unwrap();
    assert!(
        e.world()
            .resource::<PerceptionSounds>()
            .unwrap()
            .pending
            .is_empty()
    );
}
#[test]
fn saved_geometry_replays_even_after_live_target_edit() {
    let mut e = builder().unwrap().build(scene(), 23).unwrap();
    e.step(Default::default()).unwrap();
    e = e
        .edited_candidate(|w| {
            w.get_mut::<Transform>(TARGET).unwrap().translation = [100., 0., 0.];
            Ok(())
        })
        .unwrap();
    let cp = e.checkpoint().unwrap();
    let mut r = e.restored_candidate(cp).unwrap();
    e.step(Default::default()).unwrap();
    r.step(Default::default()).unwrap();
    assert_eq!(e.snapshot().unwrap(), r.snapshot().unwrap());
}

#[test]
fn behavior_condition_consumes_only_prior_completed_observation() {
    let mut source = scene();
    source.entities.get_mut(SENSOR).unwrap().components.insert(BEHAVIOR.into(),json!({"initial":"search","states":[
        {"name":"search","transitions":[{"to":"found","trigger":{"kind":"always"},"conditions":[{"capability":"perception.visible","arguments":{"minimum":{"kind":"literal","value":{"type":"number","value":0.9}}}}]}]},
        {"name":"found"}
    ]}));
    let mut e = builder().unwrap().build(source, 23).unwrap();
    e.step(Default::default()).unwrap();
    assert_eq!(
        e.world().get::<BehaviorState>(SENSOR).unwrap().state,
        "search"
    );
    e.step(Default::default()).unwrap();
    assert_eq!(
        e.world().get::<BehaviorState>(SENSOR).unwrap().state,
        "found"
    );
}
#[test]
fn dormant_rebase_preserves_pending_sound_and_relative_memory() {
    let mut e = builder().unwrap().build(scene(), 23).unwrap();
    e.step(Default::default()).unwrap();
    e = e
        .edited_candidate(|w| {
            emit_perception_sound(w, OTHER, [-4., 0., 0.], 10., 1., 1)?;
            Ok(())
        })
        .unwrap();
    let mut dormant = e.dormant_candidate(100).unwrap();
    assert_eq!(
        inspect_perception(dormant.world(), SENSOR)
            .unwrap()
            .memories,
        inspect_perception(e.world(), SENSOR).unwrap().memories
    );
    let mut restored = dormant
        .restored_candidate(dormant.checkpoint().unwrap())
        .unwrap();
    for _ in 0..3 {
        dormant.step(Default::default()).unwrap();
        restored.step(Default::default()).unwrap();
        assert_eq!(dormant.snapshot().unwrap(), restored.snapshot().unwrap());
    }
}
#[test]
fn composed_frames_fail_admission_before_first_tick() {
    let mut source = scene();
    source.entities.get_mut(SENSOR).unwrap().parent = Some(OTHER.into());
    source.entities.get_mut(OTHER).unwrap().components.insert(
        engine_model::TRANSFORM.into(),
        json!(Transform {
            translation: [100000., 0., 0.],
            ..Default::default()
        }),
    );
    source.entities.get_mut(SENSOR).unwrap().components.insert(
        engine_model::TRANSFORM.into(),
        json!(Transform {
            translation: [10., 0., 0.],
            ..Default::default()
        }),
    );
    assert!(builder().unwrap().build(source, 23).is_err());
}
