//! Paired release benchmark & determinism parity harness for `engine_audio`.
//!
//! Exercises:
//! - 128 spatial `AudioSource` emitters (autoplay, looped, with transforms)
//! - 1 moving `AudioListener`, 8 `AudioOccluder` boxes, and 4 `AudioRoom` zones
//! - 1 `AudioMixer` with 32 active voices across music/SFX/ambient buses,
//!   hierarchical bus routing, 3 ducking rules, and cue cooldowns over 240 ticks
//! - Direct (`audio_update` + `mixer_update`) and parallel-write
//!   (`audio_update_parallel` + `mixer_update_parallel`) paths under both
//!   `ValidationPolicy::Full` and `ValidationPolicy::Periodic { every: 60 }`
//! - `extract_audio_mix` presentation projection and uncached `Engine::state_hash()`
//! - `preview_audio_mixer` isolated audition over 240 ticks

use engine_audio::{
    __audio_internal, AUDIO_LISTENER, AUDIO_MIXER, AUDIO_MIXER_STATE, AUDIO_OCCLUDER, AUDIO_ROOM,
    AUDIO_SOURCE, AUDIO_STATE, AudioBus, AudioDuck, AudioListener, AudioMixer, AudioMixerState,
    AudioOccluder, AudioPlayOptions, AudioPreviewCommand, AudioRolloff, AudioRoom, AudioSource,
    AudioSpatial, AudioState, MusicLayer, MusicScore, SoundCue, SoundVariant, extract_audio_mix,
    play_cue, preview_audio_mixer, set_audio_bus, set_music_state, validate_audio,
    validate_audio_state,
};
use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform, ValidationPolicy};
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

struct CountingAllocator;
static TRACK: AtomicBool = AtomicBool::new(false);
static ALLOC_CALLS: AtomicUsize = AtomicUsize::new(0);
static ALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);

#[inline]
fn record_alloc(bytes: usize) {
    if TRACK.load(Ordering::Relaxed) {
        ALLOC_CALLS.fetch_add(1, Ordering::Relaxed);
        ALLOC_BYTES.fetch_add(bytes, Ordering::Relaxed);
    }
}

