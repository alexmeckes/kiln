#[path = "../examples/support/gpu_controls.rs"]
mod fixture;

#[test]
fn composed_controls_restore_and_preview_exactly() {
    fixture::report().unwrap();
}

use engine_core::{InputState, Transform};
use engine_features::{gpu_particles::*, *};
use engine_model::Scene;
use fixture::{BEHAVIOR, EFFECT, OWNER, builder, cue, stream};
use serde_json::{Value, json};

fn controlled(cues: Vec<Value>) -> Scene {
    let mut source = fixture::scene();
    source.entities.remove(BEHAVIOR);
    let sequence = source
        .entities
        .get_mut(OWNER)
        .unwrap()
        .components
        .get_mut(SEQUENCE)
        .unwrap();
    sequence["cues"] = json!(cues);
    sequence["autoplay"] = json!(true);
    source
}
fn sequence_mut(source: &mut Scene) -> &mut Value {
    source
        .entities
        .get_mut(OWNER)
        .unwrap()
        .components
        .get_mut(SEQUENCE)
        .unwrap()
}

#[test]
fn full_queue_rejects_seek_before_tracks_receipts_or_state_change() {
    let source = controlled(vec![cue(3, GpuParticleControl::Burst { count: 1 }); 17]);
    let mut run = builder().unwrap().build(source, 17).unwrap();
    let before = run.checkpoint().unwrap();
    run = run
        .edited_candidate(|world| {
            let before = world.scene()?;
            let error =
                seek_sequence(world, OWNER, 4, SequenceSeekCues::DeliverForward).unwrap_err();
            assert!(error.contains("queue"), "{error}");
            assert_eq!(world.scene()?, before);
            Ok(())
        })
        .unwrap();
    assert_eq!(run.checkpoint().unwrap(), before);
}

#[test]
fn ordered_clears_make_space_and_restart_replaces_pending_requests() {
    for clear in [
        GpuParticleControl::Stop,
        GpuParticleControl::Drain,
        GpuParticleControl::Restart,
    ] {
        let mut cues = vec![cue(3, GpuParticleControl::Burst { count: 1 }); 16];
        cues.push(cue(3, clear));
        cues.push(cue(3, GpuParticleControl::Burst { count: 3 }));
        let mut run = builder().unwrap().build(controlled(cues), 17).unwrap();
        run = run
            .edited_candidate(|world| {
                seek_sequence(world, OWNER, 4, SequenceSeekCues::DeliverForward)
            })
            .unwrap();
        assert_eq!(stream(&run).pending, [3]);
        assert!(stream(&run).batches.is_empty());
        run.step(InputState::default()).unwrap();
        assert_eq!(stream(&run).next_serial, 3);
    }
}

#[test]
fn autoplay_burst_counts_toward_the_queue_and_suppressed_seek_has_no_effect() {
    let mut source = controlled(vec![cue(3, GpuParticleControl::Burst { count: 1 }); 16]);
    source
        .entities
        .get_mut(EFFECT)
        .unwrap()
        .components
        .get_mut(GPU_PARTICLE_EMITTER)
        .unwrap()["emission"] = json!({"autoplay":true,"burst":2,"space":"world"});
    let mut run = builder().unwrap().build(source, 17).unwrap();
    let before = run.checkpoint().unwrap();
    assert!(
        run.edited_candidate(|world| seek_sequence(
            world,
            OWNER,
            4,
            SequenceSeekCues::DeliverForward
        ))
        .is_err()
    );
    assert_eq!(run.checkpoint().unwrap(), before);
    let gpu = run.world().get::<GpuParticleState>(EFFECT).unwrap().clone();
    run = run
        .edited_candidate(|world| seek_sequence(world, OWNER, 4, SequenceSeekCues::Suppress))
        .unwrap();
    assert_eq!(run.world().get::<GpuParticleState>(EFFECT).unwrap(), &gpu);
    assert!(
        run.edited_candidate(|world| seek_sequence(
            world,
            OWNER,
            2,
            SequenceSeekCues::DeliverForward
        ))
        .is_err()
    );
}

#[test]
fn all_owners_are_preflighted_before_first_track_is_sampled() {
    let mut source = controlled(vec![cue(1, GpuParticleControl::Burst { count: 1 }); 9]);
    let mut other = source.entities[OWNER].clone();
    other.components.get_mut(SEQUENCE).unwrap()["tracks"] = json!([]);
    source
        .entities
        .insert("f8100000-0000-4000-8000-000000000006".into(), other);
    let mut run = builder().unwrap().build(source, 17).unwrap();
    let before = run.world().get::<Transform>(EFFECT).unwrap().clone();
    let gpu = run.world().get::<GpuParticleState>(EFFECT).unwrap().clone();
    assert!(run.step(InputState::default()).is_err());
    assert_eq!(run.world().get::<Transform>(EFFECT).unwrap(), &before);
    assert_eq!(run.world().get::<GpuParticleState>(EFFECT).unwrap(), &gpu);
    assert!(
        last_sequence_cues(run.world())
            .unwrap()
            .deliveries
            .is_empty()
    );
}

