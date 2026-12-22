//! Integration tests verifying that built-in engine systems form live parallel ECS waves
//! and produce bit-for-bit identical snapshots and checkpoints in serial vs parallel modes.
use engine_core::{EngineBuilder, InputState, Transform};
use engine_features::{
    AUDIO_MIXER, AUDIO_SOURCE, AudioPlugin, CAMERA_SHAKE2D, CAMERA_SHAKE3D, FeaturesPlugin,
    LevelMap, MORPH_ANIMATION, level_map_components,
};
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;

const HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn multi_system_scene() -> Scene {
    let mut entities = BTreeMap::new();
    entities.insert(
        "f1000000-0000-4000-8000-000000000001".into(),
        EntityDef {
            label: "Audio source".into(),
            parent: None,
            components: BTreeMap::from([(
                AUDIO_SOURCE.into(),
                json!({
                    "asset": HASH,
                    "gain": 0.8,
                    "looped": true,
                    "autoplay": true,
                    "duration_ticks": 10
                }),
            )]),
        },
    );
    entities.insert(
        "f1000000-0000-4000-8000-000000000002".into(),
        EntityDef {
            label: "Audio mixer".into(),
            parent: None,
            components: BTreeMap::from([(
                AUDIO_MIXER.into(),
                json!({
                    "seed": 7,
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
    entities.insert(
        "f1000000-0000-4000-8000-000000000003".into(),
        EntityDef {
            label: "Camera 2D shake".into(),
            parent: None,
            components: BTreeMap::from([
                ("engine.transform3d@1".into(), json!(Transform::default())),
                (
                    "engine.camera2d@1".into(),
                    json!({
                        "height": 10.0,
                        "offset": [0.0, 0.0]
                    }),
                ),
                (
                    CAMERA_SHAKE2D.into(),
                    json!({
                        "trauma": 0.75,
                        "decay": 0.5,
                        "max_offset": [0.4, 0.3],
                        "frequency": 18.0,
                        "seed": 11,
                        "active": true
                    }),
                ),
            ]),
        },
    );
    entities.insert(
        "f1000000-0000-4000-8000-000000000004".into(),
        EntityDef {
            label: "Camera 3D shake".into(),
            parent: None,
            components: BTreeMap::from([
                ("engine.transform3d@1".into(), json!(Transform::default())),
                (
                    CAMERA_SHAKE3D.into(),
                    json!({
                        "trauma": 0.8,
                        "decay": 0.6,
                        "max_offset": [0.2, 0.15, 0.1],
                        "max_angle": 0.02,
                        "frequency": 20.0,
                        "seed": 29,
                        "active": true
                    }),
                ),
            ]),
        },
    );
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
        "size": [2, 2],
        "cell_size": [1.0, 1.0],
        "cells": ["water", "stone", "water", null]
    }))
    .unwrap();
    let mut map_components = level_map_components(&map_source).unwrap();
    map_components.insert("engine.transform3d@1".into(), json!(Transform::default()));
    entities.insert(
        "f1000000-0000-4000-8000-000000000005".into(),
        EntityDef {
            label: "Animated tilemap".into(),
            parent: None,
            components: map_components,
        },
    );
    entities.insert(
        "f1000000-0000-4000-8000-000000000006".into(),
        EntityDef {
            label: "Morph mesh".into(),
            parent: None,
            components: BTreeMap::from([
                ("engine.transform3d@1".into(), json!(Transform::default())),
                (
                    "engine.mesh@1".into(),
                    json!({
                        "asset": HASH,
                        "node_index": 0
                    }),
                ),
                (
                    engine_core::MORPH_WEIGHTS.into(),
                    json!({ "weights": [0.0, 0.0] }),
                ),
                (
                    MORPH_ANIMATION.into(),
                    json!({
                        "rest_weights": [0.0, 0.0],
                        "autoplay": "blink",
                        "clips": {
                            "blink": {
                                "duration_ticks": 12,
                                "looped": true,
                                "keys": [
                                    { "tick": 0, "value": [0.0, 0.0] },
                                    { "tick": 6, "value": [1.0, 0.5] },
                                    { "tick": 12, "value": [0.0, 0.0] }
                                ]
                            }
                        }
                    }),
                ),
            ]),
        },
    );
    Scene {
        schema_version: 1,
        id: "f1000000-0000-4000-8000-000000000000".into(),
        label: "Built-in parallel ECS wave parity".into(),
        entities,
    }
}

#[test]
fn builtin_features_plugin_executes_live_parallel_waves_bit_identically() {
    let scene = multi_system_scene();
    let build = |parallel: bool| {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        builder.set_parallel_systems(parallel);
        builder.build(scene.clone(), 42).unwrap()
    };

    let mut serial = build(false);
    let mut parallel = build(true);

    let summary = parallel.tick_stage_summary();
    assert!(
        summary.parallel_waves >= 4,
        "Expected at least 4 multi-system parallel waves in FeaturesPlugin, got {summary:?}"
    );
    assert!(
        summary.parallel_systems >= 12,
        "Expected at least 12 built-in systems in multi-system parallel waves, got {summary:?}"
    );
    assert!(
        summary.max_wave_width >= 5,
        "Expected at least one 5-wide parallel wave (background + camera_shake2d + camera_shake3d + morph_animation + paths), got {summary:?}"
    );
    assert!(
        summary.waves.iter().any(|w| {
            w.systems.contains(&"features.audio".to_string())
                && w.systems.contains(&"features.audio_mixer".to_string())
        }),
        "Expected features.audio and features.audio_mixer in the same parallel wave: {:?}",
        summary.waves
    );
    assert!(
        summary.waves.iter().any(|w| {
            w.systems.contains(&"background.update".to_string())
                && w.systems.contains(&"features.camera_shake2d".to_string())
                && w.systems.contains(&"features.camera_shake3d".to_string())
                && w.systems.contains(&"features.morph_animation".to_string())
                && w.systems.contains(&"features.paths".to_string())
        }),
        "Expected background + camera_shake2d + camera_shake3d + morph_animation + paths in one 5-wide wave: {:?}",
        summary.waves
    );
    assert!(
        summary.waves.iter().any(|w| {
            w.systems.contains(&"features.motion_warp".to_string())
                && w.systems.contains(&"features.sprite_animation".to_string())
                && w.systems.contains(&"features.tile_animation".to_string())
        }),
        "Expected motion_warp + sprite_animation + tile_animation in one 3-wide wave: {:?}",
        summary.waves
    );
    assert!(
        summary.waves.iter().any(|w| {
            w.systems.contains(&"features.gpu_particles".to_string())
                && w.systems.contains(&"features.trails".to_string())
        }),
        "Expected gpu_particles + trails in one parallel wave: {:?}",
        summary.waves
    );

    for tick in 0..30 {
        serial.step(InputState::default()).unwrap();
        parallel.step(InputState::default()).unwrap();
        assert_eq!(
            serial.state_hash().unwrap(),
            parallel.state_hash().unwrap(),
            "State hash diverged at tick {tick}"
        );
        if tick == 14 {
            assert_eq!(serial.snapshot().unwrap(), parallel.snapshot().unwrap());
            let cp = parallel.checkpoint().unwrap();
            let mut restored = build(true);
            restored.restore(cp).unwrap();
            restored.step(InputState::default()).unwrap();
            let serial_cp = serial.checkpoint().unwrap();
            let mut s_restored = build(false);
            s_restored.restore(serial_cp).unwrap();
            s_restored.step(InputState::default()).unwrap();
            assert_eq!(
                s_restored.state_hash().unwrap(),
                restored.state_hash().unwrap()
            );
        }
    }

    assert_eq!(serial.snapshot().unwrap(), parallel.snapshot().unwrap());

    if engine_model::parallel::worker_count() > 1 {
        let stats = parallel.parallel_wave_stats();
        assert!(
            stats.parallel_waves_run >= 2,
            "Expected >=2 live parallel waves executed on multi-core host, got {stats:?}"
        );
        assert!(
            stats.systems_run_in_parallel >= 5,
            "Expected >=5 built-in systems run in parallel waves, got {stats:?}"
        );
    }
}

#[test]
fn standalone_audio_plugin_runs_two_wide_parallel_wave_with_serial_parity() {
    let scene = Scene {
        schema_version: 1,
        id: "f2000000-0000-4000-8000-000000000000".into(),
        label: "AudioPlugin parallel wave".into(),
        entities: BTreeMap::from([
            (
                "f2000000-0000-4000-8000-000000000001".into(),
                EntityDef {
                    label: "Source".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        AUDIO_SOURCE.into(),
                        json!({
                            "asset": HASH,
                            "gain": 0.9,
                            "looped": true,
                            "autoplay": true,
                            "duration_ticks": 6
                        }),
                    )]),
                },
            ),
            (
                "f2000000-0000-4000-8000-000000000002".into(),
                EntityDef {
                    label: "Mixer".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        AUDIO_MIXER.into(),
                        json!({
                            "seed": 3,
                            "buses": { "master": { "gain": 1.0 } },
                            "cues": {
                                "beep": {
                                    "bus": "master",
                                    "variants": [{ "asset": HASH, "duration_ticks": 5 }]
                                }
                            }
                        }),
                    )]),
                },
            ),
        ]),
    };

    let build = |parallel: bool| {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(AudioPlugin).unwrap();
        builder.set_parallel_systems(parallel);
        builder.build(scene.clone(), 9).unwrap()
    };

    let mut serial = build(false);
    let mut parallel = build(true);
    let summary = parallel.tick_stage_summary();
    assert_eq!(summary.total_systems, 2);
    assert_eq!(summary.parallel_waves, 1);
    assert_eq!(summary.max_wave_width, 2);

    for _ in 0..20 {
        serial.step(InputState::default()).unwrap();
        parallel.step(InputState::default()).unwrap();
        assert_eq!(serial.state_hash().unwrap(), parallel.state_hash().unwrap());
    }
    assert_eq!(serial.snapshot().unwrap(), parallel.snapshot().unwrap());
}
