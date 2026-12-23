use engine_audio::{
    __audio_internal, AUDIO_LISTENER, AUDIO_MIXER, AUDIO_MIXER_STATE, AUDIO_OCCLUDER, AUDIO_ROOM,
    AUDIO_SOURCE, AUDIO_STATE, AudioBus, AudioDecisionReason, AudioDuck, AudioListener, AudioMixer,
    AudioMixerState, AudioOccluder, AudioPlayOptions, AudioRolloff, AudioRoom, AudioSource,
    AudioSpatial, AudioState, MusicLayer, MusicScore, SoundCue, SoundVariant, audio_spatial_gain,
    extract_audio_mix, pause_audio, play_audio, play_cue, seek_audio, set_audio_bus,
    set_audio_bus_flags, set_music_state, stop_audio, validate_audio, validate_audio_mixer_state,
    validate_audio_state,
};
use engine_core::{Engine, EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_model::{EntityDef, Scene};
use glam::Quat;
use serde_json::json;
use std::collections::BTreeMap;

const SCENE_ID: &str = "a0640000-0000-4000-8000-000000000000";
const MIXER_ID: &str = "a0640000-0000-4000-8000-000000000001";
const LISTENER_A: &str = "a0640000-0000-4000-8000-000000000002";
const LISTENER_B: &str = "a0640000-0000-4000-8000-000000000003";
const OCCLUDER_ID: &str = "a0640000-0000-4000-8000-000000000004";
const ROOM_A: &str = "a0640000-0000-4000-8000-000000000005";
const ROOM_B: &str = "a0640000-0000-4000-8000-000000000006";
const EMITTER_1: &str = "a0640000-0000-4000-8000-000000000010";
const EMITTER_2: &str = "a0640000-0000-4000-8000-000000000011";

fn asset(tag: u8) -> String {
    format!("{tag:02x}").repeat(32)
}

fn build_audio_engine(scene: Scene, parallel: bool) -> Engine {
    let mut builder = EngineBuilder::new();
    __audio_internal::mixer_register(&mut builder).unwrap();
    builder
        .register_component::<AudioSource>(AUDIO_SOURCE, json!({}), validate_audio)
        .unwrap();
    builder
        .register_component::<AudioState>(AUDIO_STATE, json!({}), validate_audio_state)
        .unwrap();
    builder
        .add_startup_system(SystemDescriptor::new("audio.initialize"), |w, ctx| {
            __audio_internal::audio_initialize(w, ctx)?;
            __audio_internal::mixer_initialize(w, ctx)
        })
        .unwrap();
    if parallel {
        builder
            .add_parallel_write_system_when(
                SystemDescriptor::new("features.audio")
                    .reads(engine_core::system_access::ENTITIES)
                    .reads(AUDIO_SOURCE)
                    .writes(AUDIO_STATE),
                |w, _| w.has_component_type::<AudioSource>(),
                __audio_internal::audio_update_parallel,
            )
            .unwrap();
        builder
            .add_parallel_write_system_when(
                SystemDescriptor::new("features.audio_mixer")
                    .reads(engine_core::system_access::ENTITIES)
                    .reads(AUDIO_MIXER)
                    .writes(AUDIO_MIXER_STATE)
                    .writes("engine.audio_source_cache@1"),
                |w, _| w.has_component_type::<AudioMixer>(),
                __audio_internal::mixer_update_parallel,
            )
            .unwrap();
    } else {
        builder
            .add_system(
                SystemDescriptor::new("features.audio")
                    .reads(AUDIO_SOURCE)
                    .writes(AUDIO_STATE),
                __audio_internal::audio_update,
            )
            .unwrap();
        builder
            .add_system(
                SystemDescriptor::new("features.audio_mixer")
                    .reads(AUDIO_MIXER)
                    .writes(AUDIO_MIXER_STATE),
                __audio_internal::mixer_update,
            )
            .unwrap();
    }
    builder.add_restore_validator(|w| {
        __audio_internal::audio_validate_world(w)?;
        __audio_internal::mixer_validate_world(w)
    });
    builder.build(scene, 64).unwrap()
}

fn full_mixer() -> AudioMixer {
    AudioMixer {
        seed: 64,
        voice_limit: 5,
        buses: BTreeMap::from([
            (
                "master".into(),
                AudioBus {
                    parent: None,
                    gain: 1.0,
                    mute: false,
                    solo: false,
                },
            ),
            (
                "music".into(),
                AudioBus {
                    parent: Some("master".into()),
                    gain: 0.9,
                    mute: false,
                    solo: false,
                },
            ),
            (
                "ambient".into(),
                AudioBus {
                    parent: Some("master".into()),
                    gain: 0.8,
                    mute: false,
                    solo: false,
                },
            ),
            (
                "sfx".into(),
                AudioBus {
                    parent: Some("master".into()),
                    gain: 1.0,
                    mute: false,
                    solo: false,
                },
            ),
            (
                "sfx_weapons".into(),
                AudioBus {
                    parent: Some("sfx".into()),
                    gain: 0.95,
                    mute: false,
                    solo: false,
                },
            ),
        ]),
        cues: BTreeMap::from([
            (
                "music_a".into(),
                SoundCue {
                    speed: None,
                    variants: vec![SoundVariant {
                        asset: asset(0x01),
                        duration_ticks: 120,
                        weight: 1,
                        gain: 1.0,
                    }],
                    bus: "music".into(),
                    priority: 10,
                    concurrency: 1,
                    cooldown_ticks: 0,
                    looped: true,
                    gain: [1.0, 1.0],
                    pitch: [1.0, 1.0],
                    dsp: Default::default(),
                    spatial: None,
                },
            ),
            (
                "music_b".into(),
                SoundCue {
                    speed: None,
                    variants: vec![SoundVariant {
                        asset: asset(0x02),
                        duration_ticks: 120,
                        weight: 1,
                        gain: 1.0,
                    }],
                    bus: "music".into(),
                    priority: 10,
                    concurrency: 1,
                    cooldown_ticks: 0,
                    looped: true,
                    gain: [1.0, 1.0],
                    pitch: [1.0, 1.0],
                    dsp: Default::default(),
                    spatial: None,
                },
            ),
            (
                "amb_room".into(),
                SoundCue {
                    speed: None,
                    variants: vec![SoundVariant {
                        asset: asset(0x03),
                        duration_ticks: 60,
                        weight: 1,
                        gain: 1.0,
                    }],
                    bus: "ambient".into(),
                    priority: 1,
                    concurrency: 4,
                    cooldown_ticks: 0,
                    looped: true,
                    gain: [1.0, 1.0],
                    pitch: [1.0, 1.0],
                    dsp: Default::default(),
                    spatial: Some(AudioSpatial {
                        room_mask: 1,
                        physics: None,
                        occlusion_mask: 1,
                        min_distance: 1.0,
                        max_distance: 30.0,
                        rolloff: AudioRolloff::Linear,
                    }),
                },
            ),
            (
                "weapon_shot".into(),
                SoundCue {
                    speed: None,
                    variants: vec![SoundVariant {
                        asset: asset(0x04),
                        duration_ticks: 6,
                        weight: 1,
                        gain: 1.0,
                    }],
                    bus: "sfx_weapons".into(),
                    priority: 5,
                    concurrency: 4,
                    cooldown_ticks: 0,
                    looped: false,
                    gain: [1.0, 1.0],
                    pitch: [1.0, 1.0],
                    dsp: Default::default(),
                    spatial: Some(AudioSpatial {
                        room_mask: 0,
                        physics: None,
                        occlusion_mask: 1,
                        min_distance: 1.0,
                        max_distance: 25.0,
                        rolloff: AudioRolloff::Inverse,
                    }),
                },
            ),
            (
                "low_sfx".into(),
                SoundCue {
                    speed: None,
                    variants: vec![SoundVariant {
                        asset: asset(0x05),
                        duration_ticks: 20,
                        weight: 1,
                        gain: 1.0,
                    }],
                    bus: "sfx".into(),
                    priority: 1,
                    concurrency: 4,
                    cooldown_ticks: 0,
                    looped: false,
                    gain: [1.0, 1.0],
                    pitch: [1.0, 1.0],
                    dsp: Default::default(),
                    spatial: None,
                },
            ),
        ]),
        ducks: vec![
            AudioDuck {
                source_bus: "sfx".into(),
                target_bus: "music".into(),
                gain: 0.4,
                attack_ticks: 2,
                release_ticks: 4,
            },
            AudioDuck {
                source_bus: "sfx_weapons".into(),
                target_bus: "ambient".into(),
                gain: 0.5,
                attack_ticks: 2,
                release_ticks: 4,
            },
        ],
        music: Some(MusicScore {
            layers: BTreeMap::from([
                (
                    "a".into(),
                    MusicLayer {
                        cue: "music_a".into(),
                    },
                ),
                (
                    "b".into(),
                    MusicLayer {
                        cue: "music_b".into(),
                    },
                ),
            ]),
            states: BTreeMap::from([
                (
                    "calm".into(),
                    BTreeMap::from([("a".into(), 1.0), ("b".into(), 0.0)]),
                ),
                (
                    "intense".into(),
                    BTreeMap::from([("a".into(), 0.8), ("b".into(), 1.0)]),
                ),
            ]),
            initial_state: "calm".into(),
            autoplay: true,
        }),
    }
}

fn full_scene() -> Scene {
    Scene {
        schema_version: 1,
        id: SCENE_ID.into(),
        label: "Audio Handle & Parity".into(),
        entities: BTreeMap::from([
            (
                MIXER_ID.into(),
                EntityDef {
                    label: "Mixer".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (engine_model::TRANSFORM.into(), json!(Transform::default())),
                        (AUDIO_MIXER.into(), json!(full_mixer())),
                    ]),
                },
            ),
            (
                LISTENER_A.into(),
                EntityDef {
                    label: "ListenerA".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            engine_model::TRANSFORM.into(),
                            json!(Transform {
                                translation: [-4.0, 1.5, 0.0],
                                ..Default::default()
                            }),
                        ),
                        (AUDIO_LISTENER.into(), json!(AudioListener {})),
                    ]),
                },
            ),
            (
                OCCLUDER_ID.into(),
                EntityDef {
                    label: "Wall".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            engine_model::TRANSFORM.into(),
                            json!(Transform {
                                translation: [0.0, 1.5, 0.0],
                                ..Default::default()
                            }),
                        ),
                        (
                            AUDIO_OCCLUDER.into(),
                            json!(AudioOccluder {
                                size: [1.0, 4.0, 4.0],
                                mask: 1,
                                gain: 0.35,
                                low_pass_hz: 900.0,
                                enabled: true,
                            }),
                        ),
                    ]),
                },
            ),
            (
                ROOM_A.into(),
                EntityDef {
                    label: "RoomA".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            engine_model::TRANSFORM.into(),
                            json!(Transform {
                                translation: [-4.0, 1.5, 0.0],
                                ..Default::default()
                            }),
                        ),
                        (
                            AUDIO_ROOM.into(),
                            json!(AudioRoom {
                                size: [8.0, 4.0, 8.0],
                                absorption: [0.25; 6],
                                mask: 1,
                                priority: 1,
                                wet: 0.3,
                                enabled: true,
                            }),
                        ),
                    ]),
                },
            ),
            (
                ROOM_B.into(),
                EntityDef {
                    label: "RoomB".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            engine_model::TRANSFORM.into(),
                            json!(Transform {
                                translation: [6.0, 1.5, 0.0],
                                ..Default::default()
                            }),
                        ),
                        (
                            AUDIO_ROOM.into(),
                            json!(AudioRoom {
                                size: [8.0, 4.0, 8.0],
                                absorption: [0.45; 6],
                                mask: 1,
                                priority: 2,
                                wet: 0.5,
                                enabled: true,
                            }),
                        ),
                    ]),
                },
            ),
            (
                EMITTER_1.into(),
                EntityDef {
                    label: "Emitter1".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            engine_model::TRANSFORM.into(),
                            json!(Transform {
                                translation: [-2.0, 1.5, 0.0],
                                ..Default::default()
                            }),
                        ),
                        (
                            AUDIO_SOURCE.into(),
                            json!(AudioSource {
                                asset: asset(0xaa),
                                gain: 0.9,
                                looped: true,
                                spatial: true,
                                autoplay: true,
                                duration_ticks: Some(4),
                            }),
                        ),
                    ]),
                },
            ),
            (
                EMITTER_2.into(),
                EntityDef {
                    label: "Emitter2".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            engine_model::TRANSFORM.into(),
                            json!(Transform {
                                translation: [5.0, 1.5, 0.0],
                                ..Default::default()
                            }),
                        ),
                        (
                            AUDIO_SOURCE.into(),
                            json!(AudioSource {
                                asset: asset(0xbb),
                                gain: 0.7,
                                looped: false,
                                spatial: true,
                                autoplay: true,
                                duration_ticks: Some(3),
                            }),
                        ),
                    ]),
                },
            ),
        ]),
    }
}

