//! Every integration-test file of this crate, built as one test binary (EN-17): one
//! module per file, so the workspace links one executable per crate instead of one per
//! file. Each file keeps its own copy of the support modules it declares, as it did as
//! its own crate. Files that must stay separate binaries are the other [[test]]s in Cargo.toml.
#![allow(clippy::duplicate_mod)]

#[path = "asset_references.rs"]
pub mod asset_references;
#[path = "debug_draw.rs"]
pub mod debug_draw;
#[path = "decals.rs"]
pub mod decals;
#[path = "entity_references.rs"]
pub mod entity_references;
#[path = "environment.rs"]
pub mod environment;
#[path = "mesh_lod.rs"]
pub mod mesh_lod;
#[path = "outlines.rs"]
pub mod outlines;
#[path = "render_capabilities.rs"]
pub mod render_capabilities;
#[path = "render_pipeline.rs"]
pub mod render_pipeline;
#[path = "terrain.rs"]
pub mod terrain;
#[path = "toon.rs"]
pub mod toon;
#[path = "validation_context.rs"]
pub mod validation_context;
#[path = "validation_diagnostics.rs"]
pub mod validation_diagnostics;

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
