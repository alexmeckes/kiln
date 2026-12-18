//! Shared operation contracts for full legacy schema and focused discovery.
//! Each contract has one provider; discovery never maintains a schema copy.
use crate::CliError;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, OnceLock},
};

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

/// Live authoritative built-in component registries (`engine_model` +
/// `engine_runtime`/`engine_features`/`engine_physics`/`network` + opt-in
/// `engine.script@1` and `engine.rules@1`) used by zero-compile schema lookup
/// and built-in scene validation without altering `FeaturesPlugin`'s catalog hash.
pub(crate) struct BuiltinRegistries {
    primary: engine_model::ComponentRegistry,
    opt_in: engine_model::ComponentRegistry,
}

impl BuiltinRegistries {
    pub(crate) fn contains(&self, kind: &str) -> bool {
        self.primary.contains(kind) || self.opt_in.contains(kind)
    }

    pub(crate) fn validate_component(
        &self,
        kind: &str,
        payload: &Value,
    ) -> Vec<engine_model::Diagnostic> {
        if self.primary.contains(kind) {
            self.primary.validate_component(kind, payload)
        } else if self.opt_in.contains(kind) {
            self.opt_in.validate_component(kind, payload)
        } else {
            Vec::new()
        }
    }

    fn component_schemas(&self) -> BTreeMap<String, Value> {
        let mut components = BTreeMap::new();
        let catalog = self.primary.catalog();
        if let Some(map) = catalog.get("components").and_then(Value::as_object) {
            for (kind, schema) in map {
                components.insert(kind.clone(), schema.clone());
            }
        }
        let opt_in_catalog = self.opt_in.catalog();
        if let Some(map) = opt_in_catalog.get("components").and_then(Value::as_object) {
            for (kind, schema) in map {
                components
                    .entry(kind.clone())
                    .or_insert_with(|| schema.clone());
            }
        }
        components
    }
}

fn build_builtin_registries() -> Result<BuiltinRegistries, CliError> {
    let primary = engine_runtime::application_registry().map_err(crate::runtime_error)?;
    // Include opt-in deterministic feature types (`engine.script@1`, `engine.rules@1`,
    // `engine.activation@1`) without altering `FeaturesPlugin`'s default catalog hash.
    let mut opt_in_builder = engine_core::EngineBuilder::new();
    opt_in_builder
        .add_plugin(engine_features::ScriptTypesPlugin)
        .map_err(crate::runtime_error)?;
    opt_in_builder
        .add_plugin(engine_features::RulesTypesPlugin)
        .map_err(crate::runtime_error)?;
    let opt_in = opt_in_builder.model_registry().clone();
    Ok(BuiltinRegistries { primary, opt_in })
}

pub(crate) fn builtin_registries() -> Result<Arc<BuiltinRegistries>, CliError> {
    if !engine_runtime::has_application() {
        static BUILTIN: OnceLock<Arc<BuiltinRegistries>> = OnceLock::new();
        if let Some(cached) = BUILTIN.get() {
            return Ok(Arc::clone(cached));
        }
        let built = Arc::new(build_builtin_registries()?);
        return Ok(Arc::clone(BUILTIN.get_or_init(|| built)));
    }
    Ok(Arc::new(build_builtin_registries()?))
}

/// Assemble the complete authoritative built-in component schema catalog
/// (model built-ins + runtime/features/physics/network registrations + opt-in
/// `engine.script@1` and `engine.rules@1` schemas), cached via `OnceLock` when
/// no custom application is installed.
fn build_component_schema_catalog() -> Result<BTreeMap<String, Value>, CliError> {
    Ok(builtin_registries()?.component_schemas())
}

fn component_schema_catalog() -> Result<BTreeMap<String, Value>, CliError> {
    if !engine_runtime::has_application() {
        static BUILTIN: OnceLock<BTreeMap<String, Value>> = OnceLock::new();
        if let Some(cached) = BUILTIN.get() {
            return Ok(cached.clone());
        }
        let built = build_component_schema_catalog()?;
        return Ok(BUILTIN.get_or_init(|| built).clone());
    }
    build_component_schema_catalog()
}

