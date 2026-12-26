use engine_core::{Component, EngineBuilder};
use engine_features::{FeaturesTypesPlugin, *};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeSet;

const PAYLOAD: &str = "test.late_payload@1";

#[derive(Component, Clone, Serialize, Deserialize)]
struct Payload {
    value: u32,
}

fn register_payload(builder: &mut EngineBuilder) {
    register_named_payload(builder, PAYLOAD);
}

fn register_named_payload(builder: &mut EngineBuilder, name: &str) {
    builder
        .register_component::<Payload>(name, json!({}), |_| Ok(()))
        .unwrap();
    builder
        .model_registry_mut()
        .enable_runtime_component_validation::<Payload>(name)
        .unwrap();
}

fn builder_with_late_payload() -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesTypesPlugin).unwrap();
    register_payload(&mut builder);
    builder
}

fn omitted(builder: &EngineBuilder, present: &[&str]) -> BTreeSet<String> {
    builder
        .model_registry()
        .runtime_validation_components(&present.iter().copied().collect())
}

#[test]
fn feature_callbacks_pair_only_their_explicit_payload_contract() {
    let builder = builder_with_late_payload();
    assert_eq!(
        omitted(&builder, &[PAYLOAD]),
        BTreeSet::from([PAYLOAD.into()])
    );

    // Unrelated payloads do not become implicit reads through registration order.
    let mut builder = EngineBuilder::new();
    register_payload(&mut builder);
    builder.add_plugin(FeaturesTypesPlugin).unwrap();
    assert_eq!(
        omitted(&builder, &[PAYLOAD]),
        BTreeSet::from([PAYLOAD.into()])
    );

    // The feature-owned tile projection consumes this cross-plugin payload
    // whenever a level map is present, even when registration predates features.
    let mut builder = EngineBuilder::new();
    register_named_payload(&mut builder, "engine.collider2d@1");
    builder.add_plugin(FeaturesTypesPlugin).unwrap();
    assert_eq!(
        omitted(&builder, &["engine.collider2d@1"]),
        BTreeSet::from(["engine.collider2d@1".into()])
    );
    assert!(omitted(&builder, &["engine.collider2d@1", tiles::LEVEL_MAP]).is_empty());
}

#[test]
fn feature_payload_replacing_an_existing_raw_descriptor_is_still_a_read() {
    let mut builder = EngineBuilder::new();
    builder
        .model_registry_mut()
        .register_raw(GRID_MAP, json!({}), |_, _| Vec::new())
        .unwrap();
    builder.add_plugin(FeaturesTypesPlugin).unwrap();
    builder
        .model_registry_mut()
        .enable_runtime_component_validation::<GridMap>(GRID_MAP)
        .unwrap();
    // Both engine.grid.scene@1 and engine.navigation_grid2d.scene@1 read GRID_MAP JSON.
    assert!(!omitted(&builder, &[GRID_MAP, NAVIGATION_GRID2D]).contains(GRID_MAP));
}

