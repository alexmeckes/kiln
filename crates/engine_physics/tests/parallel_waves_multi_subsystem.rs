//! Multi-subsystem integration test & release benchmark exercising deterministic parallel
//! ECS waves across physics, animation, audio, UI, camera, trails, paths, morphs, sprites,
//! tiles, GPU particles, and camera shake.
use engine_core::{EngineBuilder, InputState, Transform, ValidationPolicy};
use engine_features::{
    ANIMATION, AUDIO_MIXER, AUDIO_SOURCE, CAMERA_SHAKE3D, CameraCompositionPlugin, FOLLOW_CAMERA,
    FeaturesPlugin, LevelMap, MORPH_ANIMATION, PATH_FOLLOWER, SPATIAL_PATH, SPRITE_ANIMATION,
    TRAIL_EMITTER, UI, UI_LOCALE, UI_LOCALIZED, UiLocaleEdit, level_map_components,
    ui_locale_message,
};
use engine_model::gpu_particles::GPU_PARTICLE_EMITTER;
use engine_model::{EntityDef, Scene};
use engine_physics::{
    COLLIDER, Collider, PhysicsCameraCompositionPlugin, PhysicsCameraPlugin, PhysicsPlugin,
    RIGID_BODY, RigidBody,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::time::Instant;

const HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn uuid(group: u16, idx: usize) -> String {
    format!("d{group:03}0000-0000-4000-8000-{idx:012}")
}

fn build_multi_subsystem_scene(scale: usize) -> Scene {
    let mut entities = BTreeMap::new();

    // 1. Static ground + obstacle wall + dynamic rigid bodies (3D physics)
    let ground_id = uuid(1, 0);
    entities.insert(
        ground_id,
        EntityDef {
            label: "Ground".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: [0.0, -1.0, 0.0],
                        rotation: [0.0, 0.0, 0.0, 1.0],
                        scale: [40.0, 2.0, 40.0],
                    }),
                ),
                (
                    RIGID_BODY.into(),
                    json!(RigidBody {
                        kind: "fixed".into(),
                        ..Default::default()
                    }),
                ),
                (
                    COLLIDER.into(),
                    json!(Collider {
                        shape: "box".into(),
                        sensor: false,
                    }),
                ),
            ]),
        },
    );

    // Camera obstruction wall behind target
    let wall_id = uuid(1, 1);
    entities.insert(
        wall_id,
        EntityDef {
            label: "Camera wall".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: [0.0, 2.0, 4.0],
                        rotation: [0.0, 0.0, 0.0, 1.0],
                        scale: [12.0, 6.0, 1.0],
                    }),
                ),
                (
                    RIGID_BODY.into(),
                    json!(RigidBody {
                        kind: "fixed".into(),
                        ..Default::default()
                    }),
                ),
                (
                    COLLIDER.into(),
                    json!(Collider {
                        shape: "box".into(),
                        sensor: false,
                    }),
                ),
            ]),
        },
    );

    let body_count = (4 * scale).min(48);
    let target_id = uuid(1, 100);
    for i in 0..body_count {
        let id = uuid(1, 100 + i);
        let x = ((i % 8) as f32 - 3.5) * 2.2;
        let z = ((i / 8) as f32 - 2.0) * 2.2;
        entities.insert(
            id,
            EntityDef {
                label: format!("Body {i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [x, 2.5 + (i % 4) as f32 * 0.8, z],
                            rotation: [0.0, 0.0, 0.0, 1.0],
                            scale: [1.0, 1.0, 1.0],
                        }),
                    ),
                    (
                        RIGID_BODY.into(),
                        json!(RigidBody {
                            kind: "dynamic".into(),
                            mass: 1.5,
                            velocity: [0.2 * ((i % 3) as f32 - 1.0), 0.0, 0.1],
                            ..Default::default()
                        }),
                    ),
                    (
                        COLLIDER.into(),
                        json!(Collider {
                            shape: "box".into(),
                            sensor: false,
                        }),
                    ),
                ]),
            },
        );
    }

    // 2. Follow camera with obstruction + 3D camera shake
    let cam_id = uuid(2, 1);
    entities.insert(
        cam_id,
        EntityDef {
            label: "Main follow camera".into(),
            parent: None,
            components: BTreeMap::from([
                ("engine.transform3d@1".into(), json!(Transform::default())),
                (
                    FOLLOW_CAMERA.into(),
                    json!({
                        "target": target_id,
                        "offset": [0.0, 1.0, 0.0],
                        "distance": 8.0,
                        "yaw": 0.0,
                        "pitch": 0.25,
                        "enabled": true,
                        "obstruction": {
                            "radius": 0.25,
                            "margin": 0.1,
                            "min_distance": 1.0,
                            "exclude": []
                        }
                    }),
                ),
                (
                    CAMERA_SHAKE3D.into(),
                    json!({
                        "trauma": 0.85,
                        "decay": 0.15,
                        "max_offset": [0.25, 0.2, 0.15],
                        "max_angle": 0.025,
                        "frequency": 22.0,
                        "seed": 19,
                        "active": true
                    }),
                ),
            ]),
        },
    );

    // 3. Spatial paths + followers
    let path_id = uuid(3, 0);
    entities.insert(
        path_id.clone(),
        EntityDef {
            label: "Patrol path".into(),
            parent: None,
            components: BTreeMap::from([(
                SPATIAL_PATH.into(),
                json!({
                    "points": [
                        { "position": [0.0, 1.0, 0.0] },
                        { "position": [6.0, 1.5, 4.0] },
                        { "position": [12.0, 1.0, 0.0] },
                        { "position": [6.0, 0.5, -4.0] }
                    ],
                    "closed": true,
                    "samples_per_segment": 8
                }),
            )]),
        },
    );
    let follower_count = (4 * scale).min(64);
    for i in 0..follower_count {
        entities.insert(
            uuid(3, 1 + i),
            EntityDef {
                label: format!("Path follower {i}"),
                parent: None,
                components: BTreeMap::from([
                    ("engine.transform3d@1".into(), json!(Transform::default())),
                    (
                        PATH_FOLLOWER.into(),
                        json!({
                            "path": path_id,
                            "speed": 2.5 + (i % 5) as f64 * 0.4,
                            "start_distance": (i as f64) * 0.5,
                            "mode": "loop",
                            "autoplay": true
                        }),
                    ),
                ]),
            },
        );
    }

    // 4. Keyframe animations (features.animation)
    let anim_count = (8 * scale).min(128);
    for i in 0..anim_count {
        let base_x = (i as f32) * 0.75;
        entities.insert(
            uuid(4, i),
            EntityDef {
                label: format!("Animated prop {i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [base_x, 0.0, -6.0],
                            rotation: [0.0, 0.0, 0.0, 1.0],
                            scale: [1.0, 1.0, 1.0],
                        }),
                    ),
                    (
                        "engine.material@1".into(),
                        json!({
                            "color": [0.2, 0.4, 0.8],
                            "roughness": 0.5,
                            "metallic": 0.1
                        }),
                    ),
                    (
                        ANIMATION.into(),
                        json!({
                            "duration_ticks": 24,
                            "looped": true,
                            "autoplay": true,
                            "tracks": [
                                {
                                    "property": "translation",
                                    "keys": [
                                        { "tick": 0, "value": [base_x, 0.0, -6.0] },
                                        { "tick": 12, "value": [base_x, 2.0, -6.0] },
                                        { "tick": 24, "value": [base_x, 0.0, -6.0] }
                                    ]
                                },
                                {
                                    "property": "color",
                                    "keys": [
                                        { "tick": 0, "value": [0.2, 0.4, 0.8] },
                                        { "tick": 12, "value": [0.9, 0.3, 0.2] },
                                        { "tick": 24, "value": [0.2, 0.4, 0.8] }
                                    ]
                                }
                            ],
                            "markers": [{ "tick": 12, "name": "apex" }]
                        }),
                    ),
                ]),
            },
        );
    }

    // 5. Sprite animations (features.sprite_animation)
    let sprite_count = (8 * scale).min(128);
    for i in 0..sprite_count {
        entities.insert(
            uuid(5, i),
            EntityDef {
                label: format!("Animated sprite {i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [i as f32, 0.0, 6.0],
                            rotation: [0.0, 0.0, 0.0, 1.0],
                            scale: [1.0, 1.0, 1.0],
                        }),
                    ),
                    (
                        "engine.sprite@1".into(),
                        json!({
                            "texture": HASH,
                            "size": [1.0, 1.0]
                        }),
                    ),
                    (
                        SPRITE_ANIMATION.into(),
                        json!({
                            "frames": {
                                "f0": { "uv_rect": [0.0, 0.0, 0.5, 1.0], "pivot": [0.5, 0.5] },
                                "f1": { "uv_rect": [0.5, 0.0, 1.0, 1.0], "pivot": [0.5, 0.5] }
                            },
                            "clips": {
                                "idle": {
                                    "looped": true,
                                    "frames": [
                                        { "frame": "f0", "duration_ticks": 4, "marker": "step_a" },
                                        { "frame": "f1", "duration_ticks": 4, "marker": "step_b" }
                                    ]
                                }
                            },
                            "initial_clip": "idle",
                            "autoplay": true
                        }),
                    ),
                ]),
            },
        );
    }

    // 6. Morph animations (features.morph_animation)
    let morph_count = (4 * scale).min(64);
    for i in 0..morph_count {
        entities.insert(
            uuid(6, i),
            EntityDef {
                label: format!("Morph mesh {i}"),
                parent: None,
                components: BTreeMap::from([
                    ("engine.transform3d@1".into(), json!(Transform::default())),
                    (
                        "engine.mesh@1".into(),
                        json!({ "asset": HASH, "node_index": 0 }),
                    ),
                    (
                        engine_core::MORPH_WEIGHTS.into(),
                        json!({ "weights": [0.0, 0.0, 0.0, 0.0] }),
                    ),
                    (
                        MORPH_ANIMATION.into(),
                        json!({
                            "rest_weights": [0.0, 0.0, 0.0, 0.0],
                            "autoplay": "pulse",
                            "clips": {
                                "pulse": {
                                    "duration_ticks": 16,
                                    "looped": true,
                                    "keys": [
                                        { "tick": 0, "value": [0.0, 0.0, 0.0, 0.0] },
                                        { "tick": 8, "value": [1.0, 0.6, 0.3, 0.9] },
                                        { "tick": 16, "value": [0.0, 0.0, 0.0, 0.0] }
                                    ]
                                }
                            }
                        }),
                    ),
                ]),
            },
        );
    }

    // 7. Trails (features.trails — max 32 standalone emitters)
    let trail_count = (4 * scale).min(24);
    for i in 0..trail_count {
        let target_anim = uuid(4, i % anim_count);
        entities.insert(
            uuid(7, i),
            EntityDef {
                label: format!("Trail {i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [i as f32, 0.5, -2.0],
                            rotation: [0.0, 0.0, 0.0, 1.0],
                            scale: [1.0, 1.0, 1.0],
                        }),
                    ),
                    (
                        TRAIL_EMITTER.into(),
                        json!({
                            "capacity": 32,
                            "lifetime_ticks": 20,
                            "sample_interval_ticks": 1,
                            "sample_target": target_anim,
                            "min_distance": 0.01,
                            "break_distance": 50.0,
                            "width": [
                                { "time": 0.0, "value": 0.3 },
                                { "time": 1.0, "value": 0.0 }
                            ],
                            "color": [
                                { "time": 0.0, "value": [1.0, 0.8, 0.2, 1.0] },
                                { "time": 1.0, "value": [1.0, 0.2, 0.0, 0.0] }
                            ],
                            "autoplay": true
                        }),
                    ),
                ]),
            },
        );
    }

    // 8. GPU particle emitters (features.gpu_particles — max 16 emitters)
    let gpu_count = (2 * scale).min(16);
    for i in 0..gpu_count {
        entities.insert(
            uuid(8, i),
            EntityDef {
                label: format!("GPU particles {i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [i as f32 * 1.5, 1.0, 2.0],
                            rotation: [0.0, 0.0, 0.0, 1.0],
                            scale: [1.0, 1.0, 1.0],
                        }),
                    ),
                    (
                        GPU_PARTICLE_EMITTER.into(),
                        json!(engine_model::gpu_particles::GpuParticleEmitter {
                            billboard: None,
                            shape: Default::default(),
                            velocity_shape: Default::default(),
                            count: 256,
                            lifetime_ticks: 30,
                            seed: (i as u32) + 1,
                            position_extent: [1.0; 3],
                            velocity_min: [-1.0, 1.0, -1.0],
                            velocity_max: [1.0, 2.0, 1.0],
                            acceleration: [0.0, -1.0, 0.0],
                            size: 0.1,
                            color: [1.0, 0.5, 0.1, 0.7],
                            additive: true,
                            playing: true,
                            texture: None,
                            size_curve: Vec::new(),
                            color_curve: Vec::new(),
                            rotation_curve: Vec::new(),
                            emission: None,
                            soft_distance: 0.0,
                        }),
                    ),
                ]),
            },
        );
    }

    // 9. Tilemap animation (features.tile_animation)
    let map_source: LevelMap = serde_json::from_value(json!({
        "tileset": {
            "texture": HASH,
            "atlas_columns": 4,
            "atlas_rows": 1,
            "tiles": {
                "water": { "frame": 0 },
                "stone": { "frame": 2 }
            },
            "frame_animations": [{
                "base_frame": 0,
                "clip": {
                    "looped": true,
                    "frames": [
                        { "frame": 0, "duration_ticks": 3 },
                        { "frame": 1, "duration_ticks": 3 }
                    ]
                }
            }]
        },
        "size": [4, 4],
        "cell_size": [1.0, 1.0],
        "cells": [
            "water", "stone", "water", "stone",
            "stone", "water", "stone", "water",
            "water", "water", "stone", null,
            "stone", null, "water", "stone"
        ]
    }))
    .unwrap();
    let mut map_components = level_map_components(&map_source).unwrap();
    map_components.insert("engine.transform3d@1".into(), json!(Transform::default()));
    entities.insert(
        uuid(9, 0),
        EntityDef {
            label: "Animated tilemap".into(),
            parent: None,
            components: map_components,
        },
    );

    // 10. Audio sources + audio mixers (features.audio + features.audio_mixer)
    let audio_count = (4 * scale).min(48);
    for i in 0..audio_count {
        entities.insert(
            uuid(10, i),
            EntityDef {
                label: format!("Audio source {i}"),
                parent: None,
                components: BTreeMap::from([(
                    AUDIO_SOURCE.into(),
                    json!({
                        "asset": HASH,
                        "gain": 0.75,
                        "looped": true,
                        "autoplay": true,
                        "duration_ticks": 12 + (i as u32 % 8)
                    }),
                )]),
            },
        );
    }
    let mixer_count = 1usize;
    for i in 0..mixer_count {
        entities.insert(
            uuid(11, i),
            EntityDef {
                label: format!("Audio mixer {i}"),
                parent: None,
                components: BTreeMap::from([(
                    AUDIO_MIXER.into(),
                    json!({
                        "seed": 7 + i as u64,
                        "buses": { "master": { "gain": 1.0 } },
                        "cues": {
                            "ping": {
                                "bus": "master",
                                "variants": [{ "asset": HASH, "duration_ticks": 8 }]
                            }
                        }
                    }),
                )]),
            },
        );
    }

    // 11. UI Locale + Localized UI elements (features.ui_locale)
    let locale_id = uuid(12, 0);
    entities.insert(
        locale_id.clone(),
        EntityDef {
            label: "Locale catalog".into(),
            parent: None,
            components: BTreeMap::from([(
                UI_LOCALE.into(),
                json!({
                    "initial": "en",
                    "fallbacks": ["en"],
                    "dictionaries": {
                        "en": { "hud.score": "Score: {points}" },
                        "es": { "hud.score": "Puntos: {points}" }
                    }
                }),
            )]),
        },
    );
    let ui_count = (4 * scale).min(32);
    for i in 0..ui_count {
        entities.insert(
            uuid(12, 1 + i),
            EntityDef {
                label: format!("Localized label {i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        UI.into(),
                        json!({
                            "kind": "text",
                            "text": "Score",
                            "rect": [10.0, 10.0 + (i as f32) * 20.0, 140.0, 20.0]
                        }),
                    ),
                    (
                        UI_LOCALIZED.into(),
                        json!({
                            "catalog": locale_id,
                            "key": "hud.score",
                            "arguments": { "points": format!("{}", i * 10) }
                        }),
                    ),
                ]),
            },
        );
    }

    Scene {
        schema_version: 1,
        id: uuid(0, 0),
        label: "Multi-subsystem parallel wave scene".into(),
        entities,
    }
}

