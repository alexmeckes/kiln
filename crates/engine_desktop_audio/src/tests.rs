use super::*;
use crate::mixer::Pcm;
use engine_core::{Engine, EngineBuilder, InputState};
use engine_features::{AUDIO_MIXER, AUDIO_SOURCE, AudioDsp, FeaturesPlugin};
use engine_model::{EntityDef, Scene};
use serde_json::json;

fn wav(samples: &[i16], channels: u16) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend(b"RIFF");
    bytes.extend((36 + samples.len() as u32 * 2).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16_u32.to_le_bytes());
    bytes.extend(1_u16.to_le_bytes());
    bytes.extend(channels.to_le_bytes());
    bytes.extend(8000_u32.to_le_bytes());
    bytes.extend((8000_u32 * u32::from(channels) * 2).to_le_bytes());
    bytes.extend((channels * 2).to_le_bytes());
    bytes.extend(16_u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend((samples.len() as u32 * 2).to_le_bytes());
    for sample in samples {
        bytes.extend(sample.to_le_bytes());
    }
    bytes
}

fn clip() -> Arc<Clip> {
    Arc::new(Clip {
        stream: None,
        samples: Pcm::F32(vec![0., 0.25, 0.5, 0.75]),
        sample_rate: 8000,
        channels: 1,
        frames: 4,
        reserved_bytes: 16,
    })
}

fn intent(key: &str, position: f64) -> VoiceIntent {
    VoiceIntent {
        input_gain: 1.,
        dsp: super::dsp::PreparedDsp::default(),
        key: key.into(),
        music_group: None,
        window_ready: true,
        clip: clip(),
        segments: Vec::new(),
        position,
        end: 4.,
        rate: 1.,
        looped: false,
        paused: false,
        gain: [1.; 2],
        spatial: false,
    }
}

fn frame(voice: VoiceIntent) -> PreparedAudio {
    PreparedAudio::from_voices(vec![voice])
}

fn asset_cache() -> (String, BTreeMap<String, Arc<Clip>>) {
    let bytes = wav(
        &(0..8000).map(|n| (n % 4000) as i16 * 4).collect::<Vec<_>>(),
        1,
    );
    let id = format!("{:x}", Sha256::digest(&bytes));
    let mut clips = BTreeMap::new();
    insert_clip(&mut clips, &mut 0, &id, &bytes).unwrap();
    (id, clips)
}

fn source_engine(asset: &str, count: usize) -> Engine {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    let mut scene = engine_legacy::sample_scene();
    scene.entities.clear();
    for i in 0..count {
        scene.entities.insert(
            format!("ca000000-0000-4000-8000-{i:012}"),
            EntityDef {
                label: "Audio fixture".into(),
                parent: None,
                components: BTreeMap::from([(
                    AUDIO_SOURCE.into(),
                    json!({"asset":asset,"autoplay":true,"duration_ticks":60}),
                )]),
            },
        );
    }
    builder.build(scene, 1).unwrap()
}

#[test]
fn wav_uses_shared_validation_and_preserves_stereo_pcm() {
    let bytes = wav(&[-32768, 32767, 0, 16384], 2);
    let (info, samples) = decode::decode(&bytes).unwrap();
    assert_eq!((info.sample_rate, info.channels, info.frames), (8000, 2, 2));
    let values: Vec<_> = (0..samples.len())
        .map(|i| samples.get(i).unwrap())
        .collect();
    assert_eq!(values, [-1., 32767. / 32768., 0., 0.5]);
    assert!(decode::decode(&bytes[..bytes.len() - 1]).is_err());
}

#[test]
fn immutable_asset_and_capacity_failures_do_not_publish_cache_entries() {
    let bytes = wav(&[0, 4000], 1);
    let id = format!("{:x}", Sha256::digest(&bytes));
    let mut clips = BTreeMap::new();
    let mut reservation = 0;
    assert!(insert_clip(&mut clips, &mut reservation, &"0".repeat(64), &bytes).is_err());
    assert_eq!(reservation, 0);
    reservation = MAX_NATIVE_AUDIO_BYTES;
    assert!(insert_clip(&mut clips, &mut reservation, &id, &bytes).is_err());
    assert!(clips.is_empty());
    reservation = 0;
    insert_clip(&mut clips, &mut reservation, &id, &bytes).unwrap();
    let first = reservation;
    insert_clip(&mut clips, &mut reservation, &id, &bytes).unwrap();
    assert_eq!(reservation, first);
    assert_eq!(clips.len(), 1);
}

fn stereo_48k_wav(frames: usize, first: i16) -> Vec<u8> {
    let mut samples = vec![0; frames * 2];
    samples[0] = first;
    let mut bytes = wav(&samples, 2);
    bytes[24..28].copy_from_slice(&48_000_u32.to_le_bytes());
    bytes[28..32].copy_from_slice(&192_000_u32.to_le_bytes());
    bytes
}

/// Allocated bytes of the clip's sample buffer, spare capacity included.
fn allocated(clip: &Clip) -> usize {
    match &clip.samples {
        Pcm::I16 { samples, .. } => samples.capacity() * 2,
        Pcm::F32(samples) => samples.capacity() * 4,
    }
}

#[test]
fn clips_are_charged_the_decoded_pcm_they_hold() {
    let second = stereo_48k_wav(48_000, 0);
    let conservative = engine_assets::audio::inspect_audio(&second)
        .unwrap()
        .decoded_bytes;
    let id = format!("{:x}", Sha256::digest(&second));
    let clip = PreparedClip::decode(&id, &second).unwrap();
    assert_eq!(clip.bytes(), 192_000);
    assert_eq!(clip.bytes() as u64 * 8, conservative);
    assert_eq!(allocated(&clip.clip), clip.bytes());

    // Compressed decoding arrives packet by packet; no spare capacity may stay resident.
    for bytes in [
        &include_bytes!("../../../scripts/fixtures/audio-stream/tone.flac")[..],
        &include_bytes!("../../../test-assets/audio-codecs/tone-24bit.flac")[..],
        &include_bytes!("../../../test-assets/audio-codecs/tone.mp3")[..],
        &include_bytes!("../../../test-assets/audio-codecs/tone.aac")[..],
        &include_bytes!("../../../test-assets/audio-codecs/tone.opus")[..],
    ] {
        let id = format!("{:x}", Sha256::digest(bytes));
        let clip = PreparedClip::decode(&id, bytes).unwrap();
        assert_eq!(allocated(&clip.clip), clip.bytes());
    }

    // The per-file bound stays at the 192 kHz rate, although this would decode to 4 MiB.
    assert!(engine_assets::audio::inspect_audio(&stereo_48k_wav(1_048_577, 0)).is_err());

    // 4,000,000 bytes each: thirty-three fit under 128 MiB and the next does not.
    let mut assets = NativeAudioAssets::default();
    for index in 0..34 {
        let bytes = stereo_48k_wav(1_000_000, index);
        let id = format!("{:x}", Sha256::digest(&bytes));
        let inserted = assets.insert_asset(&id, &bytes);
        assert_eq!(inserted.is_ok(), index < 33, "clip {index}: {inserted:?}");
    }
    assert_eq!(assets.reserved_bytes, 132_000_000);
}

#[test]
fn malformed_stream_manifests_are_rejected_before_admission() {
    let bytes = br#"{"format":"engine-audio-stream","version":1}"#;
    let id = format!("{:x}", Sha256::digest(bytes));
    let error = insert_clip(&mut BTreeMap::new(), &mut 0, &id, bytes).unwrap_err();
    assert!(error.contains("missing field"));
}

#[test]
fn device_errors_keep_bounded_diagnostics_and_notify_the_host_once() {
    let counters = Counters::default();
    let mut reported = false;
    assert!(counters.take_error_notice(&mut reported).is_none());
    counters.report_device_error(format_args!("Disconnected: {}", "é".repeat(1000)));
    let notice = counters.take_error_notice(&mut reported).unwrap();
    assert!(notice.starts_with("Disconnected: "));
    assert!(notice.len() <= MAX_DEVICE_ERROR_BYTES);
    assert!(notice.ends_with('é'));
    counters.report_device_error("Second device error");
    assert!(counters.take_error_notice(&mut reported).is_none());
    assert_eq!(counters.device_errors.load(Ordering::Relaxed), 2);
    assert_eq!(
        counters.last_device_error.lock().unwrap().as_deref(),
        Some("Second device error")
    );
    assert_eq!(counters.output_frames.load(Ordering::Relaxed), 0);
}

#[test]
fn pcm_gain_pitch_and_linear_device_resampling_share_one_mixer() {
    let mut mixer = Mixer::default();
    let mut voice = intent("first", 0.);
    voice.rate = 2.;
    voice.gain = [0.5, 1.];
    mixer.apply(frame(voice));
    assert_eq!(mixer.next_frame(16000), [0., 0.]);
    assert_eq!(mixer.next_frame(16000), [0.125, 0.25]);
    mixer.clear();
    mixer.apply(frame(intent("second", 0.5)));
    assert_eq!(mixer.next_frame(8000), [0.125; 2]);
}

#[test]
fn pause_is_silent_and_resume_restarts_at_logical_source_phase() {
    let mut mixer = Mixer::default();
    mixer.apply(frame(intent("one", 1.)));
    assert_eq!(mixer.next_frame(8000), [0.25; 2]);
    let mut paused = intent("one", 1.);
    paused.paused = true;
    mixer.apply(frame(paused));
    assert_eq!(mixer.next_frame(8000), [0.; 2]);
    assert_eq!(mixer.next_frame(8000), [0.; 2]);
    mixer.apply(frame(intent("one", 1.)));
    assert_eq!(mixer.next_frame(8000), [0.25; 2]);
}