// SAFETY: Delegates directly to `System`; atomic counters perform no allocation.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record_alloc(layout.size());
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record_alloc(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        record_alloc(size);
        unsafe { System.realloc(ptr, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn measure_allocs<T>(f: impl FnOnce() -> T) -> (T, usize, usize) {
    ALLOC_CALLS.store(0, Ordering::Relaxed);
    ALLOC_BYTES.store(0, Ordering::Relaxed);
    TRACK.store(true, Ordering::Relaxed);
    let out = f();
    TRACK.store(false, Ordering::Relaxed);
    (
        out,
        ALLOC_CALLS.load(Ordering::Relaxed),
        ALLOC_BYTES.load(Ordering::Relaxed),
    )
}

const SCENE_ID: &str = "a0630000-0000-4000-8000-000000000000";
const MIXER_ID: &str = "a0630000-0000-4000-8000-000000000001";
const LISTENER_ID: &str = "a0630000-0000-4000-8000-000000000002";
const EMITTER_COUNT: usize = 128;
const OCCLUDER_COUNT: usize = 8;
const ROOM_COUNT: usize = 4;
const TOTAL_TICKS: usize = 240;

fn asset_hex(tag: u8) -> String {
    format!("{tag:02x}").repeat(32)
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn build_mixer_config() -> AudioMixer {
    let buses = BTreeMap::from([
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
                gain: 0.85,
                mute: false,
                solo: false,
            },
        ),
        (
            "ambient".into(),
            AudioBus {
                parent: Some("master".into()),
                gain: 0.75,
                mute: false,
                solo: false,
            },
        ),
        (
            "sfx".into(),
            AudioBus {
                parent: Some("master".into()),
                gain: 0.95,
                mute: false,
                solo: false,
            },
        ),
        (
            "sfx_weapons".into(),
            AudioBus {
                parent: Some("sfx".into()),
                gain: 1.0,
                mute: false,
                solo: false,
            },
        ),
        (
            "sfx_ui".into(),
            AudioBus {
                parent: Some("sfx".into()),
                gain: 0.9,
                mute: false,
                solo: false,
            },
        ),
    ]);

    let mut cues = BTreeMap::new();
    for (idx, layer_name) in ["music_pad", "music_bass", "music_drums", "music_lead"]
        .into_iter()
        .enumerate()
    {
        cues.insert(
            layer_name.into(),
            SoundCue {
                speed: None,
                variants: vec![SoundVariant {
                    asset: asset_hex(0x10 + idx as u8),
                    duration_ticks: 1200,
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
        );
    }

    // 4 room-reverb ambient cues (total room_mask concurrency = 4 * 2 = 8, max allowed).
    for i in 0..4usize {
        cues.insert(
            format!("amb_room_{i}"),
            SoundCue {
                speed: None,
                variants: vec![SoundVariant {
                    asset: asset_hex(0x20 + i as u8),
                    duration_ticks: 600,
                    weight: 1,
                    gain: 0.9,
                }],
                bus: "ambient".into(),
                priority: 1,
                concurrency: 2,
                cooldown_ticks: 0,
                looped: true,
                gain: [0.85, 1.0],
                pitch: [0.95, 1.05],
                dsp: Default::default(),
                spatial: Some(AudioSpatial {
                    room_mask: 1,
                    physics: None,
                    occlusion_mask: 1,
                    min_distance: 2.0,
                    max_distance: 45.0,
                    rolloff: AudioRolloff::Inverse,
                }),
            },
        );
    }

    // 4 open-air ambient cues (occlusion only, no room mask).
    for i in 0..4usize {
        cues.insert(
            format!("amb_open_{i}"),
            SoundCue {
                speed: None,
                variants: vec![SoundVariant {
                    asset: asset_hex(0x30 + i as u8),
                    duration_ticks: 480,
                    weight: 1,
                    gain: 0.85,
                }],
                bus: "ambient".into(),
                priority: 1,
                concurrency: 4,
                cooldown_ticks: 0,
                looped: true,
                gain: [0.8, 1.0],
                pitch: [0.95, 1.05],
                dsp: Default::default(),
                spatial: Some(AudioSpatial {
                    room_mask: 0,
                    physics: None,
                    occlusion_mask: 1,
                    min_distance: 1.5,
                    max_distance: 40.0,
                    rolloff: AudioRolloff::Linear,
                }),
            },
        );
    }

    // 16 spatial SFX cues with cooldowns, weighted variants, and priority tiers.
    for i in 0..16usize {
        let bus = if i % 2 == 0 { "sfx_weapons" } else { "sfx" };
        cues.insert(
            format!("sfx_{i:02}"),
            SoundCue {
                speed: None,
                variants: vec![
                    SoundVariant {
                        asset: asset_hex(0x40 + i as u8),
                        duration_ticks: 24 + (i as u32 % 4) * 12,
                        weight: 4,
                        gain: 1.0,
                    },
                    SoundVariant {
                        asset: asset_hex(0x60 + i as u8),
                        duration_ticks: 30 + (i as u32 % 4) * 10,
                        weight: 3,
                        gain: 0.95,
                    },
                    SoundVariant {
                        asset: asset_hex(0x80 + i as u8),
                        duration_ticks: 36 + (i as u32 % 4) * 8,
                        weight: 2,
                        gain: 0.9,
                    },
                ],
                bus: bus.into(),
                priority: (i % 4) as i16 + 1,
                concurrency: 4,
                cooldown_ticks: 3 + (i as u32 % 5),
                looped: false,
                gain: [0.8, 1.0],
                pitch: [0.9, 1.1],
                dsp: Default::default(),
                spatial: Some(AudioSpatial {
                    room_mask: 0,
                    physics: None,
                    occlusion_mask: 1,
                    min_distance: 1.0,
                    max_distance: 35.0,
                    rolloff: if i % 2 == 0 {
                        AudioRolloff::Linear
                    } else {
                        AudioRolloff::Inverse
                    },
                }),
            },
        );
    }

    let ducks = vec![
        AudioDuck {
            source_bus: "sfx".into(),
            target_bus: "music".into(),
            gain: 0.45,
            attack_ticks: 4,
            release_ticks: 16,
        },
        AudioDuck {
            source_bus: "sfx".into(),
            target_bus: "ambient".into(),
            gain: 0.6,
            attack_ticks: 6,
            release_ticks: 20,
        },
        AudioDuck {
            source_bus: "sfx_weapons".into(),
            target_bus: "sfx_ui".into(),
            gain: 0.8,
            attack_ticks: 2,
            release_ticks: 10,
        },
    ];

    let music = Some(MusicScore {
        layers: BTreeMap::from([
            (
                "pad".into(),
                MusicLayer {
                    cue: "music_pad".into(),
                },
            ),
            (
                "bass".into(),
                MusicLayer {
                    cue: "music_bass".into(),
                },
            ),
            (
                "drums".into(),
                MusicLayer {
                    cue: "music_drums".into(),
                },
            ),
            (
                "lead".into(),
                MusicLayer {
                    cue: "music_lead".into(),
                },
            ),
        ]),
        states: BTreeMap::from([
            (
                "explore".into(),
                BTreeMap::from([
                    ("pad".into(), 1.0),
                    ("bass".into(), 0.7),
                    ("drums".into(), 0.0),
                    ("lead".into(), 0.0),
                ]),
            ),
            (
                "combat".into(),
                BTreeMap::from([
                    ("pad".into(), 0.8),
                    ("bass".into(), 1.0),
                    ("drums".into(), 1.0),
                    ("lead".into(), 0.9),
                ]),
            ),
        ]),
        initial_state: "explore".into(),
        autoplay: true,
    });

    AudioMixer {
        seed: 63,
        voice_limit: 32,
        buses,
        cues,
        ducks,
        music,
    }
}

fn build_scene(mixer: &AudioMixer) -> Scene {
    let mut entities = BTreeMap::new();

    entities.insert(
        MIXER_ID.into(),
        EntityDef {
            label: "Mixer".into(),
            parent: None,
            components: BTreeMap::from([
                (engine_model::TRANSFORM.into(), json!(Transform::default())),
                (AUDIO_MIXER.into(), serde_json::to_value(mixer).unwrap()),
            ]),
        },
    );

    entities.insert(
        LISTENER_ID.into(),
        EntityDef {
            label: "Listener".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    engine_model::TRANSFORM.into(),
                    json!(Transform {
                        translation: [0.0, 1.7, 0.0],
                        ..Default::default()
                    }),
                ),
                (AUDIO_LISTENER.into(), json!(AudioListener {})),
            ]),
        },
    );

    for i in 0..OCCLUDER_COUNT {
        let id = format!("a0630000-0000-4000-8000-000000001{:03}", i);
        let angle = (i as f32) * std::f32::consts::FRAC_PI_4;
        let x = libm::cosf(angle) * 6.0;
        let z = libm::sinf(angle) * 6.0;
        entities.insert(
            id,
            EntityDef {
                label: format!("Occluder_{i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: [x, 1.5, z],
                            ..Default::default()
                        }),
                    ),
                    (
                        AUDIO_OCCLUDER.into(),
                        json!(AudioOccluder {
                            size: [2.5, 3.0, 0.5],
                            mask: 1,
                            gain: 0.45,
                            low_pass_hz: 1400.0,
                            enabled: true,
                        }),
                    ),
                ]),
            },
        );
    }

    for i in 0..ROOM_COUNT {
        let id = format!("a0630000-0000-4000-8000-000000002{:03}", i);
        let x = if i % 2 == 0 { -5.0 } else { 5.0 };
        let z = if i < 2 { -5.0 } else { 5.0 };
        entities.insert(
            id,
            EntityDef {
                label: format!("Room_{i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: [x, 2.0, z],
                            ..Default::default()
                        }),
                    ),
                    (
                        AUDIO_ROOM.into(),
                        json!(AudioRoom {
                            size: [14.0, 5.0, 14.0],
                            absorption: [0.25; 6],
                            mask: 1,
                            priority: i as i16,
                            wet: 0.3,
                            enabled: true,
                        }),
                    ),
                ]),
            },
        );
    }

    for i in 0..EMITTER_COUNT {
        let id = format!("a0630000-0000-4000-8000-00000001{:04}", i);
        let col = (i % 16) as f32 - 7.5;
        let row = (i / 16) as f32 - 3.5;
        entities.insert(
            id,
            EntityDef {
                label: format!("Emitter_{i:03}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        engine_model::TRANSFORM.into(),
                        json!(Transform {
                            translation: [col * 2.0, 1.0, row * 2.0],
                            ..Default::default()
                        }),
                    ),
                    (
                        AUDIO_SOURCE.into(),
                        json!(AudioSource {
                            asset: asset_hex(0xa0 + (i % 16) as u8),
                            gain: 0.8,
                            looped: true,
                            spatial: true,
                            autoplay: true,
                            duration_ticks: Some(120),
                        }),
                    ),
                ]),
            },
        );
    }

    Scene {
        schema_version: 1,
        id: SCENE_ID.into(),
        label: "Audio Mixer Bench 128 Emitters 32 Voices".into(),
        entities,
    }
}