/// Zero-compile authoritative component schema lookup and catalog listing.
///
/// - When `component` is `Some(kind)`: returns `{ mode: "component", kind, schema }`
///   or `CliError("unknown_component_schema")` with fuzzy `suggestions`.
/// - When `component` is `None`: lists all built-in component kinds (optionally
///   filtered by case-insensitive substring `filter`) sorted deterministically
///   with concise 1-line descriptions.
pub fn query_component_schema(
    component: Option<&str>,
    filter: Option<&str>,
) -> Result<Value, CliError> {
    let component = match component {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err(CliError::new(
                    "invalid_schema_query",
                    "component must be a non-empty component kind",
                    json!({}),
                ));
            }
            Some(trimmed)
        }
        None => None,
    };
    let filter = filter.map(str::trim).filter(|s| !s.is_empty());
    if component.is_some() && filter.is_some() {
        return Err(CliError::new(
            "invalid_schema_query",
            "Specify either component or filter, not both",
            json!({}),
        ));
    }
    let catalog = component_schema_catalog()?;
    if let Some(kind) = component {
        if let Some(schema) = catalog.get(kind) {
            return Ok(json!({
                "mode": "component",
                "kind": kind,
                "schema": schema,
            }));
        }
        let suggestions = suggest_component_kinds(kind, &catalog);
        let hint = if suggestions.is_empty() {
            String::new()
        } else {
            format!("; did you mean {}?", suggestions.join(", "))
        };
        return Err(CliError::new(
            "unknown_component_schema",
            format!("Unknown component schema '{kind}'{hint}"),
            json!({
                "component": kind,
                "suggestions": suggestions,
                "available_count": catalog.len(),
            }),
        ));
    }

    let needle = filter.map(str::to_ascii_lowercase);
    let mut components = Vec::new();
    for (kind, schema) in &catalog {
        if let Some(needle) = needle.as_deref()
            && !kind.to_ascii_lowercase().contains(needle)
        {
            continue;
        }
        components.push(json!({
            "kind": kind,
            "description": concise_component_description(schema),
        }));
    }
    Ok(json!({
        "mode": "list",
        "count": components.len(),
        "filter": filter,
        "components": components,
    }))
}

fn concise_component_description(schema: &Value) -> String {
    if let Some(desc) = schema.get("description").and_then(Value::as_str) {
        let single_line = desc.split_whitespace().collect::<Vec<_>>().join(" ");
        if !single_line.is_empty() {
            let first_sentence = single_line
                .split_once(". ")
                .map(|(head, _)| format!("{head}."))
                .unwrap_or(single_line);
            return truncate_chars(&first_sentence, 160);
        }
    }
    let field_map = schema
        .get("fields")
        .and_then(Value::as_object)
        .or_else(|| schema.get("properties").and_then(Value::as_object));
    if let Some(map) = field_map
        && !map.is_empty()
    {
        let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
        keys.sort_unstable();
        let preview = if keys.len() > 8 {
            format!("{}, ...", keys[..8].join(", "))
        } else {
            keys.join(", ")
        };
        return truncate_chars(&format!("Fields: {preview}"), 160);
    }
    String::new()
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let prefix: String = text.chars().take(max_chars.saturating_sub(3)).collect();
    format!("{prefix}...")
}

fn component_stem(kind: &str) -> String {
    let lower = kind.to_ascii_lowercase();
    let without_ns = lower.strip_prefix("engine.").unwrap_or(&lower);
    without_ns
        .split_once('@')
        .map_or(without_ns, |(head, _)| head)
        .to_owned()
}

fn damerau_levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let n = a.len();
    let m = b.len();
    if n == 0 {
        return m;
    }
    if m == 0 {
        return n;
    }
    let mut dp = vec![vec![0usize; m + 1]; n + 1];
    for (i, row) in dp.iter_mut().enumerate().take(n + 1) {
        row[0] = i;
    }
    for (j, cell) in dp[0].iter_mut().enumerate().take(m + 1) {
        *cell = j;
    }
    for i in 1..=n {
        for j in 1..=m {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (dp[i - 1][j] + 1)
                .min(dp[i][j - 1] + 1)
                .min(dp[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(dp[i - 2][j - 2] + 1);
            }
            dp[i][j] = best;
        }
    }
    dp[n][m]
}