#[test]
fn stop_retires_stale_voices_and_completed_frozen_intent_does_not_replay() {
    let mut mixer = Mixer::default();
    mixer.apply(frame(intent("one", 3.)));
    assert_eq!(mixer.next_frame(8000), [0.75; 2]);
    assert_eq!(mixer.next_frame(8000), [0.; 2]);
    mixer.apply(frame(intent("one", 3.)));
    assert_eq!(mixer.next_frame(8000), [0.; 2]);
    mixer.apply(PreparedAudio::from_voices(Vec::new()));
    assert_eq!(mixer.len(), 0);
    assert_eq!(mixer.next_frame(8000), [0.; 2]);
}

#[test]
fn explicit_reset_discards_output_history_before_load_or_seek() {
    let mut running = Mixer::default();
    running.apply(frame(intent("one", 3.)));
    running.next_frame(8000);
    running.next_frame(8000);
    running.clear();
    running.apply(frame(intent("one", 1.5)));
    let mut restored = Mixer::default();
    restored.apply(frame(intent("one", 1.5)));
    for _ in 0..4 {
        assert_eq!(running.next_frame(8000), restored.next_frame(8000));
    }
}

#[test]
fn same_uuid_recreation_does_not_inherit_finished_device_voice() {
    let (id, clips) = asset_cache();
    let engine = source_engine(&id, 1);
    let mut device = Mixer::default();
    device.apply(prepare(&clips, engine.world(), 1. / 60., false).unwrap());
    for _ in 0..8001 {
        device.next_frame(8000);
    }
    let recreated = engine
        .edited_candidate(|world| {
            let id = world.query::<AudioSource>().remove(0);
            let definition = world.scene()?.entities[&id].clone();
            world.despawn(&id)?;
            world.spawn(&id, definition)
        })
        .unwrap();
    device.apply(prepare(&clips, recreated.world(), 1. / 60., false).unwrap());
    assert_eq!(device.next_frame(8000), [0.; 2]);
    assert!(device.next_frame(8000)[0] > 0.);
}

#[test]
fn authored_loop_period_trims_clip_and_summed_output_is_bounded() {
    let mut mixer = Mixer::default();
    let mut voice = intent("one", 1.);
    voice.end = 2.;
    voice.looped = true;
    mixer.apply(frame(voice));
    assert_eq!(mixer.next_frame(8000), [0.25; 2]);
    assert_eq!(mixer.next_frame(8000), [0.; 2]);
    let mut a = intent("a", 3.);
    a.gain = [4.; 2];
    mixer.apply(PreparedAudio::from_voices(vec![a, intent("b", 3.)]));
    assert_eq!(mixer.next_frame(8000), [1.; 2]);
}

#[test]
fn spatial_pan_uses_explicit_listener_and_shared_attenuation() {
    let spatial = AudioSpatial {
        min_distance: 1.,
        max_distance: 5.,
        rolloff: AudioRolloff::Linear,
        room_mask: 0,
        physics: None,
        occlusion_mask: 0,
    };
    let listener = AudioListenerFrame {
        eye: [0.; 3],
        forward: [0., 0., -1.],
        up: [0., 1., 0.],
    };
    let right = spatial_gains(1., Some(&spatial), [3., 0., 0.], &listener);
    assert!(right[0].abs() < 0.000001);
    assert_eq!(right[1], 0.5);
    assert_eq!(
        spatial_gains(1., Some(&spatial), [5., 0., 0.], &listener),
        [0.; 2]
    );
}

#[test]
fn checkpoint_load_reconstructs_exact_logical_phase_without_device_feedback() {
    let (id, clips) = asset_cache();
    let mut engine = source_engine(&id, 1);
    engine.advance(7, InputState::default()).unwrap();
    let checkpoint = engine.checkpoint().unwrap();
    let prepared = prepare(&clips, engine.world(), 1. / 60., false).unwrap();
    let mut device = Mixer::default();
    device.apply(prepared);
    let expected = device.next_frame(8000);
    for _ in 0..300 {
        device.next_frame(8000);
    }
    assert_eq!(engine.checkpoint().unwrap(), checkpoint);
    engine.advance(11, InputState::default()).unwrap();
    engine.restore(checkpoint).unwrap();
    device.clear();
    device.apply(prepare(&clips, engine.world(), 1. / 60., false).unwrap());
    assert_eq!(device.next_frame(8000), expected);
}

#[test]
fn late_source_remains_silent_through_restore_until_audio_initializes_transport() {
    const SOURCE: &str = "ca000000-0000-4000-8000-000000000001";
    let (asset, clips) = asset_cache();
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder
        .register_resource("fixture.late_audio_asset@1", asset, |_| Ok(()))
        .unwrap();
    builder
        .add_system(
            engine_core::SystemDescriptor::new("fixture.spawn_audio_late")
                .after("features.audio")
                .reads("fixture.late_audio_asset@1")
                .writes(AUDIO_SOURCE),
            |world, _| {
                if world.get::<AudioSource>(SOURCE).is_none() {
                    let asset = world.resource::<String>().unwrap().clone();
                    world.spawn(
                        SOURCE,
                        EntityDef {
                            label: "Late audio source".into(),
                            parent: None,
                            components: BTreeMap::from([(
                                AUDIO_SOURCE.into(),
                                json!({"asset":asset,"autoplay":true,"duration_ticks":60}),
                            )]),
                        },
                    )?;
                }
                Ok(())
            },
        )
        .unwrap();
    let mut scene = engine_legacy::sample_scene();
    scene.entities.clear();
    let mut engine = builder.build(scene, 1).unwrap();
    engine.step(InputState::default()).unwrap();
    assert!(engine.world().get::<AudioState>(SOURCE).is_none());
    let saved = engine.checkpoint().unwrap();
    assert!(
        prepare(&clips, engine.world(), 1. / 60., false)
            .unwrap()
            .voices
            .is_empty()
    );
    assert_eq!(engine.checkpoint().unwrap(), saved);

    let mut restored = engine.restored_candidate(saved).unwrap();
    assert!(restored.world().get::<AudioState>(SOURCE).is_none());
    assert!(
        prepare(&clips, restored.world(), 1. / 60., false)
            .unwrap()
            .voices
            .is_empty()
    );
    engine.step(InputState::default()).unwrap();
    restored.step(InputState::default()).unwrap();
    assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
    let frame = prepare(&clips, restored.world(), 1. / 60., false).unwrap();
    assert_eq!(frame.voices.len(), 1);
    let mut device = Mixer::default();
    device.apply(frame);
    assert!(device.next_frame(8000)[0] > 0.);
}

#[test]
fn complete_voice_pool_failure_preserves_current_graph() {
    let (id, clips) = asset_cache();
    let engine = source_engine(&id, 65);
    let mut device = Mixer::default();
    device.apply(frame(intent("existing", 1.)));
    assert!(prepare(&clips, engine.world(), 1. / 60., false).is_err());
    assert_eq!(device.len(), 1);
    assert_eq!(device.next_frame(8000), [0.25; 2]);
}

#[test]
fn dormant_unsupported_cues_fail_candidate_admission() {
    let (id, clips) = asset_cache();
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    let impulse = "a".repeat(64);
    let scene: Scene = serde_json::from_value(json!({
        "schema_version": 1, "id":"ca000000-0000-4000-8000-000000000000", "label":"Admission fixture",
        "entities": {"ca000000-0000-4000-8000-000000000001": {
            "label":"Mixer", "parent":null, "components":{(AUDIO_MIXER): {
                "buses":{"master":{}}, "cues":{"unused": {
                    "bus":"master", "variants":[{"asset":id,"duration_ticks":60}],
                    "dsp":{"reverb":{"impulse":impulse}}
                }}
            }}
        }}
    })).unwrap();
    let engine = builder.build(scene, 1).unwrap();
    let error = validate_world(&clips, engine.world(), 1. / 60.).unwrap_err();
    assert!(error.contains("unsupported"));
}

#[test]
fn music_group_projects_shared_resolved_gains_and_source_phase_together() {
    let (id, clips) = asset_cache();
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    let scene: Scene = serde_json::from_value(json!({
        "schema_version":1, "id":"ca000000-0000-4000-8000-000000000000", "label":"Music fixture",
        "entities":{"ca000000-0000-4000-8000-000000000001":{
            "label":"Mixer", "parent":null, "components":{(AUDIO_MIXER):{
                "buses":{"master":{"gain":0.5}},
                "cues":{
                    "bed":{"bus":"master","looped":true,"variants":[{"asset":id,"duration_ticks":60}]},
                    "drums":{"bus":"master","looped":true,"variants":[{"asset":id,"duration_ticks":60}]}
                },
                "music":{"layers":{"bed":{"cue":"bed"},"drums":{"cue":"drums"}},
                    "states":{"calm":{"bed":1,"drums":0.25}},"initial_state":"calm"}
            }}
        }}
    })).unwrap();
    let mut engine = builder.build(scene, 1).unwrap();
    engine.advance(7, InputState::default()).unwrap();
    let snapshot = engine.checkpoint().unwrap();
    let resolved = extract_audio_mix(engine.world()).unwrap().unwrap();
    let prepared = prepare(&clips, engine.world(), 1. / 60., false).unwrap();
    assert_eq!(prepared.voices.len(), 2);
    for (native, shared) in prepared.voices.iter().zip(&resolved.voices) {
        assert_eq!(native.gain, [1.; 2]);
        assert_eq!(native.input_gain, shared.gain);
        assert_eq!(native.rate, f64::from(shared.pitch_q8) / 256.);
        assert_eq!(
            native.position,
            f64::from(shared.position_ticks) / 60. * 8000.
        );
    }
    assert_eq!(prepared.voices[0].position, prepared.voices[1].position);
    let first = prepared.voices[0].position.floor() as usize;
    let fraction = (prepared.voices[0].position - first as f64) as f32;
    let clip = &prepared.voices[0].clip;
    let at = |i| clip.samples.get(i).unwrap();
    let sample = at(first) + (at(first + 1) - at(first)) * fraction;
    let expected = sample * resolved.voices.iter().map(|v| v.gain).sum::<f32>();
    let mut device = Mixer::default();
    device.apply(prepared);
    assert_eq!(device.next_frame(8000), [expected; 2]);

    assert_eq!(engine.checkpoint().unwrap(), snapshot);
}