#[test]
fn loop_end_precedes_entry_and_restore_does_not_repeat_entry() {
    let mut source = controlled(vec![
        cue(0, GpuParticleControl::Burst { count: 2 }),
        cue(2, GpuParticleControl::Stop),
    ]);
    let sequence = sequence_mut(&mut source);
    sequence["duration_ticks"] = json!(2);
    sequence["tracks"] = json!([]);
    sequence["looped"] = json!(true);
    let mut run = builder().unwrap().build(source, 17).unwrap();
    run.advance(2, InputState::default()).unwrap();
    assert_eq!(stream(&run).next_serial, 4);
    assert_eq!(stream(&run).retired, 2);
    assert_eq!(stream(&run).batches.len(), 1);
    let saved = run.checkpoint().unwrap();
    run.advance(5, InputState::default()).unwrap();
    let continued = run.checkpoint().unwrap();
    run.restore(saved).unwrap();
    run.advance(5, InputState::default()).unwrap();
    assert_eq!(run.checkpoint().unwrap(), continued);
}

#[test]
fn invalid_controls_targets_and_behavior_arguments_fail_admission() {
    let valid = cue(3, GpuParticleControl::Burst { count: 1 });
    for action in [
        json!({"kind":"gpu_particles","entity_id":EFFECT,"control":{"kind":"burst","count":0}}),
        json!({"kind":"gpu_particles","entity_id":EFFECT,"control":{"kind":"burst","count":8193}}),
        json!({"kind":"gpu_particles","entity_id":EFFECT,"control":{"kind":"stop","count":1}}),
        json!({"kind":"gpu_particles","entity_id":"not-a-uuid","control":{"kind":"stop"}}),
        json!({"kind":"gpu_particles","entity_id":OWNER,"control":{"kind":"stop"}}),
    ] {
        assert!(
            builder()
                .unwrap()
                .build(
                    controlled(vec![json!({"tick":3,"action":action.clone()})]),
                    17
                )
                .is_err(),
            "{action}"
        );
    }
    let mut legacy = controlled(vec![valid]);
    legacy
        .entities
        .get_mut(EFFECT)
        .unwrap()
        .components
        .get_mut(GPU_PARTICLE_EMITTER)
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("emission");
    assert!(builder().unwrap().build(legacy, 17).is_err());
    for count in [0, 8193] {
        let mut source = fixture::scene();
        source
            .entities
            .get_mut(BEHAVIOR)
            .unwrap()
            .components
            .get_mut(engine_features::BEHAVIOR)
            .unwrap()["states"][0]["enter"][1]["arguments"]["count"]["value"]["value"] =
            json!(count);
        assert!(builder().unwrap().build(source, 17).is_err());
    }
}

#[test]
fn cues_and_behavior_bindings_remap_to_new_instances() {
    let source = fixture::scene();
    let mapping: std::collections::BTreeMap<String, String> = source
        .entities
        .keys()
        .map(|id| (id.clone(), id.replace("f810", "f820")))
        .collect();
    let builder = builder().unwrap();
    for (id, pointer) in [
        (OWNER, "/cues/0/action/entity_id"),
        (BEHAVIOR, "/bindings/0/entity_id"),
    ] {
        let mut entity = source.entities[id].clone();
        remap_entity_references(&mut entity, &mapping, builder.model_registry()).unwrap();
        let component = if id == OWNER {
            SEQUENCE
        } else {
            engine_features::BEHAVIOR
        };
        assert_eq!(
            entity.components[component].pointer(pointer).unwrap(),
            &json!(mapping[EFFECT])
        );
    }
}

#[test]
fn controls_lazily_admit_state_but_rejected_requests_publish_nothing() {
    let run = builder().unwrap().build(controlled(vec![]), 17).unwrap();
    let mut candidate = run
        .edited_candidate(|world| {
            world.remove_component::<GpuParticleState>(EFFECT)?;
            assert!(
                control_gpu_particles(world, EFFECT, GpuParticleControl::Burst { count: 0 })
                    .is_err()
            );
            assert!(world.get::<GpuParticleState>(EFFECT).is_none());
            control_gpu_particles(world, EFFECT, GpuParticleControl::Burst { count: 2 })?;
            for _ in 1..16 {
                emit_gpu_particles(world, EFFECT, 1)?;
            }
            let before = world.get::<GpuParticleState>(EFFECT).unwrap().clone();
            assert!(emit_gpu_particles(world, EFFECT, 1).is_err());
            assert_eq!(world.get::<GpuParticleState>(EFFECT).unwrap(), &before);
            Ok(())
        })
        .unwrap();
    candidate.step(InputState::default()).unwrap();
    assert_eq!(stream(&candidate).next_serial, 17);
}

#[test]
fn paused_sequence_does_not_reserve_an_undelivered_queue() {
    let mut source = controlled(vec![cue(1, GpuParticleControl::Burst { count: 1 }); 9]);
    let mut other = source.entities[OWNER].clone();
    let sequence = other.components.get_mut(SEQUENCE).unwrap();
    sequence["tracks"] = json!([]);
    sequence["autoplay"] = json!(false);
    source
        .entities
        .insert("f8100000-0000-4000-8000-000000000006".into(), other);
    let mut run = builder().unwrap().build(source, 17).unwrap();
    run.step(InputState::default()).unwrap();
    assert_eq!(stream(&run).next_serial, 9);
}