#[test]
fn despawned_respawned_spatial_emitters_handle_aba_safety() {
    let mut direct = build_audio_engine(full_scene(), false);
    let mut parallel = build_audio_engine(full_scene(), true);

    let old_emitter_handle = direct.world().entity_handle(EMITTER_1).unwrap();
    let old_emitter_gen = direct.world().entity_generation(EMITTER_1).unwrap();
    let old_occluder_handle = direct.world().entity_handle(OCCLUDER_ID).unwrap();
    let old_occluder_gen = direct.world().entity_generation(OCCLUDER_ID).unwrap();

    // Advance 3 ticks and confirm direct vs parallel parity.
    for _ in 0..3 {
        direct.step(InputState::default()).unwrap();
        parallel.step(InputState::default()).unwrap();
        assert_eq!(direct.state_hash().unwrap(), parallel.state_hash().unwrap());
    }
    assert_eq!(
        direct
            .world()
            .get_by_handle::<AudioState>(old_emitter_handle)
            .unwrap()
            .position_ticks,
        3
    );

    // Despawn EMITTER_1 and OCCLUDER_ID.
    let despawn = |e: Engine| {
        e.edited_candidate(|w| {
            w.despawn(EMITTER_1)?;
            w.despawn(OCCLUDER_ID)?;
            Ok(())
        })
        .unwrap()
    };
    direct = despawn(direct);
    parallel = despawn(parallel);

    assert!(!direct.world().contains_handle(old_emitter_handle));
    assert!(
        direct
            .world()
            .get_by_handle::<AudioSource>(old_emitter_handle)
            .is_none()
    );
    assert!(!direct.world().contains_handle(old_occluder_handle));

    // Step with despawned entities; no stale handle dereference.
    direct.step(InputState::default()).unwrap();
    parallel.step(InputState::default()).unwrap();
    assert_eq!(direct.state_hash().unwrap(), parallel.state_hash().unwrap());

    // Respawn EMITTER_1 and OCCLUDER_ID under the EXACT same UUIDs (ABA reuse).
    let respawn = |e: Engine| {
        e.edited_candidate(|w| {
            w.spawn(
                EMITTER_1,
                EntityDef {
                    label: "Emitter1Respawned".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            engine_model::TRANSFORM.into(),
                            json!(Transform {
                                translation: [1.0, 1.5, 0.0],
                                ..Default::default()
                            }),
                        ),
                        (
                            AUDIO_SOURCE.into(),
                            json!(AudioSource {
                                asset: asset(0xcc),
                                gain: 0.5,
                                looped: false,
                                spatial: true,
                                autoplay: true,
                                duration_ticks: Some(2),
                            }),
                        ),
                    ]),
                },
            )?;
            w.spawn(
                OCCLUDER_ID,
                EntityDef {
                    label: "WallRespawned".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            engine_model::TRANSFORM.into(),
                            json!(Transform {
                                translation: [0.0, 1.5, 0.0],
                                ..Default::default()
                            }),
                        ),
                        (
                            AUDIO_OCCLUDER.into(),
                            json!(AudioOccluder {
                                size: [1.0, 4.0, 4.0],
                                mask: 1,
                                gain: 0.5,
                                low_pass_hz: 1500.0,
                                enabled: true,
                            }),
                        ),
                    ]),
                },
            )?;
            play_cue(
                w,
                MIXER_ID,
                "weapon_shot",
                AudioPlayOptions {
                    position: Some([4.0, 1.5, 0.0]),
                    gain: 1.0,
                },
            )?;
            Ok(())
        })
        .unwrap()
    };
    direct = respawn(direct);
    parallel = respawn(parallel);

    let new_emitter_handle = direct.world().entity_handle(EMITTER_1).unwrap();
    let new_emitter_gen = direct.world().entity_generation(EMITTER_1).unwrap();
    let new_occluder_gen = direct.world().entity_generation(OCCLUDER_ID).unwrap();
    assert!(
        new_emitter_gen > old_emitter_gen,
        "respawned entity must advance generation for ABA safety"
    );
    assert!(new_occluder_gen > old_occluder_gen);
    // Fresh AudioState must not yet exist or carry stale position from the despawned incarnation.
    assert!(
        direct
            .world()
            .get_by_handle::<AudioState>(new_emitter_handle)
            .is_none()
    );

    // Respawned occluder gain (0.5, 1500 Hz) must apply immediately in extract_audio_mix.
    let mix = extract_audio_mix(direct.world()).unwrap().unwrap();
    let shot = mix.voices.iter().find(|v| v.cue == "weapon_shot").unwrap();
    assert_eq!(shot.occlusion_gain, 0.5);
    assert_eq!(shot.dsp.low_pass_hz, Some(1500.0));
    assert_eq!(shot.occluders, vec![OCCLUDER_ID.to_owned()]);

    // Respawned emitter starts fresh, advances for 2 ticks, then finishes.
    for _ in 0..3 {
        direct.step(InputState::default()).unwrap();
        parallel.step(InputState::default()).unwrap();
        assert_eq!(direct.state_hash().unwrap(), parallel.state_hash().unwrap());
    }
    let state = direct
        .world()
        .get_by_handle::<AudioState>(new_emitter_handle)
        .unwrap();
    assert!(!state.playing);
    assert_eq!(state.position_ticks, 2);

    // Exercise handle-based transport controls (seek, play, pause, stop).
    direct = direct
        .edited_candidate(|w| {
            seek_audio(w, EMITTER_1, 1)?;
            play_audio(w, EMITTER_1)?;
            pause_audio(w, EMITTER_1)?;
            stop_audio(w, EMITTER_1)?;
            Ok(())
        })
        .unwrap();
    let stopped = direct.world().get::<AudioState>(EMITTER_1).unwrap();
    assert!(!stopped.playing);
    assert_eq!(stopped.position_ticks, 0);
    assert_eq!(stopped.generation, 3);
}

