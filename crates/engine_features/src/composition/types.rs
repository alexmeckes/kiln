//! Assemble domain registrations and cross-component validation, without ticking.
use crate::*;
use engine_core::{EngineBuilder, Plugin};
use engine_model::{Diagnostic, ValidationContext};
use serde_json::json;

impl Plugin for FeaturesTypesPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        super::reject_focused_composition(builder)?;
        rig::register(builder)?;
        morph_animation::register(builder)?;
        ik::register(builder)?;
        full_body_ik::register(builder)?;
        foot_plant::register(builder)?;
        pose_constraints::register(builder)?;
        animation_machine::register(builder)?;
        animation_blend::register(builder)?;
        animation_controller::register(builder)?;
        root_motion::register(builder)?;
        motion_warp::register(builder)?;
        camera::register(builder)?;
        navigation::register(builder)?;
        particles::register(builder)?;
        gpu_particles::register(builder)?;
        trails::register(builder)?;
        sprite_animation::register(builder)?;
        builder.enable_runtime_component_validation::<SpriteAnimationState>(
            SPRITE_ANIMATION_STATE,
            runtime_validation::sprite_animation_state_runtime_eligible,
        )?;
        builder.set_component_encode_checked::<SpriteAnimationState>(SPRITE_ANIMATION_STATE)?;
        builder.enable_runtime_component_hash::<SpriteAnimationState>(SPRITE_ANIMATION_STATE)?;
        behavior_animation::register(builder)?;
        builder.enable_runtime_component_validation::<AnimationObservations>(
            ANIMATION_OBSERVATIONS,
            runtime_validation::animation_observations_runtime_eligible,
        )?;
        builder.set_component_encode_checked::<AnimationObservations>(ANIMATION_OBSERVATIONS)?;
        builder.enable_runtime_component_hash::<AnimationObservations>(ANIMATION_OBSERVATIONS)?;
        tiles::register(builder)?;
        chunked_tiles::register(builder)?;
        terrain::stream::register(builder)?;
        tile_animation::register(builder)?;
        audio_mixer::register(builder)?;
        perception::register(builder)?;
        world::register(builder)?;
        background::register(builder)?;
        world_archive::register(builder)?;
        world_layer_archive::register(builder)?;
        scene_layers::register(builder)?;
        super::animation_bundle::register_types(builder)?;
        super::ui_bundle::register_types(builder)?;
        super::audio_bundle::register_sources(builder)?;
        super::input_bundle::register_types(builder)?;
        super::prefab_bundle::register_types(builder)?;
        builder.register_component::<GridMap>(GRID_MAP, grid_map_schema(), validate_grid)?;
        navigation2d::register(builder)?;
        builder.register_component::<GridOccupant>(
            GRID_OCCUPANT,
            json!({
                "entity_references": ["/map"],
                "fields": {
                    "map": {"type":"string","format":"uuid"},
                    "cell": {"type":"integer_array","length":2},
                    "blocking": {"type":"boolean"}
                }
            }),
            validate_occupant,
        )?;
        builder
            .model_registry_mut()
            .register_scene_validator("engine.grid.scene@1", grid::validate_scene)?;
        builder
            .model_registry_mut()
            .register_context_scene_validator("engine.features.dependencies@1", validate_scene)?;
        sequence_targets::register_sequence_targets(builder)?;
        sequence::register(builder)?;
        runtime_tweens::register(builder)?;
        paths::register(builder)?;
        transform_constraints::register(builder)?;
        behavior::register(builder)?;
        camera_shake2d::register(builder)?;
        camera_shake3d::register(builder)?;
        dormancy::register(builder)?;
        // Pair only the built-in feature callbacks installed above with their
        // fine-grained payload-read, trigger, and blocker contracts.
        runtime_validation::declare_feature_scene_validator_reads(builder.model_registry_mut())?;
        Ok(())
    }
}
fn validate_scene(context: &ValidationContext<'_>) -> Vec<Diagnostic> {
    let mut errors = Vec::new();
    let (mut ui_count, mut audio_count, mut maps) = (0, 0, 0);
    for (id, entity) in &context.scene().entities {
        let path = format!("/entities/{id}/components");
        super::animation_bundle::validate_targets(context, id, entity, &path, &mut errors);
        super::prefab_bundle::validate_anchor(id, entity, &path, &mut errors);
        if entity.components.contains_key(UI) {
            ui_count += 1;
        }
        if entity.components.contains_key(INPUT_MAP) {
            maps += 1;
        }
        if let Some(value) = entity.components.get(AUDIO_SOURCE) {
            audio_count += 1;
            if let Some(diagnostic) = super::audio_bundle::source_dependency(&path, entity, value) {
                errors.push(diagnostic);
            }
        }
    }
    if ui_count > super::ui_bundle::MAX_ELEMENTS
        || audio_count > super::audio_bundle::MAX_SOURCES
        || maps > super::input_bundle::MAX_MAPS
    {
        errors.push(Diagnostic::new(
            "feature_capacity",
            "/entities",
            "At most 1024 UI elements, 128 audio sources, 256 input maps",
        ));
    }
    errors
}

