use engine_core::{Engine, EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const OWNER: &str = "ab100000-0000-4000-8000-000000000001";
const TRAIL: &str = "ab100000-0000-4000-8000-000000000002";
const TIP: &str = "ab100000-0000-4000-8000-000000000003";
const SECOND: &str = "ab100000-0000-4000-8000-000000000004";

fn builder() -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder
}
fn cue(tick: u32, control: SequenceTrailControl) -> Value {
    json!({"tick":tick,"action":{"kind":"trail","entity_id":TRAIL,"control":control}})
}
fn source(duration: u32, cues: Vec<Value>) -> Value {
    json!({"duration_ticks":duration,"tracks":[{
        "target":{"entity_id":TIP,"property":"transform.translation"},
        "keys":[{"tick":0,"value":{"type":"vec3","value":[0,0,0]}},
                {"tick":duration,"value":{"type":"vec3","value":[duration,0,0]}}]
    }],"cues":cues})
}
fn scene(sequence: Value) -> Scene {
    serde_json::from_value(json!({
        "schema_version":1,"id":"ab100000-0000-4000-8000-000000000000","label":"Sequenced trail controls",
        "entities":{
            OWNER:{"label":"Sequence","components":{SEQUENCE:sequence}},
            TRAIL:{"label":"Trail","components":{
                "engine.transform3d@1":Transform::default(),
                TRAIL_EMITTER:TrailEmitter {sample_target:Some(TIP.into()),lifetime_ticks:20,min_distance:0.,..Default::default()}
            }},
            TIP:{"label":"Moving sample tip","components":{"engine.transform3d@1":Transform::default()}}
        }
    })).unwrap()
}
fn engine(sequence: Value) -> Engine {
    builder().build(scene(sequence), 11).unwrap()
}
fn trail(run: &Engine) -> &TrailState {
    run.world().get::<TrailState>(TRAIL).unwrap()
}
fn x(run: &Engine) -> f32 {
    run.world().get::<Transform>(TIP).unwrap().translation[0]
}
fn controls(run: &Engine) -> Vec<SequenceTrailControl> {
    last_sequence_cues(run.world())
        .unwrap()
        .deliveries
        .iter()
        .filter_map(|delivery| match &delivery.action {
            SequenceCueKind::Trail { control, .. } => Some(*control),
            _ => None,
        })
        .collect()
}

#[test]
fn all_five_controls_coordinate_one_real_sample_per_playing_tick() {
    use SequenceTrailControl::*;
    let mut run = engine(source(
        12,
        vec![
            cue(0, Play),
            cue(2, Pause),
            cue(4, Play),
            cue(6, Break),
            cue(8, Stop),
            cue(10, Restart),
        ],
    ));
    assert!(trail(&run).points.is_empty());
    assert!(controls(&run).is_empty());
    run.step(InputState::default()).unwrap();
    assert_eq!(
        (trail(&run).recorded, trail(&run).points[0].position[0]),
        (1, 1.)
    );
    run.step(InputState::default()).unwrap();
    assert_eq!(controls(&run), vec![Pause]);
    let paused = trail(&run).clone();
    run.step(InputState::default()).unwrap();
    assert_eq!(*trail(&run), paused);
    run.advance(2, InputState::default()).unwrap();
    assert_eq!(
        trail(&run)
            .points
            .iter()
            .map(|point| point.strip_serial)
            .collect::<Vec<_>>(),
        vec![0, 1, 1]
    );
    run.advance(2, InputState::default()).unwrap();
    assert_eq!(
        trail(&run)
            .points
            .iter()
            .map(|point| point.strip_serial)
            .collect::<Vec<_>>(),
        vec![0, 1, 1, 3, 3]
    );
    run.step(InputState::default()).unwrap();
    assert!(!trail(&run).emitting);
    let emission_tick = trail(&run).emission_ticks;
    let playing_tick = trail(&run).elapsed_ticks;
    run.step(InputState::default()).unwrap();
    assert_eq!(trail(&run).emission_ticks, emission_tick);
    assert_eq!(trail(&run).elapsed_ticks, playing_tick + 1);
    run.step(InputState::default()).unwrap();
    assert_eq!(
        (
            trail(&run).generation,
            trail(&run).admitted_tick,
            trail(&run).recorded
        ),
        (1, 9, 1)
    );
    assert_eq!(trail(&run).points[0].position, [10., 0., 0.]);
    run.advance(2, InputState::default()).unwrap();
    assert!(!run.world().get::<SequenceState>(OWNER).unwrap().playing);
    assert!(
        trail(&run).emitting,
        "Finishing the sequence does not imply stopping the effect"
    );
}