#[test]
fn sprite_animation_and_observations_are_withheld_while_catching_scene_errors() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesTypesPlugin).unwrap();
    let withheld = omitted(
        &builder,
        &[
            SPRITE_ANIMATION,
            SPRITE_ANIMATION_STATE,
            ANIMATION_OBSERVATIONS,
        ],
    );
    assert!(withheld.contains(SPRITE_ANIMATION));
    assert!(withheld.contains(SPRITE_ANIMATION_STATE));
    assert!(withheld.contains(ANIMATION_OBSERVATIONS));

    // Verify raw EngineWorld::validate() catches mismatched SpriteAnimationState
    // and missing AnimationObservations producers even while both payloads are withheld.
    let entity_id = "10000000-0000-4000-8000-000000000001";
    let valid_anim = SpriteAnimation {
        frames: std::collections::BTreeMap::from([(
            "idle0".into(),
            SpriteAnimationFrame {
                uv_rect: [0.0, 0.0, 1.0, 1.0],
                pivot: [0.5, 0.5],
                size: None,
                flip_x: false,
                flip_y: false,
            },
        )]),
        clips: std::collections::BTreeMap::from([(
            "idle".into(),
            SpriteAnimationClip {
                frames: vec![SpriteAnimationStep {
                    frame: "idle0".into(),
                    duration_ticks: 4,
                    marker: None,
                }],
                looped: true,
            },
        )]),
        initial_clip: "idle".into(),
        autoplay: true,
    };
    let valid_hash = sprite_animation_source_hash(&valid_anim).unwrap();
    let scene = engine_model::Scene {
        schema_version: 1,
        id: "10000000-0000-4000-8000-000000000000".into(),
        label: "Withheld validation".into(),
        entities: std::collections::BTreeMap::from([(
            entity_id.into(),
            engine_model::EntityDef {
                label: "Actor".into(),
                parent: None,
                components: std::collections::BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(engine_core::Transform::default()),
                    ),
                    (
                        "engine.sprite@1".into(),
                        json!(engine_core::Sprite {
                            texture: "0".repeat(64),
                            ..Default::default()
                        }),
                    ),
                    (SPRITE_ANIMATION.into(), json!(valid_anim)),
                    (
                        SPRITE_ANIMATION_STATE.into(),
                        json!(SpriteAnimationState {
                            source_hash: valid_hash.clone(),
                            clip: "idle".into(),
                            position_ticks: 0,
                            cycles: 0,
                            playing: true,
                            flip_x: false,
                            flip_y: false,
                        }),
                    ),
                ]),
            },
        )]),
    };
    let engine = builder.build(scene, 0).unwrap();
    // Corrupt SpriteAnimationState clip to a non-existent clip on a live candidate.
    let err = engine
        .edited_candidate(|world| {
            world.insert(
                entity_id,
                SpriteAnimationState {
                    source_hash: valid_hash.clone(),
                    clip: "missing_clip".into(),
                    position_ticks: 0,
                    cycles: 0,
                    playing: true,
                    flip_x: false,
                    flip_y: false,
                },
            )
        })
        .err()
        .expect("missing clip must fail live sprite_animation_state check");
    assert!(err.contains("sprite_animation_state"), "{err}");

    // Insert AnimationObservations naming AnimationProducer::Rig without a Rig component.
    let err = engine
        .edited_candidate(|world| {
            world.insert(
                entity_id,
                AnimationObservations {
                    streams: std::collections::BTreeMap::from([(
                        AnimationProducer::Rig,
                        AnimationObservationStream {
                            source_hash: valid_hash.clone(),
                            frames: vec![AnimationObservationFrame {
                                tick: 0,
                                occurrences: vec![],
                            }],
                        },
                    )]),
                },
            )
        })
        .err()
        .expect("missing Rig producer must fail live animation_observations check");
    assert!(err.contains("animation_observations"), "{err}");
}