fn build_engine(scene: Scene, parallel: bool, release_validation: bool) -> engine_core::Engine {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(PhysicsPlugin).unwrap();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder.add_plugin(PhysicsCameraPlugin).unwrap();
    builder.add_plugin(CameraCompositionPlugin).unwrap();
    builder.add_plugin(PhysicsCameraCompositionPlugin).unwrap();
    builder.set_parallel_systems(parallel);
    let mut engine = builder.build(scene, 77).unwrap();
    if release_validation {
        engine
            .set_validation_policy(ValidationPolicy::Periodic { every: 60 })
            .unwrap();
    }
    engine
}

fn input_for_tick(tick: usize) -> InputState {
    let mut input = InputState::default();
    if tick == 5 {
        input.messages.push(
            ui_locale_message(
                &uuid(12, 0),
                UiLocaleEdit {
                    expected_revision: 0,
                    selected: "es".into(),
                },
            )
            .unwrap(),
        );
    } else if tick == 15 {
        input.messages.push(
            ui_locale_message(
                &uuid(12, 0),
                UiLocaleEdit {
                    expected_revision: 1,
                    selected: "en".into(),
                },
            )
            .unwrap(),
        );
    }
    input
}

#[test]
fn multi_subsystem_parallel_waves_bit_identical_parity() {
    let scene = build_multi_subsystem_scene(1);
    let mut serial = build_engine(scene.clone(), false, false);
    let mut parallel = build_engine(scene.clone(), true, false);

    let summary = parallel.tick_stage_summary();
    assert!(
        summary.parallel_waves >= 4,
        "Expected >= 4 parallel waves across physics + features, got {summary:?}"
    );
    assert!(
        summary.parallel_systems >= 13,
        "Expected >= 13 systems in multi-system parallel waves, got {summary:?}"
    );
    assert!(
        summary.max_wave_width >= 5,
        "Expected max wave width >= 5, got {summary:?}"
    );
    assert!(
        summary.waves.iter().any(|w| {
            w.systems.contains(&"features.gpu_particles".to_string())
                && w.systems.contains(&"features.trails".to_string())
                && w.systems
                    .contains(&"physics.camera_obstruction".to_string())
        }),
        "Expected gpu_particles + trails + physics.camera_obstruction in one 3-wide wave: {:?}",
        summary.waves
    );
    eprintln!(
        "MULTI_SUBSYSTEM_PLAN: total_systems={} total_waves={} parallel_waves={} parallel_systems={} max_wave_width={}",
        summary.total_systems,
        summary.total_waves,
        summary.parallel_waves,
        summary.parallel_systems,
        summary.max_wave_width,
    );
    for (idx, wave) in summary.waves.iter().enumerate() {
        eprintln!(
            "  wave[{idx}] (len={}): {:?}",
            wave.systems.len(),
            wave.systems
        );
    }

    for tick in 0..30 {
        let input = input_for_tick(tick);
        serial.step(input.clone()).unwrap();
        parallel.step(input).unwrap();
        assert_eq!(
            serial.state_hash().unwrap(),
            parallel.state_hash().unwrap(),
            "State hash diverged at tick {tick}"
        );
        if tick == 14 {
            let cp_s = serial.checkpoint().unwrap();
            let cp_p = parallel.checkpoint().unwrap();
            assert_eq!(cp_s.checksum, cp_p.checksum);
            assert_eq!(cp_s, cp_p);

            let mut restored_s = build_engine(scene.clone(), false, false);
            let mut restored_p = build_engine(scene.clone(), true, false);
            restored_s.restore(cp_s).unwrap();
            restored_p.restore(cp_p).unwrap();
            let next_input = input_for_tick(15);
            restored_s.step(next_input.clone()).unwrap();
            restored_p.step(next_input).unwrap();
            assert_eq!(
                restored_s.state_hash().unwrap(),
                restored_p.state_hash().unwrap()
            );
        }
    }

    let final_s = serial.checkpoint().unwrap();
    let final_p = parallel.checkpoint().unwrap();
    assert_eq!(final_s.checksum, final_p.checksum);
    assert_eq!(serial.snapshot().unwrap(), parallel.snapshot().unwrap());
    eprintln!(
        "MULTI_SUBSYSTEM_HASH: state_hash={} checkpoint_checksum={}",
        parallel.state_hash().unwrap(),
        final_p.checksum
    );
}

