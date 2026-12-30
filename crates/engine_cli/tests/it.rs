//! Every integration-test file of this crate, built as one test binary: one
//! module per file, so the workspace links one executable per crate instead of one per
//! file. Each file keeps its own copy of the support modules it declares, as it did as
//! its own crate. Files that must stay separate binaries are the other [[test]]s in Cargo.toml.
#![allow(clippy::duplicate_mod)]

#[path = "asset_character_reimport.rs"]
pub mod asset_character_reimport;
#[path = "asset_import_cli.rs"]
pub mod asset_import_cli;
#[path = "asset_pipeline.rs"]
pub mod asset_pipeline;
#[path = "audio.rs"]
pub mod audio;
#[path = "audio_assets.rs"]
pub mod audio_assets;
#[path = "authoring_identity.rs"]
pub mod authoring_identity;
#[path = "behavior.rs"]
pub mod behavior;
#[path = "branch.rs"]
pub mod branch;
#[path = "change_jobs.rs"]
pub mod change_jobs;
#[path = "change_transports.rs"]
pub mod change_transports;
#[path = "changes_evaluation.rs"]
pub mod changes_evaluation;
#[path = "characters.rs"]
pub mod characters;
#[path = "cloud_progress.rs"]
pub mod cloud_progress;
#[path = "collider.rs"]
pub mod collider;
#[path = "compact_feedback.rs"]
pub mod compact_feedback;
#[path = "controllable_character.rs"]
pub mod controllable_character;
#[path = "debug_sessions.rs"]
pub mod debug_sessions;
#[path = "declared_asset_dependencies.rs"]
pub mod declared_asset_dependencies;
#[path = "discovery.rs"]
pub mod discovery;
#[path = "effects.rs"]
pub mod effects;
#[path = "environment.rs"]
pub mod environment;
#[path = "game_flow_recipe.rs"]
pub mod game_flow_recipe;
#[path = "gameplay_contracts.rs"]
pub mod gameplay_contracts;
#[path = "http_workers.rs"]
pub mod http_workers;
#[path = "interaction_recipe.rs"]
pub mod interaction_recipe;
#[path = "material.rs"]
pub mod material;
#[path = "mcp_ergonomics.rs"]
pub mod mcp_ergonomics;
#[path = "mesh_lod.rs"]
pub mod mesh_lod;
#[path = "navigation.rs"]
pub mod navigation;
#[path = "navigation2d.rs"]
pub mod navigation2d;
#[path = "network_transport.rs"]
pub mod network_transport;
#[path = "numeric_scenarios.rs"]
pub mod numeric_scenarios;
#[path = "perception_template.rs"]
pub mod perception_template;
#[path = "platform.rs"]
pub mod platform;
#[path = "platform_cli.rs"]
pub mod platform_cli;
#[path = "platform_scenarios.rs"]
pub mod platform_scenarios;
#[path = "playtest_scenarios.rs"]
pub mod playtest_scenarios;
#[path = "prefab_changes.rs"]
pub mod prefab_changes;
#[path = "prefab_composition.rs"]
pub mod prefab_composition;
#[path = "prefab_composition_graph.rs"]
pub mod prefab_composition_graph;
#[path = "presentation_on_demand_fixtures.rs"]
pub mod presentation_on_demand_fixtures;
#[path = "profiling.rs"]
pub mod profiling;
#[path = "progress.rs"]
pub mod progress;
#[path = "project_doctor.rs"]
pub mod project_doctor;
#[path = "project_query.rs"]
pub mod project_query;
#[path = "project_query_transports.rs"]
pub mod project_query_transports;
#[path = "query_publication.rs"]
pub mod query_publication;
#[path = "ragdoll_fitting.rs"]
pub mod ragdoll_fitting;
#[path = "repair_reliability.rs"]
pub mod repair_reliability;
#[path = "retargeting.rs"]
pub mod retargeting;
#[path = "scenario_ui.rs"]
pub mod scenario_ui;
#[path = "sequence.rs"]
pub mod sequence;
#[path = "sprites.rs"]
pub mod sprites;
#[path = "terrain.rs"]
pub mod terrain;
#[path = "tiles.rs"]
pub mod tiles;
#[path = "trails.rs"]
pub mod trails;
#[path = "transaction_transports.rs"]
pub mod transaction_transports;
#[path = "ui_observation.rs"]
pub mod ui_observation;
#[path = "ui_widgets.rs"]
pub mod ui_widgets;
#[path = "validation_policy_fixtures.rs"]
pub mod validation_policy_fixtures;
#[path = "verification_loop.rs"]
pub mod verification_loop;
#[path = "visual_verification.rs"]
pub mod visual_verification;
#[path = "workflows.rs"]
pub mod workflows;
#[path = "worlds.rs"]
pub mod worlds;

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
