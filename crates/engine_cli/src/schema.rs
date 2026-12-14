//! Shared operation contracts for full legacy schema and focused discovery.
//! Each contract has one provider; discovery never maintains a schema copy.
use crate::CliError;
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::OnceLock};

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
        material, navigation, navigation2d, platform, profile, progress, query, scenario, sequence,
        sprites, store, tiles, trails, transaction, ui, world,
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
        (
            "native-authoring",
            "native_authoring_schema",
            crate::toolchain::native_authoring::request_schema,
        ),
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
        ("platform", "platform_schema", platform::request_schema),
        ("query", "query_schema", query::request_schema),
        ("change", "change_schema", changes::request_schema),
        ("world", "world_schema", world::request_schema),
        ("ui-layout", "ui_layout_schema", ui::request_schema),
        (
            "ui-layout-batch",
            "ui_layout_batch_schema",
            ui::batch_request_schema,
        ),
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
    contracts.push(OperationContract {
        name: "feedback",
        legacy_field: None,
        schema: crate::toolchain::feedback::request_schema,
    });
    contracts.push(OperationContract {
        name: "feedback-batch",
        legacy_field: None,
        schema: crate::toolchain::feedback::batch_schema,
    });
    type SchemaBuilder = fn() -> Value;
    let prefabs: [(&'static str, SchemaBuilder); 9] = [
        ("prefab.list", || {
            crate::content::prefab_operation_schema("list")
        }),
        ("prefab.inspect", || {
            crate::content::prefab_operation_schema("inspect")
        }),
        ("prefab.prepare", || {
            crate::content::prefab_operation_schema("prepare")
        }),
        ("prefab.preview", || {
            crate::content::prefab_operation_schema("preview")
        }),
        ("prefab.put", || {
            crate::content::prefab_operation_schema("put")
        }),
        ("prefab.capture", || {
            crate::content::prefab_operation_schema("capture")
        }),
        ("prefab.instantiate", || {
            crate::content::prefab_operation_schema("instantiate")
        }),
        ("prefab.rebase", || {
            crate::content::prefab_operation_schema("rebase")
        }),
        ("prefab.set_parameters", || {
            crate::content::prefab_operation_schema("set_parameters")
        }),
    ];
    for (name, schema) in prefabs {
        contracts.push(OperationContract {
            name,
            legacy_field: None,
            schema,
        });
    }
    contracts
}

/// Exact JSON-request contracts, keyed by their public command spelling. This
/// deliberately does not pretend that every CLI command has a JSON request.
pub(crate) fn operation_schemas() -> &'static BTreeMap<String, Value> {
    static SCHEMAS: OnceLock<BTreeMap<String, Value>> = OnceLock::new();
    SCHEMAS.get_or_init(|| {
        contracts()
            .into_iter()
            .map(|contract| (contract.name.to_owned(), (contract.schema)()))
            .collect()
    })
}

fn static_full_schema_fields() -> &'static serde_json::Map<String, Value> {
    static FIELDS: OnceLock<serde_json::Map<String, Value>> = OnceLock::new();
    FIELDS.get_or_init(|| {
        let operations = operation_schemas();
        let mut map = serde_json::Map::new();
        map.insert("authoring".into(), crate::store::authoring_schema());
        for contract in contracts() {
            if let Some(field) = contract.legacy_field {
                map.insert(field.into(), operations[contract.name].clone());
            }
        }
        map.insert("release_formats".into(), crate::export::release_schemas());
        map
    })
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
        "platform" => {
            "Inspect the platform-services contract, bindings and mock device, and validate host events."
        }
        "query" => "Find authored entities and asset consumers with complete original read guards.",
        "change" => "Prepare, evaluate and publish tested changes with fixed regression evidence.",
        "world" => "Inspect a world graph or resolve its pinned multi-scene campaign bundle.",
        "ui-layout" => "Resolve authored UI rectangles, clipping, focus and input observations.",
        "transact" => "Publish, inspect, recover or undo coordinated guarded project edits.",
        "discover" => "Search registered application contracts and read exact descriptor fields.",
        "feedback" => {
            "Compile native dev and run one deadline-supervised scenario with optional frame captures."
        }
        "feedback-batch" => {
            "Compile native dev once and run 1-50 named scenarios under one worker deadline."
        }
        "prefab.list" => "List reusable prefab source files and their revisions.",
        "prefab.inspect" => "Inspect a reusable prefab source document and its parameters.",
        "prefab.prepare" => "Prepare a guarded prefab expansion without mutating scenes.",
        "prefab.preview" => "Preview a prefab expansion and diagnostics in isolation.",
        "prefab.put" => "Create or update a guarded prefab source file.",
        "prefab.capture" => "Capture scene entities into a new reusable prefab source.",
        "prefab.instantiate" => "Instantiate a prefab source into a guarded scene.",
        "prefab.rebase" => "Rebase a linked prefab instance in one guarded scene.",
        "prefab.set_parameters" => "Update guarded prefab instance parameter overrides.",
        "native-authoring" => {
            "Compile the native dev application for bounded discovery, source inspection and guarded scene edits."
        }
        _ => return None,
    })
}

/// Preserve the legacy full-schema shape while sharing providers with discovery.
pub(crate) fn full_schema() -> Result<Value, CliError> {
    let build = || -> Result<Value, CliError> {
        let mut map = static_full_schema_fields().clone();
        map.insert(
            "validation_catalog".into(),
            Value::String(crate::store::catalog_revision()),
        );
        map.insert(
            "schema".into(),
            engine_runtime::application_registry()
                .map_err(crate::runtime_error)?
                .catalog(),
        );
        map.insert(
            "runtime_catalog".into(),
            engine_runtime::application_catalog().map_err(crate::runtime_error)?,
        );
        Ok(Value::Object(map))
    };
    if !engine_runtime::has_application() {
        static BUILTIN: OnceLock<Value> = OnceLock::new();
        if let Some(cached) = BUILTIN.get() {
            return Ok(cached.clone());
        }
        let built = build()?;
        return Ok(BUILTIN.get_or_init(|| built).clone());
    }
    build()
}

