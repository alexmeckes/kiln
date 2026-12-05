//! Assemble domain registrations and cross-component validation, without ticking.
use crate::*;
use engine_core::{EngineBuilder, Plugin};
use engine_model::{Diagnostic, ValidationContext};
use serde_json::json;

impl Plugin for FeaturesTypesPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        super::reject_focused_composition(builder)?;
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
            "At most256 UI elements,128 audio sources,256 input maps",
        ));
    }
    errors
}