fn suggest_component_kinds(query: &str, catalog: &BTreeMap<String, Value>) -> Vec<String> {
    const MAX_SUGGESTIONS: usize = 5;
    let query_lc = query.to_ascii_lowercase();
    let query_stem = component_stem(query);
    let mut scored: Vec<(usize, usize, &String)> = catalog
        .keys()
        .filter_map(|candidate| {
            let cand_lc = candidate.to_ascii_lowercase();
            let cand_stem = component_stem(candidate);
            let full_dist = damerau_levenshtein(&query_lc, &cand_lc);
            let stem_dist = damerau_levenshtein(&query_stem, &cand_stem);
            let contains = (!query_stem.is_empty()
                && (cand_stem.contains(&query_stem) || query_stem.contains(&cand_stem)))
                || cand_lc.contains(&query_lc);
            let max_stem_len = query_stem.len().max(cand_stem.len()).max(1);
            let threshold = (max_stem_len / 2).clamp(2, 6);
            if contains {
                Some((0, stem_dist.min(full_dist), candidate))
            } else if stem_dist <= threshold || full_dist <= threshold + 2 {
                Some((1, stem_dist.min(full_dist), candidate))
            } else {
                None
            }
        })
        .collect();
    scored.sort_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));
    scored
        .into_iter()
        .take(MAX_SUGGESTIONS)
        .map(|(_, _, kind)| kind.clone())
        .collect()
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

    #[test]
    fn component_schema_catalog_lists_filters_looks_up_and_suggests_typos() {
        // 1. Full catalog listing includes core model + opt-in script/rules components, sorted deterministically.
        let list = query_component_schema(None, None).unwrap();
        assert_eq!(list["mode"], "list");
        assert!(list["filter"].is_null());
        let components = list["components"].as_array().unwrap();
        assert_eq!(list["count"], components.len());
        let kinds: Vec<&str> = components
            .iter()
            .map(|c| c["kind"].as_str().unwrap())
            .collect();
        let mut sorted = kinds.clone();
        sorted.sort_unstable();
        assert_eq!(kinds, sorted, "component catalog must be sorted");
        for required in [
            "engine.material@1",
            "engine.render_pipeline@1",
            "engine.light@1",
            "engine.script@1",
            "engine.transform3d@1",
            "engine.rules@1",
        ] {
            assert!(
                kinds.contains(&required),
                "expected {required} in component schema catalog"
            );
        }
        assert!(
            components
                .iter()
                .all(|c| !c["description"].as_str().unwrap().contains('\n')),
            "descriptions must be concise single-line strings"
        );

        // 2. Case-insensitive filter query narrows deterministically.
        let filtered = query_component_schema(None, Some("LIGHT")).unwrap();
        assert_eq!(filtered["mode"], "list");
        assert_eq!(filtered["filter"], "LIGHT");
        let filtered_kinds: Vec<&str> = filtered["components"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["kind"].as_str().unwrap())
            .collect();
        assert!(filtered_kinds.contains(&"engine.light@1"));
        assert!(!filtered_kinds.contains(&"engine.material@1"));
        assert!(
            filtered_kinds
                .iter()
                .all(|k| k.to_ascii_lowercase().contains("light"))
        );

        // 3. Exact lookup returns authoritative live schema fields.
        let mat = query_component_schema(Some(" engine.material@1 "), None).unwrap();
        assert_eq!(mat["mode"], "component");
        assert_eq!(mat["kind"], "engine.material@1");
        let mat_fields = mat["schema"]["fields"].as_object().unwrap();
        for field in ["clearcoat", "sheen", "rim", "color", "roughness"] {
            assert!(
                mat_fields.contains_key(field),
                "expected live material field '{field}'"
            );
        }

        let script = query_component_schema(Some("engine.script@1"), None).unwrap();
        assert_eq!(script["mode"], "component");
        assert_eq!(script["kind"], "engine.script@1");
        let script_props = script["schema"]["properties"].as_object().unwrap();
        for field in ["source", "fuel_limit", "params"] {
            assert!(
                script_props.contains_key(field),
                "expected live script field '{field}'"
            );
        }

        let pipeline = query_component_schema(Some("engine.render_pipeline@1"), None).unwrap();
        assert!(
            pipeline["schema"]["fields"]
                .as_object()
                .unwrap()
                .contains_key("environment")
        );

        // 4. Typo on unknown component returns unknown_component_schema with smart suggestions.
        let err = query_component_schema(Some("engine.materail@1"), None).unwrap_err();
        assert_eq!(err.code, "unknown_component_schema");
        let suggestions = err.details["suggestions"].as_array().unwrap();
        assert_eq!(suggestions[0], "engine.material@1");
        assert!(err.message.contains("engine.material@1"));

        let short_err = query_component_schema(Some("script"), None).unwrap_err();
        assert_eq!(short_err.code, "unknown_component_schema");
        assert!(
            short_err.details["suggestions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s == "engine.script@1")
        );

        // 5. Empty component or conflicting component+filter is rejected.
        assert_eq!(
            query_component_schema(Some("   "), None).unwrap_err().code,
            "invalid_schema_query"
        );
        assert_eq!(
            query_component_schema(Some("engine.light@1"), Some("light"))
                .unwrap_err()
                .code,
            "invalid_schema_query"
        );
    }
}