#[test]
fn dynamic_scene_consumers_and_generated_content_keep_complete_projection() {
    // Built-in Behavior, BehaviorTree, Sequence, ChunkedLevelMap, and TerrainStream
    // validators borrow live components or declare exact narrow reads, so untouched
    // payloads stay withheld from JSON projection.
    let builder = builder_with_late_payload();
    for component in [
        BEHAVIOR,
        BEHAVIOR_STATE,
        BEHAVIOR_TREE,
        BEHAVIOR_TREE_STATE,
        SEQUENCE,
        SEQUENCE_STATE,
        CHUNKED_LEVEL_MAP,
        CHUNK_STREAM_STATE,
        LEVEL_CHUNK,
        terrain::stream::TERRAIN_STREAM,
        terrain::stream::TERRAIN_STREAM_STATE,
        terrain::stream::TERRAIN_CHUNK,
    ] {
        assert_eq!(
            omitted(&builder, &[PAYLOAD, component]),
            BTreeSet::from([PAYLOAD.into()]),
            "{component} with builtin validators should not project untouched payloads"
        );
    }

    // When a user installs a custom BehaviorRegistry capability (whose &Scene callback
    // may inspect arbitrary components), Behavior/BehaviorTree still fall back to
    // complete projection so custom callbacks never see withheld payloads.
    let mut custom_behavior_builder = EngineBuilder::new();
    let mut registry = BehaviorRegistry::builtin();
    registry
        .register_condition(
            BehaviorCapabilityDescriptor {
                name: "test.custom_scene_check".into(),
                version: 1,
                description: "Custom condition".into(),
                arguments: Default::default(),
                required_component: None,
                reads: vec![],
                writes: vec![],
            },
            |_: &serde_json::Value| Ok(()),
            |_, _, _: &serde_json::Value| Ok(()),
            |_, _, _: &serde_json::Value, _| Ok(true),
        )
        .unwrap();
    registry.install(&mut custom_behavior_builder).unwrap();
    custom_behavior_builder
        .add_plugin(FeaturesTypesPlugin)
        .unwrap();
    register_payload(&mut custom_behavior_builder);
    for blocker in [BEHAVIOR, BEHAVIOR_STATE, BEHAVIOR_TREE, BEHAVIOR_TREE_STATE] {
        assert!(
            omitted(&custom_behavior_builder, &[PAYLOAD, blocker]).is_empty(),
            "{blocker} with custom BehaviorRegistry must retain complete projection"
        );
    }
    // Custom behavior capabilities do not block unrelated non-behavior scenes.
    assert_eq!(
        omitted(&custom_behavior_builder, &[PAYLOAD, SEQUENCE]),
        BTreeSet::from([PAYLOAD.into()])
    );
}

#[test]
fn custom_raw_and_context_callbacks_before_or_after_features_stay_opaque() {
    for before_features in [true, false] {
        for context in [true, false] {
            let mut builder = EngineBuilder::new();
            let register = |builder: &mut EngineBuilder| {
                if context {
                    builder
                        .model_registry_mut()
                        .register_context_scene_validator("test.custom.scene@1", |_| Vec::new())
                        .unwrap();
                } else {
                    builder
                        .model_registry_mut()
                        .register_scene_validator("test.custom.scene@1", |_| Vec::new())
                        .unwrap();
                }
            };
            if before_features {
                register(&mut builder);
            }
            builder.add_plugin(FeaturesTypesPlugin).unwrap();
            if !before_features {
                register(&mut builder);
            }
            register_payload(&mut builder);
            assert!(omitted(&builder, &[PAYLOAD]).is_empty());
        }
    }
}