#[test]
fn listener_switching_updates_spatial_occlusion_and_room_projection() {
    let mut engine = build_audio_engine(full_scene(), false);
    engine = engine
        .edited_candidate(|w| {
            // Voice in RoomA (same room as ListenerA, unoccluded from ListenerA).
            play_cue(
                w,
                MIXER_ID,
                "amb_room",
                AudioPlayOptions {
                    position: Some([-3.0, 1.5, 0.0]),
                    gain: 1.0,
                },
            )?;
            // Voice in RoomB (occluded from ListenerA by Wall at x=0).
            play_cue(
                w,
                MIXER_ID,
                "amb_room",
                AudioPlayOptions {
                    position: Some([5.0, 1.5, 0.0]),
                    gain: 1.0,
                },
            )?;
            Ok(())
        })
        .unwrap();

    let mix_a = extract_audio_mix(engine.world()).unwrap().unwrap();
    assert_eq!(mix_a.listener.as_ref().unwrap().eye, [-4.0, 1.5, 0.0]);
    let v_room_a = mix_a
        .voices
        .iter()
        .find(|v| v.position == Some([-3.0, 1.5, 0.0]))
        .unwrap();
    let v_room_b = mix_a
        .voices
        .iter()
        .find(|v| v.position == Some([5.0, 1.5, 0.0]))
        .unwrap();
    assert_eq!(v_room_a.room.as_ref().unwrap().entity, ROOM_A);
    assert!(v_room_a.occluders.is_empty());
    assert!(v_room_b.room.is_none());
    assert_eq!(v_room_b.occluders, vec![OCCLUDER_ID.to_owned()]);
    assert_eq!(v_room_b.occlusion_gain, 0.35);

    // Switch active listener from ListenerA to ListenerB in RoomB with a 90 deg yaw.
    let rot_y = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2).to_array();
    engine = engine
        .edited_candidate(|w| {
            w.remove_component::<AudioListener>(LISTENER_A)?;
            w.spawn(
                LISTENER_B,
                EntityDef {
                    label: "ListenerB".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            engine_model::TRANSFORM.into(),
                            json!(Transform {
                                translation: [6.0, 1.5, 0.0],
                                rotation: rot_y,
                                ..Default::default()
                            }),
                        ),
                        (AUDIO_LISTENER.into(), json!(AudioListener {})),
                    ]),
                },
            )?;
            Ok(())
        })
        .unwrap();

    let mix_b = extract_audio_mix(engine.world()).unwrap().unwrap();
    let listener_b = mix_b.listener.as_ref().unwrap();
    assert_eq!(listener_b.eye, [6.0, 1.5, 0.0]);
    assert!((listener_b.forward[0] + 1.0).abs() < 1e-5);
    let v_room_a = mix_b
        .voices
        .iter()
        .find(|v| v.position == Some([-3.0, 1.5, 0.0]))
        .unwrap();
    let v_room_b = mix_b
        .voices
        .iter()
        .find(|v| v.position == Some([5.0, 1.5, 0.0]))
        .unwrap();
    assert!(v_room_a.room.is_none());
    assert_eq!(v_room_a.occluders, vec![OCCLUDER_ID.to_owned()]);
    assert_eq!(v_room_b.room.as_ref().unwrap().entity, ROOM_B);
    assert!(v_room_b.occluders.is_empty());
    assert_eq!(v_room_b.occlusion_gain, 1.0);

    // Spatial attenuation contract remains exact for the new listener position.
    let gain_b = audio_spatial_gain(
        v_room_b.spatial.as_ref().unwrap(),
        [5.0, 1.5, 0.0],
        listener_b.eye,
    );
    assert_eq!(gain_b, 1.0);

    // Having two simultaneous listeners must be rejected.
    assert!(
        engine
            .edited_candidate(|w| {
                w.insert(LISTENER_A, AudioListener {})?;
                Ok(())
            })
            .is_err()
    );
}