#[test]
#[ignore = "Release benchmark: run with cargo test --release -- --ignored --nocapture"]
fn bench_multi_subsystem_parallel_waves() {
    let scene = build_multi_subsystem_scene(12);
    let warmup = 20usize;
    let measured = 120usize;

    let run = |parallel: bool| -> (
        f64,
        String,
        String,
        engine_core::system_access::ParallelWaveStats,
    ) {
        let mut engine = build_engine(scene.clone(), parallel, true);
        for tick in 0..warmup {
            engine.step(input_for_tick(tick)).unwrap();
        }
        let mut times_us = Vec::with_capacity(measured);
        for i in 0..measured {
            let t0 = Instant::now();
            engine.step(input_for_tick(warmup + i)).unwrap();
            times_us.push(t0.elapsed().as_secs_f64() * 1_000.0);
        }
        times_us.sort_by(|a, b| a.total_cmp(b));
        let median_ms = times_us[times_us.len() / 2];
        let hash = engine.state_hash().unwrap();
        let cp = engine.checkpoint().unwrap();
        let stats = engine.parallel_wave_stats();
        (median_ms, hash, cp.checksum, stats)
    };

    let engine_plan = build_engine(scene.clone(), true, true);
    let summary = engine_plan.tick_stage_summary();
    eprintln!(
        "BENCH_PLAN: workers={} total_systems={} total_waves={} parallel_waves={} parallel_systems={} max_wave_width={}",
        engine_model::parallel::worker_count(),
        summary.total_systems,
        summary.total_waves,
        summary.parallel_waves,
        summary.parallel_systems,
        summary.max_wave_width,
    );
    for (idx, wave) in summary.waves.iter().enumerate() {
        eprintln!(
            "  wave[{idx}] (len={}): {:?}",
            wave.systems.len(),
            wave.systems
        );
    }

    let (serial_ms, serial_hash, serial_cp, _) = run(false);
    let (parallel_ms, parallel_hash, parallel_cp, stats) = run(true);
    assert_eq!(serial_hash, parallel_hash, "state_hash mismatch");
    assert_eq!(serial_cp, parallel_cp, "checkpoint checksum mismatch");
    eprintln!(
        "BENCH_RESULT: serial_median_ms={serial_ms:.4} parallel_median_ms={parallel_ms:.4} speedup={:.2}x stats={stats:?} hash={parallel_hash} cp={parallel_cp}",
        serial_ms / parallel_ms
    );
}