#[test]
fn same_tick_source_order_selects_final_transport_without_intermediate_births() {
    use SequenceTrailControl::*;
    for (order, emitting) in [(vec![Play, Stop], false), (vec![Stop, Play], true)] {
        let mut run = engine(source(
            4,
            order.iter().map(|control| cue(0, *control)).collect(),
        ));
        run.step(InputState::default()).unwrap();
        assert_eq!(controls(&run), order);
        assert_eq!(trail(&run).emitting, emitting);
        assert_eq!(trail(&run).recorded, u64::from(emitting));
    }
    let mut run = engine(source(
        4,
        vec![cue(0, Restart), cue(0, Restart), cue(0, Pause)],
    ));
    run.step(InputState::default()).unwrap();
    assert_eq!(trail(&run).generation, 2);
    assert!(trail(&run).points.is_empty());
    assert_eq!(trail(&run).elapsed_ticks, 0);
}

#[test]
fn stop_cue_drains_after_sequence_completion_without_resuming_emission() {
    use SequenceTrailControl::*;
    let mut scene = scene(source(4, vec![cue(0, Play), cue(4, Stop)]));
    scene
        .entities
        .get_mut(TRAIL)
        .unwrap()
        .components
        .get_mut(TRAIL_EMITTER)
        .unwrap()["lifetime_ticks"] = json!(4);
    let mut run = builder().build(scene, 11).unwrap();
    run.advance(4, InputState::default()).unwrap();
    assert_eq!((trail(&run).recorded, trail(&run).points.len()), (3, 3));
    run.advance(3, InputState::default()).unwrap();
    assert_eq!((trail(&run).expired, trail(&run).emission_ticks), (3, 3));
    assert!(trail(&run).points.is_empty());
}

#[test]
fn loops_deliver_end_controls_before_entry_and_restore_does_not_replay_entry() {
    use SequenceTrailControl::*;
    let mut source = source(2, vec![cue(0, Restart), cue(2, Break), cue(2, Stop)]);
    source["looped"] = json!(true);
    let initial = scene(source);
    let mut run = builder().build(initial.clone(), 11).unwrap();
    let pending_entry = run.checkpoint().unwrap();
    run.advance(2, InputState::default()).unwrap();
    assert_eq!(controls(&run), vec![Break, Stop, Restart]);
    assert_eq!(trail(&run).generation, 2);
    assert_eq!(trail(&run).points[0].position, [0.; 3]);
    let frame = last_sequence_cues(run.world()).unwrap();
    assert_eq!(
        frame
            .deliveries
            .iter()
            .map(|delivery| delivery.cycle)
            .collect::<Vec<_>>(),
        vec![0, 0, 1]
    );
    let wrapped = run.checkpoint().unwrap();
    for checkpoint in [pending_entry, wrapped] {
        let mut expected = builder().build(initial.clone(), 11).unwrap();
        expected
            .advance(checkpoint.tick as u32, InputState::default())
            .unwrap();
        assert_eq!(expected.checkpoint().unwrap(), checkpoint);
        let mut restored = builder()
            .restore_checkpoint(initial.clone(), checkpoint.clone())
            .unwrap();
        for _ in 0..5 {
            restored.step(InputState::default()).unwrap();
            expected.step(InputState::default()).unwrap();
            assert_eq!(
                restored.checkpoint().unwrap(),
                expected.checkpoint().unwrap()
            );
            assert_eq!(
                extract_trails(restored.world()).unwrap(),
                extract_trails(expected.world()).unwrap()
            );
        }
    }
    run.step(InputState::default()).unwrap();
    assert_eq!(
        trail(&run).generation,
        2,
        "The next update does not repeat the already-delivered loop entry"
    );
}

