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
        summary.parallel_waves >= 6,
        "Expected at least 6 multi-system parallel waves in FeaturesPlugin, got {summary:?}"
    );
    assert!(
        summary.parallel_systems >= 17,
        "Expected at least 17 built-in systems in multi-system parallel waves, got {summary:?}"
    );
    assert!(
        summary.max_wave_width >= 6,
        "Expected at least one 6-wide parallel wave (background + camera_shake2d + camera_shake3d + morph_animation + paths + ui_locale), got {summary:?}"
    );
    assert!(
        summary.waves.iter().any(|w| {
            w.systems.contains(&"features.ui_drag".to_string())
                && w.systems.contains(&"features.ui_widgets".to_string())
        }),
        "Expected ui_drag + ui_widgets in one parallel wave: {:?}",
        summary.waves
    );
    assert!(
        summary.waves.iter().any(|w| {
            w.systems
                .contains(&"features.animation_machine".to_string())
                && w.systems.contains(&"features.tile_animation".to_string())
        }),
        "Expected animation_machine + tile_animation in one parallel wave: {:?}",
        summary.waves
    );
    assert!(
        summary.waves.iter().any(|w| {
            w.systems.contains(&"features.animation".to_string())
                && w.systems.contains(&"features.audio".to_string())
                && w.systems.contains(&"features.audio_mixer".to_string())
        }),
        "Expected animation + audio + audio_mixer in one 3-wide parallel wave: {:?}",
        summary.waves
    );
    assert!(
        summary.waves.iter().any(|w| {
            w.systems.contains(&"background.update".to_string())
                && w.systems.contains(&"features.camera_shake2d".to_string())
                && w.systems.contains(&"features.camera_shake3d".to_string())
                && w.systems.contains(&"features.morph_animation".to_string())
                && w.systems.contains(&"features.paths".to_string())
                && w.systems.contains(&"features.ui_locale".to_string())
        }),
        "Expected background + camera_shake2d + camera_shake3d + morph_animation + paths + ui_locale in one 6-wide wave: {:?}",
        summary.waves
    );
    assert!(
        summary.waves.iter().any(|w| {
            w.systems.contains(&"features.motion_warp".to_string())
                && w.systems.contains(&"features.sprite_animation".to_string())
        }),
        "Expected motion_warp + sprite_animation in one parallel wave: {:?}",
        summary.waves
    );
    assert!(
        summary.waves.iter().any(|w| {
            w.systems.contains(&"features.particles".to_string())
                && w.systems.contains(&"features.trails".to_string())
        }),
        "Expected particles + trails in one parallel wave: {:?}",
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

#[test]
fn standalone_ui_plugin_runs_three_wide_parallel_wave_with_serial_parity() {
    use engine_features::{
        UI, UI_DRAG_CHANNEL, UI_DRAG_SOURCE, UI_DROP_TARGET, UI_LOCALE, UI_LOCALIZED, UI_WIDGET,
        UiDragEvent, UiDragEventKind, UiDragPayload, UiEdit, UiLocaleEdit, UiPlugin, UiValue,
        ui_edit_message, ui_locale_message,
    };

    const LOCALE_ID: &str = "f3000000-0000-4000-8000-000000000001";
    const LABEL_ID: &str = "f3000000-0000-4000-8000-000000000002";
    const WIDGET_ID: &str = "f3000000-0000-4000-8000-000000000003";
    const DRAG_SRC: &str = "f3000000-0000-4000-8000-000000000004";
    const DROP_DST: &str = "f3000000-0000-4000-8000-000000000005";

    let scene = Scene {
        schema_version: 1,
        id: "f3000000-0000-4000-8000-000000000000".into(),
        label: "UiPlugin 3-wide parallel wave".into(),
        entities: BTreeMap::from([
            (
                LOCALE_ID.into(),
                EntityDef {
                    label: "Locale".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        UI_LOCALE.into(),
                        json!({
                            "initial": "en",
                            "fallbacks": ["en"],
                            "dictionaries": {
                                "en": { "title": "Inventory" },
                                "es": { "title": "Inventario" }
                            }
                        }),
                    )]),
                },
            ),
            (
                LABEL_ID.into(),
                EntityDef {
                    label: "Title".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            UI.into(),
                            json!({ "rect": [0.0, 0.0, 200.0, 32.0], "text": "Title" }),
                        ),
                        (
                            UI_LOCALIZED.into(),
                            json!({ "catalog": LOCALE_ID, "key": "title" }),
                        ),
                    ]),
                },
            ),
            (
                WIDGET_ID.into(),
                EntityDef {
                    label: "Volume slider".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            UI.into(),
                            json!({ "rect": [0.0, 40.0, 200.0, 32.0], "text": "Volume" }),
                        ),
                        (
                            UI_WIDGET.into(),
                            json!({
                                "control": { "kind": "toggle", "initial": false }
                            }),
                        ),
                    ]),
                },
            ),
            (
                DRAG_SRC.into(),
                EntityDef {
                    label: "Item".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            UI.into(),
                            json!({ "rect": [0.0, 80.0, 64.0, 64.0], "text": "Potion" }),
                        ),
                        (
                            UI_DRAG_SOURCE.into(),
                            json!({ "payload": { "kind": "item", "value": "potion" } }),
                        ),
                    ]),
                },
            ),
            (
                DROP_DST.into(),
                EntityDef {
                    label: "Slot".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            UI.into(),
                            json!({ "rect": [80.0, 80.0, 64.0, 64.0], "text": "Slot" }),
                        ),
                        (UI_DROP_TARGET.into(), json!({ "accepts": ["item"] })),
                    ]),
                },
            ),
        ]),
    };

    let build = |parallel: bool| {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(UiPlugin).unwrap();
        builder.set_parallel_systems(parallel);
        builder.build(scene.clone(), 13).unwrap()
    };

    let mut serial = build(false);
    let mut parallel = build(true);
    let summary = parallel.tick_stage_summary();
    assert_eq!(summary.total_systems, 4);
    assert_eq!(summary.total_waves, 2);
    assert_eq!(summary.parallel_waves, 1);
    assert_eq!(summary.parallel_systems, 3);
    assert_eq!(summary.max_wave_width, 3);

    let src_gen = parallel
        .world()
        .entity_lifetime(DRAG_SRC)
        .unwrap()
        .generation;
    let dst_gen = parallel
        .world()
        .entity_lifetime(DROP_DST)
        .unwrap()
        .generation;

    for tick in 0..10 {
        let mut input = InputState::default();
        if tick == 2 {
            input.messages.push(
                ui_locale_message(
                    LOCALE_ID,
                    UiLocaleEdit {
                        expected_revision: 0,
                        selected: "es".into(),
                    },
                )
                .unwrap(),
            );
            input.messages.push(
                ui_edit_message(
                    WIDGET_ID,
                    UiEdit {
                        expected_revision: 0,
                        value: UiValue::Toggle(true),
                    },
                )
                .unwrap(),
            );
            input.messages.push(engine_core::InputMessage {
                channel: UI_DRAG_CHANNEL.into(),
                entity: DRAG_SRC.into(),
                payload: serde_json::to_value(UiDragEvent {
                    kind: UiDragEventKind::Drop,
                    source: DRAG_SRC.into(),
                    source_generation: src_gen,
                    expected_revision: 0,
                    payload: UiDragPayload {
                        kind: "item".into(),
                        value: "potion".into(),
                    },
                    item: None,
                    target: Some(DROP_DST.into()),
                    target_generation: Some(dst_gen),
                    destination: None,
                    point: [100.0, 100.0],
                })
                .unwrap(),
            });
        }
        serial.step(input.clone()).unwrap();
        parallel.step(input).unwrap();
        assert_eq!(
            serial.state_hash().unwrap(),
            parallel.state_hash().unwrap(),
            "UiPlugin hash diverged at tick {tick}"
        );
    }
    assert_eq!(serial.checkpoint().unwrap(), parallel.checkpoint().unwrap());
    if engine_model::parallel::worker_count() > 1 {
        let stats = parallel.parallel_wave_stats();
        assert_eq!(stats.parallel_waves_run, 1);
        assert_eq!(stats.systems_run_in_parallel, 3);
    }
}

