use engine_core::{Engine, EngineBuilder, InputState, Transform};
use engine_features::*;
use engine_model::Scene;
use serde_json::{Value, json};

const OWNER: &str = "a5100000-0000-4000-8000-000000000001";
const TARGET: &str = "a5100000-0000-4000-8000-000000000002";
const OTHER: &str = "a5100000-0000-4000-8000-000000000003";
const EMITTER: &str = "a5100000-0000-4000-8000-000000000004";

fn builder() -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder
}

fn source() -> Value {
    json!({
        "duration_ticks":4,
        "tracks":[{
            "target":{"entity_id":TARGET,"property":"transform.translation"},
            "keys":[{"tick":0,"value":{"type":"vec3","value":[0,0,0]}},{"tick":4,"value":{"type":"vec3","value":[8,0,0]}}]
        }],
        "sections":{"tail":{"start_tick":2,"end_tick":4}},
        "cues":[
            {"tick":4,"action":{"kind":"marker","name":"end"}},
            {"tick":0,"action":{"kind":"marker","name":"entry"}},
            {"tick":2,"action":{"kind":"marker","name":"middle-a"}},
            {"tick":2,"action":{"kind":"marker","name":"middle-b"}}
        ]
    })
}

fn scene(sequence: Value) -> Scene {
    serde_json::from_value(json!({
        "schema_version":1,"id":"a5100000-0000-4000-8000-000000000000","label":"Sequence engine fixture",
        "entities":{
            OWNER:{"label":"Sequence","components":{SEQUENCE:sequence}},
            TARGET:{"label":"Animated anchor","components":{"engine.transform3d@1":{"translation":[10,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}}},
            OTHER:{"label":"Other anchor","components":{"engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}}}
        }
    })).unwrap()
}

fn engine(sequence: Value) -> Engine {
    builder().build(scene(sequence), 7).unwrap()
}
fn state(run: &Engine) -> &SequenceState {
    run.world().get::<SequenceState>(OWNER).unwrap()
}
fn x(run: &Engine) -> f32 {
    run.world().get::<Transform>(TARGET).unwrap().translation[0]
}
fn markers(run: &Engine) -> Vec<String> {
    run.snapshot()
        .unwrap()
        .events
        .into_iter()
        .filter(|event| event.kind == "sequence.marker")
        .map(|event| event.message)
        .collect()
}

#[test]
fn parallel_tracks_capture_bases_and_never_accumulate_weighted_samples() {
    let mut source = source();
    source["tracks"][0]["weight"] = json!(0.5);
    source["tracks"].as_array_mut().unwrap().push(json!({
        "target":{"entity_id":OTHER,"property":"transform.scale"},
        "keys":[{"tick":0,"value":{"type":"vec3","value":[1,1,1]},"easing":"smooth_step"},{"tick":4,"value":{"type":"vec3","value":[3,3,3]}}]
    }));
    let mut run = engine(source);
    assert_eq!(x(&run), 5.);
    assert_eq!(state(&run).bases[0], SequenceValue::Vec3([10., 0., 0.]));
    run.advance(2, InputState::default()).unwrap();
    assert_eq!(x(&run), 7.);
    assert_eq!(run.world().get::<Transform>(OTHER).unwrap().scale, [2.; 3]);
    let run = run
        .edited_candidate(|world| set_sequence_weight(world, OWNER, 0.5))
        .unwrap();
    assert_eq!(x(&run), 8.5);
    let run = run
        .edited_candidate(|world| sample_sequence(world, OWNER))
        .unwrap();
    assert_eq!(x(&run), 8.5);
}

#[test]
fn cue_entry_order_pause_section_seek_and_skip_are_explicit() {
    let mut run = engine(source());
    assert!(
        markers(&run).is_empty(),
        "Startup never delivers sequence cues"
    );
    run.advance(2, InputState::default()).unwrap();
    assert_eq!(markers(&run), ["entry", "middle-a", "middle-b"]);
    run = run
        .edited_candidate(|world| pause_sequence(world, OWNER))
        .unwrap();
    let paused = state(&run).clone();
    run.advance(4, InputState::default()).unwrap();
    assert_eq!(state(&run), &paused);
    run = run
        .edited_candidate(|world| seek_sequence(world, OWNER, 0, SequenceSeekCues::Suppress))
        .unwrap();
    assert_eq!(markers(&run), ["entry", "middle-a", "middle-b"]);
    run = run
        .edited_candidate(|world| skip_sequence(world, OWNER, SequenceSeekCues::DeliverForward))
        .unwrap();
    assert_eq!(
        markers(&run),
        [
            "entry", "middle-a", "middle-b", "middle-a", "middle-b", "end"
        ]
    );
    assert!(!state(&run).playing);
    assert_eq!(x(&run), 8.);
    run = run
        .edited_candidate(|world| play_sequence_section(world, OWNER, Some("tail")))
        .unwrap();
    assert_eq!(state(&run).position_ticks, 2);
    assert_eq!(x(&run), 4.);
    run.step(InputState::default()).unwrap();
    assert_eq!(&markers(&run)[6..], ["middle-a", "middle-b"]);
    assert!(
        run.edited_candidate(|world| seek_sequence(world, OWNER, 1, SequenceSeekCues::Suppress))
            .is_err()
    );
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
fn looping_delivers_end_then_entry_once_and_restores_exactly() {
    let mut source = source();
    source["looped"] = json!(true);
    let initial = scene(source);
    let mut run = builder().build(initial.clone(), 9).unwrap();
    run.advance(4, InputState::default()).unwrap();
    assert_eq!(
        markers(&run),
        ["entry", "middle-a", "middle-b", "end", "entry"]
    );
    assert_eq!((state(&run).position_ticks, state(&run).cycles), (0, 1));
    let mut restored = builder()
        .restore_checkpoint(initial, run.checkpoint().unwrap())
        .unwrap();
    for _ in 0..9 {
        run.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(run.snapshot().unwrap(), restored.snapshot().unwrap());
    }
}

#[test]
fn skipped_particle_cues_capture_their_own_sampled_frame() {
    let mut source = source();
    source["tracks"][0]["target"]["entity_id"] = json!(EMITTER);
    source["cues"] = json!([
        {"tick":1,"action":{"kind":"particles","entity_id":EMITTER,"count":1}},
        {"tick":3,"action":{"kind":"particles","entity_id":EMITTER,"count":1}}
    ]);
    let mut scene = scene(source);
    scene.entities.insert(
        EMITTER.into(),
        serde_json::from_value(json!({
            "label":"Sequenced emitter","components":{
                "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
                PARTICLE_EMITTER:serde_json::to_value(ParticleEmitter::default()).unwrap()
            }
        }))
        .unwrap(),
    );
    let run = builder().build(scene, 7).unwrap();
    let run = run
        .edited_candidate(|world| skip_sequence(world, OWNER, SequenceSeekCues::DeliverForward))
        .unwrap();
    let pending = &run.world().get::<ParticleState>(EMITTER).unwrap().pending;
    assert_eq!(pending.len(), 2);
    assert_eq!(pending[0].birth_frame[3][0], 2.);
    assert_eq!(pending[1].birth_frame[3][0], 6.);
    assert_eq!(
        run.world().get::<Transform>(EMITTER).unwrap().translation[0],
        8.
    );
}

fn checksum(checkpoint: &mut engine_core::Checkpoint) {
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
}

#[test]
fn checkpoint_rejects_forged_source_output_and_clock() {
    let initial = scene(source());
    let mut run = builder().build(initial.clone(), 7).unwrap();
    run.advance(2, InputState::default()).unwrap();
    for (component, field, value) in [
        (SEQUENCE_STATE, "source_hash", json!("a".repeat(64))),
        (SEQUENCE_STATE, "position_ticks", json!(3)),
        (SEQUENCE_STATE, "entry_pending", json!(true)),
        ("engine.transform3d@1", "translation", json!([7, 0, 0])),
    ] {
        let mut checkpoint = run.checkpoint().unwrap();
        let id = if component == SEQUENCE_STATE {
            OWNER
        } else {
            TARGET
        };
        checkpoint
            .scene
            .entities
            .get_mut(id)
            .unwrap()
            .components
            .get_mut(component)
            .unwrap()[field] = value;
        checksum(&mut checkpoint);
        assert!(
            builder()
                .restore_checkpoint(initial.clone(), checkpoint)
                .is_err(),
            "Accepted forged {component}/{field}"
        );
    }
}

#[test]
fn ownership_and_typed_bounds_are_rejected_before_startup() {
    let mut duplicate = scene(source());
    duplicate
        .entities
        .get_mut(OTHER)
        .unwrap()
        .components
        .insert(SEQUENCE.into(), source());
    assert!(builder().build(duplicate, 7).is_err());
    let mut wrong_type = source();
    wrong_type["tracks"][0]["keys"][1]["value"] = json!({"type":"scalar","value":1});
    assert!(builder().build(scene(wrong_type), 7).is_err());
    let mut unknown = source();
    unknown["tracks"][0]["target"]["property"] = json!("transform.unregistered");
    assert!(builder().build(scene(unknown), 7).is_err());
    let mut physical = scene(source());
    physical
        .entities
        .get_mut(TARGET)
        .unwrap()
        .components
        .insert(
            "engine.body@1".into(),
            json!({"kind":"dynamic","solid":true}),
        );
    let errors = match builder().build(physical, 7) {
        Ok(_) => panic!("Accepted a physics-owned transform track"),
        Err(errors) => errors,
    };
    assert!(errors.contains("sequence_target") && errors.contains("Physical movement"));
}

#[test]
fn easing_and_quaternion_sampling_are_bounded_and_shortest_arc() {
    assert_eq!(SequenceEasing::EaseIn.sample(0.5), 0.25);
    assert_eq!(SequenceEasing::EaseOut.sample(0.5), 0.75);
    assert_eq!(SequenceEasing::SmoothStep.sample(0.5), 0.5);
    let a = SequenceValue::Quaternion([0., 0., 0., 1.]);
    let b = SequenceValue::Quaternion([0., 0., 0., -1.]);
    assert_eq!(a.interpolate(&b, 0.5).unwrap(), a);
    let mut source = source();
    source["tracks"][0]["keys"][0]["easing"] = json!("step");
    let mut run = engine(source);
    run.advance(3, InputState::default()).unwrap();
    assert_eq!(x(&run), 0.);
    run.step(InputState::default()).unwrap();
    assert_eq!(x(&run), 8.);
}

#[test]
fn audio_cues_resolve_before_the_mixer_clock_on_the_same_tick() {
    let mut source = source();
    source["cues"] = json!([
        {"tick":0,"action":{"kind":"audio","entity_id":OTHER,"cue":"hit"}},
        {"tick":1,"action":{"kind":"audio","entity_id":OTHER,"cue":"hit"}}
    ]);
    let mut initial = scene(source);
    initial.entities.get_mut(OTHER).unwrap().components.insert(AUDIO_MIXER.into(), json!({
        "buses":{"master":{}},
        "cues":{"hit":{"bus":"master","variants":[{"asset":"a".repeat(64),"duration_ticks":20}]}}
    }));
    let mut run = builder().build(initial.clone(), 7).unwrap();
    assert_eq!(
        run.world()
            .get::<AudioMixerState>(OTHER)
            .unwrap()
            .request_counter,
        0
    );
    run.step(InputState::default()).unwrap();
    let mixer = run.world().get::<AudioMixerState>(OTHER).unwrap();
    assert_eq!(
        (mixer.clock, mixer.request_counter, mixer.voices.len()),
        (1, 2, 2)
    );
    assert!(
        mixer
            .voices
            .iter()
            .all(|voice| voice.position_ticks == 1 && voice.started_clock == 0)
    );
    let mut restored = builder()
        .restore_checkpoint(initial, run.checkpoint().unwrap())
        .unwrap();
    run.advance(3, InputState::default()).unwrap();
    restored.advance(3, InputState::default()).unwrap();
    assert_eq!(run.snapshot().unwrap(), restored.snapshot().unwrap());
}

#[test]
fn oversized_forward_cue_delivery_is_rejected_before_any_sampling_or_events() {
    let mut source = source();
    source["cues"] = json!([
        {"tick":1,"action":{"kind":"marker","name":"must-not-escape"}},
        {"tick":2,"action":{"kind":"particles","entity_id":OTHER,"count":8192}},
        {"tick":3,"action":{"kind":"particles","entity_id":OTHER,"count":1}}
    ]);
    let mut initial = scene(source);
    initial.entities.get_mut(OTHER).unwrap().components.insert(
        PARTICLE_EMITTER.into(),
        serde_json::to_value(ParticleEmitter::default()).unwrap(),
    );
    let run = builder().build(initial, 7).unwrap();
    let run = run
        .edited_candidate(|world| {
            let scene = world.scene()?;
            assert!(skip_sequence(world, OWNER, SequenceSeekCues::DeliverForward).is_err());
            assert_eq!(world.scene()?, scene);
            Ok(())
        })
        .unwrap();
    assert!(markers(&run).is_empty());
    assert_eq!(state(&run).position_ticks, 0);
}

#[test]
fn bounded_track_and_cue_references_remap_for_prefabs_and_world_layers() {
    let mut cue_source = source();
    cue_source["cues"] = json!([
        {"tick":0,"action":{"kind":"marker","name":"unchanged"}},
        {"tick":1,"action":{"kind":"particles","entity_id":OTHER,"count":1}}
    ]);
    let mut entity = scene(cue_source).entities.remove(OWNER).unwrap();
    let mapping = std::collections::BTreeMap::from([
        (TARGET.into(), "b5100000-0000-4000-8000-000000000002".into()),
        (OTHER.into(), "b5100000-0000-4000-8000-000000000003".into()),
    ]);
    remap_entity_references(&mut entity, &mapping, builder().model_registry()).unwrap();
    assert_eq!(
        entity.components[SEQUENCE]["tracks"][0]["target"]["entity_id"],
        mapping[TARGET]
    );
    assert_eq!(
        entity.components[SEQUENCE]["cues"][1]["action"]["entity_id"],
        mapping[OTHER]
    );
    assert_eq!(
        entity.components[SEQUENCE]["cues"][0]["action"]["name"],
        "unchanged"
    );
    let mut incomplete = scene(source()).entities.remove(OWNER).unwrap();
    assert!(
        remap_entity_references(
            &mut incomplete,
            &std::collections::BTreeMap::new(),
            builder().model_registry()
        )
        .is_err()
    );
}

#[test]
fn invalid_controls_leave_an_initialized_sequence_unchanged() {
    let mut run = engine(source());
    run.advance(2, InputState::default()).unwrap();
    let original = run.snapshot().unwrap();
    let candidate = run
        .edited_candidate(|world| {
            let scene = world.scene()?;
            assert!(seek_sequence(world, OWNER, 5, SequenceSeekCues::Suppress).is_err());
            assert!(seek_sequence(world, OWNER, 1, SequenceSeekCues::DeliverForward).is_err());
            assert!(play_sequence_section(world, OWNER, Some("missing")).is_err());
            assert!(set_sequence_weight(world, OWNER, f32::NAN).is_err());
            assert!(set_sequence_weight(world, OWNER, 1.01).is_err());
            assert_eq!(world.scene()?, scene);
            Ok(())
        })
        .unwrap();
    assert_eq!(candidate.snapshot().unwrap(), original);
}

#[test]
fn dense_markers_have_complete_checkpointed_receipts_beyond_the_diagnostic_ring() {
    let cues: Vec<_> = (0..128)
        .map(|index| json!({"tick":0,"action":{"kind":"marker","name":format!("marker-{index}")}}))
        .collect();
    let source = json!({"duration_ticks":4,"cues":cues});
    let mut initial = scene(source.clone());
    for owner in [TARGET, OTHER] {
        initial
            .entities
            .get_mut(owner)
            .unwrap()
            .components
            .insert(SEQUENCE.into(), source.clone());
    }
    let mut run = builder().build(initial.clone(), 7).unwrap();
    run.step(InputState::default()).unwrap();
    let frame = last_sequence_cues(run.world()).unwrap();
    assert_eq!((frame.tick, frame.deliveries.len()), (0, 384));
    assert_eq!(run.snapshot().unwrap().events.len(), 256);
    for (index, delivery) in frame.deliveries.iter().enumerate() {
        assert_eq!(delivery.owner, [OWNER, TARGET, OTHER][index / 128]);
        assert_eq!(delivery.cue_index, index as u32 % 128);
        assert_eq!((delivery.sequence_tick, delivery.cycle), (0, 0));
    }
    let mut restored = builder()
        .restore_checkpoint(initial, run.checkpoint().unwrap())
        .unwrap();
    run.step(InputState::default()).unwrap();
    restored.step(InputState::default()).unwrap();
    assert_eq!(run.snapshot().unwrap(), restored.snapshot().unwrap());
    assert_eq!(
        last_sequence_cues(run.world()).unwrap().tick,
        0,
        "No new delivery retains the old producer tick for explicit filtering"
    );
}

#[test]
fn receipt_saturation_is_preflighted_and_future_frames_are_rejected() {
    let mut run = engine(source());
    run.step(InputState::default()).unwrap();
    let delivery = last_sequence_cues(run.world()).unwrap().deliveries[0].clone();
    let saturated = run
        .edited_candidate(|world| {
            let tick = world.tick();
            *world.resource_mut::<SequenceCueFrame>().unwrap() = SequenceCueFrame {
                tick,
                deliveries: vec![delivery; MAX_SEQUENCE_DELIVERIES],
            };
            let scene = world.scene()?;
            let frame = last_sequence_cues(world).unwrap().clone();
            assert!(seek_sequence(world, OWNER, 2, SequenceSeekCues::DeliverForward).is_err());
            assert_eq!(world.scene()?, scene);
            assert_eq!(last_sequence_cues(world).unwrap(), &frame);
            Ok(())
        })
        .unwrap();
    let checkpoint = saturated.checkpoint().unwrap();
    let mut forged = checkpoint.clone();
    forged.resources.get_mut(SEQUENCE_CUES).unwrap()["tick"] = json!(forged.tick + 1);
    checksum(&mut forged);
    assert!(saturated.restored_candidate(forged).is_err());
    assert_eq!(saturated.checkpoint().unwrap(), checkpoint);
    let without_owner = saturated
        .edited_candidate(|world| {
            world.despawn(OWNER)?;
            Ok(())
        })
        .unwrap();
    assert!(without_owner.world().query::<Sequence>().is_empty());
    assert_eq!(
        last_sequence_cues(without_owner.world())
            .unwrap()
            .deliveries
            .len(),
        MAX_SEQUENCE_DELIVERIES
    );
    let mut forged = without_owner.checkpoint().unwrap();
    forged.resources.get_mut(SEQUENCE_CUES).unwrap()["tick"] = json!(forged.tick + 1);
    checksum(&mut forged);
    assert!(without_owner.restored_candidate(forged).is_err());
}

#[test]
fn propagated_cue_frame_errors_discard_the_entire_edited_candidate() {
    let mut source = source();
    source["tracks"][0]["target"]["entity_id"] = json!(EMITTER);
    source["tracks"][0]["keys"][1]["value"]["value"] = json!([1, 0, 0]);
    source["cues"] = json!([
        {"tick":1,"action":{"kind":"marker","name":"candidate-only"}},
        {"tick":2,"action":{"kind":"particles","entity_id":EMITTER,"count":1}}
    ]);
    let mut initial = scene(source);
    initial
        .entities
        .get_mut(TARGET)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["translation"] = json!([100000, 0, 0]);
    initial.entities.insert(
        EMITTER.into(),
        serde_json::from_value(json!({
            "label":"Child emitter","parent":TARGET,"components":{
                "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
                PARTICLE_EMITTER:serde_json::to_value(ParticleEmitter::default()).unwrap()
            }
        }))
        .unwrap(),
    );
    let run = builder().build(initial, 7).unwrap();
    let checkpoint = run.checkpoint().unwrap();
    let result = run
        .edited_candidate(|world| seek_sequence(world, OWNER, 3, SequenceSeekCues::DeliverForward));
    let error = match result {
        Ok(_) => panic!("Admitted an invalid composed particle frame"),
        Err(error) => error,
    };
    assert!(error.contains("Particle frame"), "{error}");
    assert_eq!(run.checkpoint().unwrap(), checkpoint);
    assert!(
        last_sequence_cues(run.world())
            .unwrap()
            .deliveries
            .is_empty()
    );
}
