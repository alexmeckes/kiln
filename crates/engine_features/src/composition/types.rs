//! Assemble domain registrations and cross-component validation, without ticking.
use crate::*;
use engine_core::{EngineBuilder, Plugin};
use engine_model::{Diagnostic, ValidationContext};
use serde_json::json;

impl Plugin for FeaturesTypesPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        super::reject_focused_composition(builder)?;
        engine_animation::__animation_internal::rig_register(builder)?;
        engine_animation::__animation_internal::animation_lod_register(builder)?;
        engine_animation::__animation_internal::morph_animation_register(builder)?;
        engine_animation::__animation_internal::ik_register(builder)?;
        engine_animation::__animation_internal::full_body_ik_register(builder)?;
        engine_animation::__animation_internal::foot_plant_register(builder)?;
        engine_animation::__animation_internal::pose_constraints_register(builder)?;
        engine_animation::__animation_internal::animation_machine_register(builder)?;
        engine_animation::__animation_internal::animation_blend_register(builder)?;
        engine_animation::__animation_internal::animation_controller_register(builder)?;
        engine_animation::__animation_internal::root_motion_register(builder)?;
        engine_animation::__animation_internal::motion_warp_register(builder)?;
        camera::register(builder)?;
        engine_navigation::__navigation_internal::navigation_register(builder)?;
        engine_particles::__particles_internal::particles_register(builder)?;
        engine_particles::__particles_internal::gpu_particles_register(builder)?;
        engine_particles::__particles_internal::trails_register(builder)?;
        engine_animation::__animation_internal::sprite_animation_register(builder)?;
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
        engine_audio::__audio_internal::mixer_register(builder)?;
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
        engine_navigation::__navigation_internal::navigation2d_register(builder)?;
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
        builder.model_registry_mut().register_scene_validator(
            "engine.grid.scene@1",
            engine_navigation::__navigation_internal::grid_validate_scene,
        )?;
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
        let has_custom_behavior = builder
            .extension::<crate::BehaviorRegistry>()
            .is_none_or(crate::BehaviorRegistry::has_custom_capabilities);
        let has_custom_sequence_targets = builder
            .extension::<crate::sequence_targets::SequenceTargetRegistry>()
            .is_none_or(|reg| !reg.all_builtin_ownership());
        runtime_validation::declare_feature_scene_validator_reads(
            builder.model_registry_mut(),
            has_custom_behavior,
            has_custom_sequence_targets,
        )?;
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

#[cfg(test)]
mod checked_encoder_tests {
    use super::*;
    use engine_core::CheckedComponentEncoder;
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
        let encoded_state = state.encode_checked(SPRITE_ANIMATION_STATE).unwrap();
        assert_eq!(encoded_state, serde_json::to_value(&state).unwrap());
        assert_eq!(
            engine_core::canonical_hash(&encoded_state).unwrap(),
            engine_core::canonical_hash(&state).unwrap()
        );
        let bad_state = SpriteAnimationState {
            cycles: 9_007_199_254_740_992,
            ..state
        };
        assert!(bad_state.encode_checked(SPRITE_ANIMATION_STATE).is_err());

        let empty_obs = AnimationObservations::default();
        let encoded_empty = empty_obs.encode_checked(ANIMATION_OBSERVATIONS).unwrap();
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
        let encoded_obs = populated_obs
            .encode_checked(ANIMATION_OBSERVATIONS)
            .unwrap();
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
        assert!(bad_obs.encode_checked(ANIMATION_OBSERVATIONS).is_err());
    }
}
