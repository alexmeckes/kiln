//! Audited payload dependencies for the feature-owned scene validators.
use engine_core::EngineBuilder;
use std::collections::BTreeSet;

pub(crate) fn scene_reads() -> BTreeSet<String> {
    // Build the engine-only catalog independently of the caller's plugin order.
    // A game/physics payload registered before features does not become an
    // implicit read. No runtime state or validation result is retained here.
    let core = EngineBuilder::new();
    let mut reads: BTreeSet<String> = core.model_registry().catalog()["components"]
        .as_object()
        .expect("The component catalog is an object")
        .keys()
        .cloned()
        .collect();
    // Every component installed by FeaturesTypesPlugin, including registrations
    // replacing an existing raw model descriptor. Keeping the complete owned
    // vocabulary is deliberately broader than individual callbacks require.
    reads.extend(
        [
            crate::animation_blend::ANIMATION_BLEND_GRAPH,
            crate::animation_blend::ANIMATION_BLEND_STATE,
            crate::animation_controller::ANIMATION_CONTROLLER,
            crate::animation_controller::ANIMATION_CONTROLLER_STATE,
            crate::animation_machine::ANIMATION_PARAMETERS,
            crate::animation_machine::ANIMATION_MACHINE,
            crate::animation_machine::ANIMATION_MACHINE_STATE,
            crate::audio_mixer::AUDIO_LISTENER,
            crate::audio_mixer::AUDIO_OCCLUDER,
            crate::audio_mixer::AUDIO_MIXER,
            crate::audio_mixer::AUDIO_MIXER_STATE,
            crate::audio_mixer::AUDIO_ROOM,
            crate::background::WORLD_BACKGROUND,
            crate::behavior::BEHAVIOR,
            crate::behavior::BEHAVIOR_STATE,
            crate::behavior::BEHAVIOR_REGIONS,
            crate::behavior::BEHAVIOR_REGIONS_STATE,
            crate::behavior::tree::BEHAVIOR_TREE,
            crate::behavior::tree::BEHAVIOR_TREE_STATE,
            crate::behavior_animation::observations::ANIMATION_OBSERVATIONS,
            crate::camera::FOLLOW_CAMERA,
            crate::camera::FOLLOW_CAMERA_STATE,
            crate::camera::CAMERA_OBSTRUCTION_STATE,
            crate::chunked_tiles::CHUNKED_LEVEL_MAP,
            crate::chunked_tiles::LEVEL_CHUNK,
            crate::chunked_tiles::CHUNK_STREAM_STATE,
            crate::foot_plant::FOOT_PLANT_SURFACE,
            crate::foot_plant::FOOT_PLANT,
            crate::foot_plant::FOOT_PLANT_STATE,
            crate::full_body_ik::FULL_BODY_IK,
            crate::full_body_ik::FULL_BODY_IK_STATE,
            crate::gpu_particles::GPU_PARTICLE_EMITTER,
            crate::gpu_particles::GPU_PARTICLE_STATE,
            crate::ik::TWO_BONE_IK,
            crate::ik::TWO_BONE_IK_STATE,
            crate::ANIMATION,
            crate::ANIMATION_STATE,
            crate::UI,
            crate::UI_STATE,
            crate::AUDIO_SOURCE,
            crate::AUDIO_STATE,
            crate::INPUT_MAP,
            crate::PREFAB_INSTANCE,
            crate::PREFAB_COMPOSITION,
            crate::GRID_MAP,
            crate::GRID_OCCUPANT,
            crate::morph_animation::MORPH_ANIMATION,
            crate::morph_animation::MORPH_ANIMATION_STATE,
            crate::motion_warp::MOTION_WARP,
            crate::motion_warp::MOTION_WARP_STATE,
            crate::navigation::NAVIGATION_MESH,
            crate::navigation2d::NAVIGATION_GRID2D,
            crate::particles::PARTICLE_EMITTER,
            crate::particles::PARTICLE_STATE,
            crate::paths::SPATIAL_PATH,
            crate::paths::PATH_FOLLOWER,
            crate::paths::PATH_FOLLOWER_STATE,
            crate::paths::transform::PATH_TRANSFORM,
            crate::perception::PERCEPTION,
            crate::perception::PERCEPTION_TARGET,
            crate::perception::PERCEPTION_STATE,
            crate::pose_constraints::JOINT_CONSTRAINT,
            crate::pose_constraints::JOINT_CONSTRAINT_STATE,
            crate::rig::RIG,
            crate::rig::JOINT,
            crate::rig::RIG_STATE,
            crate::root_motion::ROOT_MOTION,
            crate::root_motion::ROOT_MOTION_STATE,
            crate::scene_layers::SCENE_LAYERS,
            crate::scene_layers::SCENE_ORIGIN,
            crate::scene_layers::PERSISTENT_ENTITY,
            crate::sequence::SEQUENCE,
            crate::sequence::SEQUENCE_STATE,
            crate::sprite_animation::SPRITE_ANIMATION,
            crate::sprite_animation::SPRITE_ANIMATION_STATE,
            crate::terrain::stream::TERRAIN_STREAM,
            crate::terrain::stream::TERRAIN_STREAM_STATE,
            crate::terrain::stream::TERRAIN_CHUNK,
            crate::tile_animation::TILE_ANIMATION_STATE,
            crate::tiles::LEVEL_MAP,
            crate::trails::TRAIL_EMITTER,
            crate::trails::TRAIL_STATE,
            crate::transform_constraints::TRANSFORM_CONSTRAINT,
            crate::transform_constraints::TRANSFORM_CONSTRAINT_STATE,
            crate::ui_control::UI_CONTROL,
            crate::UI_BITMAP_FONT,
            crate::UI_GRID,
            crate::UI_MOTION,
            crate::ui_drag::UI_DRAG_SOURCE,
            crate::ui_drag::UI_DROP_TARGET,
            crate::ui_drag::UI_DRAG_SOURCE_STATE,
            crate::ui_focus::UI_FOCUS_SCOPE,
            crate::ui_layout::UI_LAYOUT,
            crate::ui_locale::UI_LOCALE,
            crate::ui_locale::UI_LOCALE_STATE,
            crate::ui_locale::UI_LOCALIZED,
            crate::ui_popup::UI_POPUP,
            crate::ui_progress::UI_PROGRESS,
            crate::ui_shaping::UI_FONT,
            crate::ui_text::UI_TEXT,
            crate::ui_visual::UI_IMAGE,
            crate::UI_MASK,
            crate::UI_VIEWPORT,
            crate::ui_visual::UI_THEME,
            crate::ui_visual::UI_STYLE,
            crate::ui_widgets::UI_WIDGET,
            crate::ui_widgets::UI_WIDGET_STATE,
            crate::ui_world_anchor::UI_WORLD_ANCHOR,
            crate::world::WORLD,
            crate::world_archive::WORLD_ARCHIVE,
            crate::world_layer_archive::WORLD_LAYER_ARCHIVE,
        ]
        .into_iter()
        .map(str::to_owned),
    );
    // Level-map projection compares these generated physics payloads. Other
    // cross-plugin physical authority checks only inspect component membership,
    // which is always complete even in the internal runtime projection.
    reads.extend(
        crate::tiles::LEVEL_DERIVED_COMPONENTS
            .into_iter()
            .map(str::to_owned),
    );
    reads
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_contract_covers_every_core_and_feature_owned_component() {
        let reads = scene_reads();
        let mut builder = EngineBuilder::new();
        builder.add_plugin(crate::FeaturesTypesPlugin).unwrap();
        let catalog = builder.model_registry().catalog();
        let missing: Vec<_> = catalog["components"]
            .as_object()
            .unwrap()
            .keys()
            .filter(|name| !reads.contains(*name))
            .collect();
        assert!(
            missing.is_empty(),
            "Missing owned payload reads: {missing:?}"
        );
    }
}