#[test]
fn stream_metadata_enforces_authored_duration_and_stream_voice_capacity() {
    let manifest = serde_json::to_vec(&json!({
        "format":"engine-audio-stream", "version":1, "sample_rate":8000, "channels":1,
        "segments":[{"asset":"a".repeat(64),"frames":8000}]
    }))
    .unwrap();
    let id = format!("{:x}", Sha256::digest(&manifest));
    let mut assets = NativeAudioAssets::default();
    assets.insert_metadata_asset(&id, &manifest).unwrap();
    let mut engine = source_engine(&id, 16);
    engine.step(InputState::default()).unwrap();
    assert!(assets.validate_world(engine.world(), 1. / 60.).is_ok());
    assert!(
        assets
            .validate_world(engine.world(), 1. / 120.)
            .unwrap_err()
            .contains("one authored second")
    );
    let required = assets.required_assets(engine.world(), 1. / 60.).unwrap();
    assert!(required.contains(&"a".repeat(64)));
    let mut excessive = source_engine(&id, 17);
    excessive.step(InputState::default()).unwrap();
    assert!(
        assets
            .validate_world(excessive.world(), 1. / 60.)
            .unwrap_err()
            .contains("16 streamed voices")
    );
}

#[test]
fn new_music_group_waits_for_all_windows_but_rolling_music_keeps_playing() {
    let group = |first_ready, second_ready, generation| {
        let mut first = intent(&format!("music:{generation}:first"), 0.);
        first.music_group = Some(format!("score:{generation}"));
        first.window_ready = first_ready;
        let mut second = intent(&format!("music:{generation}:second"), 0.);
        second.music_group = first.music_group.clone();
        second.window_ready = second_ready;
        PreparedAudio::from_voices(vec![first, second])
    };
    let mut mixer = Mixer::default();
    mixer.apply(group(true, false, 1));
    assert_eq!(mixer.len(), 0);
    mixer.apply(group(true, true, 1));
    assert_eq!(mixer.len(), 2);
    mixer.apply(group(false, false, 1));
    assert_eq!(mixer.len(), 2);
    // A true logical restart has new voice keys and needs a complete group again.
    mixer.apply(group(true, false, 2));
    assert_eq!(mixer.len(), 0);
    mixer.apply(group(true, true, 2));
    assert_eq!(mixer.len(), 2);
}

#[test]
fn dsp_history_survives_updates_but_resets_on_pause_parameters_and_seek() {
    let config = dsp::PreparedDsp::new(
        &AudioDsp {
            low_pass_hz: Some(500.),
            ..Default::default()
        },
        8000,
    );
    let make = |position| {
        let mut voice = intent("filtered", position);
        voice.looped = true;
        voice.dsp = config.clone();
        voice
    };
    let mut continuous = Mixer::default();
    let mut updated = Mixer::default();
    continuous.apply(frame(make(0.)));
    updated.apply(frame(make(0.)));
    for _ in 0..25 {
        assert_eq!(continuous.next_frame(8000), updated.next_frame(8000));
    }
    updated.apply(frame(make(1.)));
    for _ in 0..25 {
        assert_eq!(continuous.next_frame(8000), updated.next_frame(8000));
    }
    let mut paused = make(0.);
    paused.paused = true;
    updated.apply(frame(paused));
    assert_eq!(updated.next_frame(8000), [0.; 2]);
    updated.apply(frame(make(0.)));
    let mut fresh = Mixer::default();
    fresh.apply(frame(make(0.)));
    assert_eq!(updated.next_frame(8000), fresh.next_frame(8000));
    let mut changed = make(0.);
    changed.dsp = dsp::PreparedDsp::default();
    updated.apply(frame(changed));
    // Parameters publish immediately and do not retain a filter's ringing.
    assert_eq!(updated.next_frame(8000), [0.25; 2]);
    updated.clear();
    updated.apply(frame(make(0.)));
    fresh.clear();
    fresh.apply(frame(make(0.)));
    assert_eq!(updated.next_frame(8000), fresh.next_frame(8000));
}