#[test]
fn ducking_bus_solo_and_priority_stealing_parity() {
    let mut direct = build_audio_engine(full_scene(), false);
    let mut parallel = build_audio_engine(full_scene(), true);

    // 2 music voices active (limit = 5). Add 3 low_sfx voices to saturate voice_limit.
    let saturate = |e: Engine| {
        e.edited_candidate(|w| {
            for _ in 0..3 {
                let d = play_cue(w, MIXER_ID, "low_sfx", AudioPlayOptions::default())?;
                assert_eq!(d.reason, AudioDecisionReason::Accepted);
            }
            // Equal priority at voice limit must reject with VoiceLimit.
            let rejected = play_cue(w, MIXER_ID, "low_sfx", AudioPlayOptions::default())?;
            assert_eq!(rejected.reason, AudioDecisionReason::VoiceLimit);
            assert!(rejected.voice.is_none());
            // Higher-priority weapon_shot steals oldest low_sfx (never music layers).
            let stolen = play_cue(
                w,
                MIXER_ID,
                "weapon_shot",
                AudioPlayOptions {
                    position: Some([2.0, 1.5, 0.0]),
                    gain: 1.0,
                },
            )?;
            assert_eq!(stolen.reason, AudioDecisionReason::Stolen);
            assert_eq!(stolen.stolen_voice, Some(3));
            Ok(())
        })
        .unwrap()
    };
    direct = saturate(direct);
    parallel = saturate(parallel);

    // Step 2 ticks so both duck rules (`sfx -> music` and `sfx_weapons -> ambient`) reach target.
    for _ in 0..2 {
        direct.step(InputState::default()).unwrap();
        parallel.step(InputState::default()).unwrap();
        assert_eq!(direct.state_hash().unwrap(), parallel.state_hash().unwrap());
    }
    let state = direct.world().get::<AudioMixerState>(MIXER_ID).unwrap();
    assert!((state.ducks[0].value() - 0.4).abs() < 1e-6);
    assert!((state.ducks[1].value() - 0.5).abs() < 1e-6);

    // Solo `sfx`: `sfx` and descendant `sfx_weapons` audible; `music` and `ambient` silenced.
    let solo = |e: Engine| {
        e.edited_candidate(|w| set_audio_bus_flags(w, MIXER_ID, "sfx", false, true))
            .unwrap()
    };
    direct = solo(direct);
    parallel = solo(parallel);

    let mix_d = extract_audio_mix(direct.world()).unwrap().unwrap();
    let mix_p = extract_audio_mix(parallel.world()).unwrap().unwrap();
    assert_eq!(mix_d, mix_p);
    assert_eq!(mix_d.buses["music"], 0.0);
    assert_eq!(mix_d.buses["ambient"], 0.0);
    assert!(mix_d.buses["sfx"] > 0.0);
    assert!(mix_d.buses["sfx_weapons"] > 0.0);

    // Clear solo and advance until weapon_shot (6 ticks) and low_sfx (20 ticks) finish + release.
    let unsolo = |e: Engine| {
        e.edited_candidate(|w| set_audio_bus_flags(w, MIXER_ID, "sfx", false, false))
            .unwrap()
    };
    direct = unsolo(direct);
    parallel = unsolo(parallel);
    for _ in 0..26 {
        direct.step(InputState::default()).unwrap();
        parallel.step(InputState::default()).unwrap();
        assert_eq!(direct.state_hash().unwrap(), parallel.state_hash().unwrap());
    }
    let final_state = direct.world().get::<AudioMixerState>(MIXER_ID).unwrap();
    assert!((final_state.ducks[0].value() - 1.0).abs() < 1e-6);
    assert!((final_state.ducks[1].value() - 1.0).abs() < 1e-6);
    assert_eq!(final_state.voices.len(), 2, "only protected music remains");
}