#[test]
fn feature_components_and_resources_stream_identically_in_state_and_fast_hash() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesTypesPlugin).unwrap();
    let entity_a = "10000000-0000-4000-8000-000000000010";
    let entity_b = "10000000-0000-4000-8000-000000000011";
    let valid_anim = SpriteAnimation {
        frames: std::collections::BTreeMap::from([(
            "idle0".into(),
            SpriteAnimationFrame {
                uv_rect: [0.0, 0.0, 1.0, 1.0],
                pivot: [0.5, 0.5],
                size: None,
                flip_x: false,
                flip_y: false,
            },
        )]),
        clips: std::collections::BTreeMap::from([(
            "idle".into(),
            SpriteAnimationClip {
                frames: vec![SpriteAnimationStep {
                    frame: "idle0".into(),
                    duration_ticks: 4,
                    marker: None,
                }],
                looped: true,
            },
        )]),
        initial_clip: "idle".into(),
        autoplay: true,
    };
    let valid_hash = sprite_animation_source_hash(&valid_anim).unwrap();
    let scene = engine_model::Scene {
        schema_version: 1,
        id: "10000000-0000-4000-8000-000000000099".into(),
        label: "FeatureStreamHashParity".into(),
        entities: std::collections::BTreeMap::from([
            (
                entity_a.into(),
                engine_model::EntityDef {
                    label: "AnimatedSprite".into(),
                    parent: None,
                    components: std::collections::BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(engine_core::Transform::default()),
                        ),
                        (
                            "engine.sprite@1".into(),
                            json!(engine_core::Sprite {
                                texture: "a".repeat(64),
                                ..Default::default()
                            }),
                        ),
                        (SPRITE_ANIMATION.into(), json!(valid_anim)),
                        (
                            SPRITE_ANIMATION_STATE.into(),
                            json!(SpriteAnimationState {
                                source_hash: valid_hash,
                                clip: "idle".into(),
                                position_ticks: 1,
                                cycles: 0,
                                playing: true,
                                flip_x: false,
                                flip_y: false,
                            }),
                        ),
                    ]),
                },
            ),
            (
                entity_b.into(),
                engine_model::EntityDef {
                    label: "CamAndUi".into(),
                    parent: None,
                    components: std::collections::BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(engine_core::Transform::default()),
                        ),
                        (
                            "engine.camera2d@1".into(),
                            json!(engine_core::Camera2d {
                                height: 10.0,
                                minimum_width: 0.0,
                                viewport_insets: [0.0; 4],
                                offset: [0.0, 0.0],
                            }),
                        ),
                        (CAMERA_SHAKE2D.into(), json!(CameraShake2d::default())),
                        (UI.into(), json!(UiElement::default())),
                        (
                            UI_STATE.into(),
                            json!(UiState {
                                text: "hello".into(),
                                visible: true,
                            }),
                        ),
                    ]),
                },
            ),
        ]),
    };

    let mut engine = builder.build(scene, 42).unwrap();
    let check = |eng: &engine_core::Engine, tag: &str| {
        let cached = eng.state_hash().unwrap();
        let uncached = eng.state_hash_uncached().unwrap();
        let snap = eng.snapshot().unwrap().state_hash;
        assert_eq!(cached, uncached, "state_hash mismatch at {tag}");
        assert_eq!(cached, snap, "snapshot state_hash mismatch at {tag}");
        let fast = eng.fast_state_hash().unwrap();
        let fast_uncached = eng.fast_state_hash_uncached().unwrap();
        assert_eq!(fast, fast_uncached, "fast_state_hash mismatch at {tag}");
        fast
    };

    let initial_fast = check(&engine, "initial");
    let cp = engine.checkpoint().unwrap();

    // Mutate feature components and verify both state_hash and fast_state_hash track changes.
    let edited = engine
        .edited_candidate(|world| {
            world
                .get_mut::<SpriteAnimationState>(entity_a)
                .unwrap()
                .position_ticks = 3;
            world.get_mut::<CameraShake2d>(entity_b).unwrap().trauma = 0.5;
            world.get_mut::<UiState>(entity_b).unwrap().text = "updated".into();
            Ok(())
        })
        .unwrap();
    let edited_fast = check(&edited, "edited");
    assert_ne!(edited_fast, initial_fast);

    // Step and restore checkpoint.
    engine.step(Default::default()).unwrap();
    let stepped_fast = check(&engine, "stepped");
    assert_ne!(stepped_fast, initial_fast);

    engine.restore(cp).unwrap();
    assert_eq!(check(&engine, "restored"), initial_fast);
}