#[test]
fn dsp_stream_segment_boundary_matches_contiguous_pcm() {
    let config = dsp::PreparedDsp::new(
        &AudioDsp {
            high_pass_hz: Some(500.),
            ..Default::default()
        },
        8000,
    );
    let mut contiguous = intent("clip", 0.);
    contiguous.dsp = config.clone();
    let mut streamed = intent("stream", 0.);
    streamed.dsp = config;
    let mut stream_clip = Clip {
        samples: Pcm::F32(vec![]),
        stream: None,
        sample_rate: 8000,
        channels: 1,
        frames: 4,
        reserved_bytes: 0,
    };
    // The manifest only selects segmented sample lookup here; duration admission
    // is separately exercised by complete native stream tests.
    stream_clip.stream = Some(engine_assets::audio::AudioStream::parse(br#"{"format":"engine-audio-stream","version":1,"sample_rate":8000,"channels":1,"segments":[{"asset":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","frames":8000}]}"#).unwrap());
    streamed.clip = Arc::new(stream_clip);
    streamed.segments = vec![
        mixer::SegmentPcm {
            id: "a".into(),
            start: 0,
            clip: Arc::new(Clip {
                samples: Pcm::F32(vec![0., 0.25]),
                stream: None,
                sample_rate: 8000,
                channels: 1,
                frames: 2,
                reserved_bytes: 8,
            }),
        },
        mixer::SegmentPcm {
            id: "b".into(),
            start: 2,
            clip: Arc::new(Clip {
                samples: Pcm::F32(vec![0.5, 0.75]),
                stream: None,
                sample_rate: 8000,
                channels: 1,
                frames: 2,
                reserved_bytes: 8,
            }),
        },
    ];
    let mut a = Mixer::default();
    let mut b = Mixer::default();
    a.apply(frame(contiguous));
    b.apply(frame(streamed));
    for _ in 0..8 {
        assert_eq!(a.next_frame(16000), b.next_frame(16000));
    }
}

#[test]
fn dsp_drift_seek_discards_history() {
    let make = |position| {
        let mut voice = intent("seek", position);
        voice.clip = Arc::new(Clip {
            samples: Pcm::F32(vec![0.25; 4000]),
            stream: None,
            sample_rate: 8000,
            channels: 1,
            frames: 4000,
            reserved_bytes: 16000,
        });
        voice.end = 4000.;
        voice.dsp = dsp::PreparedDsp::new(
            &AudioDsp {
                low_pass_hz: Some(500.),
                ..Default::default()
            },
            8000,
        );
        voice
    };
    let mut running = Mixer::default();
    running.apply(frame(make(0.)));
    for _ in 0..100 {
        running.next_frame(8000);
    }
    running.apply(frame(make(2000.)));
    let mut fresh = Mixer::default();
    fresh.apply(frame(make(2000.)));
    assert_eq!(running.next_frame(8000), fresh.next_frame(8000));
}

#[test]
fn resolved_occlusion_gain_and_crossed_cutoffs_feed_device_dsp_once() {
    use engine_features::{AUDIO_LISTENER, AUDIO_OCCLUDER, AudioPlayOptions, play_cue};
    const MIXER: &str = "ca000000-0000-4000-8000-000000000001";
    const BOX: &str = "ca000000-0000-4000-8000-000000000003";
    let (id, clips) = asset_cache();
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder
        .add_startup_system(
            engine_core::SystemDescriptor::new("fixture.play_occluded")
                .after("features.initialize"),
            |world, _| {
                play_cue(
                    world,
                    MIXER,
                    "tone",
                    AudioPlayOptions {
                        position: Some([4., 0., 0.]),
                        ..Default::default()
                    },
                )
                .map(|_| ())
            },
        )
        .unwrap();
    let scene: Scene = serde_json::from_value(json!({"schema_version":1,"id":"ca000000-0000-4000-8000-000000000000","label":"Occlusion","entities":{
        (MIXER):{"label":"Mixer","parent":null,"components":{(AUDIO_MIXER):{"buses":{"master":{}},"cues":{"tone":{"bus":"master","gain":[0.5,0.5],"variants":[{"asset":id,"duration_ticks":60}],"dsp":{"high_pass_hz":1000,"low_pass_hz":3000},"spatial":{"min_distance":1,"max_distance":100,"occlusion_mask":1}}}}}},
        "ca000000-0000-4000-8000-000000000002":{"label":"Listener","parent":null,"components":{(AUDIO_LISTENER):{},(engine_model::TRANSFORM):{"translation":[-4,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}}},
        (BOX):{"label":"Box","parent":null,"components":{(AUDIO_OCCLUDER):{"size":[1,4,4],"gain":0.25,"low_pass_hz":200},(engine_model::TRANSFORM):{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}}}
    }})).unwrap();
    let engine = builder.build(scene, 1).unwrap();
    let clear = engine
        .edited_candidate(|world| {
            world
                .get_mut::<engine_core::Transform>(BOX)
                .unwrap()
                .translation[1] = 10.;
            Ok(())
        })
        .unwrap();
    let blocked_mix = extract_audio_mix(engine.world()).unwrap().unwrap();
    assert_eq!(blocked_mix.voices[0].gain, 0.125);
    assert_eq!(blocked_mix.voices[0].dsp.low_pass_hz, Some(200.));
    let blocked = prepare_at_rate(&clips, engine.world(), 1. / 60., false, 8000).unwrap();
    let unblocked = prepare_at_rate(&clips, clear.world(), 1. / 60., false, 8000).unwrap();
    assert_ne!(blocked.voices[0].dsp, unblocked.voices[0].dsp);
    assert_eq!(blocked.voices[0].input_gain, 0.125);
    assert_eq!(unblocked.voices[0].input_gain, 0.5);
    assert_eq!(blocked.voices[0].gain, unblocked.voices[0].gain);
    let pan = blocked.voices[0].gain;
    let config = dsp::PreparedDsp::new(&blocked_mix.voices[0].dsp, 8000);
    let mut expected_dsp = dsp::State::default();
    let mut device = Mixer::default();
    device.apply(blocked);
    let samples = &clips.values().next().unwrap().samples;
    for sample in (0..100).map(|i| samples.get(i).unwrap()) {
        let expected = expected_dsp.process(&config, [sample * 0.125; 2]);
        assert_eq!(
            device.next_frame(8000),
            [expected[0] * pan[0], expected[1] * pan[1]]
        );
    }
}

#[test]
fn stream_underrun_silences_ringing_but_advances_dsp_before_recovery() {
    let make = |available: bool| {
        let mut voice = intent("recover", 0.);
        voice.clip = Arc::new(Clip {
            samples:Pcm::F32(vec![]),
            stream:Some(engine_assets::audio::AudioStream::parse(br#"{"format":"engine-audio-stream","version":1,"sample_rate":8000,"channels":1,"segments":[{"asset":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","frames":8000}]}"#).unwrap()),
            sample_rate:8000,channels:1,frames:8000,reserved_bytes:0,
        });
        voice.end = 8000.;
        voice.dsp = dsp::PreparedDsp::new(
            &AudioDsp {
                low_pass_hz: Some(500.),
                compressor: Some(engine_features::AudioCompressor {
                    threshold_db: -20.,
                    ratio: 4.,
                    attack: 0.,
                    release: 0.01,
                    knee_db: 0.,
                }),
                ..Default::default()
            },
            8000,
        );
        if available {
            voice.segments.push(mixer::SegmentPcm {
                id: "pcm".into(),
                start: 0,
                clip: Arc::new(Clip {
                    samples: Pcm::F32(vec![0.5; 8000]),
                    stream: None,
                    sample_rate: 8000,
                    channels: 1,
                    frames: 8000,
                    reserved_bytes: 32000,
                }),
            });
        }
        voice
    };
    let config = make(true).dsp;
    let mut expected = dsp::State::default();
    let mut frozen = dsp::State::default();
    let mut device = Mixer::default();
    device.apply(frame(make(true)));
    for _ in 0..32 {
        assert_eq!(device.next_frame(8000), expected.process(&config, [0.5; 2]));
        frozen.process(&config, [0.5; 2]);
    }
    device.apply(frame(make(false)));
    let first_ringing = expected.process(&config, [0.; 2]);
    assert!(first_ringing[0].abs() > 0.001);
    assert_eq!(device.next_frame(8000), [0.; 2]);
    for _ in 1..400 {
        expected.process(&config, [0.; 2]);
        assert_eq!(device.next_frame(8000), [0.; 2]);
    }
    assert_eq!(device.positions().next().unwrap().1, 432.);
    assert_eq!(device.underrun_frames, 400);
    device.apply(frame(make(true)));
    let recovered = device.next_frame(8000);
    assert_eq!(recovered, expected.process(&config, [0.5; 2]));
    assert_ne!(recovered, frozen.process(&config, [0.5; 2]));
}

#[test]
fn lenient_sync_skips_unloaded_clips() {
    let (id, clips) = asset_cache();
    let missing = "e".repeat(64);
    let mut engine = source_engine(&missing, 1);
    engine.step(InputState::default()).unwrap();
    // MobileCore's projection: the voice is silent and its clip is named.
    let mut skips = Skips::lenient();
    let frame = prepare_with(&clips, engine.world(), 1. / 60., false, 8000, &mut skips).unwrap();
    assert!(frame.voices.is_empty());
    assert_eq!(skips.ids, BTreeSet::from([missing.clone()]));
    // Desktop's strict projection still faults on the same world.
    let error = prepare_at_rate(&clips, engine.world(), 1. / 60., false, 8000)
        .err()
        .expect("strict projection errors");
    assert!(error.contains("was not preloaded"), "{error}");
    // A loaded clip is not skipped.
    let mut engine = source_engine(&id, 1);
    engine.step(InputState::default()).unwrap();
    let mut skips = Skips::lenient();
    let frame = prepare_with(&clips, engine.world(), 1. / 60., false, 8000, &mut skips).unwrap();
    assert_eq!(frame.voices.len(), 1);
    assert!(skips.ids.is_empty());
}

#[test]
fn pitch_speed_resampling_rates_wrapping_and_clamping() {
    let len = 100usize;
    let ramp: Vec<f32> = (0..len).map(|i| ((i + 1) as f32) / (len as f32)).collect();
    let make_clip_voice = |rate: f64, looped: bool| VoiceIntent {
        input_gain: 1.,
        dsp: dsp::PreparedDsp::default(),
        key: format!("rate:{rate}:{looped}"),
        music_group: None,
        window_ready: true,
        clip: Arc::new(Clip {
            samples: Pcm::F32(ramp.clone()),
            stream: None,
            sample_rate: 8000,
            channels: 1,
            frames: len,
            reserved_bytes: len * 4,
        }),
        segments: Vec::new(),
        position: 0.,
        end: len as f64,
        rate,
        looped,
        paused: false,
        gain: [1.; 2],
        spatial: false,
    };

    // 1) rate = 1.0 exact bit-for-bit parity with source samples.
    let mut unity = Mixer::default();
    unity.apply(frame(make_clip_voice(1.0, false)));
    for &expected in &ramp {
        let out = unity.next_frame(8000);
        assert_eq!(out[0].to_bits(), expected.to_bits());
        assert_eq!(out[1].to_bits(), expected.to_bits());
    }
    assert_eq!(unity.next_frame(8000), [0.; 2]);

    // 2) rate = 2.0 finishes a 100-frame finite clip in exactly 50 output frames.
    let mut fast = Mixer::default();
    fast.apply(frame(make_clip_voice(2.0, false)));
    let mut fast_frames = 0;
    for _ in 0..200 {
        let out = fast.next_frame(8000);
        if out[0] != 0. || out[1] != 0. {
            fast_frames += 1;
        }
    }
    assert_eq!(fast_frames, 50);

    // 3) rate = 0.5 takes exactly 200 output frames for a 100-frame finite clip.
    let mut slow = Mixer::default();
    slow.apply(frame(make_clip_voice(0.5, false)));
    let mut slow_frames = 0;
    for _ in 0..300 {
        let out = slow.next_frame(8000);
        assert!(out[0].is_finite() && out[1].is_finite());
        if out[0] != 0. || out[1] != 0. {
            slow_frames += 1;
        }
    }
    assert_eq!(slow_frames, 200);

    // 4) Looping clips wrap cleanly at fractional and integer rates without NaN/panics.
    for rate in [0.5, 1.37, 2.0, 4.0] {
        let mut looped = Mixer::default();
        looped.apply(frame(make_clip_voice(rate, true)));
        let mut energy = 0.0_f64;
        for _ in 0..1_200 {
            let out = looped.next_frame(8000);
            assert!(out[0].is_finite() && out[1].is_finite());
            assert!(out[0].abs() <= 1.0 && out[1].abs() <= 1.0);
            energy += f64::from(out[0]).powi(2);
        }
        assert!(energy > 10.0, "looped voice stalled at rate={rate}");
    }

    // 5) Extreme, zero, negative, and NaN rates clamp safely to [0.25, 4.0].
    for &(bad_rate, expected_frames) in &[
        (f64::NAN, 100usize),
        (f64::INFINITY, 100),
        (f64::NEG_INFINITY, 100),
        (0.0, 400),
        (-3.0, 400),
        (0.01, 400),
        (99.0, 25),
    ] {
        let mut clamped = Mixer::default();
        clamped.apply(frame(make_clip_voice(bad_rate, false)));
        let mut active = 0;
        for _ in 0..500 {
            let out = clamped.next_frame(8000);
            assert!(out[0].is_finite() && out[1].is_finite());
            if out[0] != 0. || out[1] != 0. {
                active += 1;
            }
        }
        assert_eq!(
            active, expected_frames,
            "clamped frame count mismatch for rate={bad_rate:?}"
        );
    }

    // 6) Streamed voice at fractional pitch/speed matches contiguous clip resampler.
    let mut streamed = make_clip_voice(1.5, false);
    streamed.key = "stream:1.5".into();
    let stream_manifest = engine_assets::audio::AudioStream::parse(
        br#"{"format":"engine-audio-stream","version":1,"sample_rate":8000,"channels":1,"segments":[{"asset":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","frames":8000}]}"#,
    )
    .unwrap();
    streamed.clip = Arc::new(Clip {
        samples: Pcm::F32(Vec::new()),
        stream: Some(stream_manifest),
        sample_rate: 8000,
        channels: 1,
        frames: len,
        reserved_bytes: 0,
    });
    streamed.segments = vec![
        mixer::SegmentPcm {
            id: "a".repeat(64),
            start: 0,
            clip: Arc::new(Clip {
                samples: Pcm::F32(ramp[..50].to_vec()),
                stream: None,
                sample_rate: 8000,
                channels: 1,
                frames: 50,
                reserved_bytes: 200,
            }),
        },
        mixer::SegmentPcm {
            id: "b".repeat(64),
            start: 50,
            clip: Arc::new(Clip {
                samples: Pcm::F32(ramp[50..].to_vec()),
                stream: None,
                sample_rate: 8000,
                channels: 1,
                frames: 50,
                reserved_bytes: 200,
            }),
        },
    ];
    let mut clip_mix = Mixer::default();
    let mut stream_mix = Mixer::default();
    clip_mix.apply(frame(make_clip_voice(1.5, false)));
    stream_mix.apply(frame(streamed));
    for i in 0..80 {
        assert_eq!(
            clip_mix.next_frame(8000),
            stream_mix.next_frame(8000),
            "stream vs clip resampler mismatch at frame {i}"
        );
    }
}

#[test]
fn authored_reverb_rooms_and_independent_speed_admit_and_render_on_desktop() {
    use engine_features::{AUDIO_LISTENER, AUDIO_ROOM, AudioPlayOptions, play_cue};
    const MIXER: &str = "ca000000-0000-4000-8000-000000000011";
    const LISTENER: &str = "ca000000-0000-4000-8000-000000000012";
    const ROOM: &str = "ca000000-0000-4000-8000-000000000013";

    // Short impulse clip at 8 kHz (8000 frames so duration_ticks=60 is valid).
    let mut impulse_pcm = vec![0i16; 8000];
    for sample in impulse_pcm.iter_mut().take(32) {
        *sample = 16000;
    }
    let bytes = wav(&impulse_pcm, 1);
    let id = format!("{:x}", Sha256::digest(&bytes));
    let mut clips = BTreeMap::new();
    insert_clip(&mut clips, &mut 0, &id, &bytes).unwrap();

    // 1) Authored generated reverb + independent speed cue.
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder
        .add_startup_system(
            engine_core::SystemDescriptor::new("fixture.play_reverb_speed")
                .after("features.initialize"),
            |world, _| {
                play_cue(world, MIXER, "hall_fx", AudioPlayOptions::default())?;
                play_cue(
                    world,
                    MIXER,
                    "room_fx",
                    AudioPlayOptions {
                        position: Some([1., 0., 0.]),
                        ..Default::default()
                    },
                )?;
                Ok(())
            },
        )
        .unwrap();
    let scene: Scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "ca000000-0000-4000-8000-000000000010",
        "label": "Desktop reverb, room, and speed fixture",
        "entities": {
            (MIXER): {
                "label": "Mixer",
                "parent": null,
                "components": {
                    (AUDIO_MIXER): {
                        "buses": { "master": {} },
                        "cues": {
                            "hall_fx": {
                                "bus": "master",
                                "speed": 2.0,
                                "concurrency": 2,
                                "variants": [{ "asset": id, "duration_ticks": 60 }],
                                "dsp": {
                                    "reverb": {
                                        "wet": 0.6,
                                        "decay_seconds": 0.8,
                                        "pre_delay_seconds": 0.01,
                                        "damping": 0.35
                                    }
                                }
                            },
                            "room_fx": {
                                "bus": "master",
                                "concurrency": 2,
                                "variants": [{ "asset": id, "duration_ticks": 60 }],
                                "spatial": {
                                    "min_distance": 1.0,
                                    "max_distance": 50.0,
                                    "room_mask": 1
                                }
                            }
                        }
                    }
                }
            },
            (LISTENER): {
                "label": "Listener",
                "parent": null,
                "components": {
                    (AUDIO_LISTENER): {},
                    (engine_model::TRANSFORM): {
                        "translation": [0, 0, 0],
                        "rotation": [0, 0, 0, 1],
                        "scale": [1, 1, 1]
                    }
                }
            },
            (ROOM): {
                "label": "Hall",
                "parent": null,
                "components": {
                    (AUDIO_ROOM): {
                        "size": [12.0, 4.0, 12.0],
                        "absorption": [0.2, 0.2, 0.2, 0.2, 0.2, 0.2],
                        "mask": 1,
                        "wet": 0.5
                    },
                    (engine_model::TRANSFORM): {
                        "translation": [0, 0, 0],
                        "rotation": [0, 0, 0, 1],
                        "scale": [1, 1, 1]
                    }
                }
            }
        }
    }))
    .unwrap();
    let engine = builder.build(scene, 1).unwrap();
    validate_world(&clips, engine.world(), 1. / 60.).unwrap();
    let prepared = prepare_at_rate(&clips, engine.world(), 1. / 60., false, 8000).unwrap();
    assert_eq!(prepared.voices.len(), 2);
    assert_eq!(prepared.voices[0].rate, 2.0);
    assert!(prepared.voices[0].dsp.reverb_tail_frames() > 0);
    assert!(prepared.voices[1].dsp.reverb_tail_frames() > 0);

    let mut device = Mixer::default();
    device.apply(prepared);
    let mut tail_energy = 0.0_f64;
    for i in 0..6000 {
        let out = device.next_frame(8000);
        assert!(out[0].is_finite() && out[1].is_finite());
        // Source impulse ends at frame 16 (at rate 2.0) / 32 (at rate 1.0); energy after
        // frame 500 proves software reverb + room reflections are genuinely rendering.
        if i >= 500 {
            tail_energy += f64::from(out[0]).powi(2) + f64::from(out[1]).powi(2);
        }
    }
    assert!(
        tail_energy > 1e-4,
        "expected audible reverb tail energy after impulse, got {tail_energy}"
    );
}

#[test]
fn render_chunk_matches_next_frame_bit_for_bit_across_hermite_loop_spatial_and_reverb() {
    let make_voices = || {
        // Voice 1: stereo Hermite-resampled looped voice (rate = 1.37).
        let stereo_frames = 128usize;
        let mut stereo_samples = Vec::with_capacity(stereo_frames * 2);
        for i in 0..stereo_frames {
            let t = i as f32 * 0.17;
            stereo_samples.push((t.sin() * 0.45).clamp(-1., 1.));
            stereo_samples.push(((t * 1.3).cos() * 0.4).clamp(-1., 1.));
        }
        let v1 = VoiceIntent {
            input_gain: 0.9,
            dsp: super::dsp::PreparedDsp::default(),
            key: "v1-stereo-hermite".into(),
            music_group: None,
            window_ready: true,
            clip: Arc::new(Clip {
                samples: Pcm::F32(stereo_samples),
                stream: None,
                sample_rate: 24_000,
                channels: 2,
                frames: stereo_frames,
                reserved_bytes: 0,
            }),
            segments: Vec::new(),
            position: 0.25,
            end: stereo_frames as f64,
            rate: 1.37,
            looped: true,
            paused: false,
            gain: [0.8, 0.65],
            spatial: false,
        };

        // Voice 2: mono spatial voice with low-pass + Freeverb reverb tail that finishes mid-chunk.
        let mono_frames = 40usize;
        let mono_samples: Vec<f32> = (0..mono_frames)
            .map(|i| if i < 12 { 0.6 / (i as f32 + 1.0) } else { 0.0 })
            .collect();
        let dsp_cfg: engine_features::AudioDsp = serde_json::from_value(json!({
            "low_pass_hz": 4000.0,
            "reverb": {
                "wet": 0.45,
                "decay_seconds": 0.6,
                "pre_delay_seconds": 0.005,
                "damping": 0.4
            }
        }))
        .unwrap();
        let v2 = VoiceIntent {
            input_gain: 1.0,
            dsp: super::dsp::PreparedDsp::new(&dsp_cfg, 48_000),
            key: "v2-mono-reverb".into(),
            music_group: None,
            window_ready: true,
            clip: Arc::new(Clip {
                samples: Pcm::F32(mono_samples),
                stream: None,
                sample_rate: 48_000,
                channels: 1,
                frames: mono_frames,
                reserved_bytes: 0,
            }),
            segments: Vec::new(),
            position: 0.0,
            end: mono_frames as f64,
            rate: 1.0,
            looped: false,
            paused: false,
            gain: [0.35, 0.75],
            spatial: true,
        };

        // Voice 3: unity-rate stereo direct path finishing partway through the chunk.
        let unity_frames = 95usize;
        let mut unity_samples = Vec::with_capacity(unity_frames * 2);
        for i in 0..unity_frames {
            let v = ((i as f32) * 0.23).sin() * 0.25;
            unity_samples.push(v);
            unity_samples.push(-v);
        }
        let v3 = VoiceIntent {
            input_gain: 1.0,
            dsp: super::dsp::PreparedDsp::default(),
            key: "v3-unity".into(),
            music_group: None,
            window_ready: true,
            clip: Arc::new(Clip {
                samples: Pcm::F32(unity_samples),
                stream: None,
                sample_rate: 48_000,
                channels: 2,
                frames: unity_frames,
                reserved_bytes: 0,
            }),
            segments: Vec::new(),
            position: 0.0,
            end: unity_frames as f64,
            rate: 1.0,
            looped: false,
            paused: false,
            gain: [0.6, 0.5],
            spatial: false,
        };

        PreparedAudio::from_voices(vec![v1, v2, v3])
    };

    const FRAMES: usize = 300;
    const OUTPUT_RATE: u32 = 48_000;

    let mut chunk_mixer = Mixer::default();
    chunk_mixer.apply(make_voices());
    let mut chunk_out = vec![0.0f32; FRAMES * 2];
    let chunk_nonzero = chunk_mixer.render_chunk(&mut chunk_out, 2, OUTPUT_RATE);

    let mut frame_mixer = Mixer::default();
    frame_mixer.apply(make_voices());
    let mut frame_out = vec![0.0f32; FRAMES * 2];
    let mut frame_nonzero = 0u64;
    for pair in frame_out.as_chunks_mut::<2>().0 {
        let stereo = frame_mixer.next_frame(OUTPUT_RATE);
        frame_nonzero += u64::from(stereo[0] != 0.) + u64::from(stereo[1] != 0.);
        pair[0] = stereo[0];
        pair[1] = stereo[1];
    }

    assert_eq!(chunk_nonzero, frame_nonzero);
    assert!(chunk_nonzero > 400);
    for (i, (&a, &b)) in chunk_out.iter().zip(frame_out.iter()).enumerate() {
        assert_eq!(
            a.to_bits(),
            b.to_bits(),
            "sample {i} diverged: chunk={a:?} vs next_frame={b:?}"
        );
    }
}

#[test]
fn wave42_block_mixer_matches_next_frame_across_all_voice_modes_and_streams() {
    use engine_features::{AudioReflection, AudioRoomFrame};

    let make_voices = || {
        // 1. Unity-rate integer-phase mono looped voice (contiguous slice fast path).
        let mono_len = 80usize;
        let mono_samples: Vec<f32> = (0..mono_len)
            .map(|i| ((i as f32) * 0.21).sin() * 0.2)
            .collect();
        let v_mono_unity = VoiceIntent {
            input_gain: 0.85,
            dsp: super::dsp::PreparedDsp::default(),
            key: "v1-mono-unity".into(),
            music_group: None,
            window_ready: true,
            clip: Arc::new(Clip {
                samples: Pcm::F32(mono_samples),
                stream: None,
                sample_rate: 48_000,
                channels: 1,
                frames: mono_len,
                reserved_bytes: 0,
            }),
            segments: Vec::new(),
            position: 0.0,
            end: mono_len as f64,
            rate: 1.0,
            looped: true,
            paused: false,
            gain: [0.4, 0.3],
            spatial: false,
        };

        // 2. Unity-rate integer-phase stereo spatial voice (mono-fold contiguous slice path).
        let stereo_len = 150usize;
        let mut stereo_samples = Vec::with_capacity(stereo_len * 2);
        for i in 0..stereo_len {
            let t = i as f32 * 0.13;
            stereo_samples.push(t.sin() * 0.18);
            stereo_samples.push((t * 1.7).cos() * 0.14);
        }
        let v_stereo_spatial = VoiceIntent {
            input_gain: 0.9,
            dsp: super::dsp::PreparedDsp::default(),
            key: "v2-stereo-spatial".into(),
            music_group: None,
            window_ready: true,
            clip: Arc::new(Clip {
                samples: Pcm::F32(stereo_samples.clone()),
                stream: None,
                sample_rate: 48_000,
                channels: 2,
                frames: stereo_len,
                reserved_bytes: 0,
            }),
            segments: Vec::new(),
            position: 12.0,
            end: stereo_len as f64,
            rate: 1.0,
            looped: false,
            paused: false,
            gain: [0.25, 0.55],
            spatial: true,
        };

        // 3. Linear-resampled stereo voice (rate == 1.0, clip_rate != output_rate -> linear).
        let v_linear = VoiceIntent {
            input_gain: 1.0,
            dsp: super::dsp::PreparedDsp::default(),
            key: "v3-linear".into(),
            music_group: None,
            window_ready: true,
            clip: Arc::new(Clip {
                samples: Pcm::F32(stereo_samples.clone()),
                stream: None,
                sample_rate: 24_000,
                channels: 2,
                frames: stereo_len,
                reserved_bytes: 0,
            }),
            segments: Vec::new(),
            position: 0.5,
            end: 90.5,
            rate: 1.0,
            looped: true,
            paused: false,
            gain: [0.2, 0.2],
            spatial: false,
        };

        // 4. Cubic Hermite resampled looped mono voice (rate = 1.63).
        let v_hermite = VoiceIntent {
            input_gain: 0.75,
            dsp: super::dsp::PreparedDsp::default(),
            key: "v4-hermite".into(),
            music_group: None,
            window_ready: true,
            clip: Arc::new(Clip {
                samples: Pcm::F32((0..96).map(|i| ((i as f32) * 0.11).cos() * 0.15).collect()),
                stream: None,
                sample_rate: 48_000,
                channels: 1,
                frames: 96,
                reserved_bytes: 0,
            }),
            segments: Vec::new(),
            position: 3.25,
            end: 96.0,
            rate: 1.63,
            looped: true,
            paused: false,
            gain: [0.3, 0.35],
            spatial: false,
        };

        // 5. Streaming voice with 2 segments + an underrun gap + active biquad/compressor/reverb DSP.
        let stream_manifest = engine_assets::audio::AudioStream::parse(
            br#"{"format":"engine-audio-stream","version":1,"sample_rate":48000,"channels":1,"segments":[{"asset":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","frames":48000}]}"#,
        )
        .unwrap();
        let seg_a: Vec<f32> = (0..100).map(|i| ((i as f32) * 0.15).sin() * 0.3).collect();
        let seg_b: Vec<f32> = (0..100).map(|i| ((i as f32) * 0.25).cos() * 0.25).collect();
        let room = AudioRoomFrame {
            entity: "room-mix".into(),
            reflections: vec![AudioReflection {
                delay_seconds: 0.002,
                gain: 0.12,
            }],
        };
        let dsp_cfg: engine_features::AudioDsp = serde_json::from_value(json!({
            "high_pass_hz": 120.0,
            "low_pass_hz": 6000.0,
            "compressor": {
                "threshold_db": -18.0,
                "ratio": 3.0,
                "knee_db": 6.0,
                "attack": 0.005,
                "release": 0.05
            },
            "reverb": {
                "wet": 0.5,
                "decay_seconds": 0.4,
                "pre_delay_seconds": 0.003,
                "damping": 0.35,
                "seed": 5
            }
        }))
        .unwrap();
        let v_stream_dsp = VoiceIntent {
            input_gain: 1.0,
            dsp: super::dsp::PreparedDsp::new_with_room(&dsp_cfg, Some(&room), 48_000),
            key: "v5-stream-dsp-reverb".into(),
            music_group: None,
            window_ready: true,
            clip: Arc::new(Clip {
                samples: Pcm::F32(Vec::new()),
                stream: Some(stream_manifest),
                sample_rate: 48_000,
                channels: 1,
                frames: 220,
                reserved_bytes: 0,
            }),
            segments: vec![
                mixer::SegmentPcm {
                    id: "a".repeat(64),
                    start: 0,
                    clip: Arc::new(Clip {
                        samples: Pcm::F32(seg_a),
                        stream: None,
                        sample_rate: 48_000,
                        channels: 1,
                        frames: 100,
                        reserved_bytes: 400,
                    }),
                },
                // Gap at frames 100..120 exercises underrun handling + DSP history continuity.
                mixer::SegmentPcm {
                    id: "b".repeat(64),
                    start: 120,
                    clip: Arc::new(Clip {
                        samples: Pcm::F32(seg_b),
                        stream: None,
                        sample_rate: 48_000,
                        channels: 1,
                        frames: 100,
                        reserved_bytes: 400,
                    }),
                },
            ],
            position: 0.0,
            end: 220.0,
            rate: 1.0,
            looped: false,
            paused: false,
            gain: [0.45, 0.35],
            spatial: true,
        };

        // 6. Paused voice (must be skipped cleanly with zero contribution).
        let v_paused = VoiceIntent {
            input_gain: 1.0,
            dsp: super::dsp::PreparedDsp::default(),
            key: "v6-paused".into(),
            music_group: None,
            window_ready: true,
            clip: v_mono_unity.clip.clone(),
            segments: Vec::new(),
            position: 0.0,
            end: mono_len as f64,
            rate: 1.0,
            looped: true,
            paused: true,
            gain: [1.0, 1.0],
            spatial: false,
        };

        PreparedAudio::from_voices(vec![
            v_mono_unity,
            v_stereo_spatial,
            v_linear,
            v_hermite,
            v_stream_dsp,
            v_paused,
        ])
    };

    const FRAMES: usize = 517;
    const OUTPUT_RATE: u32 = 48_000;

    for channels in [2usize, 1usize] {
        let mut chunk_mixer = Mixer::default();
        chunk_mixer.apply(make_voices());
        let mut chunk_out = vec![0.0f32; FRAMES * channels];
        let chunk_nonzero = chunk_mixer.render_chunk(&mut chunk_out, channels, OUTPUT_RATE);

        let mut frame_mixer = Mixer::default();
        frame_mixer.apply(make_voices());
        let mut frame_out = vec![0.0f32; FRAMES * channels];
        let mut frame_nonzero = 0u64;
        for out_frame in frame_out.chunks_mut(channels) {
            let stereo = frame_mixer.next_frame(OUTPUT_RATE);
            if channels == 1 {
                let v = (stereo[0] + stereo[1]) * 0.5;
                frame_nonzero += u64::from(v != 0.);
                out_frame[0] = v;
            } else {
                frame_nonzero += u64::from(stereo[0] != 0.) + u64::from(stereo[1] != 0.);
                out_frame[0] = stereo[0];
                out_frame[1] = stereo[1];
            }
        }

        assert_eq!(chunk_nonzero, frame_nonzero, "channels={channels}");
        assert_eq!(chunk_mixer.underrun_frames, frame_mixer.underrun_frames);
        assert_eq!(chunk_mixer.underrun_frames, 20);
        assert_eq!(chunk_mixer.segment_crossings, frame_mixer.segment_crossings);
        assert_eq!(chunk_mixer.segment_crossings, 1);
        for (i, (&a, &b)) in chunk_out.iter().zip(frame_out.iter()).enumerate() {
            assert_eq!(
                a.to_bits(),
                b.to_bits(),
                "channels={channels} sample {i} diverged: chunk={a:?} vs next_frame={b:?}"
            );
        }
    }
}

#[test]
fn wave42_mixer_apply_reconfigures_reverb_in_place_without_delay_line_reallocations() {
    let make_voice = |wet: f32, decay: f32, damping: f32, paused: bool| {
        let dsp_cfg: engine_features::AudioDsp = serde_json::from_value(json!({
            "reverb": {
                "wet": wet,
                "decay_seconds": decay,
                "pre_delay_seconds": 0.005,
                "damping": damping,
                "seed": 3
            }
        }))
        .unwrap();
        VoiceIntent {
            input_gain: 1.0,
            dsp: super::dsp::PreparedDsp::new(&dsp_cfg, 48_000),
            key: "rev-live".into(),
            music_group: None,
            window_ready: true,
            clip: Arc::new(Clip {
                samples: Pcm::F32((0..256).map(|i| if i < 16 { 0.5 } else { 0.0 }).collect()),
                stream: None,
                sample_rate: 48_000,
                channels: 1,
                frames: 256,
                reserved_bytes: 1024,
            }),
            segments: Vec::new(),
            position: 0.0,
            end: 256.0,
            rate: 1.0,
            looped: true,
            paused,
            gain: [0.8, 0.8],
            spatial: false,
        }
    };

    let mut mixer = Mixer::default();
    mixer.apply(frame(make_voice(0.4, 0.6, 0.3, false)));
    let ptrs_initial = mixer.voice_reverb_ptrs("rev-live").expect("reverb present");
    let mut buf = vec![0.0f32; 256 * 2];
    mixer.render_chunk(&mut buf, 2, 48_000);

    // Live parameter tweak preserves all 24 comb/allpass delay-line allocations in place.
    mixer.apply(frame(make_voice(0.85, 1.4, 0.7, false)));
    assert_eq!(
        mixer.voice_reverb_ptrs("rev-live").expect("reverb present"),
        ptrs_initial
    );
    let nz = mixer.render_chunk(&mut buf, 2, 48_000);
    assert!(nz > 0);
    assert!(buf.iter().all(|s| s.is_finite()));

    // Pause + resume clears state in-place without reallocating the 24 delay lines.
    mixer.apply(frame(make_voice(0.85, 1.4, 0.7, true)));
    assert_eq!(
        mixer.voice_reverb_ptrs("rev-live").expect("reverb present"),
        ptrs_initial
    );
    mixer.apply(frame(make_voice(0.85, 1.4, 0.7, false)));
    assert_eq!(
        mixer.voice_reverb_ptrs("rev-live").expect("reverb present"),
        ptrs_initial
    );
}

#[test]
fn all_13_procedural_foley_presets_route_through_spatial_reverb_and_occlusion_mixer_without_assets()
{
    use engine_features::{
        AUDIO_LISTENER, AUDIO_OCCLUDER, AUDIO_ROOM, AudioOccluder, AudioReverb, AudioRoom,
        FoleyEvent, FoleyPlugin, FoleyPreset, trigger_foley,
    };

    const LISTENER_ID: &str = "f1000000-0000-4000-8000-000000000001";
    const ROOM_ID: &str = "f1000000-0000-4000-8000-000000000002";

    assert_eq!(FoleyPreset::ALL.len(), 13);

    let mut scene = engine_legacy::sample_scene();
    scene.entities.clear();
    scene.entities.insert(
        LISTENER_ID.into(),
        EntityDef {
            label: "Listener".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    serde_json::to_value(engine_core::Transform::default()).unwrap(),
                ),
                (AUDIO_LISTENER.into(), json!({})),
            ]),
        },
    );
    scene.entities.insert(
        ROOM_ID.into(),
        EntityDef {
            label: "Room".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    serde_json::to_value(engine_core::Transform::default()).unwrap(),
                ),
                (
                    AUDIO_ROOM.into(),
                    serde_json::to_value(AudioRoom {
                        size: [20.0, 6.0, 20.0],
                        absorption: [0.2; 6],
                        mask: 1,
                        priority: 0,
                        wet: 0.45,
                        enabled: true,
                    })
                    .unwrap(),
                ),
            ]),
        },
    );

    let empty_clips: BTreeMap<String, Arc<Clip>> = BTreeMap::new();
    const OUTPUT_RATE: u32 = 48_000;

    for &preset in &FoleyPreset::ALL {
        // 1. Direct PCM helper bit-exact determinism & bounds.
        let pcm_a = synthesize_foley_pcm(preset, 12345, 0.9, OUTPUT_RATE);
        let pcm_b = synthesize_foley_pcm(preset, 12345, 0.9, OUTPUT_RATE);
        assert_eq!(pcm_a.len(), pcm_b.len());
        assert!(!pcm_a.is_empty());
        let mut pcm_peak = 0.0_f32;
        for (&a, &b) in pcm_a.iter().zip(pcm_b.iter()) {
            assert_eq!(a.to_bits(), b.to_bits(), "{preset:?} non-deterministic PCM");
            assert!(a.is_finite() && (-1.0..=1.0).contains(&a));
            pcm_peak = pcm_peak.max(a.abs());
        }
        assert!(pcm_peak > 0.02, "{preset:?} synthesized silent PCM");

        // 2. Full desktop 3D spatializer + StereoReverb + AudioRoom mixer with ZERO loaded assets.
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        builder.add_plugin(FoleyPlugin).unwrap();
        let engine = builder.build(scene.clone(), 1).unwrap();

        let mut event = FoleyEvent::preset(preset, 12345, 0.9, Some([3.0, 0.0, -2.0]));
        event.spatial = Some(AudioSpatial {
            room_mask: 1,
            physics: None,
            occlusion_mask: 0,
            min_distance: 1.0,
            max_distance: 30.0,
            rolloff: AudioRolloff::Inverse,
        });
        event.dsp = AudioDsp {
            low_pass_hz: Some(12_000.0),
            reverb: Some(AudioReverb {
                wet: 0.35,
                decay_seconds: 0.3,
                pre_delay_seconds: 0.01,
                damping: 0.4,
                seed: 7,
                impulse: None,
            }),
            ..AudioDsp::default()
        };
        let engine = engine
            .edited_candidate(|world| {
                trigger_foley(world, event)?;
                Ok(())
            })
            .unwrap();

        let prepared =
            prepare_at_rate(&empty_clips, engine.world(), 1.0 / 60.0, false, OUTPUT_RATE).unwrap();
        assert_eq!(prepared.voices.len(), 0);
        assert_eq!(prepared.procedural_voices.len(), 1);

        let mut chunk_mixer = Mixer::default();
        chunk_mixer.apply(prepared);
        let mut out_chunk = vec![0.0_f32; 2048 * 2];
        let nonzero = chunk_mixer.render_chunk(&mut out_chunk, 2, OUTPUT_RATE);
        assert!(
            nonzero > 0,
            "{preset:?} produced silence through desktop mixer"
        );
        let mut energy_l = 0.0_f64;
        let mut energy_r = 0.0_f64;
        for pair in out_chunk.as_chunks::<2>().0 {
            assert!(
                pair[0].is_finite()
                    && pair[1].is_finite()
                    && (-1.0..=1.0).contains(&pair[0])
                    && (-1.0..=1.0).contains(&pair[1]),
                "{preset:?} mixer output out of bounds or non-finite"
            );
            energy_l += f64::from(pair[0]) * f64::from(pair[0]);
            energy_r += f64::from(pair[1]) * f64::from(pair[1]);
        }
        // Source is at +X (right of -Z-facing listener), so right ear must be louder than left.
        assert!(
            energy_r > energy_l,
            "{preset:?} expected +X spatial pan (R > L): L={energy_l}, R={energy_r}"
        );

        // 3. Bit-exact parity between block `render_chunk` and scalar `next_frame`.
        let prepared_scalar =
            prepare_at_rate(&empty_clips, engine.world(), 1.0 / 60.0, false, OUTPUT_RATE).unwrap();
        let mut scalar_mixer = Mixer::default();
        scalar_mixer.apply(prepared_scalar);
        for (i, pair) in out_chunk.as_chunks::<2>().0.iter().enumerate() {
            let expected = scalar_mixer.next_frame(OUTPUT_RATE);
            assert_eq!(
                pair[0].to_bits(),
                expected[0].to_bits(),
                "{preset:?} L chunk/scalar mismatch at frame {i}"
            );
            assert_eq!(
                pair[1].to_bits(),
                expected[1].to_bits(),
                "{preset:?} R chunk/scalar mismatch at frame {i}"
            );
        }
    }

    // 4. Occlusion box between listener and foley source attenuates energy deterministically.
    let render_energy = |with_wall: bool| {
        let mut s = scene.clone();
        if with_wall {
            s.entities.insert(
                "f1000000-0000-4000-8000-000000000003".into(),
                EntityDef {
                    label: "Wall".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            serde_json::to_value(engine_core::Transform {
                                translation: [0.0, 0.0, -2.5],
                                ..engine_core::Transform::default()
                            })
                            .unwrap(),
                        ),
                        (
                            AUDIO_OCCLUDER.into(),
                            serde_json::to_value(AudioOccluder {
                                size: [6.0, 4.0, 0.5],
                                mask: 1,
                                gain: 0.25,
                                low_pass_hz: 600.0,
                                enabled: true,
                            })
                            .unwrap(),
                        ),
                    ]),
                },
            );
        }
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        builder.add_plugin(FoleyPlugin).unwrap();
        let engine = builder.build(s, 1).unwrap();
        let mut event =
            FoleyEvent::preset(FoleyPreset::MetallicClang, 77, 1.0, Some([0.0, 0.0, -5.0]));
        event.spatial = Some(AudioSpatial {
            room_mask: 0,
            physics: None,
            occlusion_mask: 1,
            min_distance: 1.0,
            max_distance: 40.0,
            rolloff: AudioRolloff::Inverse,
        });
        let engine = engine
            .edited_candidate(|world| {
                trigger_foley(world, event)?;
                Ok(())
            })
            .unwrap();
        let prepared =
            prepare_at_rate(&empty_clips, engine.world(), 1.0 / 60.0, false, OUTPUT_RATE).unwrap();
        let mut mixer = Mixer::default();
        mixer.apply(prepared);
        let mut buf = vec![0.0_f32; 4096 * 2];
        mixer.render_chunk(&mut buf, 2, OUTPUT_RATE);
        buf.iter()
            .map(|&v| f64::from(v) * f64::from(v))
            .sum::<f64>()
    };
    let open_energy = render_energy(false);
    let occluded_energy = render_energy(true);
    assert!(
        open_energy > occluded_energy * 4.0,
        "occluder should strongly attenuate foley voice: open={open_energy}, occluded={occluded_energy}"
    );
}

