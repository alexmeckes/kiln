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
        .register_raw(SPRITE_ANIMATION, json!({}), |_, _| Vec::new())
        .unwrap();
    builder.add_plugin(FeaturesTypesPlugin).unwrap();
    builder
        .model_registry_mut()
        .enable_runtime_component_validation::<SpriteAnimation>(SPRITE_ANIMATION)
        .unwrap();
    // Without SpriteAnimationState, sprite_animation.scene@1 only checks key presence.
    assert_eq!(
        omitted(&builder, &[SPRITE_ANIMATION]),
        BTreeSet::from([SPRITE_ANIMATION.into()])
    );
    // With SpriteAnimationState present, sprite_animation.scene@1 decodes SPRITE_ANIMATION.
    assert!(
        !omitted(&builder, &[SPRITE_ANIMATION, SPRITE_ANIMATION_STATE]).contains(SPRITE_ANIMATION)
    );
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