#[test]
fn restart_cue_explicitly_binds_a_valid_live_source_edit_and_other_controls_reject_drift() {
    for control in [SequenceTrailControl::Restart, SequenceTrailControl::Play] {
        let mut builder = builder();
        builder
            .add_system(
                SystemDescriptor::new("fixture.edit_trail_source").before("features.sequence"),
                |world, _| {
                    if world.tick() == 0 {
                        world.get_mut::<TrailEmitter>(TRAIL).unwrap().width[0].value = 0.2;
                    }
                    Ok(())
                },
            )
            .unwrap();
        let mut run = builder
            .build(scene(source(4, vec![cue(0, control)])), 11)
            .unwrap();
        let old_hash = trail(&run).source_hash.clone();
        let result = run.step(InputState::default());
        if control == SequenceTrailControl::Restart {
            result.unwrap();
            assert_ne!(trail(&run).source_hash, old_hash);
            assert_eq!(
                trail(&run).source_hash,
                trail_source_hash(run.world().get::<TrailEmitter>(TRAIL).unwrap()).unwrap()
            );
            assert_eq!(trail(&run).generation, 1);
            assert_eq!(trail(&run).recorded, 1);
        } else {
            assert!(result.unwrap_err().contains("source drift"));
            assert!(
                run.step(InputState::default())
                    .unwrap_err()
                    .contains("faulted")
            );
        }
    }
}

#[test]
fn forward_seek_changes_controls_but_never_invents_skipped_history() {
    use SequenceTrailControl::*;
    let run = engine(source(
        8,
        vec![
            cue(1, Play),
            cue(3, Break),
            cue(4, Restart),
            cue(5, Pause),
            cue(6, Play),
        ],
    ));
    let before = run.checkpoint().unwrap();
    let mut delivered = run
        .edited_candidate(|world| seek_sequence(world, OWNER, 6, SequenceSeekCues::DeliverForward))
        .unwrap();
    assert_eq!(
        controls(&delivered),
        vec![Play, Break, Restart, Pause, Play]
    );
    assert_eq!(trail(&delivered).generation, 1);
    assert_eq!(trail(&delivered).emission_ticks, 0);
    assert!(trail(&delivered).points.is_empty());
    assert_eq!(x(&delivered), 6.);
    delivered.step(InputState::default()).unwrap();
    assert_eq!(trail(&delivered).points.len(), 1);
    assert_eq!(trail(&delivered).points[0].position, [7., 0., 0.]);
    assert_eq!(trail(&delivered).points[0].born_tick, 0);
    assert_eq!(run.checkpoint().unwrap(), before);

    let mut suppressed = run
        .edited_candidate(|world| seek_sequence(world, OWNER, 6, SequenceSeekCues::Suppress))
        .unwrap();
    assert_eq!(trail(&suppressed), trail(&run));
    assert!(controls(&suppressed).is_empty());
    suppressed.step(InputState::default()).unwrap();
    assert!(trail(&suppressed).points.is_empty());
}

#[test]
fn first_restart_without_state_starts_generation_zero_and_later_restarts_increment() {
    use SequenceTrailControl::*;
    let run = engine(source(4, vec![cue(1, Restart), cue(2, Restart)]));
    for (tick, generation) in [(1, 0), (2, 1)] {
        let candidate = run
            .edited_candidate(|world| {
                world.remove_component::<TrailState>(TRAIL)?;
                seek_sequence(world, OWNER, tick, SequenceSeekCues::DeliverForward)
            })
            .unwrap();
        assert_eq!(trail(&candidate).generation, generation);
        assert!(trail(&candidate).points.is_empty());
    }
}