/// A mono 8 kHz PCM WAV around already-encoded integer samples.
fn integer_wav(bits: u16, data: &[u8]) -> Vec<u8> {
    let align = bits / 8;
    let mut bytes = wav(&[], 1);
    bytes[28..32].copy_from_slice(&(8000 * u32::from(align)).to_le_bytes());
    bytes[32..34].copy_from_slice(&align.to_le_bytes());
    bytes[34..36].copy_from_slice(&bits.to_le_bytes());
    bytes[40..44].copy_from_slice(&(data.len() as u32).to_le_bytes());
    bytes.extend(data);
    bytes.resize(44 + data.len() + data.len() % 2, 0);
    let riff = bytes.len() as u32 - 8;
    bytes[4..8].copy_from_slice(&riff.to_le_bytes());
    bytes
}

fn assert_bit_exact_i16(bytes: &[u8], expected: &[f32]) {
    let (_, pcm) = decode::decode(bytes).unwrap();
    let Pcm::I16 { step, .. } = pcm else {
        panic!("16-bit sources are kept as i16");
    };
    assert_eq!(step, 1. / 32768.);
    assert_eq!(pcm.len(), expected.len());
    for (index, value) in expected.iter().enumerate() {
        assert_eq!(
            pcm.get(index).unwrap().to_bits(),
            value.to_bits(),
            "sample {index}"
        );
    }
}