fn build_engine(scene: Scene, parallel: bool, policy: ValidationPolicy) -> engine_core::Engine {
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
    let mut engine = builder.build(scene, 63).unwrap();
    engine.set_validation_policy(policy).unwrap();
    engine
}

fn seed_active_voices(engine: engine_core::Engine) -> engine_core::Engine {
    // 4 music voices are already active via autoplay. Add 16 ambient + 12 SFX = 32 active voices.
    engine
        .edited_candidate(|world| {
            for i in 0..4usize {
                for j in 0..2usize {
                    let cue = format!("amb_room_{i}");
                    play_cue(
                        world,
                        MIXER_ID,
                        &cue,
                        AudioPlayOptions {
                            position: Some([
                                if i % 2 == 0 { -4.0 } else { 4.0 } + j as f32,
                                1.5,
                                if i < 2 { -4.0 } else { 4.0 },
                            ]),
                            gain: 0.9,
                        },
                    )?;
                }
            }
            for i in 0..4usize {
                for j in 0..2usize {
                    let cue = format!("amb_open_{i}");
                    play_cue(
                        world,
                        MIXER_ID,
                        &cue,
                        AudioPlayOptions {
                            position: Some([(i as f32 - 1.5) * 4.0, 1.0, (j as f32 - 0.5) * 8.0]),
                            gain: 0.85,
                        },
                    )?;
                }
            }
            for i in 0..12usize {
                let cue = format!("sfx_{i:02}");
                play_cue(
                    world,
                    MIXER_ID,
                    &cue,
                    AudioPlayOptions {
                        position: Some([(i as f32 - 6.0) * 2.0, 1.2, 5.0]),
                        gain: 1.0,
                    },
                )?;
            }
            Ok(())
        })
        .unwrap()
}