#[test]
fn complete_seek_preflight_rejects_restart_exhaustion_before_any_track_or_marker() {
    use SequenceTrailControl::*;
    let mut sequence = source(4, vec![cue(2, Restart), cue(3, Restart)]);
    sequence["cues"].as_array_mut().unwrap().insert(
        0,
        json!({"tick":1,"action":{"kind":"marker","name":"must-not-escape"}}),
    );
    let run = engine(sequence)
        .edited_candidate(|world| {
            let mut state = world.get::<TrailState>(TRAIL).unwrap().clone();
            state.generation = u32::MAX - 1;
            world.insert(TRAIL, state)
        })
        .unwrap();
    let before = run.checkpoint().unwrap();
    let candidate = run
        .edited_candidate(|world| {
            let scene = world.scene()?;
            let frame = last_sequence_cues(world).unwrap().clone();
            assert!(
                seek_sequence(world, OWNER, 4, SequenceSeekCues::DeliverForward)
                    .unwrap_err()
                    .contains("generation")
            );
            assert_eq!(world.scene()?, scene);
            assert_eq!(last_sequence_cues(world).unwrap(), &frame);
            Ok(())
        })
        .unwrap();
    assert_eq!(candidate.checkpoint().unwrap(), before);
}

#[test]
fn restart_exhaustion_aggregates_distinct_owners_before_the_first_owner_samples() {
    use SequenceTrailControl::*;
    let mut scene = scene(source(4, vec![cue(0, Restart)]));
    scene.entities.insert(
        SECOND.into(),
        EntityDef {
            label: "Second cue owner".into(),
            parent: None,
            components: BTreeMap::from([(
                SEQUENCE.into(),
                json!({"duration_ticks":4,"cues":[cue(0,Restart)]}),
            )]),
        },
    );
    let mut run = builder()
        .build(scene, 11)
        .unwrap()
        .edited_candidate(|world| {
            let mut state = world.get::<TrailState>(TRAIL).unwrap().clone();
            state.generation = u32::MAX - 1;
            world.insert(TRAIL, state)
        })
        .unwrap();
    let before = run.world().scene().unwrap();
    let frame = last_sequence_cues(run.world()).unwrap().clone();
    assert!(
        run.step(InputState::default())
            .unwrap_err()
            .contains("generation")
    );
    assert_eq!(run.world().scene().unwrap(), before);
    assert_eq!(last_sequence_cues(run.world()).unwrap(), &frame);
    assert_eq!(x(&run), 0.);
}

#[test]
fn retained_trail_receipts_are_history_not_live_target_references() {
    let initial = scene(source(4, vec![cue(0, SequenceTrailControl::Play)]));
    let mut run = builder().build(initial, 11).unwrap();
    run.step(InputState::default()).unwrap();
    let frame = last_sequence_cues(run.world()).unwrap().clone();
    let mut removed = run
        .edited_candidate(|world| {
            world.despawn(OWNER)?;
            world.despawn(TRAIL)?;
            world.despawn(TIP)?;
            Ok(())
        })
        .unwrap();
    assert_eq!(last_sequence_cues(removed.world()).unwrap(), &frame);
    let checkpoint = removed.checkpoint().unwrap();
    removed.advance(3, InputState::default()).unwrap();
    let expected = removed.checkpoint().unwrap();
    removed.restore(checkpoint).unwrap();
    removed.advance(3, InputState::default()).unwrap();
    assert_eq!(removed.checkpoint().unwrap(), expected);
    assert_eq!(last_sequence_cues(removed.world()).unwrap(), &frame);
}

