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
    let builder = builder_with_late_payload();
    for blocker in [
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
        // Presence suffices, including malformed sources and orphan state. The
        // original full validator must still own their exact diagnostics.
        assert!(
            omitted(&builder, &[PAYLOAD, blocker]).is_empty(),
            "{blocker} must retain the complete scene"
        );
    }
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