#[test]
fn fast_restore_and_json_restore_bit_identical_parity() {
    let mut engine = build_audio_engine(full_scene(), false);
    engine = engine
        .edited_candidate(|w| {
            play_cue(
                w,
                MIXER_ID,
                "amb_room",
                AudioPlayOptions {
                    position: Some([-3.0, 1.5, 0.0]),
                    gain: 0.9,
                },
            )?;
            play_cue(
                w,
                MIXER_ID,
                "weapon_shot",
                AudioPlayOptions {
                    position: Some([3.0, 1.5, 0.0]),
                    gain: 1.0,
                },
            )?;
            set_music_state(w, MIXER_ID, "intense", 10, 8)?;
            set_audio_bus(w, MIXER_ID, "ambient", 0.5, 12)?;
            Ok(())
        })
        .unwrap();

    for _ in 0..5 {
        engine.step(InputState::default()).unwrap();
    }

    let fast_snap = engine.fast_snapshot().unwrap();
    let json_cp = engine.checkpoint().unwrap();

    let mut via_json = build_audio_engine(full_scene(), false);
    via_json.restore(json_cp).unwrap();
    assert_eq!(engine.state_hash().unwrap(), via_json.state_hash().unwrap());

    // Advance the original engine and JSON-restored engine 24 ticks, recording exact outputs.
    let mut recorded_hashes = Vec::with_capacity(24);
    let mut recorded_mixes = Vec::with_capacity(24);
    let mut recorded_states = Vec::with_capacity(24);

    let step_with_tick_edit = |mut e: Engine, tick: usize| -> Engine {
        if tick == 8 {
            e = e
                .edited_candidate(|w| {
                    w.get_mut::<Transform>(LISTENER_A).unwrap().translation[0] = -2.0;
                    play_cue(
                        w,
                        MIXER_ID,
                        "weapon_shot",
                        AudioPlayOptions {
                            position: Some([2.0, 1.5, 0.0]),
                            gain: 0.85,
                        },
                    )?;
                    Ok(())
                })
                .unwrap();
        }
        e.step(InputState::default()).unwrap();
        e
    };

    for tick in 0..24 {
        engine = step_with_tick_edit(engine, tick);
        via_json = step_with_tick_edit(via_json, tick);

        let h_orig = engine.state_hash().unwrap();
        let h_json = via_json.state_hash().unwrap();
        assert_eq!(h_orig, h_json, "json restore hash mismatch at tick {tick}");
        assert_eq!(
            h_orig,
            engine.snapshot().unwrap().state_hash,
            "streaming runtime component/resource hash mismatch at tick {tick}"
        );
        let mix_orig = extract_audio_mix(engine.world()).unwrap();
        assert_eq!(
            mix_orig,
            extract_audio_mix(via_json.world()).unwrap(),
            "json restore mix frame mismatch at tick {tick}"
        );
        let state_json =
            serde_json::to_string(engine.world().get::<AudioMixerState>(MIXER_ID).unwrap())
                .unwrap();
        recorded_hashes.push(h_orig);
        recorded_mixes.push(mix_orig);
        recorded_states.push(state_json);
    }

    // Roll back the live engine from tick 29 to tick 5 via fast_restore and replay identically.
    engine.fast_restore(&fast_snap).unwrap();
    for tick in 0..24 {
        engine = step_with_tick_edit(engine, tick);
        assert_eq!(
            engine.state_hash().unwrap(),
            recorded_hashes[tick],
            "fast_restore hash mismatch at tick {tick}"
        );
        assert_eq!(
            extract_audio_mix(engine.world()).unwrap(),
            recorded_mixes[tick],
            "fast_restore mix frame mismatch at tick {tick}"
        );
        let state_json =
            serde_json::to_string(engine.world().get::<AudioMixerState>(MIXER_ID).unwrap())
                .unwrap();
        assert_eq!(
            state_json, recorded_states[tick],
            "fast_restore AudioMixerState JSON mismatch at tick {tick}"
        );
    }
}

