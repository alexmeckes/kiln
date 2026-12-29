//! Every integration-test file of this crate, built as one test binary (EN-17): one
//! module per file, so the workspace links one executable per crate instead of one per
//! file. Each file keeps its own copy of the support modules it declares, as it did as
//! its own crate. Files that must stay separate binaries are the other [[test]]s in Cargo.toml.
#![allow(clippy::duplicate_mod)]

// Each continuation starts from a fresh game. Give it an independent
// nextest deadline and report, while keeping the fixture list authoritative.
macro_rules! navigation_cases {
    ($group:ident, $cases:expr, $run:ident, $($case:ident),+ $(,)?) => {
        mod $group {
            use super::fixture;

            #[test]
            fn covers_all_cases() {
                assert_eq!($cases, &[$(stringify!($case)),+]);
            }

            $(
                #[test]
                fn $case() {
                    fixture::$run(stringify!($case)).unwrap();
                }
            )+
        }
    };
}

#[path = "behavior_interaction.rs"]
pub mod behavior_interaction;
#[path = "behavior_navigation.rs"]
pub mod behavior_navigation;
#[path = "camera.rs"]
pub mod camera;
#[path = "camera_composition_obstruction.rs"]
pub mod camera_composition_obstruction;
#[path = "character.rs"]
pub mod character;
#[path = "character_environment.rs"]
pub mod character_environment;
#[path = "character_motion.rs"]
pub mod character_motion;
#[path = "character_ride.rs"]
pub mod character_ride;
#[path = "controller_character.rs"]
pub mod controller_character;
#[path = "entity_lifecycle.rs"]
pub mod entity_lifecycle;
#[path = "geometry_queries.rs"]
pub mod geometry_queries;
#[path = "hull_trimesh_contacts.rs"]
pub mod hull_trimesh_contacts;
#[path = "joints.rs"]
pub mod joints;
#[path = "locomotion_expansion.rs"]
pub mod locomotion_expansion;
#[path = "motion_warp.rs"]
pub mod motion_warp;
#[path = "navigation_advanced.rs"]
pub mod navigation_advanced;
#[path = "navigation_budgeted.rs"]
pub mod navigation_budgeted;
#[path = "navigation_conformance.rs"]
pub mod navigation_conformance;
#[path = "navigation_passages.rs"]
pub mod navigation_passages;
#[path = "navigation_route_passages.rs"]
pub mod navigation_route_passages;
#[path = "navigation_shared.rs"]
pub mod navigation_shared;
#[path = "navigation_smoothing.rs"]
pub mod navigation_smoothing;
#[path = "navigation_targets.rs"]
pub mod navigation_targets;
#[path = "parallel_waves_multi_subsystem.rs"]
pub mod parallel_waves_multi_subsystem;
#[path = "particle_collisions.rs"]
pub mod particle_collisions;
#[path = "physical_characters.rs"]
pub mod physical_characters;
#[path = "platform_obstacles.rs"]
pub mod platform_obstacles;
#[path = "platform_rotation.rs"]
pub mod platform_rotation;
#[path = "ragdoll_expansion.rs"]
pub mod ragdoll_expansion;
#[path = "root_motion_character.rs"]
pub mod root_motion_character;
#[path = "rope_break.rs"]
pub mod rope_break;
#[path = "step_pool.rs"]
pub mod step_pool;
#[path = "terrain.rs"]
pub mod terrain;
#[path = "terrain_stream.rs"]
pub mod terrain_stream;
#[path = "tilting_platforms.rs"]
pub mod tilting_platforms;
#[path = "transform_constraints.rs"]
pub mod transform_constraints;
#[path = "vehicle_expansion.rs"]
pub mod vehicle_expansion;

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