#[test]
fn cue_and_sample_target_references_remap_through_their_registered_contracts() {
    let scene = scene(source(4, vec![cue(0, SequenceTrailControl::Play)]));
    let mut owner = scene.entities[OWNER].clone();
    let mut emitter = scene.entities[TRAIL].clone();
    let mapping = BTreeMap::from([
        (TRAIL.into(), "ab200000-0000-4000-8000-000000000002".into()),
        (TIP.into(), "ab200000-0000-4000-8000-000000000003".into()),
    ]);
    remap_entity_references(&mut owner, &mapping, builder().model_registry()).unwrap();
    remap_entity_references(&mut emitter, &mapping, builder().model_registry()).unwrap();
    assert_eq!(
        owner.components[SEQUENCE]["cues"][0]["action"]["entity_id"],
        mapping[TRAIL]
    );
    assert_eq!(
        owner.components[SEQUENCE]["tracks"][0]["target"]["entity_id"],
        mapping[TIP]
    );
    assert_eq!(
        emitter.components[TRAIL_EMITTER]["sample_target"],
        mapping[TIP]
    );
}

#[test]
fn source_state_compatibility_rejects_prepared_edits_without_resetting_cue_history() {
    let run = engine(source(4, vec![cue(0, SequenceTrailControl::Play)]));
    let mut candidate = run.world().scene().unwrap();
    let old_state = candidate.entities[OWNER].components[SEQUENCE_STATE].clone();
    candidate
        .entities
        .get_mut(OWNER)
        .unwrap()
        .components
        .get_mut(SEQUENCE)
        .unwrap()["cues"][0]["action"]["control"] = json!("stop");
    let diagnostics = candidate.validate_with_registry(builder().model_registry());
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "sequence_source_state")
    );
    assert_eq!(
        candidate.entities[OWNER].components[SEQUENCE_STATE],
        old_state
    );
}

#[test]
fn model_admission_accepts_valid_transport_states_without_a_world_clock() {
    let assert_admitted = |name: &str, run: &Engine| {
        // Model admission checks source compatibility independently of the
        // runtime clock. It must retain these legitimate checkpoint values.
        let candidate = run.world().scene().unwrap();
        let original = candidate.clone();
        let diagnostics = candidate.validate_with_registry(builder().model_registry());
        assert!(diagnostics.is_empty(), "{name}: {diagnostics:?}");
        assert_eq!(candidate, original, "{name} changed during admission");
    };
    let mut sequence = source(6, vec![cue(0, SequenceTrailControl::Play)]);
    sequence["sections"] = json!({"middle":{"start_tick":2,"end_tick":5}});

    let pending = engine(sequence.clone());
    assert!(
        pending
            .world()
            .get::<SequenceState>(OWNER)
            .unwrap()
            .entry_pending
    );
    assert_admitted("pending entry", &pending);

    let mut section = engine(sequence.clone())
        .edited_candidate(|world| play_sequence_section(world, OWNER, Some("middle")))
        .unwrap();
    section.step(InputState::default()).unwrap();
    let paused = section
        .edited_candidate(|world| pause_sequence(world, OWNER))
        .unwrap();
    let state = paused.world().get::<SequenceState>(OWNER).unwrap();
    assert_eq!((state.playing, state.position_ticks), (false, 3));
    assert_eq!(state.section.as_deref(), Some("middle"));
    assert_admitted("paused mid-section", &paused);

    let mut completed = engine(sequence.clone());
    completed.advance(6, InputState::default()).unwrap();
    let state = completed.world().get::<SequenceState>(OWNER).unwrap();
    assert_eq!((state.playing, state.position_ticks), (false, 6));
    assert_admitted("completed at end", &completed);

    let mut marker_only = engine(json!({"duration_ticks":2,"cues":[{
        "tick":0,"action":{"kind":"marker","name":"entry"}
    }]}));
    marker_only.step(InputState::default()).unwrap();
    assert!(
        marker_only
            .world()
            .get::<SequenceState>(OWNER)
            .unwrap()
            .bases
            .is_empty()
    );
    assert_admitted("marker-only empty bases", &marker_only);

    sequence["looped"] = json!(true);
    let mut looped = engine(sequence);
    looped.advance(7, InputState::default()).unwrap();
    let state = looped.world().get::<SequenceState>(OWNER).unwrap();
    assert_eq!((state.cycles, state.position_ticks), (1, 1));
    assert_admitted("nonzero cycle", &looped);
}

