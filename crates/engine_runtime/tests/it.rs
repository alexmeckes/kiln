//! Every integration-test file of this crate, built as one test binary: one
//! module per file, so the workspace links one executable per crate instead of one per
//! file. Each file keeps its own copy of the support modules it declares, as it did as
//! its own crate. Files that must stay separate binaries are the other [[test]]s in Cargo.toml.
#![allow(clippy::duplicate_mod)]

#[path = "audio_physics.rs"]
pub mod audio_physics;
#[path = "background_regions.rs"]
pub mod background_regions;
#[path = "body_controls.rs"]
pub mod body_controls;
#[path = "body_influences.rs"]
pub mod body_influences;
#[path = "body_mass_properties.rs"]
pub mod body_mass_properties;
#[path = "body_motion.rs"]
pub mod body_motion;
#[path = "collision_exceptions.rs"]
pub mod collision_exceptions;
#[path = "contact_motion.rs"]
pub mod contact_motion;
#[path = "controllable_character.rs"]
pub mod controllable_character;
#[path = "effects_preview.rs"]
pub mod effects_preview;
#[path = "entity_lifecycle.rs"]
pub mod entity_lifecycle;
#[path = "entity_pools.rs"]
pub mod entity_pools;
#[path = "frame_pacer.rs"]
pub mod frame_pacer;
#[path = "full_stack_determinism.rs"]
pub mod full_stack_determinism;
#[path = "game_flow_recipe.rs"]
pub mod game_flow_recipe;
#[path = "interaction_recipe.rs"]
pub mod interaction_recipe;
#[path = "kinematic_batches.rs"]
pub mod kinematic_batches;
#[path = "kinematic_commands.rs"]
pub mod kinematic_commands;
#[path = "kinematic_sweeps.rs"]
pub mod kinematic_sweeps;
#[path = "layer_adversarial.rs"]
pub mod layer_adversarial;
#[path = "layer_archives.rs"]
pub mod layer_archives;
#[path = "motion_test.rs"]
pub mod motion_test;
#[path = "network.rs"]
pub mod network;
#[path = "network_lag.rs"]
pub mod network_lag;
#[path = "network_lifecycle.rs"]
pub mod network_lifecycle;
#[path = "network_pages.rs"]
pub mod network_pages;
#[path = "network_view.rs"]
pub mod network_view;
#[path = "network_world.rs"]
pub mod network_world;
#[path = "perception.rs"]
pub mod perception;
#[path = "physics_contacts.rs"]
pub mod physics_contacts;
#[path = "physics_material.rs"]
pub mod physics_material;
#[path = "platform_moves.rs"]
pub mod platform_moves;
#[path = "presentation_on_demand.rs"]
pub mod presentation_on_demand;
#[path = "recovery_test.rs"]
pub mod recovery_test;
#[path = "relative_motion.rs"]
pub mod relative_motion;
#[path = "rider_platform_sync.rs"]
pub mod rider_platform_sync;
#[path = "rotation_move.rs"]
pub mod rotation_move;
#[path = "rotation_sweep.rs"]
pub mod rotation_sweep;
#[path = "scene_layers.rs"]
pub mod scene_layers;
#[path = "scene_layers_animation.rs"]
pub mod scene_layers_animation;
#[path = "scene_layers_chunks.rs"]
pub mod scene_layers_chunks;
#[path = "scene_layers_effects.rs"]
pub mod scene_layers_effects;
#[path = "scene_layers_interaction.rs"]
pub mod scene_layers_interaction;
#[path = "scene_layers_navigation2d.rs"]
pub mod scene_layers_navigation2d;
#[path = "scene_layers_platformer.rs"]
pub mod scene_layers_platformer;
#[path = "scene_layers_sequence_trails.rs"]
pub mod scene_layers_sequence_trails;
#[path = "scene_layers_terrain.rs"]
pub mod scene_layers_terrain;
#[path = "scene_layers_trails.rs"]
pub mod scene_layers_trails;
#[path = "sequence_preview.rs"]
pub mod sequence_preview;
#[path = "sequence_trails_preview.rs"]
pub mod sequence_trails_preview;
#[path = "sessions.rs"]
pub mod sessions;
#[path = "slide_test.rs"]
pub mod slide_test;
#[path = "trails_schedule.rs"]
pub mod trails_schedule;
#[path = "world_archives.rs"]
pub mod world_archives;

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