#[test]
fn rig_shared_clips_and_ui_style_live_validation_and_hash_parity() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    let rig_id = "20000000-0000-4000-8000-000000000001";
    let joint_id = "20000000-0000-4000-8000-000000000002";
    let ui_theme_id = "20000000-0000-4000-8000-000000000003";
    let ui_panel_id = "20000000-0000-4000-8000-000000000004";
    let rig = Rig {
        autoplay: Some("idle".into()),
        clips_asset: None,
        clips: [(
            "idle".into(),
            RigClip {
                duration_ticks: 4,
                looped: true,
                markers: vec![AnimationMarker {
                    name: "beat".into(),
                    tick: 2,
                }],
                tracks: vec![JointTrack {
                    joint: "hips".into(),
                    property: AnimationProperty::Translation,
                    keys: vec![
                        Keyframe {
                            tick: 0,
                            value: vec![0.0, 0.0, 0.0],
                        },
                        Keyframe {
                            tick: 4,
                            value: vec![0.0, 0.5, 0.0],
                        },
                    ],
                }],
            },
        )]
        .into(),
    };
    let scene = engine_model::Scene {
        schema_version: 1,
        id: "20000000-0000-4000-8000-000000000000".into(),
        label: "RigAndUiLiveValidation".into(),
        entities: std::collections::BTreeMap::from([
            (
                rig_id.into(),
                engine_model::EntityDef {
                    label: "Rig".into(),
                    parent: None,
                    components: std::collections::BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(engine_core::Transform::default()),
                        ),
                        (RIG.into(), json!(rig)),
                    ]),
                },
            ),
            (
                joint_id.into(),
                engine_model::EntityDef {
                    label: "Hips".into(),
                    parent: Some(rig_id.into()),
                    components: std::collections::BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(engine_core::Transform::default()),
                        ),
                        (
                            JOINT.into(),
                            json!(Joint {
                                rig: rig_id.into(),
                                name: "hips".into(),
                                rest: engine_core::Transform::default(),
                            }),
                        ),
                    ]),
                },
            ),
            (
                ui_theme_id.into(),
                engine_model::EntityDef {
                    label: "Theme".into(),
                    parent: None,
                    components: std::collections::BTreeMap::from([(
                        UI_THEME.into(),
                        json!({
                            "styles": {
                                "hud": {
                                    "font_size": 16.0,
                                    "normal": { "color": [1.0, 1.0, 1.0, 1.0] }
                                }
                            }
                        }),
                    )]),
                },
            ),
            (
                ui_panel_id.into(),
                engine_model::EntityDef {
                    label: "Panel".into(),
                    parent: None,
                    components: std::collections::BTreeMap::from([
                        (UI.into(), json!(UiElement::default())),
                        (UI_LAYOUT.into(), json!(UiLayout::default())),
                        (
                            UI_STYLE.into(),
                            json!({ "theme": ui_theme_id, "name": "hud" }),
                        ),
                        (
                            UI_MOTION.into(),
                            json!(UiMotion {
                                offset: [2.0, -3.0]
                            }),
                        ),
                    ]),
                },
            ),
        ]),
    };

    let mut engine = builder.build(scene, 7).unwrap();
    let snap0 = engine.fast_snapshot().unwrap();
    let hash0 = engine.state_hash().unwrap();
    let fast0 = engine.fast_state_hash().unwrap();
    assert_eq!(hash0, engine.state_hash_uncached().unwrap());
    assert_eq!(fast0, engine.fast_state_hash_uncached().unwrap());

    for _ in 0..4 {
        engine.step(Default::default()).unwrap();
        assert_eq!(
            engine.state_hash().unwrap(),
            engine.state_hash_uncached().unwrap()
        );
        assert_eq!(
            engine.fast_state_hash().unwrap(),
            engine.fast_state_hash_uncached().unwrap()
        );
    }

    // Mutating Rig clips through DerefMut invalidates cached validation and is caught live.
    let err = engine
        .edited_candidate(|world| {
            world
                .get_mut::<Rig>(rig_id)
                .unwrap()
                .clips
                .get_mut("idle")
                .unwrap()
                .tracks[0]
                .keys[1]
                .tick = 0;
            Ok(())
        })
        .err()
        .expect("non-ascending rig keyframe tick must be rejected live");
    assert!(!err.is_empty());

    // Fast restore restores bit-identical state and fast hashes.
    engine.fast_restore(&snap0).unwrap();
    assert_eq!(engine.state_hash().unwrap(), hash0);
    assert_eq!(engine.fast_state_hash().unwrap(), fast0);
}
