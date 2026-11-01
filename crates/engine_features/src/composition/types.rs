//! Assemble domain registrations and cross-component validation, without ticking.
use super::schema::descriptor;
use crate::*;
use engine_core::{EngineBuilder, Plugin};
use engine_model::{AssetKind, AssetPathSegment, AssetReferenceDeclaration, Diagnostic, Scene};
use serde_json::{Value, json};

impl Plugin for FeaturesTypesPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        let scene_validators = builder
            .model_registry()
            .capture_scene_validator_registrations();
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
        behavior_animation::register(builder)?;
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
        builder.register_component::<AnimationClip>(
            ANIMATION,
            descriptor(ANIMATION),
            validate_animation,
        )?;
        builder.register_component::<AnimationState>(
            ANIMATION_STATE,
            descriptor(ANIMATION_STATE),
            validate_animation_state,
        )?;
        builder.register_component::<UiElement>(UI, descriptor(UI), validate_ui)?;
        builder.register_component::<UiState>(UI_STATE, descriptor(UI_STATE), validate_ui_state)?;
        ui_visual::register(builder)?;
        ui_motion::register(builder)?;
        ui_mask::register(builder)?;
        ui_viewport::register(builder)?;
        ui_grid::register(builder)?;
        ui_bitmap_font::register(builder)?;
        ui_progress::register(builder)?;
        ui_world_anchor::register(builder)?;
        ui_layout::register(builder)?;
        ui_focus::register(builder)?;
        ui_popup::register(builder)?;
        ui_drag::register(builder)?;
        ui_text::register(builder)?;
        ui_shaping::register(builder)?;
        ui_control::register(builder)?;
        ui_widgets::register(builder)?;
        ui_locale::register(builder)?;
        builder.register_component::<AudioSource>(
            AUDIO_SOURCE,
            descriptor(AUDIO_SOURCE),
            validate_audio,
        )?;
        builder.register_component_asset_references(
            AUDIO_SOURCE,
            vec![AssetReferenceDeclaration::new(
                AssetKind::Audio,
                vec![AssetPathSegment::field("asset")],
            )],
        )?;
        builder.register_component::<AudioState>(
            AUDIO_STATE,
            descriptor(AUDIO_STATE),
            validate_audio_state,
        )?;
        builder.register_component::<InputMap>(
            INPUT_MAP,
            descriptor(INPUT_MAP),
            validate_input_map,
        )?;
        builder.register_component::<PrefabLink>(PREFAB_INSTANCE,json!({
            "requires": ["engine.transform3d@1"],
            "description": "Persistent anchored prefab metadata; mapping/overrides use stable local template UUIDs.",
            "fields": {
                "template_id": {
                    "type": "string",
                    "format": "uuid"
                },
                "template_revision": {
                    "type": "string",
                    "format": "sha256"
                },
                "instance_id": {
                    "type": "string",
                    "format": "uuid"
                },
                "source": {
                    "type": "string_or_null"
                },
                "entity_map": {
                    "type": "object"
                },
                "overrides": {
                    "type": "array",
                    "max_length": 1024
                }
            }
        }),validate_prefab_link)?;
        builder.register_component::<PrefabCompositionLink>(
            PREFAB_COMPOSITION,
            json!({
                "requires":[PREFAB_INSTANCE],
                "description":"Pinned prefab source closure and named parameter intent. Local override identities stay in source space; the prefab link owns expanded entities.",
                "fields":{
                    "root":{"type":"object"},
                    "dependencies":{"type":"array","max_length":MAX_PREFAB_SOURCES},
                    "parameters":{"type":"object"},
                    "overrides":{"type":"array","max_length":1024}
                }
            }),
            validate_prefab_composition_link,
        )?;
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
            .register_scene_validator("engine.features.dependencies@1", validate_scene)?;
        sequence_targets::register_sequence_targets(builder)?;
        sequence::register(builder)?;
        runtime_tweens::register(builder)?;
        paths::register(builder)?;
        transform_constraints::register(builder)?;
        behavior::register(builder)?;
        dormancy::register(builder)?;
        // Pair only the callbacks installed above with their audited runtime
        // payload contract. Older custom callbacks keep unrestricted scene
        // access, including when they use the same public validator name.
        let reads = runtime_validation::scene_reads();
        let blocked_present = [
            // Capability and target admission can transitively call arbitrary
            // user code with &Scene. Include orphan states as well as owners.
            BEHAVIOR,
            BEHAVIOR_STATE,
            behavior::tree::BEHAVIOR_TREE,
            behavior::tree::BEHAVIOR_TREE_STATE,
            SEQUENCE,
            SEQUENCE_STATE,
            // Generated-content validators compare complete projections. A
            // withheld payload must never change their ownership diagnostics.
            CHUNKED_LEVEL_MAP,
            CHUNK_STREAM_STATE,
            LEVEL_CHUNK,
            terrain::stream::TERRAIN_STREAM,
            terrain::stream::TERRAIN_STREAM_STATE,
            terrain::stream::TERRAIN_CHUNK,
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        builder
            .model_registry_mut()
            .declare_runtime_scene_reads_since(&scene_validators, &reads, &blocked_present)?;
        Ok(())
    }
}
fn validate_scene(scene: &Scene) -> Vec<Diagnostic> {
    let mut errors = Vec::new();
    let (mut ui_count, mut audio_count, mut maps) = (0, 0, 0);
    for (id, entity) in &scene.entities {
        let path = format!("/entities/{id}/components");
        if let Some(value) = entity.components.get(ANIMATION)
            && let Ok(clip) = serde_json::from_value::<AnimationClip>(value.clone())
        {
            for track in clip.tracks {
                let valid = match track.property {
                    AnimationProperty::Translation
                    | AnimationProperty::Rotation
                    | AnimationProperty::Scale => {
                        entity.components.contains_key("engine.transform3d@1")
                    }
                    AnimationProperty::Color => {
                        entity.components.contains_key("engine.material@1")
                            || entity.components.contains_key("engine.shape@1")
                    }
                    AnimationProperty::Roughness | AnimationProperty::Metallic => {
                        entity.components.contains_key("engine.material@1")
                    }
                };
                if !valid {
                    errors.push(Diagnostic::new(
                        "animation_dependency",
                        &path,
                        format!(
                            "Animation property {:?} lacks its target component",
                            track.property
                        ),
                    ));
                }
            }
        }
        if let Some(value) = entity.components.get(PREFAB_INSTANCE)
            && value.get("instance_id").and_then(Value::as_str) != Some(id)
        {
            errors.push(Diagnostic::new(
                "prefab_anchor_identity",
                &path,
                "Prefab instance_id must equal its anchor entity ID",
            ));
        }
        if let Some(value) = entity.components.get(PREFAB_COMPOSITION)
            && let Ok(composition) = serde_json::from_value::<PrefabCompositionLink>(value.clone())
            && entity
                .components
                .get(PREFAB_INSTANCE)
                .and_then(|link| link.get("source"))
                .and_then(Value::as_str)
                != Some(composition.root.path.as_str())
        {
            errors.push(Diagnostic::new(
                "prefab_composition_source",
                &path,
                "Composition source must match its prefab instance source",
            ));
        }
        if entity.components.contains_key(UI) {
            ui_count += 1;
        }
        if entity.components.contains_key(INPUT_MAP) {
            maps += 1;
        }
        if let Some(value) = entity.components.get(AUDIO_SOURCE) {
            audio_count += 1;
            if value.get("spatial") == Some(&Value::Bool(true))
                && !entity.components.contains_key("engine.transform3d@1")
            {
                errors.push(Diagnostic::new(
                    "audio_dependency",
                    &path,
                    "Spatial audio requires a transform",
                ));
            }
        }
    }
    if ui_count > 256 || audio_count > 128 || maps > 256 {
        errors.push(Diagnostic::new(
            "feature_capacity",
            "/entities",
            "At most256 UI elements,128 audio sources,256 input maps",
        ));
    }
    errors
}
