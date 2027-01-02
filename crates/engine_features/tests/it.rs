//! Every integration-test file of this crate, built as one test binary: one
//! module per file, so the workspace links one executable per crate instead of one per
//! file. Each file keeps its own copy of the support modules it declares, as it did as
//! its own crate. Files that must stay separate binaries are the other [[test]]s in Cargo.toml.
#![allow(clippy::duplicate_mod)]

#[path = "advanced_animation.rs"]
pub mod advanced_animation;
#[path = "animation_blend.rs"]
pub mod animation_blend;
#[path = "animation_controller.rs"]
pub mod animation_controller;
#[path = "animation_machine.rs"]
pub mod animation_machine;
#[path = "animation_modifiers.rs"]
pub mod animation_modifiers;
#[path = "asset_references.rs"]
pub mod asset_references;
#[path = "audio_bundle.rs"]
pub mod audio_bundle;
#[path = "audio_expansion.rs"]
pub mod audio_expansion;
#[path = "audio_mixer.rs"]
pub mod audio_mixer;
#[path = "audio_reverb.rs"]
pub mod audio_reverb;
#[path = "audio_rooms.rs"]
pub mod audio_rooms;
#[path = "audio_speed.rs"]
pub mod audio_speed;
#[path = "behavior.rs"]
pub mod behavior;
#[path = "behavior_animation.rs"]
pub mod behavior_animation;
#[path = "behavior_bindings.rs"]
pub mod behavior_bindings;
#[path = "behavior_hierarchy.rs"]
pub mod behavior_hierarchy;
#[path = "behavior_reactive.rs"]
pub mod behavior_reactive;
#[path = "behavior_regions.rs"]
pub mod behavior_regions;
#[path = "behavior_tree.rs"]
pub mod behavior_tree;
#[path = "blend_2d.rs"]
pub mod blend_2d;
#[path = "camera_composition.rs"]
pub mod camera_composition;
#[path = "checked_helpers.rs"]
pub mod checked_helpers;
#[path = "chunked_tiles.rs"]
pub mod chunked_tiles;
#[path = "controller_conformance.rs"]
pub mod controller_conformance;
#[path = "controllers.rs"]
pub mod controllers;
#[path = "dormancy.rs"]
pub mod dormancy;
#[path = "feature_bundles.rs"]
pub mod feature_bundles;
#[path = "features.rs"]
pub mod features;
#[path = "gpu_controls.rs"]
pub mod gpu_controls;
#[path = "gpu_particles.rs"]
pub mod gpu_particles;
#[path = "grid.rs"]
pub mod grid;
#[path = "ik.rs"]
pub mod ik;
#[path = "input_pointer.rs"]
pub mod input_pointer;
#[path = "interaction.rs"]
pub mod interaction;
#[path = "morph_animation.rs"]
pub mod morph_animation;
#[path = "navigation.rs"]
pub mod navigation;
#[path = "navigation2d.rs"]
pub mod navigation2d;
#[path = "navigation2d_destination_field.rs"]
pub mod navigation2d_destination_field;
#[path = "navigation2d_jobs.rs"]
pub mod navigation2d_jobs;
#[path = "navigation_carve.rs"]
pub mod navigation_carve;
#[path = "navigation_jobs.rs"]
pub mod navigation_jobs;
#[path = "navigation_mesh_prepare.rs"]
pub mod navigation_mesh_prepare;
#[path = "navigation_prepare.rs"]
pub mod navigation_prepare;
#[path = "navigation_shared.rs"]
pub mod navigation_shared;
#[path = "navigation_smoothing.rs"]
pub mod navigation_smoothing;
#[path = "paged_tiles.rs"]
pub mod paged_tiles;
#[path = "particle_trails.rs"]
pub mod particle_trails;
#[path = "particles.rs"]
pub mod particles;
#[path = "particles_expansion.rs"]
pub mod particles_expansion;
#[path = "particles_shapes.rs"]
pub mod particles_shapes;
#[path = "paths_transform.rs"]
pub mod paths_transform;
#[path = "perception.rs"]
pub mod perception;
#[path = "perception_budgeted.rs"]
pub mod perception_budgeted;
#[path = "prefab_composition.rs"]
pub mod prefab_composition;
#[path = "prefabs.rs"]
pub mod prefabs;
#[path = "presentation_modifier_scopes.rs"]
pub mod presentation_modifier_scopes;
#[path = "rig_camera.rs"]
pub mod rig_camera;
#[path = "root_motion.rs"]
pub mod root_motion;
#[path = "root_motion_full.rs"]
pub mod root_motion_full;
#[path = "root_motion_yaw.rs"]
pub mod root_motion_yaw;
#[path = "runtime_tweens.rs"]
pub mod runtime_tweens;
#[path = "runtime_validation_projection.rs"]
pub mod runtime_validation_projection;
#[path = "sequence.rs"]
pub mod sequence;
#[path = "sequence_targets.rs"]
pub mod sequence_targets;
#[path = "sequence_trails.rs"]
pub mod sequence_trails;
#[path = "skeletal2d.rs"]
pub mod skeletal2d;
#[path = "spatial_paths.rs"]
pub mod spatial_paths;
#[path = "sprite_animation.rs"]
pub mod sprite_animation;
#[path = "terrain.rs"]
pub mod terrain;
#[path = "tile_animation.rs"]
pub mod tile_animation;
#[path = "tiles.rs"]
pub mod tiles;
#[path = "trails.rs"]
pub mod trails;
#[path = "trails_behavior.rs"]
pub mod trails_behavior;
#[path = "transform_constraints.rs"]
pub mod transform_constraints;
#[path = "tween_bundle.rs"]
pub mod tween_bundle;
#[path = "ui_collection.rs"]
pub mod ui_collection;
#[path = "ui_collection_events.rs"]
pub mod ui_collection_events;
#[path = "ui_collection_presentation.rs"]
pub mod ui_collection_presentation;
#[path = "ui_collection_touch.rs"]
pub mod ui_collection_touch;
#[path = "ui_control.rs"]
pub mod ui_control;
#[path = "ui_drag.rs"]
pub mod ui_drag;
#[path = "ui_drop_items.rs"]
pub mod ui_drop_items;
#[path = "ui_focus.rs"]
pub mod ui_focus;
#[path = "ui_layout.rs"]
pub mod ui_layout;
#[path = "ui_numeric.rs"]
pub mod ui_numeric;
#[path = "ui_popup.rs"]
pub mod ui_popup;
#[path = "ui_shaping.rs"]
pub mod ui_shaping;
#[path = "ui_stylized.rs"]
pub mod ui_stylized;
#[path = "ui_text.rs"]
pub mod ui_text;
#[path = "ui_visual.rs"]
pub mod ui_visual;
#[path = "ui_widgets.rs"]
pub mod ui_widgets;
#[path = "ui_world_view.rs"]
pub mod ui_world_view;
#[path = "visual_preview.rs"]
pub mod visual_preview;
#[path = "world.rs"]
pub mod world;

#[test]
fn every_test_file_is_built() {
    let declared = [include_str!("it.rs"), include_str!("../Cargo.toml")].concat();
    for entry in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/tests")).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        if name.ends_with(".rs") && name != "it.rs" {
            assert!(
                declared.contains(&format!("\"{name}\""))
                    || declared.contains(&format!("\"tests/{name}\"")),
                "tests/{name} is not built: add it to tests/it.rs or a [[test]] in Cargo.toml"
            );
        }
    }
}

#[path = "parallel_waves.rs"]
pub mod parallel_waves;
#[path = "script_vm_features.rs"]
pub mod script_vm_features;