#[test]
fn sixteen_bit_sources_keep_every_sample_bit_for_bit() {
    let every: Vec<i16> = (i16::MIN..=i16::MAX).collect();
    let expected: Vec<f32> = every
        .iter()
        .map(|&v| (f64::from(v) / 32768.) as f32)
        .collect();
    assert_bit_exact_i16(&wav(&every, 1), &expected);

    let every: Vec<u8> = (0..=u8::MAX).collect();
    let expected: Vec<f32> = every
        .iter()
        .map(|&v| ((f64::from(v) - 128.) / 128.) as f32)
        .collect();
    assert_bit_exact_i16(&integer_wav(8, &every), &expected);

    let flac = include_bytes!("../../../scripts/fixtures/audio-stream/tone.flac");
    let (_, expected) = engine_assets::audio::decode_flac(flac).unwrap();
    assert_bit_exact_i16(flac, &expected);

    let (_, deep) = decode::decode(&integer_wav(24, &[1, 0, 0])).unwrap();
    assert!(matches!(deep, Pcm::F32(_)));
    assert_eq!(deep.get(0), Some(1. / 8_388_608.));
}

/// Set the output gain in the OpusHead page and recompute that page's checksum.
fn with_opus_gain(bytes: &[u8], gain: i16) -> Vec<u8> {
    let mut bytes = bytes.to_vec();
    bytes[44..46].copy_from_slice(&gain.to_le_bytes());
    bytes[22..26].fill(0);
    let mut crc = 0_u32;
    for &byte in &bytes[..47] {
        crc ^= u32::from(byte) << 24;
        for _ in 0..8 {
            crc = (crc << 1) ^ if crc >> 31 != 0 { 0x04c1_1db7 } else { 0 };
        }
    }
    bytes[22..26].copy_from_slice(&crc.to_le_bytes());
    bytes
}