#[test]
#[ignore = "Release benchmark: run with cargo test --release -- --ignored --nocapture"]
fn bench_dormant_wave_overhead() {
    // Minimal scene where only 1 parallel system (camera_shake3d) is active and all others are dormant.
    let scene = Scene {
        schema_version: 1,
        id: uuid(99, 0),
        label: "Dormant parallel wave benchmark".into(),
        entities: BTreeMap::from([(
            uuid(99, 1),
            EntityDef {
                label: "Shake3d only".into(),
                parent: None,
                components: BTreeMap::from([
                    ("engine.transform3d@1".into(), json!(Transform::default())),
                    (
                        CAMERA_SHAKE3D.into(),
                        json!({
                            "trauma": 0.9,
                            "decay": 0.05,
                            "max_offset": [0.2, 0.2, 0.2],
                            "max_angle": 0.02,
                            "frequency": 20.0,
                            "seed": 5,
                            "active": true
                        }),
                    ),
                ]),
            },
        )]),
    };
    let mut engine = build_engine(scene, true, true);
    for _ in 0..50 {
        engine.step(InputState::default()).unwrap();
    }
    let mut times_ms = Vec::with_capacity(500);
    for _ in 0..500 {
        let t0 = Instant::now();
        engine.step(InputState::default()).unwrap();
        times_ms.push(t0.elapsed().as_secs_f64() * 1_000.0);
    }
    times_ms.sort_by(|a, b| a.total_cmp(b));
    let median_ms = times_ms[times_ms.len() / 2];
    let stats = engine.parallel_wave_stats();
    assert_eq!(
        stats.parallel_waves_run, 0,
        "Dormant systems must not wake worker pool when <= 1 active system remains"
    );
    assert_eq!(stats.systems_run_in_parallel, 0);
    eprintln!(
        "DORMANT_BENCH: median_ms={median_ms:.4} stats={stats:?} hash={}",
        engine.state_hash().unwrap()
    );
}