fn encode_sprite_animation_state_checked(
    state: &SpriteAnimationState,
    name: &str,
) -> Result<serde_json::Value, String> {
    let SpriteAnimationState {
        source_hash,
        clip,
        position_ticks,
        cycles,
        playing,
        flip_x,
        flip_y,
    } = state;
    let mut map = serde_json::Map::new();
    map.insert(
        "source_hash".into(),
        serde_json::Value::String(source_hash.clone()),
    );
    map.insert("clip".into(), serde_json::Value::String(clip.clone()));
    map.insert(
        "position_ticks".into(),
        serde_json::Value::Number((*position_ticks).into()),
    );
    map.insert(
        "cycles".into(),
        engine_core::u64_to_json_checked(*cycles, name)?,
    );
    map.insert("playing".into(), serde_json::Value::Bool(*playing));
    map.insert("flip_x".into(), serde_json::Value::Bool(*flip_x));
    map.insert("flip_y".into(), serde_json::Value::Bool(*flip_y));
    Ok(serde_json::Value::Object(map))
}

fn encode_animation_observations_checked(
    observations: &AnimationObservations,
    name: &str,
) -> Result<serde_json::Value, String> {
    let AnimationObservations { streams } = observations;
    let mut streams_map = serde_json::Map::new();
    for (producer, stream) in streams {
        let producer_key = match producer {
            AnimationProducer::Sprite => "sprite",
            AnimationProducer::Rig => "rig",
            AnimationProducer::Controller => "controller",
        };
        let AnimationObservationStream {
            source_hash,
            frames,
        } = stream;
        let mut encoded_frames = Vec::with_capacity(frames.len());
        for frame in frames {
            let AnimationObservationFrame { tick, occurrences } = frame;
            let mut encoded_occurrences = Vec::with_capacity(occurrences.len());
            for occ in occurrences {
                let AnimationOccurrence { clip, kind, marker } = occ;
                let mut occ_map = serde_json::Map::new();
                occ_map.insert("clip".into(), serde_json::Value::String(clip.clone()));
                occ_map.insert(
                    "kind".into(),
                    serde_json::Value::String(
                        match kind {
                            AnimationOccurrenceKind::Marker => "marker",
                            AnimationOccurrenceKind::Looped => "looped",
                            AnimationOccurrenceKind::Finished => "finished",
                        }
                        .into(),
                    ),
                );
                occ_map.insert(
                    "marker".into(),
                    match marker {
                        Some(m) => serde_json::Value::String(m.clone()),
                        None => serde_json::Value::Null,
                    },
                );
                encoded_occurrences.push(serde_json::Value::Object(occ_map));
            }
            let mut frame_map = serde_json::Map::new();
            frame_map.insert(
                "tick".into(),
                engine_core::u64_to_json_checked(*tick, name)?,
            );
            frame_map.insert(
                "occurrences".into(),
                serde_json::Value::Array(encoded_occurrences),
            );
            encoded_frames.push(serde_json::Value::Object(frame_map));
        }
        let mut stream_map = serde_json::Map::new();
        stream_map.insert(
            "source_hash".into(),
            serde_json::Value::String(source_hash.clone()),
        );
        stream_map.insert("frames".into(), serde_json::Value::Array(encoded_frames));
        streams_map.insert(producer_key.into(), serde_json::Value::Object(stream_map));
    }
    let mut root = serde_json::Map::new();
    root.insert("streams".into(), serde_json::Value::Object(streams_map));
    Ok(serde_json::Value::Object(root))
}