#[test]
fn zero_alloc_validation_preserves_duplicate_and_order_error_messages() {
    let mut engine = build_audio_engine(full_scene(), false);
    engine = engine
        .edited_candidate(|w| {
            play_cue(w, MIXER_ID, "low_sfx", AudioPlayOptions::default())?;
            play_cue(w, MIXER_ID, "low_sfx", AudioPlayOptions::default())?;
            Ok(())
        })
        .unwrap();
    let base = engine
        .world()
        .get::<AudioMixerState>(MIXER_ID)
        .unwrap()
        .clone();
    assert!(validate_audio_mixer_state(&base).is_ok());

    // Duplicate voice ID -> "Invalid audio voice identity/clock/gain"
    let mut dup = base.clone();
    let v0 = dup.voices[0].clone();
    dup.voices[1].id = v0.id;
    assert_eq!(
        validate_audio_mixer_state(&dup).unwrap_err(),
        "Invalid audio voice identity/clock/gain"
    );

    // Out-of-order distinct voice IDs -> "Audio voices must retain increasing stable IDs"
    let mut unsorted = base.clone();
    unsorted.voices.swap(0, 1);
    assert_eq!(
        validate_audio_mixer_state(&unsorted).unwrap_err(),
        "Audio voices must retain increasing stable IDs"
    );
}