#[test]
fn lossy_clips_stay_within_half_a_step_and_never_clip() {
    let opus = &include_bytes!("../../../test-assets/audio-codecs/tone.opus")[..];
    let loud = with_opus_gain(opus, 24 * 256);
    for bytes in [
        &include_bytes!("../../../test-assets/audio-codecs/tone.mp3")[..],
        &include_bytes!("../../../test-assets/audio-codecs/tone.aac")[..],
        opus,
        &loud,
    ] {
        let (info, exact) = engine_assets::audio::decode_compressed_audio(bytes).unwrap();
        let (decoded, pcm) = decode::decode(bytes).unwrap();
        assert_eq!(decoded, info);
        let Pcm::I16 { step, .. } = pcm else {
            panic!("lossy codecs are kept as i16");
        };
        assert_eq!(pcm.len(), exact.len());
        for (index, value) in exact.iter().enumerate() {
            let error = (pcm.get(index).unwrap() - value).abs();
            assert!(error <= 0.51 * step, "sample {index}: {error} at {step}");
        }
    }
    let peak = |values: &[f32]| values.iter().fold(0_f32, |max, v| max.max(v.abs()));
    let (_, quiet) = engine_assets::audio::decode_compressed_audio(opus).unwrap();
    let (_, exact) = engine_assets::audio::decode_compressed_audio(&loud).unwrap();
    // The header gain reaches the shared decoder's samples.
    let gain = 10_f32.powf(24. / 20.);
    assert_eq!(quiet.len(), exact.len());
    for (loud, quiet) in exact.iter().zip(&quiet) {
        assert!((loud - quiet * gain).abs() <= 1e-5 * loud.abs());
    }
    let (_, pcm) = decode::decode(&loud).unwrap();
    let Pcm::I16 { step, .. } = pcm else {
        panic!("lossy codecs are kept as i16");
    };
    let stored: Vec<f32> = (0..pcm.len()).map(|i| pcm.get(i).unwrap()).collect();
    assert!(peak(&exact) > 1.);
    assert!(step > 1. / 32768.);
    assert!(peak(&stored) > 1.);
}