fn rich_uuid(group: u16, idx: usize) -> String {
    format!("e{group:03}0000-0000-4000-8000-{idx:012}")
}

fn build_rich_multi_subsystem_scene(scale: usize) -> Scene {
    use engine_features::{
        ANIMATION, ANIMATION_BLEND_GRAPH, ANIMATION_MACHINE, ANIMATION_PARAMETERS, AUDIO_LISTENER,
        AUDIO_ROOM, FOLLOW_CAMERA, JOINT, PATH_FOLLOWER, RIG, ROOT_MOTION, SPATIAL_PATH,
        SPRITE_ANIMATION, TRAIL_EMITTER, TWO_BONE_IK, UI, UI_DRAG_SOURCE, UI_DROP_TARGET,
        UI_LOCALE, UI_LOCALIZED, UI_WIDGET,
    };
    use engine_model::gpu_particles::GPU_PARTICLE_EMITTER;

    let mut entities = BTreeMap::new();

    // 1. Spatial paths + followers (paths wave)
    let path_id = rich_uuid(1, 0);
    entities.insert(
        path_id.clone(),
        EntityDef {
            label: "Patrol path".into(),
            parent: None,
            components: BTreeMap::from([
                ("engine.transform3d@1".into(), json!(Transform::default())),
                (
                    SPATIAL_PATH.into(),
                    json!({
                        "points": [
                            { "position": [0.0, 0.0, 0.0], "incoming": [0.0, 0.0, 0.0], "outgoing": [1.0, 0.0, 0.0] },
                            { "position": [6.0, 0.0, 4.0], "incoming": [-1.0, 0.0, 0.0], "outgoing": [1.0, 0.0, 0.0] },
                            { "position": [12.0, 0.0, 0.0], "incoming": [-1.0, 0.0, 0.0], "outgoing": [0.0, 0.0, 0.0] }
                        ],
                        "closed": true
                    }),
                ),
            ]),
        },
    );
    for i in 0..(2 * scale) {
        entities.insert(
            rich_uuid(1, 1 + i),
            EntityDef {
                label: format!("Follower {i}"),
                parent: None,
                components: BTreeMap::from([
                    ("engine.transform3d@1".into(), json!(Transform::default())),
                    (
                        PATH_FOLLOWER.into(),
                        json!({
                            "path": path_id,
                            "speed": 2.0 + (i % 3) as f32 * 0.5,
                            "mode": "loop",
                            "autoplay": true
                        }),
                    ),
                ]),
            },
        );
    }

    // 2. Audio sources + mixer + listener + room
    entities.insert(
        rich_uuid(2, 0),
        EntityDef {
            label: "Audio listener".into(),
            parent: None,
            components: BTreeMap::from([
                ("engine.transform3d@1".into(), json!(Transform::default())),
                (AUDIO_LISTENER.into(), json!({})),
            ]),
        },
    );
    entities.insert(
        rich_uuid(2, 1),
        EntityDef {
            label: "Hallway room".into(),
            parent: None,
            components: BTreeMap::from([
                ("engine.transform3d@1".into(), json!(Transform::default())),
                (
                    AUDIO_ROOM.into(),
                    json!({
                        "size": [10.0, 4.0, 10.0],
                        "absorption": [0.4, 0.4, 0.4, 0.4, 0.4, 0.4],
                        "wet": 0.6,
                        "priority": 1
                    }),
                ),
            ]),
        },
    );
    for i in 0..(2 * scale) {
        entities.insert(
            rich_uuid(2, 10 + i),
            EntityDef {
                label: format!("Audio source {i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [i as f32, 0.0, 0.0],
                            ..Default::default()
                        }),
                    ),
                    (
                        AUDIO_SOURCE.into(),
                        json!({
                            "asset": HASH,
                            "gain": 0.75,
                            "looped": true,
                            "autoplay": true,
                            "spatial": true,
                            "duration_ticks": 12
                        }),
                    ),
                ]),
            },
        );
    }
    entities.insert(
        rich_uuid(2, 500),
        EntityDef {
            label: "Master mixer".into(),
            parent: None,
            components: BTreeMap::from([(
                AUDIO_MIXER.into(),
                json!({
                    "seed": 19,
                    "buses": { "master": { "gain": 1.0 } },
                    "cues": {
                        "step": {
                            "bus": "master",
                            "variants": [{ "asset": HASH, "duration_ticks": 10 }]
                        }
                    }
                }),
            )]),
        },
    );

    // 3. UI locale + widgets + drag/drop (3-wide UI wave!)
    let locale_id = rich_uuid(3, 0);
    entities.insert(
        locale_id.clone(),
        EntityDef {
            label: "Locale".into(),
            parent: None,
            components: BTreeMap::from([(
                UI_LOCALE.into(),
                json!({
                    "initial": "en",
                    "fallbacks": ["en"],
                    "dictionaries": {
                        "en": { "hud": "Ready" },
                        "es": { "hud": "Listo" }
                    }
                }),
            )]),
        },
    );
    entities.insert(
        rich_uuid(3, 1),
        EntityDef {
            label: "HUD status".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    UI.into(),
                    json!({ "rect": [0.0, 0.0, 160.0, 28.0], "text": "Ready" }),
                ),
                (
                    UI_LOCALIZED.into(),
                    json!({ "catalog": locale_id, "key": "hud" }),
                ),
            ]),
        },
    );
    entities.insert(
        rich_uuid(3, 2),
        EntityDef {
            label: "HUD toggle".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    UI.into(),
                    json!({ "rect": [0.0, 32.0, 160.0, 28.0], "text": "Mute" }),
                ),
                (
                    UI_WIDGET.into(),
                    json!({ "control": { "kind": "toggle", "initial": false } }),
                ),
            ]),
        },
    );
    entities.insert(
        rich_uuid(3, 3),
        EntityDef {
            label: "Drag card".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    UI.into(),
                    json!({ "rect": [0.0, 64.0, 64.0, 64.0], "text": "Card" }),
                ),
                (
                    UI_DRAG_SOURCE.into(),
                    json!({ "payload": { "kind": "card", "value": "ace" } }),
                ),
            ]),
        },
    );
    entities.insert(
        rich_uuid(3, 4),
        EntityDef {
            label: "Drop slot".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    UI.into(),
                    json!({ "rect": [80.0, 64.0, 64.0, 64.0], "text": "Slot" }),
                ),
                (UI_DROP_TARGET.into(), json!({ "accepts": ["card"] })),
            ]),
        },
    );

    // 4. Keyframe animation clips
    let mut primary_target = None;
    for i in 0..(2 * scale) {
        let id = rich_uuid(4, i);
        if primary_target.is_none() {
            primary_target = Some(id.clone());
        }
        entities.insert(
            id,
            EntityDef {
                label: format!("Animated mover {i}"),
                parent: None,
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [i as f32 * 1.5, 0.0, 0.0],
                            ..Default::default()
                        }),
                    ),
                    (
                        ANIMATION.into(),
                        json!({
                            "duration_ticks": 20,
                            "looped": true,
                            "autoplay": true,
                            "tracks": [{
                                "property": "translation",
                                "keys": [
                                    { "tick": 0, "value": [i as f32 * 1.5, 0.0, 0.0] },
                                    { "tick": 10, "value": [i as f32 * 1.5, 2.0, 0.0] },
                                    { "tick": 20, "value": [i as f32 * 1.5, 0.0, 0.0] }
                                ]
                            }]
                        }),
                    ),
                    (
                        TRAIL_EMITTER.into(),
                        json!({
                            "capacity": 32,
                            "lifetime_ticks": 12,
                            "min_distance": 0.05,
                            "break_distance": 50.0,
                            "width": [
                                { "time": 0.0, "value": 0.25 },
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

    // 5. Skeletal rigs (standalone Rig + AnimationMachine + TwoBoneIK) & AnimationBlendGraph + RootMotion
    let rig_count = scale.min(6);
    for r in 0..rig_count {
        let rig_id = rich_uuid(5, r * 10);
        let root_j = rich_uuid(5, r * 10 + 1);
        let mid_j = rich_uuid(5, r * 10 + 2);
        let tip_j = rich_uuid(5, r * 10 + 3);
        let ik_target = rich_uuid(5, r * 10 + 4);
        let ik_pole = rich_uuid(5, r * 10 + 5);
        let ik_mod = rich_uuid(5, r * 10 + 6);

        let rig_json = json!({
            "autoplay": if r % 2 == 0 { json!("idle") } else { json!(null) },
            "clips": {
                "idle": {
                    "duration_ticks": 16,
                    "looped": true,
                    "markers": [{ "tick": 8, "name": "mid" }],
                    "tracks": [{
                        "joint": "root",
                        "property": "translation",
                        "keys": [
                            { "tick": 0, "value": [0.0, 0.0, 0.0] },
                            { "tick": 8, "value": [0.0, 0.2, 0.0] },
                            { "tick": 16, "value": [0.0, 0.0, 0.0] }
                        ]
                    }]
                },
                "run": {
                    "duration_ticks": 12,
                    "looped": true,
                    "tracks": [{
                        "joint": "root",
                        "property": "translation",
                        "keys": [
                            { "tick": 0, "value": [0.0, 0.0, 0.0] },
                            { "tick": 12, "value": [0.0, 0.0, 1.2] }
                        ]
                    }]
                }
            }
        });

        let mut rig_comps = BTreeMap::from([
            (
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation: [r as f32 * 3.0, 0.0, -4.0],
                    ..Default::default()
                }),
            ),
            (RIG.into(), rig_json),
        ]);
        if r % 2 == 0 {
            rig_comps.insert(
                ANIMATION_PARAMETERS.into(),
                json!({ "values": { "moving": true } }),
            );
            rig_comps.insert(
                ANIMATION_MACHINE.into(),
                json!({
                    "initial": "idle",
                    "blend_ticks": 4,
                    "states": {
                        "idle": { "clip": "idle" },
                        "run": { "clip": "run" }
                    },
                    "transitions": [{
                        "from": "idle",
                        "to": "run",
                        "priority": 1,
                        "conditions": [{ "parameter": "moving", "op": "eq", "value": true }]
                    }]
                }),
            );
        } else {
            rig_comps.insert(
                ANIMATION_PARAMETERS.into(),
                json!({ "values": { "speed": 0.5 } }),
            );
            rig_comps.insert(
                ANIMATION_BLEND_GRAPH.into(),
                json!({
                    "root": "locomotion",
                    "autoplay": true,
                    "nodes": {
                        "idle": { "kind": "clip", "clip": "idle" },
                        "run": { "kind": "clip", "clip": "run" },
                        "locomotion": {
                            "kind": "blend_1d",
                            "parameter": "speed",
                            "samples": [
                                { "position": 0.0, "node": "idle" },
                                { "position": 1.0, "node": "run" }
                            ]
                        }
                    }
                }),
            );
            rig_comps.insert(
                ROOT_MOTION.into(),
                json!({
                    "source_joint": root_j,
                    "axes": [true, false, true]
                }),
            );
        }

        entities.insert(
            rig_id.clone(),
            EntityDef {
                label: format!("Rig {r}"),
                parent: None,
                components: rig_comps,
            },
        );
        entities.insert(
            root_j.clone(),
            EntityDef {
                label: format!("Rig {r} root"),
                parent: Some(rig_id.clone()),
                components: BTreeMap::from([
                    ("engine.transform3d@1".into(), json!(Transform::default())),
                    (
                        JOINT.into(),
                        json!({ "rig": rig_id, "name": "root", "rest": Transform::default() }),
                    ),
                ]),
            },
        );
        let mid_rest = Transform {
            translation: [0.0, 1.0, 0.0],
            ..Default::default()
        };
        entities.insert(
            mid_j.clone(),
            EntityDef {
                label: format!("Rig {r} mid"),
                parent: Some(root_j.clone()),
                components: BTreeMap::from([
                    ("engine.transform3d@1".into(), json!(mid_rest)),
                    (
                        JOINT.into(),
                        json!({ "rig": rig_id, "name": "mid", "rest": mid_rest }),
                    ),
                ]),
            },
        );
        let tip_rest = Transform {
            translation: [0.0, 1.0, 0.0],
            ..Default::default()
        };
        entities.insert(
            tip_j.clone(),
            EntityDef {
                label: format!("Rig {r} tip"),
                parent: Some(mid_j.clone()),
                components: BTreeMap::from([
                    ("engine.transform3d@1".into(), json!(tip_rest)),
                    (
                        JOINT.into(),
                        json!({ "rig": rig_id, "name": "tip", "rest": tip_rest }),
                    ),
                ]),
            },
        );
        if r == 0 {
            entities.insert(
                ik_target.clone(),
                EntityDef {
                    label: "IK target".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [0.4, 1.5, -3.5],
                            ..Default::default()
                        }),
                    )]),
                },
            );
            entities.insert(
                ik_pole.clone(),
                EntityDef {
                    label: "IK pole".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [0.0, 1.0, -2.0],
                            ..Default::default()
                        }),
                    )]),
                },
            );
            entities.insert(
                ik_mod,
                EntityDef {
                    label: "IK modifier".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        TWO_BONE_IK.into(),
                        json!({
                            "rig": rig_id,
                            "root_joint": root_j,
                            "middle_joint": mid_j,
                            "tip_joint": tip_j,
                            "target": ik_target,
                            "pole": ik_pole,
                            "weight": 0.85,
                            "enabled": true
                        }),
                    )]),
                },
            );
        }
    }

    // 6. Morph animations + sprite animations + animated tilemap + GPU particles + camera + shakes
    for i in 0..scale {
        entities.insert(
            rich_uuid(6, i),
            EntityDef {
                label: format!("Morph {i}"),
                parent: None,
                components: BTreeMap::from([
                    ("engine.transform3d@1".into(), json!(Transform::default())),
                    (
                        "engine.mesh@1".into(),
                        json!({ "asset": HASH, "node_index": 0 }),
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
                                        { "tick": 6, "value": [1.0, 0.4] },
                                        { "tick": 12, "value": [0.0, 0.0] }
                                    ]
                                }
                            }
                        }),
                    ),
                ]),
            },
        );
        entities.insert(
            rich_uuid(7, i),
            EntityDef {
                label: format!("Sprite {i}"),
                parent: None,
                components: BTreeMap::from([
                    ("engine.transform3d@1".into(), json!(Transform::default())),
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
                                "walk": {
                                    "looped": true,
                                    "frames": [
                                        { "frame": "f0", "duration_ticks": 3 },
                                        { "frame": "f1", "duration_ticks": 3 }
                                    ]
                                }
                            },
                            "initial_clip": "walk",
                            "autoplay": true
                        }),
                    ),
                ]),
            },
        );
        entities.insert(
            rich_uuid(8, i),
            EntityDef {
                label: format!("GPU particles {i}"),
                parent: None,
                components: BTreeMap::from([
                    ("engine.transform3d@1".into(), json!(Transform::default())),
                    (
                        GPU_PARTICLE_EMITTER.into(),
                        json!(engine_model::gpu_particles::GpuParticleEmitter {
                            billboard: None,
                            shape: Default::default(),
                            velocity_shape: Default::default(),
                            count: 256,
                            lifetime_ticks: 20,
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

    let map_source: LevelMap = serde_json::from_value(json!({
        "tileset": {
            "texture": HASH,
            "atlas_columns": 4,
            "atlas_rows": 1,
            "tiles": { "water": { "frame": 0 }, "stone": { "frame": 2 } },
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
        rich_uuid(9, 0),
        EntityDef {
            label: "Tilemap".into(),
            parent: None,
            components: map_components,
        },
    );

    entities.insert(
        rich_uuid(10, 1),
        EntityDef {
            label: "Cam3D".into(),
            parent: None,
            components: BTreeMap::from([
                ("engine.transform3d@1".into(), json!(Transform::default())),
                (
                    FOLLOW_CAMERA.into(),
                    json!({
                        "target": primary_target.unwrap(),
                        "offset": [0.0, 1.0, 0.0],
                        "distance": 6.0,
                        "yaw": 0.0,
                        "pitch": 0.2,
                        "enabled": true
                    }),
                ),
                (
                    CAMERA_SHAKE3D.into(),
                    json!({
                        "trauma": 0.75,
                        "decay": 0.25,
                        "max_offset": [0.2, 0.15, 0.1],
                        "max_angle": 0.02,
                        "frequency": 18.0,
                        "seed": 17,
                        "active": true
                    }),
                ),
            ]),
        },
    );

    // PathTransform follower, TransformConstraint target/follower, and Sequence with tracks + cues.
    let seq_target_id = rich_uuid(11, 0);
    entities.insert(
        seq_target_id.clone(),
        EntityDef {
            label: "SequenceTarget".into(),
            parent: None,
            components: BTreeMap::from([
                ("engine.transform3d@1".into(), json!(Transform::default())),
                (
                    "engine.shape@1".into(),
                    json!({
                        "kind": "box",
                        "color": [0.2, 0.4, 0.8]
                    }),
                ),
            ]),
        },
    );
    entities.insert(
        rich_uuid(11, 1),
        EntityDef {
            label: "ActiveSequence".into(),
            parent: None,
            components: BTreeMap::from([
                ("engine.transform3d@1".into(), json!(Transform::default())),
                (
                    engine_features::SEQUENCE.into(),
                    json!({
                        "duration_ticks": 30,
                        "looped": true,
                        "autoplay": true,
                        "tracks": [{
                            "target": { "entity_id": seq_target_id, "property": "shape.color" },
                            "keys": [
                                { "tick": 0, "value": { "type": "vec3", "value": [0.2, 0.4, 0.8] } },
                                { "tick": 15, "value": { "type": "vec3", "value": [0.9, 0.3, 0.2] } },
                                { "tick": 30, "value": { "type": "vec3", "value": [0.2, 0.4, 0.8] } }
                            ]
                        }],
                        "cues": [{
                            "tick": 10,
                            "action": { "kind": "marker", "name": "mid_pulse" }
                        }]
                    }),
                ),
            ]),
        },
    );
    let path_follower_id = rich_uuid(11, 2);
    entities.insert(
        path_follower_id.clone(),
        EntityDef {
            label: "PathTransformFollower".into(),
            parent: None,
            components: BTreeMap::from([
                ("engine.transform3d@1".into(), json!(Transform::default())),
                (
                    engine_features::PATH_FOLLOWER.into(),
                    json!({
                        "path": rich_uuid(1, 0),
                        "speed": 2.0,
                        "mode": "loop",
                        "autoplay": true
                    }),
                ),
                (engine_features::PATH_TRANSFORM.into(), json!({})),
            ]),
        },
    );
    entities.insert(
        rich_uuid(11, 3),
        EntityDef {
            label: "ConstrainedFollower".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: [0.0, 2.0, 0.0],
                        ..Transform::default()
                    }),
                ),
                (
                    engine_features::TRANSFORM_CONSTRAINT.into(),
                    json!({
                        "target": path_follower_id,
                        "enabled": true,
                        "weight": 1.0,
                        "position": {
                            "offset": [0.0, 1.5, 0.0],
                            "damping": { "response_seconds": 0.25, "max_speed": 20.0 }
                        }
                    }),
                ),
            ]),
        },
    );

    Scene {
        schema_version: 1,
        id: rich_uuid(0, 0),
        label: "Rich multi-subsystem parallel parity scene".into(),
        entities,
    }
}

#[test]
fn rich_multi_subsystem_features_parallel_vs_serial_bit_exact_parity() {
    use engine_features::{
        SequenceEasing, SequenceTarget, SequenceValue, TweenRequest, UI_DRAG_CHANNEL, UiDragEvent,
        UiDragEventKind, UiDragPayload, UiEdit, UiLocaleEdit, UiValue, start_tween,
        ui_edit_message, ui_locale_message,
    };

    let scene = build_rich_multi_subsystem_scene(2);
    let build = |parallel: bool| {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        builder.set_parallel_systems(parallel);
        builder.build(scene.clone(), 99).unwrap()
    };

    let mut serial = build(false);
    let mut parallel = build(true);

    let summary = parallel.tick_stage_summary();
    eprintln!(
        "FEATURES_FULL_PLAN: total_systems={} total_waves={} parallel_waves={} parallel_systems={} max_wave_width={}",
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
    assert_eq!(summary.total_systems, 28);
    assert!(summary.parallel_waves >= 6);
    assert!(summary.parallel_systems >= 17);
    assert!(summary.max_wave_width >= 6);
    assert!(summary.total_waves <= 17);

    // Start an identical runtime tween on both engines so `features.tweens` is live too.
    let tween_req = TweenRequest {
        target: SequenceTarget {
            entity_id: rich_uuid(11, 0),
            property: "transform.translation".into(),
            parameter: None,
        },
        end: SequenceValue::Vec3([3.0, 2.0, -1.0]),
        duration_ticks: 40,
        easing: SequenceEasing::EaseOut,
        conflict: Default::default(),
        clock: Default::default(),
        scope: None,
    };
    serial = serial
        .edited_candidate(|w| {
            start_tween(w, tween_req.clone())?;
            Ok(())
        })
        .unwrap();
    parallel = parallel
        .edited_candidate(|w| {
            start_tween(w, tween_req)?;
            Ok(())
        })
        .unwrap();

    let locale_id = rich_uuid(3, 0);
    let widget_id = rich_uuid(3, 2);
    let drag_src = rich_uuid(3, 3);
    let drop_dst = rich_uuid(3, 4);
    let src_gen = parallel
        .world()
        .entity_lifetime(&drag_src)
        .unwrap()
        .generation;
    let dst_gen = parallel
        .world()
        .entity_lifetime(&drop_dst)
        .unwrap()
        .generation;

    for tick in 0..64 {
        let mut input = InputState::default();
        if tick == 4 {
            input.messages.push(
                ui_locale_message(
                    &locale_id,
                    UiLocaleEdit {
                        expected_revision: 0,
                        selected: "es".into(),
                    },
                )
                .unwrap(),
            );
            input.messages.push(
                ui_edit_message(
                    &widget_id,
                    UiEdit {
                        expected_revision: 0,
                        value: UiValue::Toggle(true),
                    },
                )
                .unwrap(),
            );
            input.messages.push(engine_core::InputMessage {
                channel: UI_DRAG_CHANNEL.into(),
                entity: drag_src.clone(),
                payload: serde_json::to_value(UiDragEvent {
                    kind: UiDragEventKind::Drop,
                    source: drag_src.clone(),
                    source_generation: src_gen,
                    expected_revision: 0,
                    payload: UiDragPayload {
                        kind: "card".into(),
                        value: "ace".into(),
                    },
                    item: None,
                    target: Some(drop_dst.clone()),
                    target_generation: Some(dst_gen),
                    destination: None,
                    point: [100.0, 80.0],
                })
                .unwrap(),
            });
        }
        serial.step(input.clone()).unwrap();
        parallel.step(input).unwrap();
        assert_eq!(
            serial.state_hash().unwrap(),
            parallel.state_hash().unwrap(),
            "Rich multi-subsystem state_hash diverged at tick {tick}"
        );
        if tick == 31 {
            let cp_s = serial.checkpoint().unwrap();
            let cp_p = parallel.checkpoint().unwrap();
            assert_eq!(cp_s, cp_p, "Checkpoint diverged at tick {tick}");
            let mut r_s = build(false);
            let mut r_p = build(true);
            r_s.restore(cp_s).unwrap();
            r_p.restore(cp_p).unwrap();
            r_s.step(InputState::default()).unwrap();
            r_p.step(InputState::default()).unwrap();
            assert_eq!(r_s.state_hash().unwrap(), r_p.state_hash().unwrap());
        }
    }
    assert_eq!(serial.checkpoint().unwrap(), parallel.checkpoint().unwrap());
    assert_eq!(serial.snapshot().unwrap(), parallel.snapshot().unwrap());
    if engine_model::parallel::worker_count() > 1 {
        let stats = parallel.parallel_wave_stats();
        assert!(
            stats.parallel_waves_run >= 5,
            "Expected >= 5 live parallel waves run on rich scene, got {stats:?}"
        );
        assert!(
            stats.systems_run_in_parallel >= 13,
            "Expected >= 13 systems run in parallel waves on rich scene, got {stats:?}"
        );
    }
}

#[test]
fn dormant_features_plugin_skips_idle_parallel_systems_with_zero_pool_wakes() {
    let scene = Scene {
        schema_version: 1,
        id: rich_uuid(99, 0),
        label: "Dormant FeaturesPlugin scene".into(),
        entities: BTreeMap::from([(
            rich_uuid(99, 1),
            EntityDef {
                label: "Single shake".into(),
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

    let build = |parallel: bool| {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        builder.set_parallel_systems(parallel);
        builder.build(scene.clone(), 7).unwrap()
    };
    let mut serial = build(false);
    let mut parallel = build(true);
    for _ in 0..10 {
        serial.step(InputState::default()).unwrap();
        parallel.step(InputState::default()).unwrap();
        assert_eq!(serial.state_hash().unwrap(), parallel.state_hash().unwrap());
    }
    let stats = parallel.parallel_wave_stats();
    assert_eq!(
        stats.parallel_waves_run, 0,
        "Dormant scene must incur 0 worker pool wakes, got {stats:?}"
    );
    assert_eq!(stats.systems_run_in_parallel, 0);
}

#[test]
#[ignore = "Release benchmark: run with cargo test --release -- --ignored --nocapture"]
fn bench_expanded_parallel_waves_features() {
    use engine_core::ValidationPolicy;
    use std::time::Instant;

    let scene = build_rich_multi_subsystem_scene(8);
    let build = |parallel: bool| {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        builder.set_parallel_systems(parallel);
        let mut engine = builder.build(scene.clone(), 42).unwrap();
        engine
            .set_validation_policy(ValidationPolicy::Periodic { every: 60 })
            .unwrap();
        engine
    };
    let run = |parallel: bool| {
        let mut engine = build(parallel);
        for _ in 0..20 {
            engine.step(InputState::default()).unwrap();
        }
        let mut times_ms = Vec::with_capacity(120);
        for _ in 0..120 {
            let t0 = Instant::now();
            engine.step(InputState::default()).unwrap();
            times_ms.push(t0.elapsed().as_secs_f64() * 1_000.0);
        }
        times_ms.sort_by(|a, b| a.total_cmp(b));
        (
            times_ms[times_ms.len() / 2],
            engine.state_hash().unwrap(),
            engine.checkpoint().unwrap().checksum,
            engine.parallel_wave_stats(),
        )
    };
    let (s_ms, s_hash, s_cp, _) = run(false);
    let (p_ms, p_hash, p_cp, stats) = run(true);
    assert_eq!(s_hash, p_hash);
    assert_eq!(s_cp, p_cp);
    eprintln!(
        "FEATURES_BENCH_ACTIVE: serial_median_ms={s_ms:.4} parallel_median_ms={p_ms:.4} speedup={:.2}x stats={stats:?} hash={p_hash}",
        s_ms / p_ms
    );

    let dormant_scene = Scene {
        schema_version: 1,
        id: rich_uuid(98, 0),
        label: "Dormant bench".into(),
        entities: BTreeMap::from([(
            rich_uuid(98, 1),
            EntityDef {
                label: "Shake only".into(),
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
    let mut dormant = {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        builder.set_parallel_systems(true);
        let mut engine = builder.build(dormant_scene, 7).unwrap();
        engine
            .set_validation_policy(ValidationPolicy::Periodic { every: 60 })
            .unwrap();
        engine
    };
    for _ in 0..50 {
        dormant.step(InputState::default()).unwrap();
    }
    let mut d_times = Vec::with_capacity(500);
    for _ in 0..500 {
        let t0 = Instant::now();
        dormant.step(InputState::default()).unwrap();
        d_times.push(t0.elapsed().as_secs_f64() * 1_000.0);
    }
    d_times.sort_by(|a, b| a.total_cmp(b));
    let d_stats = dormant.parallel_wave_stats();
    assert_eq!(d_stats.parallel_waves_run, 0);
    assert_eq!(d_stats.systems_run_in_parallel, 0);
    eprintln!(
        "FEATURES_BENCH_DORMANT: median_ms={:.4} stats={d_stats:?}",
        d_times[d_times.len() / 2]
    );
}
