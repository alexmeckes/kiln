//! Every integration-test file of this crate, built as one test binary (EN-17): one
//! module per file, so the workspace links one executable per crate instead of one per
//! file. Each file keeps its own copy of the support modules it declares, as it did as
//! its own crate. Files that must stay separate binaries are the other [[test]]s in Cargo.toml.
#![allow(clippy::duplicate_mod)]

#[path = "behavior_interaction.rs"]
pub mod behavior_interaction;
#[path = "carrier_motion.rs"]
pub mod carrier_motion;
#[path = "character_tiles.rs"]
pub mod character_tiles;
#[path = "chunked_tiles.rs"]
pub mod chunked_tiles;
#[path = "collider_shadow_scope.rs"]
pub mod collider_shadow_scope;
#[path = "composition_scaling_fixture.rs"]
pub mod composition_scaling_fixture;
#[path = "entity_lifecycle.rs"]
pub mod entity_lifecycle;
#[path = "geometry_queries.rs"]
pub mod geometry_queries;
#[path = "joints.rs"]
pub mod joints;
#[path = "lighting.rs"]
pub mod lighting;
#[path = "navigation2d.rs"]
pub mod navigation2d;
#[path = "navigation2d_budgeted.rs"]
pub mod navigation2d_budgeted;
#[path = "navigation2d_budgeted_fixture.rs"]
pub mod navigation2d_budgeted_fixture;
#[path = "navigation2d_shared.rs"]
pub mod navigation2d_shared;
#[path = "navigation2d_shared_fixture.rs"]
pub mod navigation2d_shared_fixture;
#[path = "navigation3.rs"]
pub mod navigation3;
#[path = "navigation_crowd2d.rs"]
pub mod navigation_crowd2d;
#[path = "navigation_dynamic2d.rs"]
pub mod navigation_dynamic2d;
#[path = "particle_collisions.rs"]
pub mod particle_collisions;
#[path = "physics2d.rs"]
pub mod physics2d;
#[path = "platform_regressions.rs"]
pub mod platform_regressions;
#[path = "platformer_navigation.rs"]
pub mod platformer_navigation;
#[path = "platformer_prepare.rs"]
pub mod platformer_prepare;
#[allow(clippy::module_inception)] // platforms.rs declares its own `mod platforms;`
#[path = "platforms.rs"]
pub mod platforms;
#[path = "polygon_routes.rs"]
pub mod polygon_routes;
#[path = "rope_break.rs"]
pub mod rope_break;
#[path = "step_pool.rs"]
pub mod step_pool;
#[path = "tile_surfaces.rs"]
pub mod tile_surfaces;
#[path = "top_down.rs"]
pub mod top_down;
#[path = "transform_constraints.rs"]
pub mod transform_constraints;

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