/// The same values as `i16` with a step, or as the `f32` they stand for.
fn pcm(values: &[i16], step: f32, compact: bool) -> Pcm {
    if compact {
        Pcm::I16 {
            samples: values.to_vec(),
            step,
        }
    } else {
        Pcm::F32(values.iter().map(|&v| f32::from(v) * step).collect())
    }
}

fn pcm_clip(samples: Pcm, sample_rate: u32, channels: usize) -> Arc<Clip> {
    let frames = samples.len() / channels;
    Arc::new(Clip {
        samples,
        stream: None,
        sample_rate,
        channels,
        frames,
        reserved_bytes: 0,
    })
}

#[test]
fn i16_clips_mix_bit_for_bit_like_f32() {
    const FRAMES: usize = 100;
    const CASES: [&str; 7] = [
        "unity mono",
        "unity stereo",
        "spatial stereo",
        "linear",
        "hermite loop",
        "dsp",
        "stream",
    ];
    let values: Vec<i16> = (0..FRAMES as i32 * 2)
        .map(|i| (i * 7919 % 65536 - 32768) as i16)
        .collect();
    let steps = [1. / 32768_f32, 1.9 / 32767.];
    let voice = |case: &str, step: f32, compact: bool| {
        let channels = if matches!(case, "unity mono" | "dsp" | "stream") {
            1
        } else {
            2
        };
        let rate = if case == "linear" { 44_100 } else { 48_000 };
        let mut voice = intent(case, 0.);
        voice.clip = pcm_clip(
            pcm(&values[..FRAMES * channels], step, compact),
            rate,
            channels,
        );
        voice.end = FRAMES as f64;
        voice.looped = true;
        voice.input_gain = 0.3;
        voice.gain = [0.7, 0.4];
        voice.spatial = case == "spatial stereo";
        if case == "hermite loop" {
            voice.rate = 1.37;
        }
        if case == "dsp" {
            voice.dsp = dsp::PreparedDsp::new(
                &AudioDsp {
                    low_pass_hz: Some(4000.),
                    ..Default::default()
                },
                48_000,
            );
        }
        if case == "stream" {
            // Two segments whose steps differ, so interpolation spans both.
            let other = if step == steps[0] { steps[1] } else { steps[0] };
            voice.rate = 1.37;
            voice.clip = Arc::new(Clip {
                samples: Pcm::F32(Vec::new()),
                stream: Some(
                    engine_assets::audio::AudioStream::parse(
                        &serde_json::to_vec(&json!({
                            "format":"engine-audio-stream", "version":1,
                            "sample_rate":48000, "channels":1,
                            "segments":[{"asset":"a".repeat(64),"frames":48000}]
                        }))
                        .unwrap(),
                    )
                    .unwrap(),
                ),
                sample_rate: 48_000,
                channels: 1,
                frames: FRAMES,
                reserved_bytes: 0,
            });
            voice.segments = [(0, step), (FRAMES / 2, other)]
                .into_iter()
                .map(|(start, step)| mixer::SegmentPcm {
                    id: format!("{start}"),
                    start,
                    clip: pcm_clip(
                        pcm(&values[start..start + FRAMES / 2], step, compact),
                        48_000,
                        1,
                    ),
                })
                .collect();
        }
        voice
    };
    let render = |case: &str, step: f32, compact: bool, channels: usize| {
        let mut mixer = Mixer::default();
        mixer.apply(frame(voice(case, step, compact)));
        let mut out = vec![0_f32; 333 * channels];
        mixer.render_chunk(&mut out, channels, 48_000);
        out.into_iter().map(f32::to_bits).collect::<Vec<_>>()
    };
    let frames = |case: &str, step: f32, compact: bool| {
        let mut mixer = Mixer::default();
        mixer.apply(frame(voice(case, step, compact)));
        (0..333)
            .flat_map(|_| mixer.next_frame(48_000))
            .map(f32::to_bits)
            .collect::<Vec<_>>()
    };
    for step in steps {
        for case in CASES {
            for channels in [1, 2] {
                let expected = render(case, step, false, channels);
                assert!(expected.iter().any(|&bits| f32::from_bits(bits) != 0.));
                assert_eq!(
                    render(case, step, true, channels),
                    expected,
                    "{case} at {step}, {channels} channels"
                );
            }
            assert_eq!(
                frames(case, step, true),
                frames(case, step, false),
                "{case} at {step}, next_frame"
            );
        }
    }
}