struct BenchResult {
    json: serde_json::Value,
    state_hash: String,
    mixer_state_json: String,
}

fn run_mode(scene: Scene, parallel: bool, policy: ValidationPolicy) -> BenchResult {
    let mut engine = seed_active_voices(build_engine(scene, parallel, policy));
    assert_eq!(
        engine
            .world()
            .get::<AudioMixerState>(MIXER_ID)
            .unwrap()
            .voices
            .len(),
        32,
        "expected 32 active voices"
    );

    let mut tick_ms = Vec::with_capacity(TOTAL_TICKS);
    let mut audio_sys_ms = Vec::with_capacity(TOTAL_TICKS);
    let mut mixer_sys_ms = Vec::with_capacity(TOTAL_TICKS);
    let mut mix_ms = Vec::with_capacity(TOTAL_TICKS);
    let mut steady_alloc_calls = 0usize;
    let mut steady_alloc_bytes = 0usize;
    let mut steady_samples = 0usize;

    let origin = Instant::now();
    for tick in 0..TOTAL_TICKS {
        let fire_commands = tick % 12 == 0;
        if fire_commands || tick % 4 == 0 {
            let t = tick as f32 * 0.05;
            let lx = libm::sinf(t) * 6.0;
            let lz = libm::cosf(t) * 6.0;
            engine = engine
                .edited_candidate(|world| {
                    if let Some(tr) = world.get_mut::<Transform>(LISTENER_ID) {
                        tr.translation = [lx, 1.7, lz];
                    }
                    if fire_commands {
                        let cue = format!("sfx_{:02}", (tick / 12) % 16);
                        play_cue(
                            world,
                            MIXER_ID,
                            &cue,
                            AudioPlayOptions {
                                position: Some([lx + 4.0, 1.2, lz - 3.0]),
                                gain: 0.95,
                            },
                        )?;
                        if tick == 48 {
                            set_music_state(world, MIXER_ID, "combat", 12, 24)?;
                        } else if tick == 144 {
                            set_music_state(world, MIXER_ID, "explore", 12, 24)?;
                        } else if tick == 96 {
                            set_audio_bus(world, MIXER_ID, "ambient", 0.5, 16)?;
                        }
                    }
                    Ok(())
                })
                .unwrap();
        }

        // Measure steady-state non-edit, non-boundary ticks for clean per-tick allocations.
        let is_steady = tick >= 24 && !fire_commands && tick % 4 != 0 && tick % 60 != 0;
        let start = Instant::now();
        if is_steady {
            let (res, calls, bytes) = measure_allocs(|| engine.step(InputState::default()));
            res.unwrap();
            steady_alloc_calls += calls;
            steady_alloc_bytes += bytes;
            steady_samples += 1;
        } else {
            let mut now_ms = || origin.elapsed().as_secs_f64() * 1_000.0;
            let (res, profile) = engine.step_profiled(InputState::default(), &mut now_ms);
            res.unwrap();
            if let Some(s) = profile.systems.iter().find(|s| s.name == "features.audio") {
                audio_sys_ms.push(s.duration_ms);
            }
            if let Some(s) = profile
                .systems
                .iter()
                .find(|s| s.name == "features.audio_mixer")
            {
                mixer_sys_ms.push(s.duration_ms);
            }
        }
        tick_ms.push(start.elapsed().as_secs_f64() * 1_000.0);

        let mix_start = Instant::now();
        let frame = extract_audio_mix(engine.world()).unwrap().unwrap();
        mix_ms.push(mix_start.elapsed().as_secs_f64() * 1_000.0);
        assert!(frame.listener.is_some());
    }

    let state_hash_at_240 = engine.state_hash().unwrap();
    let mixer_state = engine.world().get::<AudioMixerState>(MIXER_ID).unwrap();
    let mixer_state_json = serde_json::to_string(mixer_state).unwrap();
    let mixer_state_hash = engine_core::canonical_hash(mixer_state).unwrap();
    let active_voices_end = mixer_state.voices.len();

    // Measure extract_audio_mix allocations over 16 steady calls.
    let (_, mix_alloc_calls, mix_alloc_bytes) = measure_allocs(|| {
        for _ in 0..16 {
            let _ = extract_audio_mix(engine.world()).unwrap().unwrap();
        }
    });

    // Measure fresh (uncached) state_hash() cost by stepping 1 tick before each hash.
    let mut hash_ms = Vec::with_capacity(8);
    let mut hash_alloc_calls = 0usize;
    let mut hash_alloc_bytes = 0usize;
    for _ in 0..8 {
        engine.step(InputState::default()).unwrap();
        let s = Instant::now();
        let (res, calls, bytes) = measure_allocs(|| engine.state_hash());
        res.unwrap();
        hash_ms.push(s.elapsed().as_secs_f64() * 1_000.0);
        hash_alloc_calls += calls;
        hash_alloc_bytes += bytes;
    }

    tick_ms.sort_by(f64::total_cmp);
    audio_sys_ms.sort_by(f64::total_cmp);
    mixer_sys_ms.sort_by(f64::total_cmp);
    mix_ms.sort_by(f64::total_cmp);
    hash_ms.sort_by(f64::total_cmp);

    BenchResult {
        json: json!({
            "ticks": TOTAL_TICKS,
            "active_voices_end": active_voices_end,
            "tick_median_ms": percentile(&tick_ms, 0.50),
            "tick_p95_ms": percentile(&tick_ms, 0.95),
            "audio_sys_median_ms": percentile(&audio_sys_ms, 0.50),
            "mixer_sys_median_ms": percentile(&mixer_sys_ms, 0.50),
            "steady_allocs_per_tick": steady_alloc_calls / steady_samples.max(1),
            "steady_bytes_per_tick": steady_alloc_bytes / steady_samples.max(1),
            "mix_extract_median_ms": percentile(&mix_ms, 0.50),
            "mix_extract_p95_ms": percentile(&mix_ms, 0.95),
            "mix_extract_allocs": mix_alloc_calls / 16,
            "mix_extract_bytes": mix_alloc_bytes / 16,
            "uncached_state_hash_median_ms": percentile(&hash_ms, 0.50),
            "uncached_state_hash_allocs": hash_alloc_calls / 8,
            "uncached_state_hash_bytes": hash_alloc_bytes / 8,
            "state_hash": state_hash_at_240,
            "mixer_state_hash": mixer_state_hash,
        }),
        state_hash: state_hash_at_240,
        mixer_state_json,
    }
}