/// Exact serialized InputState frames, shared by ordinary tapes and scenario's
/// explicitly extended compact-hold admission. Keep transport capabilities apart:
/// debug/progress deserialize InputState directly and never expand `hold`.
pub(crate) fn input_frames_schema(max_frames: usize) -> Value {
    json!({
        "type": "array",
        "maxItems": max_frames,
        "description": "One explicit input frame per tick; no hold expansion. Missing frames are neutral. Messages are delivered only in their listed frame. Frames must not exceed the requested tick count; action names must be registered.",
        "items": {
            "type": "object",
            "additionalProperties": false,
            "required": ["actions"],
            "properties": {
                "messages": {
                    "type": "array",
                    "maxItems": 32,
                    "default": [],
                    "description": "At most 64 KiB of payload JSON per frame. UI edits use engine.ui.edit@1 with expected_revision and a tagged value; locale changes use engine.ui.locale@1 with expected_revision and selected.",
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["channel", "entity", "payload"],
                        "properties": {
                            "channel": {"type":"string","minLength":1,"maxLength":96},
                            "entity": {"type":"string","format":"uuid","description":"Canonical lowercase UUID"},
                            "payload": {}
                        }
                    }
                },
                "actions": {
                    "type": "object",
                    "maxProperties": 128,
                    "propertyNames": {
                        "minLength": 1,
                        "maxLength": 96
                    },
                    "additionalProperties": {
                        "type": "number",
                        "minimum": -1,
                        "maximum": 1
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod input_frame_tests {
    use super::*;
    use crate::{debug::types::DebugRequest, progress::ProgressRequest, scenario::ScenarioRequest};

    #[test]
    fn ordinary_input_schema_matches_debug_and_progress_while_scenarios_expand_holds() {
        let debug = crate::debug::schema::request_schema();
        let step = debug["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["properties"]["operation"]["const"] == "step")
            .unwrap();
        let ordinary = input_frames_schema(10_000);
        assert_eq!(step["properties"]["actions"], ordinary);
        assert!(ordinary["items"]["properties"].get("hold").is_none());
        let progress = crate::progress::request_schema();
        for operation in ["verify", "capture"] {
            let schema = progress["oneOf"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["properties"]["action"]["const"] == operation)
                .unwrap();
            assert_eq!(
                schema["properties"]["actions"],
                input_frames_schema(crate::progress::MAX_TICKS as usize)
            );
            assert_eq!(schema["properties"]["actions"]["items"], ordinary["items"]);
        }
        let scenario = crate::scenario::request_schema();
        assert_eq!(scenario["properties"]["actions"]["maxItems"], 100_000);
        assert_eq!(
            scenario["properties"]["actions"]["items"]["properties"]["messages"],
            ordinary["items"]["properties"]["messages"]
        );
        assert!(
            scenario["properties"]["actions"]["items"]["properties"]
                .get("hold")
                .is_some()
        );
        assert_eq!(
            crate::profile::request_schema()["properties"]["scenario"]["oneOf"][0]["properties"]["actions"],
            scenario["properties"]["actions"]
        );

        let id = "72000000-0000-4000-8000-000000000001";
        let frame = json!({"actions":{},"messages":[{"channel":"fixture.message@1","entity":id,"payload":{}}]});
        let mut step_request = json!({"operation":"step","control":{"session_id":id,"token":id,"generation":0,"expected_tick":0,"request_id":id},"ticks":2,"actions":[frame.clone()]});
        assert!(serde_json::from_value::<DebugRequest>(step_request.clone()).is_ok());
        step_request["actions"][0]["hold"] = json!(2);
        assert!(serde_json::from_value::<DebugRequest>(step_request).is_err());
        let mut progress_request = json!({"action":"capture","path":"main.scene.json","guards":{"documents":{},"validation_catalog":"original","runtime_catalog":"original"},"ticks":2,"actions":[frame.clone()]});
        assert!(serde_json::from_value::<ProgressRequest>(progress_request.clone()).is_ok());
        progress_request["actions"][0]["hold"] = json!(2);
        assert!(serde_json::from_value::<ProgressRequest>(progress_request).is_err());
        let mut held = frame;
        held["hold"] = json!(2);
        let scenario: ScenarioRequest = serde_json::from_value(
            json!({"path":"main.scene.json","ticks":2,"actions":[held],"assertions":[]}),
        )
        .unwrap();
        assert_eq!(scenario.actions.len(), 2);
        assert_eq!(scenario.actions[0].messages.len(), 1);
        assert!(scenario.actions[1].messages.is_empty());
    }

    #[test]
    fn cached_operation_and_full_schemas_are_stable() {
        let first = operation_schemas();
        let second = operation_schemas();
        assert!(std::ptr::eq(first, second));
        assert!(first.contains_key("apply"));
        assert!(first.contains_key("transact"));
        assert!(first.contains_key("prefab.inspect"));

        let full_a = full_schema().unwrap();
        let full_b = full_schema().unwrap();
        assert_eq!(full_a, full_b);
        assert_eq!(full_a["transaction_schema"], first["transact"]);
        assert!(full_a.get("authoring").is_some());
        assert!(full_a.get("release_formats").is_some());
    }
}