impl engine_core::CheckedComponentEncoder for SpriteAnimationState {
    fn encode_checked(&self, name: &str) -> Result<serde_json::Value, String> {
        encode_sprite_animation_state_checked(self, name)
    }
}

impl engine_core::CheckedComponentEncoder for AnimationObservations {
    fn encode_checked(&self, name: &str) -> Result<serde_json::Value, String> {
        encode_animation_observations_checked(self, name)
    }
}

#[cfg(test)]
mod checked_encoder_tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn feature_checked_encoders_match_generic_json_and_canonical_hash() {
        let state = SpriteAnimationState {
            source_hash: "0".repeat(64),
            clip: "run".into(),
            position_ticks: 17,
            cycles: 3,
            playing: true,
            flip_x: false,
            flip_y: true,
        };
        let encoded_state =
            encode_sprite_animation_state_checked(&state, SPRITE_ANIMATION_STATE).unwrap();
        assert_eq!(encoded_state, serde_json::to_value(&state).unwrap());
        assert_eq!(
            engine_core::canonical_hash(&encoded_state).unwrap(),
            engine_core::canonical_hash(&state).unwrap()
        );
        let bad_state = SpriteAnimationState {
            cycles: 9_007_199_254_740_992,
            ..state
        };
        assert!(encode_sprite_animation_state_checked(&bad_state, SPRITE_ANIMATION_STATE).is_err());

        let empty_obs = AnimationObservations::default();
        let encoded_empty =
            encode_animation_observations_checked(&empty_obs, ANIMATION_OBSERVATIONS).unwrap();
        assert_eq!(encoded_empty, serde_json::to_value(&empty_obs).unwrap());

        let populated_obs = AnimationObservations {
            streams: BTreeMap::from([
                (
                    AnimationProducer::Sprite,
                    AnimationObservationStream {
                        source_hash: "a".repeat(64),
                        frames: vec![AnimationObservationFrame {
                            tick: 5,
                            occurrences: vec![
                                AnimationOccurrence {
                                    clip: "walk".into(),
                                    kind: AnimationOccurrenceKind::Marker,
                                    marker: Some("footstep".into()),
                                },
                                AnimationOccurrence {
                                    clip: "walk".into(),
                                    kind: AnimationOccurrenceKind::Looped,
                                    marker: None,
                                },
                            ],
                        }],
                    },
                ),
                (
                    AnimationProducer::Controller,
                    AnimationObservationStream {
                        source_hash: "b".repeat(64),
                        frames: vec![AnimationObservationFrame {
                            tick: 6,
                            occurrences: vec![AnimationOccurrence {
                                clip: "attack".into(),
                                kind: AnimationOccurrenceKind::Finished,
                                marker: None,
                            }],
                        }],
                    },
                ),
            ]),
        };
        let encoded_obs =
            encode_animation_observations_checked(&populated_obs, ANIMATION_OBSERVATIONS).unwrap();
        assert_eq!(encoded_obs, serde_json::to_value(&populated_obs).unwrap());
        assert_eq!(
            engine_core::canonical_hash(&encoded_obs).unwrap(),
            engine_core::canonical_hash(&populated_obs).unwrap()
        );

        let bad_obs = AnimationObservations {
            streams: BTreeMap::from([(
                AnimationProducer::Rig,
                AnimationObservationStream {
                    source_hash: "c".repeat(64),
                    frames: vec![AnimationObservationFrame {
                        tick: 9_007_199_254_740_992,
                        occurrences: vec![],
                    }],
                },
            )]),
        };
        assert!(encode_animation_observations_checked(&bad_obs, ANIMATION_OBSERVATIONS).is_err());
    }
}