fn bench_preview(mixer: &AudioMixer) -> serde_json::Value {
    let mut commands = Vec::new();
    for i in 0..32u32 {
        commands.push(AudioPreviewCommand::Play {
            at: i * 7,
            cue: format!("sfx_{:02}", i % 16),
            options: AudioPlayOptions {
                position: Some([i as f32 * 0.5, 1.0, 2.0]),
                gain: 0.9,
            },
        });
    }
    let mut times = Vec::with_capacity(5);
    let mut last_hash = String::new();
    for _ in 0..5 {
        let s = Instant::now();
        let preview = preview_audio_mixer(mixer, &commands, TOTAL_TICKS as u32).unwrap();
        times.push(s.elapsed().as_secs_f64() * 1_000.0);
        last_hash = engine_core::canonical_hash(&preview.state).unwrap();
    }
    let (_, allocs, bytes) = measure_allocs(|| {
        preview_audio_mixer(mixer, &commands, TOTAL_TICKS as u32).unwrap();
    });
    times.sort_by(f64::total_cmp);
    json!({
        "median_ms": percentile(&times, 0.50),
        "allocs": allocs,
        "bytes": bytes,
        "preview_state_hash": last_hash,
    })
}

fn main() {
    let mixer = build_mixer_config();
    let scene = build_scene(&mixer);

    let direct_full = run_mode(scene.clone(), false, ValidationPolicy::Full);
    let direct_periodic = run_mode(
        scene.clone(),
        false,
        ValidationPolicy::Periodic { every: 60 },
    );
    let parallel_full = run_mode(scene.clone(), true, ValidationPolicy::Full);
    let parallel_periodic = run_mode(scene, true, ValidationPolicy::Periodic { every: 60 });

    assert_eq!(direct_full.state_hash, direct_periodic.state_hash);
    assert_eq!(direct_full.state_hash, parallel_full.state_hash);
    assert_eq!(direct_full.state_hash, parallel_periodic.state_hash);
    assert_eq!(direct_full.mixer_state_json, parallel_full.mixer_state_json);
    assert_eq!(
        direct_full.mixer_state_json,
        direct_periodic.mixer_state_json
    );
    let preview = bench_preview(&mixer);

    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "direct_full": direct_full.json,
            "direct_periodic": direct_periodic.json,
            "parallel_full": parallel_full.json,
            "parallel_periodic": parallel_periodic.json,
            "all_modes_state_hash_parity": true,
            "state_hash": direct_full.state_hash,
            "preview_240_ticks": preview,
        }))
        .unwrap()
    );
}
