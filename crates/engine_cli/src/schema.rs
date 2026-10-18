//! Shared operation contracts for full legacy schema and focused discovery.
//! Each contract has one provider; discovery never maintains a schema copy.
use crate::CliError;
use serde_json::{Value, json};
use std::collections::BTreeMap;

struct OperationContract {
    /// Public CLI spelling used as the stable discovery name.
    name: &'static str,
    /// Existing full-schema field, retained for older clients.
    legacy_field: Option<&'static str>,
    schema: fn() -> Value,
}

fn contracts() -> Vec<OperationContract> {
    use crate::{
        asset_pipeline, audio, behavior, changes, character, collider, debug, discovery, effects,
        material, navigation, navigation2d, profile, progress, query, scenario, sequence, sprites,
        store, tiles, trails, transaction, ui, world,
    };
    let legacy = [
        (
            "apply",
            "request_schema",
            store::apply_request_schema as fn() -> Value,
        ),
        ("doctor", "doctor_schema", crate::doctor::request_schema),
        ("scenario", "scenario_schema", scenario::request_schema),
        ("profile", "profile_schema", profile::request_schema),
        ("debug", "debug_schema", debug::schema::request_schema),
        ("character", "character_schema", character::request_schema),
        ("material", "material_schema", material::request_schema),
        ("collider", "collider_schema", collider::request_schema),
        (
            "navigation",
            "navigation_schema",
            navigation::request_schema,
        ),
        (
            "navigation2d",
            "navigation2d_schema",
            navigation2d::request_schema,
        ),
        ("effects", "effects_schema", effects::request_schema),
        ("trails", "trails_schema", trails::request_schema),
        ("tiles", "tiles_schema", tiles::request_schema),
        ("sprites", "sprites_schema", sprites::request_schema),
        ("audio", "audio_schema", audio::request_schema),
        ("sequence", "sequence_schema", sequence::request_schema),
        ("behavior", "behavior_schema", behavior::request_schema),
        (
            "asset-pipeline",
            "asset_pipeline_schema",
            asset_pipeline::request_schema,
        ),
        ("progress", "progress_schema", progress::request_schema),
        ("query", "query_schema", query::request_schema),
        ("change", "change_schema", changes::request_schema),
        ("world", "world_schema", world::request_schema),
        ("ui-layout", "ui_layout_schema", ui::request_schema),
        (
            "transact",
            "transaction_schema",
            transaction::request_schema,
        ),
    ];
    let mut contracts: Vec<_> = legacy
        .into_iter()
        .map(|(name, legacy_field, schema)| OperationContract {
            name,
            legacy_field: Some(legacy_field),
            schema,
        })
        .collect();
    contracts.push(OperationContract {
        name: "discover",
        legacy_field: None,
        schema: discovery::request_schema,
    });
    contracts
}

/// Exact JSON-request contracts, keyed by their public command spelling. This
/// deliberately does not pretend that every CLI command has a JSON request.
pub(crate) fn operation_schemas() -> BTreeMap<String, Value> {
    contracts()
        .into_iter()
        .map(|contract| (contract.name.to_owned(), (contract.schema)()))
        .collect()
}

/// Search summaries for contracts without a root description. These describe
/// purpose, not an effects guarantee: several operations prepare or publish data.
pub(crate) fn operation_description(name: &str) -> Option<&'static str> {
    Some(match name {
        "apply" => "Publish guarded entity and component edits to one authored scene.",
        "scenario" => "Run fixed-tick named actions and assert generic scene or campaign state.",
        "profile" => "Measure a pinned scenario using a current compiled application.",
        "debug" => "Control isolated runtime experiments, queries, traces, replay and evidence.",
        "character" => {
            "Inspect imported GLB characters, prepare rigs, retarget animation clips or prepare/validate local character, interaction and objective/game-flow recipes."
        }
        "material" => {
            "Inspect validated material programs, prepare guarded surface bindings or describe isolated previews."
        }
        "collider" => {
            "Inspect static imported assets and prepare guarded convex, compound or triangle collision."
        }
        "navigation" => "Inspect, prepare or query static navigation surfaces and routes.",
        "navigation2d" => {
            "Inspect or prepare guarded XY grids and query bounded clearance-aware routes."
        }
        "effects" => "Inspect and preview isolated particle emitters and candidate effects.",
        "trails" => "Inspect, prepare and preview guarded trail histories and ribbons.",
        "tiles" => {
            "Inspect, prepare and preview semantic level maps, terrain rules and animated tiles."
        }
        "sprites" => {
            "Prepare static sprites, reviewed image-driven chain rigs/meshes, or inspect and preview named frames and animation clips."
        }
        "audio" => "Inspect and preview sound cues, mixer buses and adaptive music.",
        "behavior" => {
            "Inspect typed behavior capabilities or prepare guarded hierarchical state machines and behavior trees."
        }
        "sequence" => {
            "Discover typed animation targets, prepare guarded sequences or isolated preview descriptors."
        }
        "asset-pipeline" => {
            "Inspect asset dependencies and prepare or publish reviewed source reimports."
        }
        "progress" => "Inspect, prepare migrations or verify durable game progress saves.",
        "query" => "Find authored entities and asset consumers with complete original read guards.",
        "change" => "Prepare, evaluate and publish tested changes with fixed regression evidence.",
        "world" => "Inspect a world graph or resolve its pinned multi-scene campaign bundle.",
        "ui-layout" => "Resolve authored UI rectangles, clipping, focus and input observations.",
        "transact" => "Publish, inspect, recover or undo coordinated guarded project edits.",
        "discover" => "Search registered application contracts and read exact descriptor fields.",
        _ => return None,
    })
}

/// Preserve the legacy full-schema shape while sharing providers with discovery.
pub(crate) fn full_schema() -> Result<Value, CliError> {
    let mut result = json!({
        "validation_catalog": crate::store::catalog_revision(),
        "schema": engine_runtime::application_registry().map_err(crate::runtime_error)?.catalog(),
        "authoring": crate::store::authoring_schema(),
        "runtime_catalog": engine_runtime::application_catalog().map_err(crate::runtime_error)?,
    });
    for contract in contracts() {
        if let Some(field) = contract.legacy_field {
            result[field] = (contract.schema)();
        }
    }
    Ok(result)
}