#[test]
fn one_tick_loop_delivers_entry_end_and_wrap_before_one_sample() {
    use SequenceTrailControl::*;
    let mut sequence = source(1, vec![cue(0, Play), cue(1, Stop)]);
    sequence["looped"] = json!(true);
    let mut run = engine(sequence);
    for tick in 1..=3 {
        run.step(InputState::default()).unwrap();
        let frame = last_sequence_cues(run.world()).unwrap();
        if tick == 1 {
            assert_eq!(controls(&run), vec![Play, Stop, Play]);
            assert_eq!(
                frame
                    .deliveries
                    .iter()
                    .map(|cue| cue.cycle)
                    .collect::<Vec<_>>(),
                vec![0, 0, 1]
            );
        } else {
            assert_eq!(controls(&run), vec![Stop, Play]);
            assert_eq!(
                frame
                    .deliveries
                    .iter()
                    .map(|cue| cue.cycle)
                    .collect::<Vec<_>>(),
                vec![tick - 1, tick]
            );
        }
        let sequence = run.world().get::<SequenceState>(OWNER).unwrap();
        assert_eq!((sequence.cycles, sequence.position_ticks), (tick, 0));
        assert_eq!(
            (trail(&run).recorded, trail(&run).sample_attempts),
            (tick, tick)
        );
        assert!(trail(&run).playing && trail(&run).emitting);
        assert!(
            trail(&run)
                .points
                .iter()
                .all(|point| point.position == [0.; 3])
        );
        assert_eq!(
            trail(&run)
                .points
                .iter()
                .map(|point| point.strip_serial)
                .collect::<Vec<_>>(),
            (0..tick).map(|serial| serial as u32).collect::<Vec<_>>()
        );
    }
}

#[test]
fn invalid_control_uuid_target_type_and_late_empty_keys_fail_cleanly() {
    assert!(
        serde_json::from_value::<SequenceCueKind>(
            json!({"kind":"trail","entity_id":TRAIL,"control":"resume"})
        )
        .is_err()
    );
    let mut invalid = source(4, vec![cue(0, SequenceTrailControl::Play)]);
    invalid["cues"][0]["action"]["entity_id"] = json!("not-a-uuid");
    assert!(validate_sequence(&serde_json::from_value(invalid).unwrap()).is_err());
    let mut wrong_type = source(4, vec![cue(0, SequenceTrailControl::Play)]);
    wrong_type["cues"][0]["action"]["entity_id"] = json!(TIP);
    assert!(
        scene(wrong_type)
            .validate_with_registry(builder().model_registry())
            .iter()
            .any(|diagnostic| diagnostic.code == "sequence_cue")
    );
    let mut builder = builder();
    builder
        .add_system(
            SystemDescriptor::new("fixture.invalid_late_keys").before("features.sequence"),
            |world, _| {
                world.get_mut::<Sequence>(OWNER).unwrap().tracks[0]
                    .keys
                    .clear();
                Ok(())
            },
        )
        .unwrap();
    let mut run = builder
        .build(
            scene(source(4, vec![cue(0, SequenceTrailControl::Restart)])),
            11,
        )
        .unwrap();
    assert!(
        run.step(InputState::default())
            .unwrap_err()
            .contains("keys beginning")
    );
    assert!(
        run.step(InputState::default())
            .unwrap_err()
            .contains("faulted")
    );
    assert_eq!(x(&run), 0.);
}
